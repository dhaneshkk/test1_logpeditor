//! The five-field rule form (after NASA FRET: scope, condition, component, timing, response) with a
//! "for each worker in zone X" quantifier on top.
//!
//! The form is a second way to *write* a rule, not a second language. It produces the same
//! controlled-English sentence the text box takes, and everything after that is unchanged: APE parses
//! the sentence, the compiler checks it, the approver signs the sentence. `from_rule` goes the other
//! way, so templates and saved rules open in the form.

use crate::catalog::{Catalog, NounKind};
use crate::compile::{CompileError, CondKind, Entity, Rule};
use serde::{Deserialize, Serialize};

/// What a condition or record is about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum About { #[default] Object, Zone }

/// "For each worker in a height-zone of CAM-03 (for at least 5 seconds)".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ForEach {
    pub object: String,
    /// zone type ("height-zone") or named zone ("Rig-Floor-East")
    #[serde(default)] pub zone: Option<String>,
    #[serde(default)] pub camera: Option<String>,
    #[serde(default)] pub seconds: Option<f64>,
}

/// Scope: the rule applies only while a record is present, or except while it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scope { pub except: bool, pub about: About, pub record: String }

/// Condition: "the worker does not wear a harness for at least 3 seconds".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    #[serde(default)] pub about: About,
    /// relation verb (wear, use, have) or position (under, near)
    pub relation: String,
    pub object: String,
    #[serde(default)] pub negated: bool,
    #[serde(default)] pub seconds: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Form {
    pub for_each: ForEach,
    #[serde(default)] pub scope: Vec<Scope>,
    #[serde(default)] pub conditions: Vec<Condition>,
    /// component: always the catalog's agent; kept so the five fields are explicit
    #[serde(default)] pub component: String,
    /// timing: the alert must show within this many seconds
    #[serde(default)] pub within: Option<f64>,
    /// response
    pub severity: String,
    pub alert: String,
}

fn err(m: impl Into<String>, h: impl Into<String>) -> CompileError { CompileError { message: m.into(), hint: h.into() } }
fn a(w: &str) -> String { format!("{} {w}", if acewiki_rs::model::use_an(w) { "an" } else { "a" }) }
fn time(s: f64) -> String {
    let (n, u) = if s >= 60.0 && s % 60.0 == 0.0 { (s / 60.0, "minute") } else { (s, "second") };
    format!("{n} {u}{}", if n == 1.0 { "" } else { "s" })
}

impl Form {
    /// The controlled-English sentence, or what is missing. Field values must come from the catalog,
    /// so nothing typed into the form can smuggle extra words into the sentence.
    pub fn sentence(&self, cat: &Catalog) -> Result<String, Vec<CompileError>> {
        let mut es = vec![];
        let f = &self.for_each;
        if !matches!(cat.noun(&f.object), Some(NounKind::Class { .. })) { es.push(err("choose who or what the rule is about", "For each: e.g. worker")); }
        if !cat.severities.contains(&self.severity) { es.push(err("choose a severity", "Response: e.g. critical")); }
        if !matches!(cat.noun(&self.alert), Some(NounKind::Alert { .. })) { es.push(err("choose the alert to raise", "Response: one of the IOGP Life-Saving Rule alerts")); }
        for (s, what) in self.conditions.iter().map(|c| (c.seconds, "a condition")).chain([(f.seconds, "the time in the zone"), (self.within, "the response time")]) {
            // the sentence grammar counts in whole seconds
            if s.is_some_and(|s| !(s.is_finite() && s >= 1.0 && s.fract() == 0.0)) { es.push(err(format!("{what} needs a whole number of seconds, 1 or more"), "")); }
        }
        let (mut zone_np, mut zone_ref) = (None, None);
        match &f.zone {
            Some(z) if cat.zone_instance(z).is_some() => {
                if f.camera.is_some() { es.push(err(format!("{z} already belongs to a camera"), "leave the camera empty for a named zone")); }
                zone_np = Some(z.clone()); zone_ref = Some(z.clone());
            }
            Some(z) if matches!(cat.noun(z), Some(NounKind::Zone)) => {
                let cam = match &f.camera { Some(c) if cat.camera(c).is_none() => { es.push(err(format!("'{c}' is not a camera of this site"), "")); String::new() } Some(c) => format!(" of {c}"), None => String::new() };
                zone_np = Some(format!("{}{cam}", a(z))); zone_ref = Some(format!("the {z}"));
            }
            Some(z) => es.push(err(format!("'{z}' is not a zone of this site"), "zones are listed under Vocabulary")),
            None => if f.camera.is_some() || f.seconds.is_some() { es.push(err("choose a zone first", "a camera or a time in the zone only makes sense with a zone")); },
        }
        let obj_ref = format!("the {}", f.object);
        let who = |x: About, es: &mut Vec<CompileError>| match x {
            About::Object => obj_ref.clone(),
            About::Zone => zone_ref.clone().unwrap_or_else(|| { if !es.iter().any(|e| e.message.starts_with("a condition or record about")) { es.push(err("a condition or record about the zone needs a zone", "choose one in For each")); } String::new() }),
        };
        let mut parts: Vec<String> = vec![];
        if let Some(z) = &zone_np { parts.push(format!("is in {z}{}", f.seconds.map(|s| format!(" for at least {}", time(s))).unwrap_or_default())); }
        for s in self.scope.iter().filter(|s| !s.except) { parts.push(format!("{} has {}", who(s.about, &mut es), a(&s.record))); }
        for c in &self.conditions {
            let dur = c.seconds.map(|s| format!(" for at least {}", time(s))).unwrap_or_default();
            let subj = who(c.about, &mut es);
            let vp = if cat.spatial(&c.relation).is_some() {
                if !matches!(cat.noun(&c.object), Some(NounKind::Class { .. } | NounKind::Zone)) { es.push(err(format!("choose what the {} is {}", f.object, c.relation), "")); }
                format!("is {}{} {}", if c.negated { "not " } else { "" }, c.relation, a(&c.object))
            } else if let Some(r) = cat.relation(&c.relation) {
                if !matches!(cat.noun(&c.object), Some(NounKind::Class { .. } | NounKind::Signal { .. })) { es.push(err(format!("choose what goes with '{}'", r.third), "")); }
                if c.negated { format!("does not {} {}", r.verb, a(&c.object)) } else { format!("{} {}", r.third, a(&c.object)) }
            } else { es.push(err(format!("'{}' is not something {} can observe", c.relation, cat.agent), "choose a relation from the list")); continue };
            parts.push(format!("{subj} {vp}{dur}"));
        }
        for s in &self.scope { if !matches!(cat.noun(&s.record), Some(NounKind::Signal { .. })) { es.push(err("choose a record for the scope", "Scope: e.g. while the zone has a permit")); } }
        if parts.is_empty() { es.push(err("say when the alert is needed", "choose a zone, or add a condition")); }
        let exc: Vec<String> = self.scope.iter().filter(|s| s.except).map(|s| format!("{} has {}", who(s.about, &mut es), a(&s.record))).collect();
        if !es.is_empty() { return Err(es); }
        // the first condition introduces the object: "If a worker is in ..." / "If a worker drives ..."
        let first = parts[0].strip_prefix(&format!("{obj_ref} ")).unwrap_or(&parts[0]).to_string();
        if first.starts_with("the ") { return Err(vec![err("say what the object itself does first", "choose a zone, or add a condition about the object")]); }
        parts[0] = format!("{} {first}", a(&f.object));
        Ok(format!("If {} then {} raises a {} {} for {obj_ref}{}{}.", parts.join(" and "), cat.agent, self.severity, self.alert,
            self.within.map(|s| format!(" within {}", time(s))).unwrap_or_default(),
            if exc.is_empty() { String::new() } else { format!(" unless {}", exc.join(" or ")) }))
    }

    /// A compiled rule as a form, or why the form cannot show it (it stays editable as a sentence).
    pub fn from_rule(cat: &Catalog, r: &Rule) -> Result<Form, String> {
        let ent = |v: &str| -> &Entity { r.entities.iter().find(|e| e.var == v).expect("closed rule") };
        let Some(sv) = r.alert.subject.as_deref() else { return Err("its alert is about the scene, not about one object".into()) };
        let subj = ent(sv);
        if !matches!(subj.kind, NounKind::Class { .. }) { return Err("its alert is about a zone, not about an object".into()); }
        if r.entities.iter().any(|e| e.min_count.is_some()) { return Err("it counts objects, and the form is about one object at a time".into()); }
        let zones: Vec<&Entity> = r.entities.iter().filter(|e| matches!(e.kind, NounKind::Zone)).collect();
        if zones.len() > 1 { return Err("it names more than one zone".into()); }
        let zone = zones.first().copied();
        let mut f = Form { component: cat.agent.clone(), within: r.alert.respond_within, severity: r.alert.severity.clone().unwrap_or_default(), alert: r.alert.noun.clone(), ..Default::default() };
        f.for_each.object = subj.noun.clone();
        for c in &r.conditions {
            let about = if c.subject == sv { About::Object } else if zone.is_some_and(|z| z.var == c.subject) { About::Zone } else { return Err(format!("it has a condition about another object ({})", ent(&c.subject).noun)) };
            let o = ent(&c.object);
            let in_zone = matches!(&c.kind, CondKind::Spatial { relation, .. } if relation == "in") && matches!(o.kind, NounKind::Zone);
            if in_zone && about == About::Object && !c.negated && f.for_each.zone.is_none() {
                f.for_each.zone = Some(o.instance.clone().unwrap_or(o.noun.clone()));
                f.for_each.camera = if o.instance.is_some() { None } else { o.camera.clone() };
                f.for_each.seconds = c.min_seconds;
            } else if matches!(o.kind, NounKind::Zone) {
                return Err("it uses the zone in a way the form does not offer".into());
            } else if matches!(o.kind, NounKind::Signal { .. }) && c.min_seconds.is_none() && (c.exception || !c.negated) {
                f.scope.push(Scope { except: c.exception, about, record: o.noun.clone() });
            } else {
                f.conditions.push(Condition { about, relation: c.kind.relation().to_string(), object: o.noun.clone(), negated: c.negated, seconds: c.min_seconds });
            }
        }
        if zone.is_some() && f.for_each.zone.is_none() { return Err("it uses the zone in a way the form does not offer".into()); }
        // one thing of each kind: two ladders, or a worker near a worker, would change meaning
        let mut seen = std::collections::BTreeSet::new();
        if r.entities.iter().filter(|e| matches!(e.kind, NounKind::Class { .. })).any(|e| !seen.insert(&e.noun)) { return Err("it mentions two objects of the same kind".into()); }
        Ok(f)
    }
}
