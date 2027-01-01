//! Export a rule set to NASA's FRET (https://github.com/NASA-SW-VnV/fret) for an offline conflict check.
//!
//! FRET has no "for each worker": its requirements are about signals. The export therefore describes
//! one generic object of each kind. That is enough for these rules, because the engine treats every
//! binding separately (Lean §12, `each_worker_separately`).
//!
//! Every rule R becomes up to four requirements on the component `alert_engine`:
//!
//! * `R-respond`: once R's conditions really hold, the alert shows within the deadline, or the
//!   conditions have ended by then. This is the rule as its author wrote it.
//! * `R-hold`: a showing alert stays while the conditions hold. Without it an alert that blinks would
//!   satisfy "within N", and FRET would miss two alerts that must show at the same time.
//! * `R-evidence`: the alert shows only when the engine believes R's conditions, given the grace
//!   period. This is how iogp-runtime works.
//! * `R-severity`: while the alert shows, the severity for that Life-Saving Rule is the one R asks for.
//!
//! "Realizable" in FRET means some system can satisfy all of them whatever the cameras see.
//! "Unrealizable" names the conflicting requirements.
//!
//! Durations are shortened by default. A rule's 3 seconds at 0.1 s per step is 30 steps, which the
//! solvers behind FRET do not finish in minutes. Whether rules conflict depends only on whether each
//! deadline covers the grace period, not on how long the durations are (Lean §12,
//! `deadline_ok_iff`), so one step stands for the grace period and every duration becomes one step.
//! `Options::exact` keeps the real durations, for reading or simulating in FRET.
//!
//! Records (permits) are written into the condition rather than as a FRET scope: FRET's `persisted`
//! restarts when a scope begins, while the engine's timers keep running.

use crate::catalog::Catalog;
use crate::compile::Rule;
use crate::timing::{self, literals};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const COMPONENT: &str = "alert_engine";

#[derive(Clone, Debug)]
pub struct Options {
    /// keep the real durations instead of the shortened ones
    pub exact: bool,
    /// with `exact`: length of one FRET time step in seconds; default: the largest step that divides every duration
    pub tick: Option<f64>,
    /// accept a higher severity where a lower one is asked for (rules that escalate each other)
    pub allow_escalation: bool,
    pub project: String,
}
impl Default for Options { fn default() -> Self { Options { exact: false, tick: None, allow_escalation: false, project: "VisionGuard360".into() } } }

#[derive(Clone, Debug)]
pub struct Requirement { pub id: String, pub text: String, pub rationale: String }

fn ms(s: f64) -> u64 { (s * 1000.0).round() as u64 }
fn gcd(a: u64, b: u64) -> u64 { if b == 0 { a } else { gcd(b, a % b) } }

/// Largest time step (seconds) that represents every duration of the rule set exactly.
pub fn natural_tick(cat: &Catalog, rules: &[Rule]) -> f64 {
    let d = &cat.defaults;
    let mut g = ms(d.grace_seconds);
    for r in rules {
        for c in &r.conditions { if let Some(s) = c.min_seconds { g = gcd(g, ms(s)); } }
        g = gcd(g, ms(budget(cat, r)));
    }
    if g == 0 { 1.0 } else { g as f64 / 1000.0 }
}

/// Response time left for the engine once the one frame needed to notice a duration is set aside.
/// Without a stated deadline the engine gets exactly what it needs.
fn budget(cat: &Catalog, r: &Rule) -> f64 {
    let frame = if r.conditions.iter().any(|c| c.min_seconds.is_some()) { cat.defaults.frame_seconds } else { 0.0 };
    (r.alert.respond_within.unwrap_or_else(|| timing::needed(&cat.defaults, r)) - frame).max(0.0)
}

/// How seconds become FRET time steps.
#[derive(Clone, Copy)]
enum Steps { Exact(f64), Short(f64) }
impl Steps {
    /// a condition's duration
    fn duration(self, s: f64) -> u64 { match self { Steps::Exact(t) => ceil(s / t), Steps::Short(_) => 1 } }
    fn grace(self, s: f64) -> u64 { match self { Steps::Exact(t) => ceil(s / t), Steps::Short(_) => u64::from(s > 0.0) } }
    /// time allowed for the response, rounded against the engine
    fn response(self, s: f64) -> u64 { let f = |t: f64| (s / t + 1e-6).floor() as u64; match self { Steps::Exact(t) => f(t), Steps::Short(t) => f(t).min(2) } }
    fn note(self) -> String { match self { Steps::Exact(t) => format!("1 tick = {t} s"), Steps::Short(t) => format!("durations shortened for the conflict check: 1 tick stands for the {t} s grace period; the real times are in the rationale") } }
}
fn ceil(x: f64) -> u64 { (x - 1e-6).ceil().max(0.0) as u64 }

fn and(v: Vec<String>) -> String { v.join(" & ") }
fn id(s: &str) -> String { s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect() }

/// The conditions as they really are: `person_in_height_zone & persisted(30, !person_wear_harness)`.
fn condition(r: &Rule, st: Steps) -> String {
    and(literals(r).into_iter().map(|(a, neg, d)| {
        let p = if neg { format!("!{}", a.name) } else { a.name };
        match d.map(|s| st.duration(s)) { Some(n) if n > 0 => format!("persisted({n}, {p})"), _ => p }
    }).collect())
}
/// The conditions as the engine believes them, with grace.
fn believed(r: &Rule, grace: u64, st: Steps) -> String {
    and(literals(r).into_iter().map(|(a, neg, d)| {
        let n = d.map(|s| st.duration(s)).unwrap_or(0);
        if neg { match n + grace { 0 => format!("!{}", a.name), k => format!("persisted({k}, !{})", a.name) } }
        else {
            let p = if grace > 0 { format!("occurred({grace}, {})", a.name) } else { a.name };
            if n > 0 { format!("persisted({n}, {p})") } else { p }
        }
    }).collect())
}

/// The author's requirement in FRETish, in seconds-based ticks (also shown in the editor).
pub fn fretish(cat: &Catalog, r: &Rule, tick: f64) -> String { respond(cat, r, Steps::Exact(tick)) }

fn respond(cat: &Catalog, r: &Rule, st: Steps) -> String {
    let c = condition(r, st);
    let n = st.response(budget(cat, r));
    let when = if n == 0 { "immediately".to_string() } else { format!("within {n} ticks") };
    format!("whenever ({c}) the {COMPONENT} shall {when} satisfy (alert_{} | !({c}))", id(&r.id))
}

fn rank(cat: &Catalog, sev: &str) -> usize { cat.severities.iter().position(|s| s == sev).map(|i| cat.severities.len() - i).unwrap_or(0) }

pub fn requirements(cat: &Catalog, rules: &[Rule], o: &Options) -> (Vec<Requirement>, String) {
    let grace = cat.defaults.grace_seconds;
    let st = if o.exact { Steps::Exact(o.tick.unwrap_or_else(|| natural_tick(cat, rules))) } else { Steps::Short(if grace > 0.0 { grace } else { 1.0 }) };
    let mut out = vec![];
    let mut links = BTreeSet::new();
    for r in rules {
        let rid = id(&r.id);
        out.push(Requirement { id: format!("{rid}-respond"), text: respond(cat, r, st), rationale: r.text.clone() });
        out.push(Requirement { id: format!("{rid}-hold"),
            text: format!("whenever (preBool(false, alert_{rid}) & {}) the {COMPONENT} shall immediately satisfy alert_{rid}", condition(r, st)),
            rationale: "iogp-runtime: an alert stays active while its conditions hold".into() });
        out.push(Requirement { id: format!("{rid}-evidence"),
            text: format!("whenever !({}) the {COMPONENT} shall immediately satisfy !alert_{rid}", believed(r, st.grace(grace), st)),
            rationale: format!("iogp-runtime: facts stay believed for {} s after they were last seen", cat.defaults.grace_seconds) });
        if let Some(s) = &r.alert.severity {
            let op = if o.allow_escalation { ">=" } else { "=" };
            out.push(Requirement { id: format!("{rid}-severity"),
                text: format!("the {COMPONENT} shall always satisfy (alert_{rid} => severity_{} {op} {})", timing::about(r), rank(cat, s)),
                rationale: format!("severity {s}; {}", cat.severities.iter().map(|x| format!("{} = {x}", rank(cat, x))).collect::<Vec<_>>().join(", ")) });
        }
        for (a, _, _) in literals(r) { if let Some(g) = a.general { links.insert((a.name, g)); } }
    }
    // a worker in Rig-Floor-East is in a height-zone; only needed when both are used
    let used: BTreeSet<String> = rules.iter().flat_map(|r| literals(r).into_iter().map(|l| l.0.name)).collect();
    for (k, (s, g)) in links.into_iter().filter(|(_, g)| used.contains(g)).enumerate() {
        out.push(Requirement { id: format!("site-assumption-{}", k + 1), text: format!("the {COMPONENT} shall always satisfy ({s} => {g})"),
            rationale: "environment assumption from the site's zones and cameras".into() });
    }
    (out, st.note())
}

/// Variables: name → (FRET idType, FRET dataType).
pub fn variables(rules: &[Rule]) -> BTreeMap<String, (&'static str, &'static str)> {
    let mut v = BTreeMap::new();
    for r in rules {
        for (a, _, _) in literals(r) { v.insert(a.name, ("Input", "boolean")); }
        v.insert(format!("alert_{}", id(&r.id)), ("Output", "boolean"));
        if r.alert.severity.is_some() { v.insert(format!("severity_{}", timing::about(r)), ("Output", "integer")); }
    }
    v
}

/// Project file for FRET's import. `semantics` is left to FRET: `tools/fret-check.js` fills it in with
/// FRET's own parser and runs the realizability check.
pub fn project_json(cat: &Catalog, rules: &[Rule], o: &Options) -> Value {
    let (reqs, note) = requirements(cat, rules, o);
    let rid = |x: &str| format!("{}-{x}", id(&o.project));
    json!({
        "requirements": reqs.iter().map(|q| json!({
            "reqid": q.id, "parent_reqid": "", "project": o.project, "rationale": q.rationale,
            "comments": note, "fulltext": q.text, "status": "", "_id": rid(&q.id),
        })).collect::<Vec<_>>(),
        "variables": variables(rules).into_iter().map(|(n, (io, ty))| json!({
            "project": o.project, "component_name": COMPONENT, "variable_name": n,
            "reqs": reqs.iter().filter(|q| q.text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| w == n)).map(|q| rid(&q.id)).collect::<Vec<_>>(),
            "dataType": ty, "idType": io, "moduleName": "", "description": "", "assignment": "", "assignmentVariables": [], "copilotAssignment": "",
            "smvAssignmentVariables": [], "modeRequirement": "", "modeldoc": false, "modeldoc_id": "", "modeldoc_vectorIndex": null, "modelComponent": "",
            "completed": true, "smvCompleted": true, "_id": format!("{}{COMPONENT}{n}", o.project),
        })).collect::<Vec<_>>(),
    })
}
