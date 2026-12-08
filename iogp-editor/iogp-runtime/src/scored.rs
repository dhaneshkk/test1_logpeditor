//! # Scored-choice evidence: classifier answers → rule facts, per-rule thresholds tuned for MCC
//!
//! A detector says *where* things are; some rule conditions need a judgement about a tracked
//! person instead ("is this worker wearing a harness?", "is a phone in hand?"). A classifier
//! (Mirage's `extract`, a PPC/attribute head, a distilled D-FINE student…) answers such a
//! question by **scoring a fixed set of choices**:
//!
//! ```json
//! {"track": "7", "question": "harness", "model": "ppc-v3",
//!  "scores": {"harness": 0.18, "no_harness": 0.79, "unknown": 0.03}}
//! ```
//!
//! This module turns those scores into ordinary runtime facts, so the engine and its semantics
//! (evidence smoothing, duration timers, the alert machine) are unchanged:
//!
//! * **Per-rule thresholds.** [`Bridge::bind`] rewrites each bound condition's relation to a
//!   rule-private name (`wear` → `wear#LSR9`), so LSR9 and NAMED can apply different thresholds
//!   to the same scores. Only bound rules are touched.
//! * **Abstention is explicit.** Negated conditions are closed-world: "does not wear a harness"
//!   holds whenever no `wear` fact exists. A classifier that is unsure and stays silent would
//!   therefore *raise* a violation. Here an unsure answer keeps the last confident decision for
//!   `hold_seconds`, then follows the question's [`AbstainPolicy`] — never silence by accident.
//! * **Integer decisions.** Scores are normalised to basis points (0–10 000) and decided by
//!   [`judge`], an integer function modelled exactly in `formal/ScoredChoice.lean`
//!   (threshold monotonicity, abstention independent of the threshold, suppress-needs-evidence).
//! * **Event JSON by code.** [`Bridge::event_json`] assembles the alert record — engine proof plus
//!   the scores, threshold and decision path behind it — deterministically; no model writes JSON.
//! * **MCC tuning.** [`Bridge::tune`] sweeps the threshold over labelled samples with the same
//!   [`judge`] the runtime uses and keeps the highest threshold that maximises MCC.

use crate::fast::{self, Kind};
use crate::reference::{AlertEvent, Frame, Object, EPS};
use crate::{CondKind, ConfigError, NounKind, Rule};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Probability 1 in basis points.
pub const BP_ONE: u16 = 10_000;
/// A threshold no score reaches: the rule never alerts from this question.
pub const TAU_NEVER: u16 = 10_001;
pub const SCORED_SCHEMA: &str = "vg360-scored/v1";
pub const THRESHOLDS_SCHEMA: &str = "vg360-scored-thresholds/v1";
pub const EVENT_SCHEMA: &str = "vg360-event/v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision { Alert, Safe, Abstain }

/// What an unsure answer means once the hold has expired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbstainPolicy {
    /// treat as compliant (no alert from this question) — fewer false alarms, may miss violations
    #[default]
    Suppress,
    /// treat as violating — fail-safe, more false alarms when the camera view is poor
    Alert,
}

/// Which choice is the alert side for a bound rule: `Absent` for "does not wear a harness",
/// `Present` for "uses a phone".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side { Present, Absent }

/// How the effective decision was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Via { Direct, Held, Fallback }

/// The decision rule, on basis points. `a` = alert-side probability, `s` = safe-side
/// probability, `u` = total probability of abstain choices, `m` = minimum confidence,
/// `tau` = the rule's threshold. Abstain when neither side reaches `m` or an abstain choice
/// outscores both; otherwise alert iff `a ≥ tau`. Lean: `judge` in formal/ScoredChoice.lean.
pub fn judge(a: u16, s: u16, u: u16, m: u16, tau: u16) -> Decision {
    let top = if a <= s { s } else { a };
    if top < m || top < u { Decision::Abstain } else if tau <= a { Decision::Alert } else { Decision::Safe }
}

/// MCC from confusion counts; 0 when a marginal is empty (sklearn's convention).
pub fn mcc(tp: u64, fp: u64, fn_: u64, tn: u64) -> f64 {
    let (tp, fp, fn_, tn) = (tp as f64, fp as f64, fn_ as f64, tn as f64);
    let den = (tp + fp) * (tp + fn_) * (tn + fp) * (tn + fn_);
    if den == 0.0 { 0.0 } else { (tp * tn - fp * fn_) / den.sqrt() }
}

// ── configuration ───────────────────────────────────────────────────────────────────────

/// One question a classifier answers about one track.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    /// the rule relation this question supplies, e.g. "wear"
    pub relation: String,
    /// the detector class of the rule entity on the object side, e.g. "harness"
    pub class: String,
    /// the choice meaning the relation holds, e.g. "harness"
    pub present: String,
    /// the choice meaning it does not, e.g. "no_harness"
    pub absent: String,
    /// choices meaning "can't tell", e.g. ["unknown"]
    #[serde(default)]
    pub abstain: Vec<String>,
    /// below this top probability the answer is an abstention
    #[serde(default = "default_min_conf")]
    pub min_confidence_bp: u16,
    /// how long a confident decision covers later unsure answers (and frames without scores)
    #[serde(default)]
    pub hold_seconds: f64,
    #[serde(default)]
    pub on_abstain: AbstainPolicy,
    /// threshold for bound rules that set none and have not been tuned
    #[serde(default = "default_tau")]
    pub default_tau_bp: u16,
}
fn default_min_conf() -> u16 { 5_000 }
fn default_tau() -> u16 { 5_000 }

impl Question {
    pub fn choices(&self) -> impl Iterator<Item = &String> {
        [&self.present, &self.absent].into_iter().chain(self.abstain.iter())
    }
    fn fallback(&self) -> Decision {
        match self.on_abstain { AbstainPolicy::Suppress => Decision::Safe, AbstainPolicy::Alert => Decision::Alert }
    }
    fn validate(&self) -> Result<(), ConfigError> {
        let bad = |m: &str| Err(ConfigError(format!("scored question {}: {m}", self.id)));
        if self.id.is_empty() || self.relation.is_empty() || self.class.is_empty() { return bad("id, relation and class must be non-empty"); }
        let mut seen = HashSet::new();
        for c in self.choices() {
            if c.is_empty() { return bad("empty choice"); }
            if !seen.insert(c) { return bad(&format!("choice '{c}' listed twice")); }
        }
        if self.min_confidence_bp > BP_ONE { return bad("min_confidence_bp must be ≤ 10000"); }
        if self.default_tau_bp > TAU_NEVER { return bad("default_tau_bp must be ≤ 10001"); }
        if !self.hold_seconds.is_finite() || self.hold_seconds < 0.0 { return bad("hold_seconds must be finite and ≥ 0"); }
        Ok(())
    }
}

/// Use `question` as evidence for `rule`, optionally with a rule-specific threshold.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Binding {
    pub rule: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tau_bp: Option<u16>,
}

/// `scored.json` (schema `vg360-scored/v1`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScoredConfig { pub schema: String, pub questions: Vec<Question>, pub bindings: Vec<Binding> }

impl ScoredConfig {
    pub fn from_json(json: &str) -> Result<Self, ConfigError> {
        let c: ScoredConfig = serde_json::from_str(json).map_err(|e| ConfigError(format!("scored config: {e}")))?;
        if c.schema != SCORED_SCHEMA { return Err(ConfigError(format!("scored config: expected schema {SCORED_SCHEMA}, found {}", c.schema))); }
        let mut ids = HashSet::new();
        for q in &c.questions {
            q.validate()?;
            if !ids.insert(&q.id) { return Err(ConfigError(format!("scored config: question {} defined twice", q.id))); }
        }
        Ok(c)
    }
}

/// One classifier answer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scores {
    pub track: String,
    pub question: String,
    pub scores: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// A rejected answer (it counts as an abstention).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScoreIssue { pub track: String, pub question: String, pub reason: String }

struct Norm { a: u16, s: u16, u: u16, per: BTreeMap<String, u16> }

fn normalise(q: &Question, side: Side, scores: &BTreeMap<String, f64>) -> Result<Norm, String> {
    let mut sum = 0.0;
    for (k, v) in scores {
        if !v.is_finite() || *v < 0.0 { return Err(format!("score for '{k}' is {v}")); }
        if !q.choices().any(|c| c == k) { return Err(format!("'{k}' is not a choice of question {}", q.id)); }
        sum += v;
    }
    if sum.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) { return Err("scores sum to zero".into()); }
    let bp = |v: f64| ((v / sum) * BP_ONE as f64).round().clamp(0.0, BP_ONE as f64) as u16;
    let per: BTreeMap<String, u16> = q.choices().map(|c| (c.clone(), bp(scores.get(c).copied().unwrap_or(0.0)))).collect();
    let (p, n) = (per[&q.present], per[&q.absent]);
    let u = q.abstain.iter().map(|c| per[c] as u32).sum::<u32>().min(BP_ONE as u32) as u16;
    let (a, s) = match side { Side::Present => (p, n), Side::Absent => (n, p) };
    Ok(Norm { a, s, u, per })
}

// ── where facts go ──────────────────────────────────────────────────────────────────────

/// Anything that accepts per-frame objects and facts: the fast engine's builder or a
/// reference [`Frame`].
pub trait Sink {
    fn object(&mut self, id: &str, class: &str);
    fn fact(&mut self, rel: &str, a: &str, b: &str);
}
impl Sink for fast::Engine {
    fn object(&mut self, id: &str, class: &str) { fast::Engine::object(self, id, Kind::Class, class, None) }
    fn fact(&mut self, rel: &str, a: &str, b: &str) { fast::Engine::fact(self, rel, a, b) }
}
impl Sink for Frame {
    fn object(&mut self, id: &str, class: &str) { self.objects.push(Object { id: id.into(), class: Some(class.into()), ..Default::default() }) }
    fn fact(&mut self, rel: &str, a: &str, b: &str) { self.facts.push((rel.into(), a.into(), b.into())) }
}

// ── the bridge ──────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Bound { rule: String, question: usize, relation: String, side: Side, tau: u16 }

/// What stood behind a (rule, track) decision at time `t`; copied into event records.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Evidence {
    pub rule: String,
    pub question: String,
    pub track: String,
    pub t: f64,
    /// time of the classifier answer the effective decision rests on (None: fallback only)
    pub t_scored: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub scores_bp: BTreeMap<String, u16>,
    pub decision: Decision,
    pub effective: Decision,
    pub via: Via,
    pub tau_bp: u16,
    pub min_confidence_bp: u16,
    pub alert_side: Side,
    pub fact_emitted: bool,
}

/// Turns classifier scores into rule facts. One bridge per engine (per camera stream).
pub struct Bridge {
    questions: Vec<Question>,
    bound: Vec<Bound>,
    /// last confident (non-abstain) decision per (track, binding) and when it was made
    last: HashMap<(String, usize), (Decision, f64)>,
    evidence: HashMap<(String, usize), Evidence>,
    /// how long evidence is kept for event records after a track was last evaluated
    pub evidence_ttl: f64,
}

impl Bridge {
    /// Bind questions to rules, rewriting each bound condition to a rule-private relation.
    /// Call before building the engine from `rules`.
    pub fn bind(cfg: &ScoredConfig, rules: &mut [Rule]) -> Result<Self, ConfigError> {
        let mut bound = vec![];
        let mut seen = HashSet::new();
        for b in &cfg.bindings {
            let err = |m: String| ConfigError(format!("scored binding {} ← {}: {m}", b.rule, b.question));
            let qi = cfg.questions.iter().position(|q| q.id == b.question).ok_or_else(|| err("unknown question".into()))?;
            let q = &cfg.questions[qi];
            if !seen.insert((b.rule.clone(), b.question.clone())) { return Err(err("bound twice".into())); }
            let r = rules.iter_mut().find(|r| r.id == b.rule).ok_or_else(|| err("no such rule in config.json".into()))?;
            let private = format!("{}#{}", q.relation, r.id);
            let (entities, conditions) = (&r.entities, &mut r.conditions);
            let mut side = None;
            for c in conditions.iter_mut() {
                if matches!(c.kind, CondKind::Signal { .. }) || c.kind.relation() != q.relation { continue; }
                let class_ok = entities.iter().any(|e| e.var == c.object && matches!(&e.kind, NounKind::Class { detector, .. } if *detector == q.class));
                if !class_ok { continue; }
                let s = if c.negated { Side::Absent } else { Side::Present };
                if side.is_some_and(|x| x != s) { return Err(err(format!("'{}' appears both negated and not", q.relation))); }
                side = Some(s);
                match &mut c.kind {
                    CondKind::Spatial { relation, .. } | CondKind::Association { relation, .. } | CondKind::Signal { relation, .. } => *relation = private.clone(),
                }
            }
            let side = side.ok_or_else(|| err(format!("rule has no condition '{} a {}'", q.relation, q.class)))?;
            let tau = b.tau_bp.unwrap_or(q.default_tau_bp);
            if tau > TAU_NEVER { return Err(err("tau_bp must be ≤ 10001".into())); }
            bound.push(Bound { rule: b.rule.clone(), question: qi, relation: private, side, tau });
        }
        crate::validate(rules)?;
        Ok(Bridge { questions: cfg.questions.clone(), bound, last: HashMap::new(), evidence: HashMap::new(), evidence_ttl: 30.0 })
    }

    /// Feed one frame's classifier answers. `subjects` are the tracks the questions are about
    /// (e.g. every person track in the frame); a subject with no answer this frame counts as an
    /// abstention, so a classifier running at a lower rate than the detector is covered by
    /// `hold_seconds`. Call between `begin` and `end` of the engine (or before `step` on a Frame).
    pub fn apply<S: Sink>(&mut self, sink: &mut S, t: f64, subjects: &[&str], scores: &[Scores]) -> Vec<ScoreIssue> {
        let mut issues: Vec<ScoreIssue> = vec![];
        let mut by: HashMap<(&str, &str), &Scores> = HashMap::new();
        for s in scores {
            if by.insert((s.track.as_str(), s.question.as_str()), s).is_some() {
                issues.push(ScoreIssue { track: s.track.clone(), question: s.question.clone(), reason: "several answers in one frame; the last is used".into() });
            }
        }
        let mut objects: HashSet<String> = HashSet::new();
        let mut reported: HashSet<(String, usize)> = HashSet::new();
        for &track in subjects {
            for bi in 0..self.bound.len() {
                let b = &self.bound[bi];
                let q = &self.questions[b.question];
                let mut model = None;
                let norm = match by.get(&(track, q.id.as_str())) {
                    Some(sc) => match normalise(q, b.side, &sc.scores) {
                        Ok(n) => { model = sc.model.clone(); Some(n) }
                        Err(reason) => {
                            if reported.insert((track.to_string(), b.question)) {
                                issues.push(ScoreIssue { track: track.into(), question: q.id.clone(), reason });
                            }
                            None
                        }
                    },
                    None => None,
                };
                let decision = norm.as_ref().map_or(Decision::Abstain, |n| judge(n.a, n.s, n.u, q.min_confidence_bp, b.tau));
                let key = (track.to_string(), bi);
                let (effective, via) = if decision != Decision::Abstain {
                    self.last.insert(key.clone(), (decision, t));
                    (decision, Via::Direct)
                } else {
                    match self.last.get(&key) {
                        Some(&(d, lt)) if t - lt <= q.hold_seconds + EPS => (d, Via::Held),
                        _ => (q.fallback(), Via::Fallback),
                    }
                };
                let emit = matches!((b.side, effective), (Side::Absent, Decision::Safe) | (Side::Present, Decision::Alert));
                if emit {
                    let oid = format!("{track}~{}", q.id);
                    if objects.insert(oid.clone()) { sink.object(&oid, &q.class); }
                    sink.fact(&b.relation, track, &oid);
                }
                let prev = self.evidence.remove(&key);
                let (scores_bp, t_scored, model) = match (via, norm, prev) {
                    (Via::Direct, Some(n), _) => (n.per, Some(t), model),
                    (Via::Held, _, Some(p)) => (p.scores_bp, p.t_scored, p.model),
                    _ => (BTreeMap::new(), None, None),
                };
                self.evidence.insert(key, Evidence {
                    rule: b.rule.clone(), question: q.id.clone(), track: track.into(), t, t_scored, model, scores_bp,
                    decision, effective, via, tau_bp: b.tau, min_confidence_bp: q.min_confidence_bp, alert_side: b.side, fact_emitted: emit,
                });
            }
        }
        let (bound, questions) = (&self.bound, &self.questions);
        self.last.retain(|(_, bi), (_, lt)| t - *lt <= questions[bound[*bi].question].hold_seconds + EPS);
        let ttl = self.evidence_ttl;
        self.evidence.retain(|_, e| t - e.t <= ttl);
        issues
    }

    /// The evidence currently held for (rule, track).
    pub fn evidence_for(&self, rule: &str, track: &str) -> Vec<&Evidence> {
        let mut v: Vec<&Evidence> = self.bound.iter().enumerate()
            .filter(|(_, b)| b.rule == rule)
            .filter_map(|(bi, _)| self.evidence.get(&(track.to_string(), bi)))
            .collect();
        v.sort_by(|a, b| a.question.cmp(&b.question));
        v
    }

    /// The alert record for an engine event, assembled by code: engine fields and proof, plus the
    /// scored evidence behind it. `id` is a deterministic FNV-1a hash, so replays reproduce it.
    pub fn event_record(&self, ev: &AlertEvent, camera: Option<&str>, rules_revision: Option<&str>) -> EventRecord {
        event_record(ev, camera, rules_revision, self.evidence_for(&ev.rule, &ev.subject).into_iter().cloned().collect())
    }
    pub fn event_json(&self, ev: &AlertEvent, camera: Option<&str>, rules_revision: Option<&str>) -> String {
        record_json(&self.event_record(ev, camera, rules_revision))
    }

    // ── thresholds ──────────────────────────────────────────────────────────────────────

    fn find(&self, rule: &str, question: &str) -> Result<usize, ConfigError> {
        self.bound.iter().position(|b| b.rule == rule && self.questions[b.question].id == question)
            .ok_or_else(|| ConfigError(format!("no scored binding {rule} ← {question}")))
    }
    pub fn tau(&self, rule: &str, question: &str) -> Result<u16, ConfigError> { Ok(self.bound[self.find(rule, question)?].tau) }
    pub fn set_tau(&mut self, rule: &str, question: &str, tau_bp: u16) -> Result<(), ConfigError> {
        if tau_bp > TAU_NEVER { return Err(ConfigError("tau_bp must be ≤ 10001".into())); }
        let i = self.find(rule, question)?;
        self.bound[i].tau = tau_bp;
        Ok(())
    }

    /// Pick the threshold for (rule, question) that maximises MCC on labelled samples, using the
    /// runtime's own [`judge`]. `alert = true` means the rule's alert side is the truth (e.g. no
    /// harness). Abstentions are scored with the question's fallback (the hold needs sequences
    /// and is not modelled here). Ties keep the highest threshold (fewest alerts). Needs at
    /// least one positive and one negative label, otherwise the current threshold is kept.
    pub fn tune(&self, rule: &str, question: &str, samples: &[LabelledScores]) -> Result<Tuned, ConfigError> {
        let bi = self.find(rule, question)?;
        let b = &self.bound[bi];
        let q = &self.questions[b.question];
        let fb_alert = q.fallback() == Decision::Alert;
        let (mut tp, mut fp, mut fn_, mut tn) = (0u64, 0u64, 0u64, 0u64);
        let (mut abstained, mut rejected) = (0u64, 0u64);
        let mut scored: Vec<(u16, bool)> = vec![];
        for x in samples {
            let Ok(n) = normalise(q, b.side, &x.scores) else { rejected += 1; continue };
            // abstention does not depend on tau (Lean: abstain_indep), so test it once
            if judge(n.a, n.s, n.u, q.min_confidence_bp, 0) == Decision::Abstain {
                abstained += 1;
                match (fb_alert, x.alert) { (true, true) => tp += 1, (true, false) => fp += 1, (false, true) => fn_ += 1, (false, false) => tn += 1 }
            } else {
                scored.push((n.a, x.alert));
            }
        }
        let pos = scored.iter().filter(|s| s.1).count() as u64;
        let neg = scored.len() as u64 - pos;
        let n = tp + fp + fn_ + tn + pos + neg;
        if tp + fn_ + pos == 0 || fp + tn + neg == 0 {
            // report the current threshold's counts and leave it unchanged
            let (mut t2, mut f2, mut n2, mut tn2) = (tp, fp, fn_, tn);
            for &(a, y) in &scored {
                match (b.tau <= a, y) { (true, true) => t2 += 1, (true, false) => f2 += 1, (false, true) => n2 += 1, (false, false) => tn2 += 1 }
            }
            return Ok(Tuned { rule: rule.into(), question: question.into(), tau_bp: b.tau, mcc: mcc(t2, f2, n2, tn2), tp: t2, fp: f2, fn_: n2, tn: tn2,
                abstained, rejected, n, tuned: false, note: Some("needs at least one positive and one negative label".into()) });
        }
        // start at TAU_NEVER (every scored sample predicted safe), then lower tau through each
        // distinct alert-side score; alert iff tau ≤ a (Lean: alert_mono makes this a sweep)
        scored.sort_by_key(|x| std::cmp::Reverse(x.0));
        let (mut ctp, mut cfp, mut cfn, mut ctn) = (tp, fp, fn_ + pos, tn + neg);
        let mut best = (mcc(ctp, cfp, cfn, ctn), TAU_NEVER, ctp, cfp, cfn, ctn);
        let mut i = 0;
        while i < scored.len() {
            let a = scored[i].0;
            while i < scored.len() && scored[i].0 == a {
                if scored[i].1 { ctp += 1; cfn -= 1 } else { cfp += 1; ctn -= 1 }
                i += 1;
            }
            let m = mcc(ctp, cfp, cfn, ctn);
            if m > best.0 + 1e-12 { best = (m, a, ctp, cfp, cfn, ctn); }
        }
        let (m, tau, tp, fp, fn_, tn) = best;
        Ok(Tuned { rule: rule.into(), question: question.into(), tau_bp: tau, mcc: m, tp, fp, fn_, tn, abstained, rejected, n, tuned: true, note: None })
    }

    /// Apply tuned thresholds (those with `tuned = true`).
    pub fn apply_tuned(&mut self, tuned: &[Tuned]) -> Result<(), ConfigError> {
        for t in tuned.iter().filter(|t| t.tuned) { self.set_tau(&t.rule, &t.question, t.tau_bp)?; }
        Ok(())
    }

    /// Current thresholds, as `vg360-scored-thresholds/v1` JSON (load with [`Bridge::load_thresholds`]).
    pub fn thresholds_json(&self, tuned: &[Tuned]) -> String {
        let rules: Vec<serde_json::Value> = self.bound.iter().map(|b| {
            let q = &self.questions[b.question];
            let t = tuned.iter().find(|t| t.rule == b.rule && t.question == q.id);
            serde_json::json!({"rule": b.rule, "question": q.id, "tau_bp": b.tau, "tuning": t})
        }).collect();
        serde_json::to_string_pretty(&serde_json::json!({"schema": THRESHOLDS_SCHEMA, "thresholds": rules})).unwrap_or_default()
    }
    pub fn load_thresholds(&mut self, json: &str) -> Result<(), ConfigError> {
        let v: serde_json::Value = serde_json::from_str(json).map_err(|e| ConfigError(format!("thresholds: {e}")))?;
        if v["schema"].as_str() != Some(THRESHOLDS_SCHEMA) { return Err(ConfigError(format!("thresholds: expected schema {THRESHOLDS_SCHEMA}"))); }
        for t in v["thresholds"].as_array().ok_or(ConfigError("thresholds: no thresholds array".into()))? {
            let (Some(r), Some(q), Some(tau)) = (t["rule"].as_str(), t["question"].as_str(), t["tau_bp"].as_u64()) else {
                return Err(ConfigError("thresholds: entry needs rule, question, tau_bp".into()));
            };
            self.set_tau(r, q, u16::try_from(tau).map_err(|_| ConfigError("thresholds: tau_bp out of range".into()))?)?;
        }
        Ok(())
    }
}

/// A labelled classifier answer for threshold tuning.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LabelledScores { pub scores: BTreeMap<String, f64>, pub alert: bool }

/// Result of [`Bridge::tune`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Tuned {
    pub rule: String,
    pub question: String,
    pub tau_bp: u16,
    pub mcc: f64,
    pub tp: u64,
    pub fp: u64,
    #[serde(rename = "fn")]
    pub fn_: u64,
    pub tn: u64,
    pub abstained: u64,
    pub rejected: u64,
    pub n: u64,
    pub tuned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `vg360-event/v1` record.
#[derive(Clone, Debug, Serialize)]
pub struct EventRecord {
    pub schema: &'static str,
    pub id: String,
    pub kind: String,
    pub rule: String,
    pub alert: String,
    pub lsr: u8,
    pub severity: Option<String>,
    pub subject: String,
    pub camera: Option<String>,
    pub t: f64,
    pub proof: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub rules_revision: Option<String>,
}

/// `vg360-event/v1` record for an engine event with the given scored evidence (empty for engines
/// without a bridge). `id` is a deterministic FNV-1a hash of (rule, subject, camera, t, kind).
pub fn event_record(ev: &AlertEvent, camera: Option<&str>, rules_revision: Option<&str>, evidence: Vec<Evidence>) -> EventRecord {
    let id = fnv1a(&[ev.rule.as_bytes(), ev.subject.as_bytes(), camera.unwrap_or("").as_bytes(), &ev.t.to_bits().to_le_bytes(), ev.kind.as_bytes()]);
    EventRecord {
        schema: EVENT_SCHEMA, id: format!("{id:016x}"), kind: ev.kind.clone(), rule: ev.rule.clone(), alert: ev.alert.clone(), lsr: ev.lsr,
        severity: ev.severity.clone(), subject: ev.subject.clone(), camera: camera.map(str::to_string), t: ev.t, proof: ev.proof.clone(),
        evidence, rules_revision: rules_revision.map(str::to_string),
    }
}

pub fn record_json(r: &EventRecord) -> String {
    serde_json::to_string(r).unwrap_or_else(|e| format!("{{\"schema\":\"{EVENT_SCHEMA}\",\"error\":\"{e}\"}}"))
}

fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for &x in *p { h ^= x as u64; h = h.wrapping_mul(0x0000_0100_0000_01b3); }
        h ^= 0x1f; h = h.wrapping_mul(0x0000_0100_0000_01b3); // field separator
    }
    h
}
