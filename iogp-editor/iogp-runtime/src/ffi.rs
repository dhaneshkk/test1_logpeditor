//! C ABI. See `include/iogp_runtime.h`. All functions catch panics; strings are UTF-8, NUL-terminated.
//! Returned pointers stay valid until the next call that mutates the same engine (or `iogp_engine_free`).

use crate::fast::{Engine, Kind};
use crate::reference::AlertEvent;
use crate::scored::{self, Bridge, LabelledScores, ScoreIssue, ScoredConfig, Scores};
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

pub struct IogpEngine {
    eng: Engine,
    /// C copies of the last frame's events
    ev: Vec<[CString; 6]>,
    ev_meta: Vec<(c_int, u8, f64)>,
    json: CString,
    err: CString,
    /// the last frame's events, for `iogp_event_json`
    events: Vec<AlertEvent>,
    ev_json: Vec<Option<CString>>,
    revision: Option<String>,
    t: f64,
    camera: Option<String>,
    /// scored-choice bridge (engines made with `iogp_engine_new_scored`)
    scored: Option<Scored>,
}

struct Scored {
    bridge: Bridge,
    /// IOGP_CLASS objects of these classes become subjects automatically
    subject_classes: Vec<String>,
    subjects: Vec<String>,
    answers: Vec<Scores>,
    issues: Vec<ScoreIssue>,
    issues_json: CString,
    out: CString,
}

impl Scored {
    fn begin(&mut self) { self.subjects.clear(); self.answers.clear(); }
    fn add_subject(&mut self, id: &str) { if !self.subjects.iter().any(|s| s == id) { self.subjects.push(id.to_string()); } }
}

#[repr(C)]
pub struct IogpEvent {
    /// 1 = raised, 2 = cleared
    pub kind: c_int,
    pub rule: *const c_char,
    pub alert: *const c_char,
    pub lsr: u8,
    /// empty string when the rule has no severity
    pub severity: *const c_char,
    pub subject: *const c_char,
    pub t: f64,
    /// proof lines joined with '\n' (empty for cleared events)
    pub proof: *const c_char,
}

fn cs(s: &str) -> CString { CString::new(s.replace('\0', " ")).unwrap() }
unsafe fn rs<'a>(p: *const c_char) -> Option<&'a str> { if p.is_null() { None } else { CStr::from_ptr(p).to_str().ok() } }

impl IogpEngine {
    fn wrap(eng: Engine, revision: Option<String>, scored: Option<Scored>) -> Self {
        IogpEngine { eng, ev: vec![], ev_meta: vec![], json: CString::default(), err: CString::default(),
            events: vec![], ev_json: vec![], revision, t: 0.0, camera: None, scored }
    }
    /// Run the bridge on the buffered answers (scored engines), then evaluate.
    fn capture(&mut self) -> usize {
        if let Some(sc) = self.scored.as_mut() {
            let subjects: Vec<&str> = sc.subjects.iter().map(String::as_str).collect();
            sc.issues = sc.bridge.apply(&mut self.eng, self.t, &subjects, &sc.answers);
            sc.answers.clear();
        }
        let evs = self.eng.end_events();
        self.store(evs)
    }
    fn store(&mut self, evs: Vec<AlertEvent>) -> usize {
        self.ev.clear(); self.ev_meta.clear();
        for e in &evs {
            self.ev.push([cs(&e.rule), cs(&e.alert), cs(e.severity.as_deref().unwrap_or("")), cs(&e.subject), cs(&e.proof.join("\n")), cs(&e.kind)]);
            self.ev_meta.push((if e.kind == "raised" { 1 } else { 2 }, e.lsr, e.t));
        }
        self.ev_json = vec![None; evs.len()];
        self.events = evs;
        self.ev.len()
    }
}

/// Create an engine from the editor's config.json text. On failure returns NULL and, if `err` is
/// not NULL, sets `*err` to a message that must be released with `iogp_string_free`.
#[no_mangle]
pub unsafe extern "C" fn iogp_engine_new(config_json: *const c_char, err: *mut *mut c_char) -> *mut IogpEngine {
    let r = catch_unwind(|| {
        let Some(txt) = rs(config_json) else { return Err("config_json is NULL or not UTF-8".to_string()) };
        Engine::from_config(txt).map_err(|e| e.to_string())
    });
    let m = match r {
        Ok(Ok(eng)) => return Box::into_raw(Box::new(IogpEngine::wrap(eng, None, None))),
        Ok(Err(m)) => m,
        Err(_) => "panic while loading config".to_string(),
    };
    if !err.is_null() { *err = cs(&m).into_raw(); }
    ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "C" fn iogp_engine_free(e: *mut IogpEngine) { if !e.is_null() { drop(Box::from_raw(e)); } }

#[no_mangle]
pub unsafe extern "C" fn iogp_string_free(s: *mut c_char) { if !s.is_null() { drop(CString::from_raw(s)); } }

/// Start a frame at time `t` (seconds); `camera` may be NULL.
#[no_mangle]
pub unsafe extern "C" fn iogp_frame_begin(e: *mut IogpEngine, t: f64, camera: *const c_char) {
    if let Some(e) = e.as_mut() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            e.eng.begin(t, rs(camera));
            e.t = t;
            e.camera = rs(camera).map(str::to_string);
            if let Some(sc) = e.scored.as_mut() { sc.begin(); }
        }));
    }
}

/// Add an object: kind 0 = detected class (e.g. "person"), 1 = zone (e.g. "height-zone"),
/// 2 = signal (e.g. "permit"). `camera` may be NULL (the frame's camera applies).
/// Returns 0 on success, -1 on bad arguments.
#[no_mangle]
pub unsafe extern "C" fn iogp_frame_object(e: *mut IogpEngine, id: *const c_char, kind: c_int, type_: *const c_char, camera: *const c_char) -> c_int {
    let (Some(e), Some(id), Some(ty)) = (e.as_mut(), rs(id), rs(type_)) else { return -1 };
    let k = match kind { 0 => Kind::Class, 1 => Kind::Zone, 2 => Kind::Signal, _ => return -1 };
    let r = catch_unwind(AssertUnwindSafe(|| {
        e.eng.object(id, k, ty, rs(camera));
        if let (Kind::Class, Some(sc)) = (k, e.scored.as_mut()) {
            if sc.subject_classes.iter().any(|c| c == ty) { sc.add_subject(id); }
        }
    }));
    match r { Ok(()) => 0, Err(_) => -1 }
}

/// Add a fact, e.g. ("in", "7", "z1"), ("wear", "7", "h3"), ("have", "Moonpool", "PTW-1").
#[no_mangle]
pub unsafe extern "C" fn iogp_frame_fact(e: *mut IogpEngine, rel: *const c_char, a: *const c_char, b: *const c_char) -> c_int {
    let (Some(e), Some(r), Some(a), Some(b)) = (e.as_mut(), rs(rel), rs(a), rs(b)) else { return -1 };
    match catch_unwind(AssertUnwindSafe(|| e.eng.fact(r, a, b))) { Ok(()) => 0, Err(_) => -1 }
}

/// Evaluate the frame. Returns the number of events (read them with `iogp_event_get`), or -1.
#[no_mangle]
pub unsafe extern "C" fn iogp_frame_end(e: *mut IogpEngine) -> c_int {
    let Some(e) = e.as_mut() else { return -1 };
    match catch_unwind(AssertUnwindSafe(|| e.capture())) { Ok(n) => n as c_int, Err(_) => -1 }
}

/// Event `i` of the last frame (0-based). Returns 0, or -1 if out of range.
#[no_mangle]
pub unsafe extern "C" fn iogp_event_get(e: *const IogpEngine, i: usize, out: *mut IogpEvent) -> c_int {
    let (Some(e), Some(out)) = (e.as_ref(), out.as_mut()) else { return -1 };
    let (Some(s), Some(m)) = (e.ev.get(i), e.ev_meta.get(i)) else { return -1 };
    *out = IogpEvent { kind: m.0, rule: s[0].as_ptr(), alert: s[1].as_ptr(), lsr: m.1, severity: s[2].as_ptr(), subject: s[3].as_ptr(), t: m.2, proof: s[4].as_ptr() };
    0
}

/// Convenience: evaluate a frame given as JSON (`{"t":..,"camera":..,"objects":[..],"facts":[..]}`)
/// and return the events as a JSON array. Returns NULL on error (see `iogp_last_error`).
#[no_mangle]
pub unsafe extern "C" fn iogp_step_json(e: *mut IogpEngine, frame_json: *const c_char) -> *const c_char {
    let Some(e) = e.as_mut() else { return ptr::null() };
    let r = catch_unwind(AssertUnwindSafe(|| -> Result<String, String> {
        let txt = rs(frame_json).ok_or("frame_json is NULL or not UTF-8")?;
        let mut v: serde_json::Value = serde_json::from_str(txt).map_err(|x| format!("frame: {x}"))?;
        let extra_subjects = v.as_object_mut().and_then(|o| o.remove("subjects"));
        let answers = v.as_object_mut().and_then(|o| o.remove("scores"));
        let mut f: crate::Frame = serde_json::from_value(v).map_err(|x| format!("frame: {x}"))?;
        e.t = f.t;
        e.camera = f.camera.clone();
        if let Some(sc) = e.scored.as_mut() {
            sc.begin();
            for o in &f.objects {
                if o.class.as_ref().is_some_and(|c| sc.subject_classes.contains(c)) { sc.add_subject(&o.id); }
            }
            if let Some(x) = extra_subjects {
                let ids: Vec<String> = serde_json::from_value(x).map_err(|x| format!("frame.subjects: {x}"))?;
                for id in ids { sc.add_subject(&id); }
            }
            let answers: Vec<Scores> = match answers { Some(a) => serde_json::from_value(a).map_err(|x| format!("frame.scores: {x}"))?, None => vec![] };
            let subjects: Vec<&str> = sc.subjects.iter().map(String::as_str).collect();
            let t = f.t;
            sc.issues = sc.bridge.apply(&mut f, t, &subjects, &answers);
        } else if answers.is_some() || extra_subjects.is_some() {
            return Err("frame has scores/subjects but the engine was not made with iogp_engine_new_scored".into());
        }
        let evs = e.eng.step(&f);
        let s = serde_json::to_string(&evs).map_err(|x| x.to_string())?;
        e.store(evs);
        Ok(s)
    }));
    match r {
        Ok(Ok(s)) => { e.json = cs(&s); e.json.as_ptr() }
        Ok(Err(m)) => { e.err = cs(&m); ptr::null() }
        Err(_) => { e.err = cs("panic during evaluation"); ptr::null() }
    }
}

/// Last error message for this engine ("" if none).
#[no_mangle]
pub unsafe extern "C" fn iogp_last_error(e: *const IogpEngine) -> *const c_char {
    match e.as_ref() { Some(e) => e.err.as_ptr(), None => c"engine is NULL".as_ptr() }
}

/// Number of alerts currently active (raised and not yet cooled down).
#[no_mangle]
pub unsafe extern "C" fn iogp_active_count(e: *const IogpEngine) -> usize { e.as_ref().map(|e| e.eng.active().len()).unwrap_or(0) }

// ── scored-choice evidence (see crate::scored) ─────────────────────────────────────────────

/// # Safety
/// `e` is NULL or a live pointer from `iogp_engine_new*`, not used concurrently.
unsafe fn sc_mut<'a>(e: *mut IogpEngine) -> Option<&'a mut Scored> { e.as_mut().and_then(|e| e.scored.as_mut()) }

/// Create an engine whose rules take classifier answers through the scored-choice bridge.
/// `scored_json` is `scored.json` (schema vg360-scored/v1). NULL on failure; `*err` as in
/// `iogp_engine_new`.
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_engine_new_scored(config_json: *const c_char, scored_json: *const c_char, err: *mut *mut c_char) -> *mut IogpEngine {
    let r = catch_unwind(|| -> Result<IogpEngine, String> {
        let txt = rs(config_json).ok_or("config_json is NULL or not UTF-8")?;
        let sj = rs(scored_json).ok_or("scored_json is NULL or not UTF-8")?;
        let mut set = crate::load_config(txt).map_err(|e| e.to_string())?;
        let bridge = Bridge::bind(&ScoredConfig::from_json(sj).map_err(|e| e.to_string())?, &mut set.rules).map_err(|e| e.to_string())?;
        let eng = Engine::new(set.rules, set.grace_seconds, set.cooldown_seconds);
        let sc = Scored { bridge, subject_classes: vec!["person".into()], subjects: vec![], answers: vec![], issues: vec![],
            issues_json: CString::default(), out: CString::default() };
        Ok(IogpEngine::wrap(eng, set.revision, Some(sc)))
    });
    let m = match r {
        Ok(Ok(e)) => return Box::into_raw(Box::new(e)),
        Ok(Err(m)) => m,
        Err(_) => "panic while loading config".to_string(),
    };
    if !err.is_null() { *err = cs(&m).into_raw(); }
    ptr::null_mut()
}

/// Classes whose IOGP_CLASS objects automatically become subjects of the questions, as a
/// comma-separated list (default "person"; "" turns automatic subjects off).
/// Returns 0, or -1 if the engine is not a scored engine.
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_subject_classes(e: *mut IogpEngine, classes_csv: *const c_char) -> c_int {
    let (Some(sc), Some(c)) = (sc_mut(e), rs(classes_csv)) else { return -1 };
    sc.subject_classes = c.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    0
}

/// Declare a subject track for this frame explicitly (in addition to automatic subjects).
/// A subject with no answer this frame counts as an abstention (the hold then applies).
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_subject(e: *mut IogpEngine, track: *const c_char) -> c_int {
    let (Some(sc), Some(t)) = (sc_mut(e), rs(track)) else { return -1 };
    sc.add_subject(t);
    0
}

/// Add one classifier answer for this frame: `n` choices with their scores (any non-negative
/// scale; they are normalised). `model` may be NULL. Applied at `iogp_frame_end`.
/// Returns 0, or -1 on bad arguments (the answer is then not added).
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_answer(e: *mut IogpEngine, track: *const c_char, question: *const c_char,
    choices: *const *const c_char, scores: *const f64, n: usize, model: *const c_char) -> c_int {
    let (Some(sc), Some(track), Some(q)) = (sc_mut(e), rs(track), rs(question)) else { return -1 };
    if n == 0 || choices.is_null() || scores.is_null() { return -1; }
    let mut m = BTreeMap::new();
    for i in 0..n {
        let Some(c) = rs(*choices.add(i)) else { return -1 };
        m.insert(c.to_string(), *scores.add(i));
    }
    sc.answers.push(Scores { track: track.into(), question: q.into(), scores: m, model: rs(model).map(str::to_string) });
    0
}

/// Add answers as JSON: one object or an array of
/// `{"track":"7","question":"harness","scores":{"harness":0.2,"no_harness":0.8},"model":"ppc-v3"}`.
/// Returns the number of answers added, or -1 (see `iogp_last_error`).
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_answers_json(e: *mut IogpEngine, json: *const c_char) -> c_int {
    let Some(eng) = e.as_mut() else { return -1 };
    let r = catch_unwind(AssertUnwindSafe(|| -> Result<usize, String> {
        let sc = eng.scored.as_mut().ok_or("engine was not made with iogp_engine_new_scored")?;
        let txt = rs(json).ok_or("json is NULL or not UTF-8")?;
        let v: serde_json::Value = serde_json::from_str(txt).map_err(|x| format!("answers: {x}"))?;
        let list: Vec<Scores> = if v.is_array() { serde_json::from_value(v) } else { serde_json::from_value(v).map(|a| vec![a]) }.map_err(|x| format!("answers: {x}"))?;
        let n = list.len();
        sc.answers.extend(list);
        Ok(n)
    }));
    match r {
        Ok(Ok(n)) => n as c_int,
        Ok(Err(m)) => { eng.err = cs(&m); -1 }
        Err(_) => { eng.err = cs("panic while reading answers"); -1 }
    }
}

/// Number of answers rejected in the last frame (they count as abstentions).
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_issue_count(e: *const IogpEngine) -> usize {
    e.as_ref().and_then(|e| e.scored.as_ref()).map_or(0, |s| s.issues.len())
}

/// The last frame's rejected answers as a JSON array of {"track","question","reason"}
/// (NULL if the engine is not scored). Valid until the next call on this engine.
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_issues_json(e: *mut IogpEngine) -> *const c_char {
    let Some(sc) = sc_mut(e) else { return ptr::null() };
    sc.issues_json = cs(&serde_json::to_string(&sc.issues).unwrap_or_else(|_| "[]".into()));
    sc.issues_json.as_ptr()
}

/// Event `i` of the last frame as a `vg360-event/v1` JSON record (engine proof plus scored
/// evidence; evidence is empty for engines without the bridge). NULL if out of range.
/// Valid until the next iogp_frame_end / iogp_step_json on this engine.
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_event_json(e: *mut IogpEngine, i: usize) -> *const c_char {
    let Some(e) = e.as_mut() else { return ptr::null() };
    let Some(ev) = e.events.get(i) else { return ptr::null() };
    if e.ev_json[i].is_none() {
        let r = catch_unwind(AssertUnwindSafe(|| {
            let rec = match &e.scored {
                Some(sc) => sc.bridge.event_record(ev, e.camera.as_deref(), e.revision.as_deref()),
                None => scored::event_record(ev, e.camera.as_deref(), e.revision.as_deref(), vec![]),
            };
            scored::record_json(&rec)
        }));
        match r { Ok(s) => e.ev_json[i] = Some(cs(&s)), Err(_) => return ptr::null() }
    }
    e.ev_json[i].as_ref().map_or(ptr::null(), |c| c.as_ptr())
}

/// Set one rule's threshold for a question, in basis points (0..10000; 10001 = never alert).
/// Returns 0, or -1 (unknown binding, bad value, not a scored engine; see `iogp_last_error`).
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_set_tau(e: *mut IogpEngine, rule: *const c_char, question: *const c_char, tau_bp: u16) -> c_int {
    let Some(eng) = e.as_mut() else { return -1 };
    let (Some(r), Some(q)) = (rs(rule), rs(question)) else { return -1 };
    let Some(sc) = eng.scored.as_mut() else { eng.err = cs("engine was not made with iogp_engine_new_scored"); return -1 };
    match sc.bridge.set_tau(r, q, tau_bp) { Ok(()) => 0, Err(x) => { eng.err = cs(&x.0); -1 } }
}

/// Load thresholds JSON (schema vg360-scored-thresholds/v1). Returns 0 or -1 (see `iogp_last_error`).
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_load_thresholds(e: *mut IogpEngine, json: *const c_char) -> c_int {
    let Some(eng) = e.as_mut() else { return -1 };
    let Some(j) = rs(json) else { eng.err = cs("json is NULL or not UTF-8"); return -1 };
    let Some(sc) = eng.scored.as_mut() else { eng.err = cs("engine was not made with iogp_engine_new_scored"); return -1 };
    match catch_unwind(AssertUnwindSafe(|| sc.bridge.load_thresholds(j))) {
        Ok(Ok(())) => 0,
        Ok(Err(x)) => { eng.err = cs(&x.0); -1 }
        Err(_) => { eng.err = cs("panic while loading thresholds"); -1 }
    }
}

/// Current thresholds as JSON (schema vg360-scored-thresholds/v1), or NULL if not scored.
/// Valid until the next call on this engine.
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_thresholds_json(e: *mut IogpEngine) -> *const c_char {
    let Some(sc) = sc_mut(e) else { return ptr::null() };
    sc.out = cs(&sc.bridge.thresholds_json(&[]));
    sc.out.as_ptr()
}

/// Tune (rule, question)'s threshold for MCC on labelled answers
/// `[{"scores":{"harness":0.2,"no_harness":0.8},"alert":true}, ...]` (`alert` = the rule's alert
/// side is the truth). Returns the result as JSON (tau_bp, mcc, tp, fp, fn, tn, abstained,
/// rejected, n, tuned) and, when `apply` is non-zero and tuning succeeded, sets the threshold.
/// NULL on error (see `iogp_last_error`). Valid until the next call on this engine.
///
/// # Safety
/// `e` is NULL or a live engine from `iogp_engine_new*` not used by another thread; string
/// pointers are NULL or NUL-terminated; array pointers hold at least `n` elements.
#[no_mangle]
pub unsafe extern "C" fn iogp_scored_tune_json(e: *mut IogpEngine, rule: *const c_char, question: *const c_char, labelled_json: *const c_char, apply: c_int) -> *const c_char {
    let Some(eng) = e.as_mut() else { return ptr::null() };
    let r = catch_unwind(AssertUnwindSafe(|| -> Result<String, String> {
        let sc = eng.scored.as_mut().ok_or("engine was not made with iogp_engine_new_scored")?;
        let (r, q) = (rs(rule).ok_or("rule is NULL")?, rs(question).ok_or("question is NULL")?);
        let samples: Vec<LabelledScores> = serde_json::from_str(rs(labelled_json).ok_or("labelled_json is NULL or not UTF-8")?).map_err(|x| format!("labelled: {x}"))?;
        let t = sc.bridge.tune(r, q, &samples).map_err(|x| x.0)?;
        if apply != 0 { sc.bridge.apply_tuned(std::slice::from_ref(&t)).map_err(|x| x.0)?; }
        serde_json::to_string(&t).map_err(|x| x.to_string())
    }));
    match r {
        Ok(Ok(s)) => { let sc = eng.scored.as_mut().expect("checked above"); sc.out = cs(&s); sc.out.as_ptr() }
        Ok(Err(m)) => { eng.err = cs(&m); ptr::null() }
        Err(_) => { eng.err = cs("panic while tuning"); ptr::null() }
    }
}
