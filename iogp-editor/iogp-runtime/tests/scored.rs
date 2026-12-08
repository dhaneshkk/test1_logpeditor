//! Scored-choice bridge: abstention safety, per-rule thresholds, hold/fallback, event JSON,
//! MCC tuning, and fast-vs-reference agreement with the bridge in the loop.

use iogp_runtime::fast::{Engine, Kind};
use iogp_runtime::reference::{self, AlertEvent, Frame, Object};
use iogp_runtime::scored::*;
use iogp_runtime::{load_config, RuleSet};
use std::collections::BTreeMap;

const CONFIG: &str = include_str!("fixtures/config.json");
const SCORED: &str = include_str!("fixtures/scored.json");

fn ruleset() -> RuleSet { load_config(CONFIG).unwrap() }

fn bridge_with(scored: &str) -> (Engine, Bridge) {
    let mut rs = ruleset();
    let cfg = ScoredConfig::from_json(scored).unwrap();
    let br = Bridge::bind(&cfg, &mut rs.rules).unwrap();
    (Engine::new(rs.rules, rs.grace_seconds, rs.cooldown_seconds), br)
}

/// SCORED with only the bindings whose rule is in `keep`, and question fields overridden.
fn scored_variant(keep: &[&str], patch: impl Fn(&mut serde_json::Value)) -> String {
    let mut v: serde_json::Value = serde_json::from_str(SCORED).unwrap();
    v["bindings"].as_array_mut().unwrap().retain(|b| keep.contains(&b["rule"].as_str().unwrap()));
    patch(&mut v);
    v.to_string()
}

fn sc(track: &str, q: &str, pairs: &[(&str, f64)]) -> Scores {
    Scores { track: track.into(), question: q.into(), scores: pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect(), model: Some("test-model".into()) }
}

/// Worker 7 standing in Rig-Floor-East (a height-zone on CAM-03), plus the bridge's facts.
fn frame(eng: &mut Engine, br: &mut Bridge, t: f64, scores: &[Scores]) -> (Vec<AlertEvent>, Vec<ScoreIssue>) {
    eng.begin(t, Some("CAM-03"));
    eng.object("7", Kind::Class, "person", None);
    eng.object("Rig-Floor-East", Kind::Zone, "height-zone", None);
    eng.fact("in", "7", "Rig-Floor-East");
    let issues = br.apply(eng, t, &["7"], scores);
    (eng.end_events(), issues)
}

/// Events of one rule (rules not bound to a question still read the detector's own facts).
fn only(rule: &str, evs: Vec<(f64, AlertEvent)>) -> Vec<(f64, AlertEvent)> { evs.into_iter().filter(|(_, e)| e.rule == rule).collect() }

fn raised(evs: &[AlertEvent]) -> Vec<String> { evs.iter().filter(|e| e.kind == "raised").map(|e| e.rule.clone()).collect() }

fn run(eng: &mut Engine, br: &mut Bridge, secs: f64, mut scores_at: impl FnMut(f64) -> Vec<Scores>) -> Vec<(f64, AlertEvent)> {
    let mut out = vec![];
    for i in 0..=(secs * 10.0) as usize {
        let t = i as f64 * 0.1;
        let (evs, _) = frame(eng, br, t, &scores_at(t));
        out.extend(evs.into_iter().map(|e| (t, e)));
    }
    out
}

#[test]
fn unsure_classifier_does_not_raise_negated_rule() {
    // without the bridge, silence about the harness IS a violation after 3 s
    let rs = ruleset();
    let mut plain = Engine::new(rs.rules, rs.grace_seconds, rs.cooldown_seconds);
    let mut fired = false;
    for i in 0..=50 {
        plain.begin(i as f64 * 0.1, Some("CAM-03"));
        plain.object("7", Kind::Class, "person", None);
        plain.object("Rig-Floor-East", Kind::Zone, "height-zone", None);
        plain.fact("in", "7", "Rig-Floor-East");
        fired |= plain.end().iter().any(|e| e.rule == "LSR9" && e.kind == "raised");
    }
    assert!(fired, "baseline: no harness facts at all raises LSR9");

    // with the bridge, an unsure answer under `suppress` is compliance, not a violation
    let (mut eng, mut br) = bridge_with(&scored_variant(&["LSR9"], |_| {}));
    let evs = only("LSR9", run(&mut eng, &mut br, 10.0, |_| vec![sc("7", "harness", &[("unknown", 0.9), ("no_harness", 0.1)])]));
    assert!(evs.is_empty(), "abstentions must not raise: {evs:?}");
}

#[test]
fn confident_violation_raises_with_evidence_json() {
    let (mut eng, mut br) = bridge_with(&scored_variant(&["LSR9"], |_| {}));
    let mut first = None;
    for i in 0..=50 {
        let t = i as f64 * 0.1;
        let (evs, issues) = frame(&mut eng, &mut br, t, &[sc("7", "harness", &[("harness", 0.15), ("no_harness", 0.8), ("unknown", 0.05)])]);
        assert!(issues.is_empty());
        if let Some(e) = evs.into_iter().find(|e| e.kind == "raised" && e.rule == "LSR9") { first = Some(e); break; }
    }
    let ev = first.expect("LSR9 raised");
    assert_eq!(ev.rule, "LSR9");
    assert!((ev.t - 3.0).abs() < 1e-9, "raised at {}", ev.t);
    let j: serde_json::Value = serde_json::from_str(&br.event_json(&ev, Some("CAM-03"), Some("rev-1"))).unwrap();
    assert_eq!(j["schema"], "vg360-event/v1");
    assert_eq!(j["subject"], "7");
    assert_eq!(j["camera"], "CAM-03");
    assert_eq!(j["evidence"][0]["scores_bp"]["no_harness"], 8000);
    assert_eq!(j["evidence"][0]["via"], "direct");
    assert_eq!(j["evidence"][0]["decision"], "alert");
    assert_eq!(j["evidence"][0]["tau_bp"], 6000);
    assert_eq!(j["evidence"][0]["alert_side"], "absent");
    assert_eq!(j["evidence"][0]["model"], "test-model");
    assert!(!j["proof"].as_array().unwrap().is_empty());
    // deterministic id
    assert_eq!(br.event_record(&ev, Some("CAM-03"), None).id, br.event_record(&ev, Some("CAM-03"), None).id);
    assert_ne!(br.event_record(&ev, Some("CAM-03"), None).id, br.event_record(&ev, Some("CAM-04"), None).id);
}

#[test]
fn thresholds_are_per_rule() {
    // LSR9 and CAMERA use the default 0.60, NAMED requires 0.90; the classifier says 0.80
    let (mut eng, mut br) = bridge_with(SCORED);
    let evs = run(&mut eng, &mut br, 6.0, |_| vec![sc("7", "harness", &[("harness", 0.2), ("no_harness", 0.8)])]);
    let mut r: Vec<String> = evs.iter().filter(|(_, e)| e.kind == "raised").map(|(_, e)| e.rule.clone()).collect();
    r.sort();
    assert_eq!(r, vec!["CAMERA", "LSR9"]);
    assert_eq!(br.tau("NAMED", "harness").unwrap(), 9000);

    // lowering NAMED's threshold makes it fire on the same scores
    let (mut eng, mut br) = bridge_with(SCORED);
    br.set_tau("NAMED", "harness", 7500).unwrap();
    let evs = run(&mut eng, &mut br, 6.0, |_| vec![sc("7", "harness", &[("harness", 0.2), ("no_harness", 0.8)])]);
    assert!(evs.iter().any(|(_, e)| e.rule == "NAMED" && e.kind == "raised"));
}

#[test]
fn hold_then_fallback() {
    // policy `alert`: confident "harness" until 2.0 s, then unknown answers
    let s = scored_variant(&["LSR9"], |v| v["questions"][0]["on_abstain"] = "alert".into());
    let (mut eng, mut br) = bridge_with(&s);
    let mut at = BTreeMap::new();
    let evs = run(&mut eng, &mut br, 10.0, |t| {
        if t <= 2.0 + 1e-9 { vec![sc("7", "harness", &[("harness", 0.9), ("no_harness", 0.1)])] } else { vec![sc("7", "harness", &[("unknown", 1.0)])] }
    });
    // re-run to inspect evidence at chosen instants
    let (mut eng2, mut br2) = bridge_with(&s);
    for i in 0..=40 {
        let t = i as f64 * 0.1;
        let a = if t <= 2.0 + 1e-9 { vec![sc("7", "harness", &[("harness", 0.9), ("no_harness", 0.1)])] } else { vec![sc("7", "harness", &[("unknown", 1.0)])] };
        frame(&mut eng2, &mut br2, t, &a);
        let e = br2.evidence_for("LSR9", "7")[0].clone();
        at.insert(i, (e.via, e.effective));
    }
    assert_eq!(at[&25], (Via::Held, Decision::Safe), "within hold the last confident answer stands");
    assert_eq!(at[&30], (Via::Held, Decision::Safe), "hold boundary is inclusive (t ≤ last + hold)");
    assert_eq!(at[&31], (Via::Fallback, Decision::Alert), "after the hold, the policy decides");
    let t_raise = only("LSR9", evs).iter().find(|(_, e)| e.kind == "raised").map(|(t, _)| *t).expect("raised under fallback=alert");
    // last compliance fact at 3.0, believed for grace 0.7 → absent from 3.8, held 3 s → 6.8
    assert!((t_raise - 6.8).abs() < 1e-6, "raised at {t_raise}");
}

#[test]
fn positive_rule_phone() {
    let (mut eng, mut br) = bridge_with(&scored_variant(&["PHONE"], |_| {}));
    let (evs, _) = frame(&mut eng, &mut br, 0.0, &[sc("7", "phone", &[("phone_in_hand", 0.9), ("no_phone", 0.1)])]);
    assert!(raised(&evs).contains(&"PHONE".to_string()));
    let (mut eng, mut br) = bridge_with(&scored_variant(&["PHONE"], |_| {}));
    let evs = only("PHONE", run(&mut eng, &mut br, 3.0, |_| vec![sc("7", "phone", &[("unknown", 0.8), ("phone_in_hand", 0.2)])]));
    assert!(evs.is_empty(), "unsure → no phone fact → no alert");
    let (mut eng, mut br) = bridge_with(&scored_variant(&["PHONE"], |_| {}));
    let evs = only("PHONE", run(&mut eng, &mut br, 3.0, |_| vec![sc("7", "phone", &[("phone_in_hand", 0.65), ("no_phone", 0.35)])]));
    assert!(evs.is_empty(), "0.65 is below PHONE's default 0.70");
}

#[test]
fn bad_scores_are_reported_and_count_as_abstentions() {
    let (mut eng, mut br) = bridge_with(&scored_variant(&["LSR9"], |_| {}));
    let (_, issues) = frame(&mut eng, &mut br, 0.0, &[sc("7", "harness", &[("no_harness", f64::NAN)])]);
    assert_eq!(issues.len(), 1);
    assert!(issues[0].reason.contains("NaN"), "{issues:?}");
    let (_, issues) = frame(&mut eng, &mut br, 0.1, &[sc("7", "harness", &[("helmet", 0.9)])]);
    assert!(issues[0].reason.contains("not a choice"));
    let (_, issues) = frame(&mut eng, &mut br, 0.2, &[sc("7", "harness", &[("no_harness", 0.0)])]);
    assert!(issues[0].reason.contains("sum to zero"));
    let e = br.evidence_for("LSR9", "7")[0].clone();
    assert_eq!((e.decision, e.via, e.effective), (Decision::Abstain, Via::Fallback, Decision::Safe));
    let evs = only("LSR9", run(&mut eng, &mut br, 6.0, |_| vec![sc("7", "harness", &[("no_harness", -1.0)])]));
    assert!(evs.is_empty());
}

#[test]
fn bind_and_config_errors() {
    let mut rs = ruleset();
    let bad = |s: &str| ScoredConfig::from_json(s).err().map(|e| e.0).unwrap_or_default();
    assert!(bad(&SCORED.replace("vg360-scored/v1", "v0")).contains("schema"));
    assert!(bad(&SCORED.replace("\"absent\": \"no_harness\"", "\"absent\": \"harness\"")).contains("twice"));
    let cfg = ScoredConfig::from_json(&scored_variant(&[], |v| v["bindings"] = serde_json::json!([{"rule": "LSR1", "question": "harness"}]))).unwrap();
    assert!(Bridge::bind(&cfg, &mut rs.rules).err().unwrap().0.contains("no condition 'wear a harness'"));
    let cfg = ScoredConfig::from_json(&scored_variant(&[], |v| v["bindings"] = serde_json::json!([{"rule": "LSR9", "question": "helmet"}]))).unwrap();
    assert!(Bridge::bind(&cfg, &mut rs.rules).err().unwrap().0.contains("unknown question"));
    let cfg = ScoredConfig::from_json(&scored_variant(&[], |v| v["bindings"] = serde_json::json!([{"rule": "LSR9", "question": "harness"}, {"rule": "LSR9", "question": "harness"}]))).unwrap();
    assert!(Bridge::bind(&cfg, &mut ruleset().rules).err().unwrap().0.contains("bound twice"));
    // binding rewrites only bound rules
    let mut rs = ruleset();
    Bridge::bind(&ScoredConfig::from_json(&scored_variant(&["LSR9"], |_| {})).unwrap(), &mut rs.rules).unwrap();
    let rel = |id: &str| rs.rules.iter().find(|r| r.id == id).unwrap().conditions[1].kind.relation().to_string();
    assert_eq!(rel("LSR9"), "wear#LSR9");
    assert_eq!(rel("NAMED"), "wear");
}

/// Small deterministic generator (no rand dependency).
struct Lcg(u64);
impl Lcg { fn f(&mut self) -> f64 { self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (self.0 >> 11) as f64 / (1u64 << 53) as f64 } }

#[test]
fn tuner_finds_the_mcc_optimum_and_matches_judge() {
    let (_, br) = bridge_with(&scored_variant(&["LSR9"], |_| {}));
    let mut g = Lcg(42);
    let mut samples = vec![];
    for i in 0..400u32 {
        let alert = i.is_multiple_of(3);
        let p_no = if alert { 0.45 + 0.55 * g.f() } else { 0.55 * g.f() };
        let unk = if g.f() < 0.1 { 3.0 } else { 0.05 }; // ~10% clear abstentions
        samples.push(LabelledScores { scores: [("no_harness".to_string(), p_no), ("harness".to_string(), 1.0 - p_no), ("unknown".to_string(), unk)].into(), alert });
    }
    samples.push(LabelledScores { scores: [("no_harness".to_string(), f64::NAN)].into(), alert: true });
    let t = br.tune("LSR9", "harness", &samples).unwrap();
    assert!(t.tuned && t.rejected == 1 && t.abstained > 0, "{t:?}");
    assert_eq!(t.tp + t.fp + t.fn_ + t.tn, t.n);

    // brute force over every threshold, deciding each sample with the runtime's judge
    let q_min = 5000;
    let counts = |tau: u16| {
        let (mut tp, mut fp, mut fn_, mut tn) = (0, 0, 0, 0);
        for s in &samples {
            let v: Vec<f64> = ["no_harness", "harness", "unknown"].iter().map(|k| *s.scores.get(*k).unwrap_or(&0.0)).collect();
            let sum: f64 = v.iter().sum();
            if !sum.is_finite() { continue; }
            let bp = |x: f64| ((x / sum) * 10000.0).round() as u16;
            let d = judge(bp(v[0]), bp(v[1]), bp(v[2]), q_min, tau);
            let pred = d == Decision::Alert; // fallback = suppress → abstain predicts safe
            match (pred, s.alert) { (true, true) => tp += 1, (true, false) => fp += 1, (false, true) => fn_ += 1, (false, false) => tn += 1 }
        }
        (tp, fp, fn_, tn)
    };
    let mut best = (f64::MIN, 0u16);
    for tau in 0..=TAU_NEVER {
        let (a, b, c, d) = counts(tau);
        let m = mcc(a, b, c, d);
        if m >= best.0 - 1e-12 { best = (m.max(best.0), tau) }
    }
    assert!((t.mcc - best.0).abs() < 1e-12, "tuner {} vs brute force {}", t.mcc, best.0);
    assert_eq!(counts(t.tau_bp), (t.tp, t.fp, t.fn_, t.tn), "reported counts are what judge does at tau");
    // the tuner keeps the highest maximiser; brute force's last maximiser (scanning upward) is ≥ any
    // tau with the same counts, so compare by counts rather than the exact integer
    assert_eq!(counts(t.tau_bp), counts(best.1));

    // apply and round-trip thresholds JSON
    let (_, mut br2) = bridge_with(&scored_variant(&["LSR9"], |_| {}));
    br2.apply_tuned(std::slice::from_ref(&t)).unwrap();
    assert_eq!(br2.tau("LSR9", "harness").unwrap(), t.tau_bp);
    let js = br2.thresholds_json(std::slice::from_ref(&t));
    let (_, mut br3) = bridge_with(&scored_variant(&["LSR9"], |_| {}));
    br3.load_thresholds(&js).unwrap();
    assert_eq!(br3.tau("LSR9", "harness").unwrap(), t.tau_bp);

    // one class only → not tuned, threshold kept
    let one: Vec<_> = samples.iter().filter(|s| s.alert).cloned().collect();
    let u = br.tune("LSR9", "harness", &one).unwrap();
    assert!(!u.tuned && u.tau_bp == 6000);
}

#[test]
fn judge_is_monotone_in_tau() {
    // exhaustive on a coarse grid; the Lean file proves it for all naturals
    for a in (0..=10000u16).step_by(500) { for s in (0..=10000u16).step_by(500) { for u in (0..=10000u16).step_by(1000) { for m in [0u16, 5000, 9000] {
        let abstains = judge(a, s, u, m, 0) == Decision::Abstain;
        let mut prev = judge(a, s, u, m, 0);
        for tau in (0..=TAU_NEVER).step_by(250) {
            let d = judge(a, s, u, m, tau);
            assert_eq!(d == Decision::Abstain, abstains, "abstention must not depend on tau");
            assert!(!(prev == Decision::Safe && d == Decision::Alert), "alert after safe as tau grows");
            prev = d;
        }
    }}}}
}

#[test]
fn fast_and_reference_agree_with_the_bridge() {
    let cfg = ScoredConfig::from_json(SCORED).unwrap();
    let mut r1 = ruleset();
    let mut r2 = ruleset();
    let mut b1 = Bridge::bind(&cfg, &mut r1.rules).unwrap();
    let mut b2 = Bridge::bind(&cfg, &mut r2.rules).unwrap();
    let mut fast = Engine::new(r1.rules, r1.grace_seconds, r1.cooldown_seconds);
    let mut refe = reference::Engine::new(r2.rules, r2.grace_seconds, r2.cooldown_seconds);
    let mut g = Lcg(7);
    let tracks = ["7", "8", "9"];
    let mut n_events = 0;
    // per-track episodes (~4 s): on/off camera, and a harness regime, so alerts raise and clear
    let mut regime = [(true, 0.5f64); 3];
    for i in 0..6000 {
        let t = i as f64 * 0.1;
        if i % 40 == 0 { for r in regime.iter_mut() { *r = (g.f() < 0.7, g.f()); } }
        let present: Vec<&str> = tracks.iter().enumerate().filter(|(k, _)| regime[*k].0 && g.f() < 0.95).map(|(_, tr)| *tr).collect();
        let mut scores = vec![];
        for &tr in &present {
            let k = tracks.iter().position(|x| *x == tr).unwrap();
            if g.f() < 0.7 {
                let p = (regime[k].1 + 0.2 * (g.f() - 0.5)).clamp(0.0, 1.0);
                scores.push(sc(tr, "harness", &[("harness", p), ("no_harness", 1.0 - p), ("unknown", if g.f() < 0.2 { 2.0 } else { 0.0 })]));
            }
            if g.f() < 0.5 { let p = g.f(); scores.push(sc(tr, "phone", &[("phone_in_hand", p), ("no_phone", 1.0 - p)])); }
        }
        fast.begin(t, Some("CAM-03"));
        let mut fr = Frame { t, camera: Some("CAM-03".into()), ..Default::default() };
        fast.object("Rig-Floor-East", Kind::Zone, "height-zone", None);
        fr.objects.push(Object { id: "Rig-Floor-East".into(), zone: Some("height-zone".into()), ..Default::default() });
        for &tr in &present {
            fast.object(tr, Kind::Class, "person", None);
            fr.objects.push(Object { id: tr.into(), class: Some("person".into()), ..Default::default() });
            if g.f() < 0.8 { fast.fact("in", tr, "Rig-Floor-East"); fr.facts.push(("in".into(), tr.into(), "Rig-Floor-East".into())); }
        }
        let i1 = b1.apply(&mut fast, t, &present, &scores);
        let i2 = b2.apply(&mut fr, t, &present, &scores);
        assert_eq!(i1, i2);
        let e1: Vec<_> = fast.end_events().into_iter().map(|e| (e.kind, e.rule, e.subject, e.t)).collect();
        let e2: Vec<_> = refe.step(&fr).into_iter().map(|e| (e.kind, e.rule, e.subject, e.t)).collect();
        let (mut s1, mut s2) = (e1.clone(), e2.clone());
        s1.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
        s2.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
        assert_eq!(s1, s2, "frame {i}");
        n_events += e1.len();
    }
    assert!(n_events > 200, "scenario too quiet: {n_events} events");
    eprintln!("fast == reference on {n_events} events");
}
