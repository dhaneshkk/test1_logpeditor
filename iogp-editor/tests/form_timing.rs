//! The five-field form, the deadline language, and the timing check (against APE and the engine).
use iogp_editor::{catalog::Catalog, compile::Rule, form::{About, Condition, ForEach, Form, Scope}, fret, runtime::{Engine, Frame, Object}, timing::{self, Kind}, Compiler};

fn compiler() -> Compiler {
    let dir = std::env::var("APE_PROLOG_DIR").unwrap_or("../ape-rs/prolog-scryer".into());
    Compiler::new(Catalog::builtin(), ape_rs::Ape::new(&dir).expect("APE"))
}
fn big<F: FnOnce() + Send + 'static>(f: F) { std::thread::Builder::new().stack_size(256 << 20).spawn(f).unwrap().join().unwrap(); }

/// Conditions independent of variable names and order.
fn shape(r: &Rule) -> Vec<String> {
    let mut v: Vec<String> = r.conditions.iter().map(|c| format!("{}{}{:?}{}", if c.negated { "!" } else { "" }, timing::atom(r, c).name, c.min_seconds, c.exception)).collect();
    v.sort(); v
}

fn harness() -> Form {
    Form { for_each: ForEach { object: "worker".into(), zone: Some("height-zone".into()), ..Default::default() },
        conditions: vec![Condition { about: About::Object, relation: "wear".into(), object: "harness".into(), negated: true, seconds: Some(3.0) }],
        component: "VisionGuard".into(), within: Some(2.0), severity: "critical".into(), alert: "working-at-height-alert".into(), ..Default::default() }
}

#[test]
fn forms_round_trip_through_ape() { big(|| {
    let mut c = compiler();
    let cat = c.cat.clone();
    let g = iogp_editor::grammar::RuleGrammar::new(&cat).unwrap();
    let scope = |except, about| Scope { except, about, record: "permit".into() };
    let mut forms = vec![harness()];
    for zone in [Some("height-zone"), Some("Rig-Floor-East"), None] {
        for sc in [vec![], vec![scope(true, About::Object)], vec![scope(false, About::Object), Scope { except: true, about: About::Object, record: "gas-test".into() }]] {
            for (rel, obj, neg, secs) in [("wear", "harness", true, Some(3.0)), ("use", "phone", false, None), ("under", "suspended-load", false, Some(2.0)), ("near", "crane", false, Some(60.0))] {
                if zone.is_none() && neg { continue; }
                let mut f = harness();
                f.for_each.zone = zone.map(String::from);
                f.scope = sc.clone();
                f.conditions = vec![Condition { about: About::Object, relation: rel.into(), object: obj.into(), negated: neg, seconds: secs }];
                f.within = if neg { Some(1.0) } else { None };
                if zone == Some("height-zone") { f.for_each.camera = Some("CAM-03".into()); f.for_each.seconds = Some(5.0); }
                if zone.is_some() { f.scope.push(scope(true, About::Zone)); }
                forms.push(f);
            }
        }
    }
    assert!(forms.len() > 25);
    for f in &forms {
        let s = f.sentence(&cat).unwrap();
        let r = c.compile("t", &s).unwrap_or_else(|e| panic!("{s}\n{e:?}"));
        assert_eq!(&Form::from_rule(&cat, &r).unwrap(), f, "{s}");
        // the predictive editor can type everything the form writes
        let mut p = g.parser();
        assert!(acewiki_rs::web::feed_text(&mut p, &s).is_ok() && p.is_complete(), "not typeable: {s}");
    }
})}

#[test]
fn templates_and_acceptance_rules_open_in_the_form_unchanged_or_say_why() { big(|| {
    let mut c = compiler();
    let cat = c.cat.clone();
    let mut texts: Vec<String> = cat.templates.iter().map(|t| t.text.clone()).collect();
    texts.extend(include_str!("../data/acceptance.ace").lines().filter(|l| l.starts_with('+')).map(|l| l.split_once(": ").unwrap().1.to_string()));
    let (mut shown, mut refused) = (0, vec![]);
    for t in &texts {
        let r = c.compile("t", t).unwrap();
        match Form::from_rule(&cat, &r) {
            Ok(f) => { shown += 1; let s = f.sentence(&cat).unwrap_or_else(|e| panic!("{t}\n{e:?}")); let r2 = c.compile("t", &s).unwrap_or_else(|e| panic!("{s}\n{e:?}")); assert_eq!(shape(&r), shape(&r2), "{t}\n{s}"); assert_eq!(r.alert.subject.is_some(), r2.alert.subject.is_some()); }
            Err(why) => refused.push((t.clone(), why)),
        }
    }
    println!("{shown} of {} shown in the form; refused: {refused:#?}", texts.len());
    assert!(shown >= 15, "{refused:#?}");
})}

#[test]
fn incomplete_or_forged_forms_are_refused() {
    let cat = Catalog::builtin();
    let bad = |f: &dyn Fn(&mut Form)| { let mut x = harness(); f(&mut x); assert!(x.sentence(&cat).is_err(), "{x:?}"); };
    bad(&|f| f.severity = String::new());
    bad(&|f| f.alert = "worker".into());
    bad(&|f| f.for_each.object = "worker and a crane".into());
    bad(&|f| f.for_each.zone = Some("Nowhere".into()));
    bad(&|f| f.for_each.camera = Some("CAM-99".into()));
    bad(&|f| { f.for_each.zone = Some("Rig-Floor-East".into()); f.for_each.camera = Some("CAM-03".into()); });
    bad(&|f| f.within = Some(0.0));
    bad(&|f| f.within = Some(f64::NAN));
    bad(&|f| f.conditions[0].object = "harness then".into());
    bad(&|f| f.conditions[0].relation = "sing".into());
    bad(&|f| f.scope = vec![Scope { except: true, about: About::Zone, record: "harness".into() }]);
    bad(&|f| { f.for_each.zone = None; f.scope = vec![Scope { except: false, about: About::Zone, record: "permit".into() }]; });
    bad(&|f| { f.for_each.zone = None; f.conditions.clear(); });
}

const WAH: &str = "If a worker is in a height-zone and does not wear a harness for at least 3 seconds then VisionGuard raises a critical working-at-height-alert for the worker";

#[test]
fn deadlines_are_read_checked_and_exported() { big(|| {
    let mut c = compiler();
    let r = c.compile("A", &format!("{WAH} within 2 seconds unless the height-zone has a permit.")).unwrap();
    assert_eq!(r.alert.respond_within, Some(2.0));
    assert!(r.readback[0].contains("within 2 seconds"), "{}", r.readback[0]);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    assert!(r.conditions.iter().any(|x| x.exception));
    assert_eq!(c.compile("A", &format!("{WAH} within 1 minute.")).unwrap().alert.respond_within, Some(60.0));
    assert_eq!(c.compile("A", &format!("{WAH}.")).unwrap().alert.respond_within, None);
    for bad in ["within 0 seconds", "within 2 metres", "within soon seconds"] { assert!(c.compile("A", &format!("{WAH} {bad}.")).is_err(), "{bad}"); }
    // config.json keeps the deadline, and the runtime loads it
    let cfg = iogp_editor::config::ruleset_json(&c.cat, &[r]);
    let rs = iogp_runtime::load_config(&cfg.to_string()).unwrap();
    assert_eq!(rs.rules[0].alert.respond_within, Some(2.0));
    // a camera with more grace than the deadline allows
    c.cat.defaults.grace_seconds = 1.5;
    let r = c.compile("A", &format!("{WAH} within 1 second.")).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("cannot always respond within 1 second")), "{:?}", r.warnings);
    assert_eq!(timing::check(&c.cat.defaults, &[r])[0].kind, Kind::Deadline);
})}

#[test]
fn severity_clashes() { big(|| {
    let mut c = compiler();
    let mut k = |id: &str, t: &str| c.compile(id, t).unwrap();
    let a = k("A", &format!("{WAH}."));
    let ladder = k("B", "If a worker is on a ladder then VisionGuard raises a high working-at-height-alert for the worker.");
    let wears = k("C", "If a worker is on a ladder and wears a harness then VisionGuard raises a low working-at-height-alert for the worker.");
    let other = k("D", "If a worker is near a crane then VisionGuard raises a high line-of-fire-alert for the worker.");
    let named = k("E", "If a worker is in Rig-Floor-East then VisionGuard raises a low working-at-height-alert for the worker.");
    let outside = k("F", "If a worker is on a ladder and is not in a height-zone for at least 2 seconds then VisionGuard raises a high working-at-height-alert for the worker.");
    assert!(timing::severity_clash(&a, &ladder).is_some());
    assert!(timing::severity_clash(&a, &wears).is_none(), "one needs the harness, the other its absence");
    assert!(timing::severity_clash(&a, &other).is_none(), "different Life-Saving Rules");
    assert!(timing::severity_clash(&a, &named).is_some());
    let both = k("G", "If a worker is in Rig-Floor-East and is in a height-zone then VisionGuard raises a low working-at-height-alert for the worker.");
    let names: Vec<String> = timing::literals(&both).into_iter().map(|l| l.0.name).collect();
    assert!(names.contains(&"person_in_Rig_Floor_East".to_string()) && names.contains(&"person_in_height_zone".to_string()), "{names:?}");
    assert!(timing::severity_clash(&named, &outside).is_none(), "Rig-Floor-East is a height-zone");
})}

/// The bound used by the deadline check holds in the reference engine, and is reached.
#[test]
fn engine_answers_within_the_bound() { big(|| {
    let mut c = compiler();
    let mut d = c.cat.defaults.clone();
    let cases = [(WAH.to_string() + ".", 3.0, true), (WAH.replace(" and does not wear a harness for at least 3 seconds", " for at least 2 seconds") + ".", 2.0, false)];
    for (text, dur, absent) in cases {
        let r = c.compile("R", &text).unwrap();
        let mut worst: f64 = 0.0;
        for dt_ms in [40u64, 70, 100, 130] { for grace_ms in [0u64, 300, 700, 1100] { for start in [1000u64, 1030, 1510] {
            let (dt, grace) = (dt_ms as f64 / 1000.0, grace_ms as f64 / 1000.0);
            d.grace_seconds = grace; d.frame_seconds = dt;
            let need = timing::needed(&d, &r);
            let mut e = Engine::new(vec![r.clone()], grace, 3.0);
            let (mut began, mut raised) = (None, None);
            for i in 0..400u64 {
                let ms = i * dt_ms; let t = ms as f64 / 1000.0;
                let on = ms >= start; // from here on the rule's situation is really there
                if on && began.is_none() { began = Some(t); }
                let mut objects = vec![Object { id: "p".into(), class: Some("person".into()), ..Default::default() }, Object { id: "z".into(), zone: Some("height-zone".into()), ..Default::default() }];
                let mut facts = vec![];
                if absent || on { facts.push(("in".to_string(), "p".to_string(), "z".to_string())); }
                if absent && !on { objects.push(Object { id: "h".into(), class: Some("harness".into()), ..Default::default() }); facts.push(("wear".into(), "p".into(), "h".into())); }
                if e.step(&Frame { t, objects, facts, camera: None }).iter().any(|x| x.kind == "raised") { raised = Some(t); break; }
            }
            let late = raised.expect("raised") - began.unwrap() - dur;
            assert!(late <= need + 1e-6, "late {late} > {need} (dt {dt}, grace {grace}): {text}");
            worst = worst.max(late / need);
        }}}
        assert!(worst > 0.6, "the bound is far from tight: {worst}");
    }
})}

#[test]
fn fret_export_is_complete() { big(|| {
    let mut c = compiler();
    let cat = c.cat.clone();
    let rules: Vec<Rule> = cat.templates.iter().map(|t| c.compile(&format!("LSR{}", t.lsr), &t.text).unwrap()).collect();
    for exact in [false, true] {
        let v = fret::project_json(&cat, &rules, &fret::Options { exact, ..Default::default() });
        let reqs = v["requirements"].as_array().unwrap();
        assert_eq!(reqs.len(), 36);
        let vars: std::collections::BTreeSet<&str> = v["variables"].as_array().unwrap().iter().map(|x| x["variable_name"].as_str().unwrap()).collect();
        let known = ["whenever", "the", "shall", "immediately", "within", "tick", "ticks", "satisfy", "always", "persisted", "occurred", "preBool", "false", fret::COMPONENT];
        for q in reqs { for w in q["fulltext"].as_str().unwrap().split(|c: char| !c.is_ascii_alphanumeric() && c != '_').filter(|w| !w.is_empty() && !w.chars().all(|c| c.is_ascii_digit())) {
            assert!(known.contains(&w) || vars.contains(w), "{w} is not declared");
        }}
    }
})}
