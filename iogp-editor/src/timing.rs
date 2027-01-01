//! Timing conflicts in a rule set, found without a solver.
//!
//! Two things can go wrong with rules that each look fine:
//!
//! * **deadline**: the author asks for an alert "within N seconds", but the engine cannot know that
//!   soon. A fact stays believed for `grace` seconds after it was last seen, so an absence is only
//!   believed `grace` late, and a duration is only noticed at the next frame;
//! * **severity**: two rules for the same Life-Saving Rule and the same kind of object demand
//!   different severities and can hold at the same time.
//!
//! `fret.rs` exports the same model to NASA's FRET, whose realizability check looks for these
//! conflicts independently. `tests/form_timing.rs` checks the deadline bound against the reference
//! engine; `formal/IogpAlerts.lean` §12 proves it on discrete ticks.

use crate::catalog::{Defaults, NounKind};
use crate::compile::{secs, Cond, Entity, Rule};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind { Deadline, Severity }

#[derive(Clone, Debug, Serialize)]
pub struct Finding { pub kind: Kind, pub rules: Vec<String>, pub message: String, pub hint: String }

/// One observable of a rule, as a propositional variable about one generic subject:
/// `person_in_height_zone`. Conditions of different rules about the same thing share the variable.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Atom { pub name: String, /// the same observation with its zone name / camera / count dropped
    pub general: Option<String> }

fn ident(s: &str) -> String { s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect() }

fn entity<'a>(r: &'a Rule, v: &str) -> &'a Entity { r.entities.iter().find(|e| e.var == v).expect("compiled rules are closed") }

fn base(e: &Entity) -> String {
    match &e.kind { NounKind::Class { detector, .. } => ident(detector), _ => ident(&e.noun) }
}
fn label(e: &Entity) -> String {
    match (&e.instance, &e.camera) {
        (Some(n), _) => ident(n),
        (None, Some(cam)) => format!("{}_of_{}", base(e), ident(cam)),
        _ => base(e),
    }
}
/// A second object of the same kind in one rule ("a worker is near a worker") gets its own name.
fn nth(r: &Rule, e: &Entity) -> String {
    let k = r.entities.iter().filter(|x| label(x) == label(e)).position(|x| x.var == e.var).unwrap_or(0);
    if k == 0 || matches!(e.kind, NounKind::Signal { .. }) { String::new() } else { format!("_{}", k + 1) }
}

pub fn atom(r: &Rule, c: &Cond) -> Atom {
    let (s, o) = (entity(r, &c.subject), entity(r, &c.object));
    let rel = ident(c.kind.relation());
    let count = s.min_count.map(|k| format!("at_least_{k}_")).unwrap_or_default();
    let name = format!("{count}{}{}_{rel}_{}{}", label(s), nth(r, s), label(o), nth(r, o));
    let general = format!("{}{}_{rel}_{}", base(s), nth(r, s), base(o));
    // a worker in Rig-Floor-East is in a height-zone; but Moonpool having a permit says nothing about
    // another restricted-area, so statements about a zone are not generalised
    Atom { general: (general != name && (count != "" || label(o) != base(o)) && matches!(s.kind, NounKind::Class { .. })).then_some(general), name }
}

/// Seconds the engine may need, after a rule's conditions have really become true, to show the alert.
pub fn needed(d: &Defaults, r: &Rule) -> f64 {
    let absent = r.conditions.iter().any(|c| c.negated);
    let timed = r.conditions.iter().any(|c| c.min_seconds.is_some());
    (if absent { d.grace_seconds } else { 0.0 }) + (if timed { d.frame_seconds } else { 0.0 })
}

/// The rule's own deadline, when the engine cannot meet it.
pub fn deadline(d: &Defaults, r: &Rule) -> Option<Finding> {
    let n = r.alert.respond_within?;
    let need = needed(d, r);
    (n + 1e-9 < need).then(|| Finding {
        kind: Kind::Deadline, rules: vec![r.id.clone()],
        message: format!("{} cannot always respond within {}: it may need {}", r.id, secs(n), secs((need * 1000.0).round() / 1000.0)),
        hint: format!("an absence is only trusted {} s after the last sighting (grace), and a duration is noticed at the next frame ({} s); allow more time or lower grace_seconds",
            d.grace_seconds, d.frame_seconds),
    })
}

/// Can the conditions of both rules hold at the same moment, for the same object?
/// Every condition of a rule, timed or not, holds at the moment the rule fires, so the rules exclude
/// each other exactly when one needs something the other needs absent.
pub fn can_overlap(a: &Rule, b: &Rule) -> bool {
    let excl = |p: &Rule, n: &Rule| p.conditions.iter().filter(|c| !c.negated).any(|c| {
        let x = atom(p, c);
        n.conditions.iter().filter(|c| c.negated).any(|c| { let y = atom(n, c).name; y == x.name || Some(&y) == x.general.as_ref() })
    });
    !excl(a, b) && !excl(b, a)
}

/// What the alert is about, as far as severities are compared: Life-Saving Rule + kind of subject.
pub fn about(r: &Rule) -> String {
    let who = r.alert.subject.as_deref().map(|v| base(entity(r, v)))
        .or_else(|| r.entities.iter().find(|e| matches!(e.kind, NounKind::Zone)).map(base)).unwrap_or_else(|| "scene".into());
    format!("lsr{}_{who}", r.alert.lsr)
}

pub fn severity_clash(a: &Rule, b: &Rule) -> Option<Finding> {
    let (x, y) = (a.alert.severity.as_deref()?, b.alert.severity.as_deref()?);
    (a.id != b.id && x != y && about(a) == about(b) && can_overlap(a, b)).then(|| Finding {
        kind: Kind::Severity, rules: vec![a.id.clone(), b.id.clone()],
        message: format!("{} ({x}) and {} ({y}) can hold at the same time for the same {}", a.id, b.id, about(a).split_once('_').map(|p| p.1.replace('_', " ")).unwrap_or_default()),
        hint: "fine if one is meant to escalate the other; otherwise give them the same severity or make their conditions exclude each other".into(),
    })
}

/// All findings for a rule set.
pub fn check(d: &Defaults, rules: &[Rule]) -> Vec<Finding> {
    let mut out: Vec<Finding> = rules.iter().filter_map(|r| deadline(d, r)).collect();
    for (i, a) in rules.iter().enumerate() { for b in &rules[i + 1..] { out.extend(severity_clash(a, b)); } }
    out
}

/// Conditions kept apart for the FRET export: (atom, negated, duration).
pub fn literals(r: &Rule) -> Vec<(Atom, bool, Option<f64>)> {
    r.conditions.iter().map(|c| (atom(r, c), c.negated, c.min_seconds)).collect()
}
