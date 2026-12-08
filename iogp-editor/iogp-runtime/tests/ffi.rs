//! C ABI: bad arguments are rejected, never crash; errors are reported.
use iogp_runtime::ffi::*;
use std::ffi::{CStr, CString};
use std::ptr;

#[test]
fn ffi_rejects_bad_input_and_reports_errors() {
    unsafe {
        let mut err: *mut std::ffi::c_char = ptr::null_mut();
        assert!(iogp_engine_new(ptr::null(), &mut err).is_null());
        assert!(CStr::from_ptr(err).to_str().unwrap().contains("NULL"));
        iogp_string_free(err);
        let bad = CString::new("{\"schema\": \"nope\"}").unwrap();
        let mut err: *mut std::ffi::c_char = ptr::null_mut();
        assert!(iogp_engine_new(bad.as_ptr(), &mut err).is_null());
        assert!(CStr::from_ptr(err).to_str().unwrap().contains("schema"));
        iogp_string_free(err);
        // NULL engine everywhere
        iogp_frame_begin(ptr::null_mut(), 0.0, ptr::null());
        assert_eq!(iogp_frame_object(ptr::null_mut(), ptr::null(), 0, ptr::null(), ptr::null()), -1);
        assert_eq!(iogp_frame_end(ptr::null_mut()), -1);
        assert!(iogp_step_json(ptr::null_mut(), ptr::null()).is_null());
        iogp_engine_free(ptr::null_mut());
        // a real engine: bad kind, bad JSON, event index out of range
        let cfg = CString::new(include_str!("fixtures/config.json")).unwrap();
        let e = iogp_engine_new(cfg.as_ptr(), ptr::null_mut());
        assert!(!e.is_null());
        let id = CString::new("7").unwrap();
        let ty = CString::new("person").unwrap();
        iogp_frame_begin(e, 0.0, ptr::null());
        assert_eq!(iogp_frame_object(e, id.as_ptr(), 9, ty.as_ptr(), ptr::null()), -1);
        assert_eq!(iogp_frame_object(e, id.as_ptr(), 0, ty.as_ptr(), ptr::null()), 0);
        assert_eq!(iogp_frame_end(e), 0);
        let mut ev = std::mem::zeroed::<IogpEvent>();
        assert_eq!(iogp_event_get(e, 0, &mut ev), -1);
        let js = CString::new("{not json").unwrap();
        assert!(iogp_step_json(e, js.as_ptr()).is_null());
        assert!(CStr::from_ptr(iogp_last_error(e)).to_str().unwrap().starts_with("frame:"));
        iogp_engine_free(e);
    }
}

// ── scored-choice C ABI ──────────────────────────────────────────────────────────────────

fn c(s: &str) -> CString { CString::new(s).unwrap() }
unsafe fn st<'a>(p: *const std::ffi::c_char) -> &'a str { assert!(!p.is_null()); CStr::from_ptr(p).to_str().unwrap() }

#[test]
fn ffi_scored_rejects_bad_input() {
    unsafe {
        let cfg = c(include_str!("fixtures/config.json"));
        let sj = c(include_str!("fixtures/scored.json"));
        let mut err: *mut std::ffi::c_char = ptr::null_mut();
        assert!(iogp_engine_new_scored(cfg.as_ptr(), ptr::null(), &mut err).is_null());
        assert!(st(err).contains("scored_json"));
        iogp_string_free(err);
        let bad = c(&include_str!("fixtures/scored.json").replace("\"LSR3\"", "\"LSR1\""));
        let mut err: *mut std::ffi::c_char = ptr::null_mut();
        assert!(iogp_engine_new_scored(cfg.as_ptr(), bad.as_ptr(), &mut err).is_null());
        assert!(st(err).contains("LSR1"), "{}", st(err));
        iogp_string_free(err);

        // NULL engine and non-scored engine
        assert_eq!(iogp_scored_subject(ptr::null_mut(), c("7").as_ptr()), -1);
        assert_eq!(iogp_scored_issue_count(ptr::null()), 0);
        assert!(iogp_event_json(ptr::null_mut(), 0).is_null());
        let plain = iogp_engine_new(cfg.as_ptr(), ptr::null_mut());
        assert_eq!(iogp_scored_subject_classes(plain, c("person").as_ptr()), -1);
        assert_eq!(iogp_scored_answers_json(plain, c("[]").as_ptr()), -1);
        assert!(st(iogp_last_error(plain)).contains("iogp_engine_new_scored"));
        assert_eq!(iogp_scored_set_tau(plain, c("LSR9").as_ptr(), c("harness").as_ptr(), 5000), -1);
        assert!(iogp_scored_thresholds_json(plain).is_null());
        let fr = c(r#"{"t":0,"objects":[],"facts":[],"scores":[]}"#);
        assert!(iogp_step_json(plain, fr.as_ptr()).is_null());
        assert!(st(iogp_last_error(plain)).contains("iogp_engine_new_scored"));
        // a plain engine still gets event records (no evidence)
        iogp_frame_begin(plain, 0.0, c("CAM-03").as_ptr());
        iogp_frame_object(plain, c("Rig-Floor-East").as_ptr(), 1, c("height-zone").as_ptr(), ptr::null());
        iogp_frame_object(plain, c("7").as_ptr(), 0, c("person").as_ptr(), ptr::null());
        iogp_frame_object(plain, c("p1").as_ptr(), 0, c("phone").as_ptr(), ptr::null());
        iogp_frame_fact(plain, c("use").as_ptr(), c("7").as_ptr(), c("p1").as_ptr());
        let n = iogp_frame_end(plain);
        assert!(n > 0);
        let j: serde_json::Value = serde_json::from_str(st(iogp_event_json(plain, 0))).unwrap();
        assert_eq!(j["schema"], "vg360-event/v1");
        assert_eq!(j["evidence"], serde_json::json!([]));
        assert!(iogp_event_json(plain, n as usize).is_null());
        iogp_engine_free(plain);

        // scored engine: bad answers
        let e = iogp_engine_new_scored(cfg.as_ptr(), sj.as_ptr(), ptr::null_mut());
        assert!(!e.is_null());
        iogp_frame_begin(e, 0.0, ptr::null());
        let ch = [c("harness"), c("no_harness")];
        let chp: Vec<_> = ch.iter().map(|x| x.as_ptr()).collect();
        let p = [0.5f64, 0.5];
        assert_eq!(iogp_scored_answer(e, c("7").as_ptr(), c("harness").as_ptr(), ptr::null(), p.as_ptr(), 2, ptr::null()), -1);
        assert_eq!(iogp_scored_answer(e, c("7").as_ptr(), c("harness").as_ptr(), chp.as_ptr(), p.as_ptr(), 0, ptr::null()), -1);
        assert_eq!(iogp_scored_answers_json(e, c("{nope").as_ptr()), -1);
        assert!(st(iogp_last_error(e)).starts_with("answers:"));
        assert_eq!(iogp_scored_answers_json(e, c(r#"{"track":"7","question":"harness","scores":{"helmet":1}}"#).as_ptr()), 1);
        iogp_frame_object(e, c("7").as_ptr(), 0, c("person").as_ptr(), ptr::null());
        iogp_frame_end(e);
        assert_eq!(iogp_scored_issue_count(e), 1);
        assert!(st(iogp_scored_issues_json(e)).contains("not a choice"));
        assert_eq!(iogp_scored_set_tau(e, c("LSR9").as_ptr(), c("phone").as_ptr(), 5000), -1);
        assert!(st(iogp_last_error(e)).contains("no scored binding"));
        assert_eq!(iogp_scored_set_tau(e, c("LSR9").as_ptr(), c("harness").as_ptr(), 20000), -1);
        assert_eq!(iogp_scored_load_thresholds(e, c("{}").as_ptr()), -1);
        assert!(iogp_scored_tune_json(e, c("LSR9").as_ptr(), c("harness").as_ptr(), c("[1]").as_ptr(), 0).is_null());
        assert!(st(iogp_last_error(e)).starts_with("labelled:"));
        iogp_engine_free(e);
    }
}

#[test]
fn ffi_scored_matches_rust_bridge() {
    use iogp_runtime::scored::{Bridge, ScoredConfig, Scores};
    let cfg_s = include_str!("fixtures/config.json");
    let sj_s = include_str!("fixtures/scored.json");
    // Rust reference
    let mut set = iogp_runtime::load_config(cfg_s).unwrap();
    let mut br = Bridge::bind(&ScoredConfig::from_json(sj_s).unwrap(), &mut set.rules).unwrap();
    let mut eng = iogp_runtime::fast::Engine::new(set.rules, set.grace_seconds, set.cooldown_seconds);
    unsafe {
        let (cfg, sj) = (c(cfg_s), c(sj_s));
        let e = iogp_engine_new_scored(cfg.as_ptr(), sj.as_ptr(), ptr::null_mut());   // zero-copy path
        let j = iogp_engine_new_scored(cfg.as_ptr(), sj.as_ptr(), ptr::null_mut());   // JSON path
        let mut x: u64 = 3;
        let mut rnd = || { x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (x >> 11) as f64 / (1u64 << 53) as f64 };
        let (mut n_events, mut regime) = (0, [0.5f64; 2]);
        for i in 0..3000 {
            let t = i as f64 * 0.1;
            if i % 40 == 0 { regime = [rnd(), rnd()]; }
            let tracks: Vec<String> = (0..2).filter(|_| rnd() < 0.9).map(|k| format!("w{k}")).collect();
            let mut answers = vec![];
            for (k, tr) in tracks.iter().enumerate() {
                if rnd() < 0.7 {
                    let p = (regime[k.min(1)] + 0.2 * (rnd() - 0.5)).clamp(0.0, 1.0);
                    answers.push(Scores { track: tr.clone(), question: "harness".into(), model: Some("m".into()),
                        scores: [("harness".to_string(), p), ("no_harness".to_string(), 1.0 - p), ("unknown".to_string(), if rnd() < 0.15 { 2.0 } else { 0.0 })].into() });
                }
                if rnd() < 0.5 { let p = rnd(); answers.push(Scores { track: tr.clone(), question: "phone".into(), model: None,
                    scores: [("phone_in_hand".to_string(), p), ("no_phone".to_string(), 1.0 - p)].into() }); }
            }
            // Rust
            eng.begin(t, Some("CAM-03"));
            eng.object("Rig-Floor-East", iogp_runtime::fast::Kind::Zone, "height-zone", None);
            for tr in &tracks { eng.object(tr, iogp_runtime::fast::Kind::Class, "person", None); eng.fact("in", tr, "Rig-Floor-East"); }
            let subj: Vec<&str> = tracks.iter().map(String::as_str).collect();
            br.apply(&mut eng, t, &subj, &answers);
            let want: Vec<String> = eng.end_events().iter().map(|ev| br.event_json(ev, Some("CAM-03"), set.revision.as_deref())).collect();
            // C, zero-copy
            iogp_frame_begin(e, t, c("CAM-03").as_ptr());
            iogp_frame_object(e, c("Rig-Floor-East").as_ptr(), 1, c("height-zone").as_ptr(), ptr::null());
            for tr in &tracks {
                iogp_frame_object(e, c(tr).as_ptr(), 0, c("person").as_ptr(), ptr::null());
                iogp_frame_fact(e, c("in").as_ptr(), c(tr).as_ptr(), c("Rig-Floor-East").as_ptr());
            }
            for a in &answers {
                let keys: Vec<CString> = a.scores.keys().map(|k| c(k)).collect();
                let kp: Vec<_> = keys.iter().map(|k| k.as_ptr()).collect();
                let vals: Vec<f64> = a.scores.values().copied().collect();
                let model = a.model.as_deref().map(c);
                assert_eq!(iogp_scored_answer(e, c(&a.track).as_ptr(), c(&a.question).as_ptr(), kp.as_ptr(), vals.as_ptr(), kp.len(),
                    model.as_ref().map_or(ptr::null(), |m| m.as_ptr())), 0);
            }
            let n = iogp_frame_end(e);
            let got: Vec<String> = (0..n as usize).map(|k| st(iogp_event_json(e, k)).to_string()).collect();
            assert_eq!(got, want, "zero-copy path, frame {i}");
            // C, JSON path
            let frame = serde_json::json!({"t": t, "camera": "CAM-03",
                "objects": std::iter::once(serde_json::json!({"id":"Rig-Floor-East","zone":"height-zone"}))
                    .chain(tracks.iter().map(|tr| serde_json::json!({"id": tr, "class": "person"}))).collect::<Vec<_>>(),
                "facts": tracks.iter().map(|tr| serde_json::json!(["in", tr, "Rig-Floor-East"])).collect::<Vec<_>>(),
                "scores": answers});
            let r = iogp_step_json(j, c(&frame.to_string()).as_ptr());
            assert!(!r.is_null(), "{}", st(iogp_last_error(j)));
            let got_j: Vec<String> = (0..got.len()).map(|k| st(iogp_event_json(j, k)).to_string()).collect();
            let arr: Vec<serde_json::Value> = serde_json::from_str(st(r)).unwrap();
            assert_eq!(arr.len(), got.len());
            assert_eq!(got_j, want, "JSON path, frame {i}");
            n_events += n;
        }
        assert!(n_events > 100, "too quiet: {n_events}");
        // thresholds and tuning through the C ABI
        assert_eq!(iogp_scored_set_tau(e, c("NAMED").as_ptr(), c("harness").as_ptr(), 8100), 0);
        let th = st(iogp_scored_thresholds_json(e)).to_string();
        assert!(th.contains("\"tau_bp\": 8100"));
        assert_eq!(iogp_scored_load_thresholds(j, c(&th).as_ptr()), 0);
        let lab = c(r#"[{"scores":{"no_harness":0.9,"harness":0.1},"alert":true},{"scores":{"no_harness":0.3,"harness":0.7},"alert":false}]"#);
        let tj: serde_json::Value = serde_json::from_str(st(iogp_scored_tune_json(j, c("LSR9").as_ptr(), c("harness").as_ptr(), lab.as_ptr(), 1))).unwrap();
        assert_eq!(tj["mcc"], 1.0);
        assert!(st(iogp_scored_thresholds_json(j)).contains(&format!("\"tau_bp\": {}", tj["tau_bp"])));
        iogp_engine_free(e);
        iogp_engine_free(j);
    }
}
