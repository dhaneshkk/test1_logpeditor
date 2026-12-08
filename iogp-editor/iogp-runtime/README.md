# iogp-runtime — inference-time evaluation of IOGP alert rules

The editor (`iogp-editor`) writes and approves rules in controlled English, using APE and Scryer
Prolog, and exports them as `config.json`. **This crate is all a detection pipeline links at
inference time:** it loads that file and evaluates every camera frame. It contains no parser, no
Prolog and no solver; its only dependencies are `serde` and `serde_json`.

## Speed

Measured per frame on one core, 15 rules (the 9 Life-Saving Rule templates plus named-zone,
camera, permit-exception, count and nearness rules), with events identical to the reference:

| workers in view | reference engine | **fast engine** | speed-up |
|---|---|---|---|
| 1 | 15.4 µs | **2.3 µs** | 5× |
| 5 | 55.9 µs | **5.0 µs** | 12× |
| 20 | 210.8 µs | **15.1 µs** | 14× |
| 50 | 663.6 µs | **39.9 µs** | 16× |

Through the C ABI, a one-worker frame takes 0.8 µs. A detector network takes tens of
milliseconds per frame, so rule evaluation is a negligible share of the latency.

What makes it fast:
* object ids, types and relations are interned to `u32`;
* per-frame indexes are reused across frames, so a steady stream allocates almost nothing;
* bindings are enumerated with an odometer, not hash maps;
* duration timers are keyed by (rule, condition) and then by the binding slice, so lookups don't allocate;
* internal maps use an Fx hasher instead of SipHash;
* proof text is built only for alerts that are actually raised;
* unused symbols are released every 1024 frames, so ever-new track ids don't grow memory (tested with 20,000 tracks).

## Rust

```rust
let mut eng = iogp_runtime::Engine::from_config(&std::fs::read_to_string("config.json")?)?;
// either whole frames …
let events = eng.step(&frame);                     // Frame { t, camera, objects, facts }
// … or the zero-copy builder
eng.begin(t, Some("CAM-03"));
eng.object("7", Kind::Class, "person", None);
eng.object("Rig-Floor-East", Kind::Zone, "height-zone", None);
eng.fact("in", "7", "Rig-Floor-East");
for e in eng.end() { /* e.kind, e.rule, e.alert, e.lsr, e.severity, e.subject, e.t, e.proof */ }
```

## C / C++

`include/iogp_runtime.h`; link `libiogp_runtime.a` (or `.so`) with `-lpthread -ldl -lm`:

```c
iogp_engine *e = iogp_engine_new(config_json_text, &err);
iogp_frame_begin(e, t, "CAM-03");
iogp_frame_object(e, "7", IOGP_CLASS, "person", NULL);
iogp_frame_fact(e, "in", "7", "z1");
int n = iogp_frame_end(e);
for (int i = 0; i < n; i++) { iogp_event ev; iogp_event_get(e, i, &ev); }
```

`examples/c/build_and_run.sh` builds and runs `examples/c/demo.c` and `examples/c/scored_demo.c`.
Every entry point catches panics and rejects NULL or invalid arguments with -1 or NULL, and
`iogp_last_error` explains why. Use one engine per camera stream.

`iogp_event_json(e, i)` returns event `i` of the last frame as a `vg360-event/v1` record, for
either kind of engine.

Classifier answers go through the scored-choice bridge (next section) with two extra calls per
frame:

```c
iogp_engine *e = iogp_engine_new_scored(config_json_text, scored_json_text, &err);
iogp_frame_begin(e, t, "CAM-03");
iogp_frame_object(e, "7", IOGP_CLASS, "person", NULL);      /* persons become subjects */
const char *ch[] = {"harness", "no_harness", "unknown"};  double p[] = {0.18, 0.79, 0.03};
iogp_scored_answer(e, "7", "harness", ch, p, 3, "ppc-v3");  /* or iogp_scored_answers_json */
int n = iogp_frame_end(e);                                   /* answers applied here */
for (int i = 0; i < n; i++) publish(iogp_event_json(e, i));  /* includes the evidence */
```

* `iogp_step_json` on a scored engine also accepts `"scores"` and `"subjects"` keys in the frame.
* `iogp_scored_set_tau`, `iogp_scored_load_thresholds`, `iogp_scored_thresholds_json` and
  `iogp_scored_tune_json` manage the per-rule thresholds.
* `iogp_scored_issue_count` and `iogp_scored_issues_json` report rejected answers.
* `tests/ffi.rs` checks that the zero-copy path, the JSON path and the Rust bridge produce
  byte-identical event records over 3,000 frames.

## Scored-choice evidence (`scored` module)

Some conditions need a judgement about a tracked person rather than a box: "does not wear a
harness", "uses a phone". A classifier (Mirage `extract`, a PPC/attribute head, a distilled
student) answers by scoring a fixed set of choices; `scored::Bridge` turns those answers into
ordinary facts, so the engine and its semantics are unchanged.

```jsonc
// scored.json (schema vg360-scored/v1)
{"schema": "vg360-scored/v1",
 "questions": [{"id": "harness", "relation": "wear", "class": "harness",
                "present": "harness", "absent": "no_harness", "abstain": ["unknown"],
                "min_confidence_bp": 5000, "hold_seconds": 1.0,
                "on_abstain": "suppress", "default_tau_bp": 6000}],
 "bindings": [{"rule": "LSR9", "question": "harness"},
              {"rule": "NAMED", "question": "harness", "tau_bp": 9000}]}
```

```rust
let mut rs = iogp_runtime::load_config(&config_json)?;
let mut bridge = scored::Bridge::bind(&scored::ScoredConfig::from_json(&scored_json)?, &mut rs.rules)?;
let mut eng = iogp_runtime::Engine::new(rs.rules, rs.grace_seconds, rs.cooldown_seconds);
// per frame
eng.begin(t, Some("CAM-03"));
/* detector objects and facts as usual */
let rejected = bridge.apply(&mut eng, t, &person_track_ids, &classifier_answers);
for ev in eng.end_events() { let json = bridge.event_json(&ev, Some("CAM-03"), rs.revision.as_deref()); }
// offline: per-rule thresholds that maximise MCC on a labelled review set
let tuned = bridge.tune("LSR9", "harness", &labelled)?;  bridge.apply_tuned(&[tuned])?;
```

* **Per-rule thresholds.** `bind` gives each bound condition a rule-private relation
  (`wear` → `wear#LSR9`), so rules sharing a question can use different thresholds. Unbound
  rules keep reading the detector's own facts.
* **Abstention is explicit.** Negated conditions are closed-world, so a silent, unsure classifier
  would *raise* "does not wear a harness". An unsure answer (top probability below
  `min_confidence_bp`, or an abstain choice winning), a rejected answer, or no answer this frame
  keeps the last confident decision for `hold_seconds`, then follows `on_abstain`
  (`suppress` = compliant, `alert` = violating).
* **Integer decisions.** Scores are normalised to basis points and decided by `scored::judge`,
  modelled exactly in `../formal/ScoredChoice.lean` (threshold monotonicity, abstention independent
  of the threshold, suppress needs evidence, emission correctness, confusion-count partition).
* **Event JSON by code** (`vg360-event/v1`): engine proof plus, per question, the scores in basis
  points, model id, decision, effective decision, `via` (direct / held / fallback), threshold and
  alert side. The id is a deterministic FNV-1a hash of (rule, subject, camera, t, kind).
* **MCC tuning** sweeps thresholds with the runtime's own `judge` and keeps the highest threshold
  among the maximisers. It needs both classes in the labels, and it scores abstentions with the
  fallback (the hold needs sequences and is not modelled offline).

`tests/scored.rs` covers abstention safety, per-rule thresholds, hold/fallback timing, rejected
answers, binding errors, a brute-force check of the tuner against `judge` over all 10 002
thresholds, and fast-vs-reference agreement with the bridge in the loop (6,000 frames, 477
events). `examples/scored.rs` prints an event record and tuned thresholds and times the bridge:
about 2 µs per worker per frame with five bound rules. The C ABI exposes the bridge too (see C / C++).

## Correctness

`reference::Engine` is the straightforward evaluator that defines the semantics: evidence
smoothing (every type an object was seen with — class, zone, signal, or several classes on one id —
stays believed for `grace` seconds), duration timers, positive evidence, counts, scoping, exceptions, and an alert machine
that raises once and then cools down. `tests/differential.rs` runs both engines on 72,000 noisy
multi-camera frames in all three modes (smoothing, yappu-compatible, per-frame). It requires
identical events (kind, rule, subject, alert, LSR, severity, time, in order) and identical active
sets after every frame: 16,027 events so far. The Lean proofs in `../formal/IogpAlerts.lean`
describe the reference semantics.

## Licence

MIT (`LICENSE`). Only this crate: it is original code and depends on nothing but serde, so a
detection pipeline (tamserve-boxes, VisionGuard360) can link it statically. The editor around it
(`iogp-editor`, `ape-rs`, `acewiki-rs`) stays LGPL-3.0-or-later, because APE and AceWiki are.
