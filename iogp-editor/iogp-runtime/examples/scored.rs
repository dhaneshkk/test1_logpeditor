//! Scored-choice bridge end to end: bind questions, stream frames, print an event record,
//! tune per-rule thresholds for MCC, and measure the bridge's per-frame cost.
//!
//!   cargo run --release --example scored -- [config.json] [scored.json]

use iogp_runtime::fast::{Engine, Kind};
use iogp_runtime::load_config;
use iogp_runtime::scored::{Bridge, LabelledScores, ScoredConfig, Scores};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let config = std::fs::read_to_string(args.get(1).map(String::as_str).unwrap_or("tests/fixtures/config.json"))?;
    let scored = std::fs::read_to_string(args.get(2).map(String::as_str).unwrap_or("tests/fixtures/scored.json"))?;

    let mut rs = load_config(&config)?;
    let mut bridge = Bridge::bind(&ScoredConfig::from_json(&scored)?, &mut rs.rules)?;
    let mut eng = Engine::new(rs.rules, rs.grace_seconds, rs.cooldown_seconds);

    // 1. stream: worker 7 in a height-zone; the classifier says "no harness" with p = 0.8
    let ans = |p_no: f64| vec![Scores { track: "7".into(), question: "harness".into(), model: Some("ppc-v3".into()),
        scores: [("harness".to_string(), 1.0 - p_no), ("no_harness".to_string(), p_no)].into() }];
    for i in 0..=40 {
        let t = i as f64 * 0.1;
        eng.begin(t, Some("CAM-03"));
        eng.object("7", Kind::Class, "person", None);
        eng.object("Rig-Floor-East", Kind::Zone, "height-zone", None);
        eng.fact("in", "7", "Rig-Floor-East");
        for issue in bridge.apply(&mut eng, t, &["7"], &ans(0.8)) { eprintln!("rejected answer: {issue:?}"); }
        for ev in eng.end_events() {
            if ev.rule == "LSR9" && ev.kind == "raised" {
                println!("── event record (built by code) ──\n{}\n", bridge.event_json(&ev, Some("CAM-03"), rs.revision.as_deref()));
            }
        }
    }

    // 2. tune LSR9's threshold for MCC on labelled answers (here synthetic; use your review set)
    let mut x: u64 = 1;
    let mut rnd = || { x = x.wrapping_mul(6364136223846793005).wrapping_add(1); (x >> 11) as f64 / (1u64 << 53) as f64 };
    let samples: Vec<LabelledScores> = (0..500).map(|i| {
        let alert = i % 4 == 0;
        let p_no = if alert { 0.35 + 0.65 * rnd() } else { 0.6 * rnd() };
        LabelledScores { scores: [("no_harness".to_string(), p_no), ("harness".to_string(), 1.0 - p_no)].into(), alert }
    }).collect();
    let tuned = vec![bridge.tune("LSR9", "harness", &samples)?];
    bridge.apply_tuned(&tuned)?;
    println!("── thresholds ──\n{}\n", bridge.thresholds_json(&tuned));

    // 3. cost of bridge.apply per frame (5 bound rules), excluding the engine
    for workers in [1usize, 5, 20, 50] {
        let ids: Vec<String> = (0..workers).map(|i| format!("w{i}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let scores: Vec<Scores> = ids.iter().flat_map(|id| [
            Scores { track: id.clone(), question: "harness".into(), model: None, scores: [("harness".to_string(), 0.3), ("no_harness".to_string(), 0.7)].into() },
            Scores { track: id.clone(), question: "phone".into(), model: None, scores: [("phone_in_hand".to_string(), 0.1), ("no_phone".to_string(), 0.9)].into() },
        ]).collect();
        let frames = 20_000 / workers.max(1);
        let (mut eng2, mut br2) = {
            let mut rs = load_config(&config)?;
            let br = Bridge::bind(&ScoredConfig::from_json(&scored)?, &mut rs.rules)?;
            (Engine::new(rs.rules, rs.grace_seconds, rs.cooldown_seconds), br)
        };
        let mut spent = 0.0;
        for f in 0..frames {
            let t = f as f64 * 0.1;
            eng2.begin(t, Some("CAM-03"));
            let t0 = Instant::now();
            br2.apply(&mut eng2, t, &refs, &scores);
            spent += t0.elapsed().as_secs_f64();
            let _ = eng2.end();
        }
        println!("bridge.apply, {workers:>2} workers: {:>7.2} µs/frame", 1e6 * spent / frames as f64);
    }
    Ok(())
}
