//! `--journeys`: the main flows of the app, checked in as named lists of node ids, and checked against the graph. A
//! journey breaks when a step names no screen or popup, or when no edge leads from one step to the next, so a change
//! that removes the button or the route fails the check before it reaches a user.
//!
//! ```json
//! { "lifter": [ { "name": "Finish a workout", "steps": ["screen:/", "screen:/workout", "alert:Workout/Finish?"] } ] }
//! ```

use std::collections::BTreeMap;
use rustc_hash::FxHashMap as HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Surfaces;
use super::edges::{Edge, Edges};
use crate::report::Report;

/// The file `--journeys` reads when none is named, at the repository root.
pub const DEFAULT_FILE: &str = "waterline.journeys.json";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journey {
    pub name: String,
    pub steps: Vec<String>,
}

/// Persona (`lifter`, `coach`) to its journeys, in file order by persona name.
pub type File = BTreeMap<String, Vec<Journey>>;

pub fn load(path: &Path) -> Result<File> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("in {}", path.display()))
}

/// One step of a checked journey: the edge that reaches it from the step before, or why none does.
pub struct Step<'e, 'b> {
    pub id: String,
    pub edge: Option<&'e Edge<'b>>,
    pub problem: Option<String>,
}

pub struct Checked<'e, 'b> {
    pub persona: String,
    pub name: String,
    pub steps: Vec<Step<'e, 'b>>,
}

impl Checked<'_, '_> {
    pub fn ok(&self) -> bool {
        self.steps.iter().all(|s| s.problem.is_none())
    }
}

/// A node id as the edges write it, when it names one: `screen:<url>` (or a screen's id), or a surface by its id or an
/// alias. Else why not.
pub(super) fn node(rep: &Report, s: &Surfaces, id: &str) -> Result<String, String> {
    let none = || "names no screen or popup".to_string();
    if let Some(url) = id.strip_prefix("screen:") {
        let g = &rep.built.graph;
        return g.screens.iter().find(|sc| sc.url == url || sc.id == url).map(|sc| format!("screen:{}", sc.url)).ok_or_else(none);
    }
    match s.named(id).as_slice() {
        [one] => Ok(one.id.clone()),
        [] => Err(rep.cfg.surfaces.missing(id).unwrap_or_else(none)),
        many => Err(format!("names {} popups: {}", many.len(), many.iter().map(|x| x.id.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

pub fn check<'e, 'b>(rep: &Report, s: &Surfaces, edges: &'e Edges<'b>, file: &File) -> Vec<Checked<'e, 'b>> {
    let mut from_cache = HashMap::default();
    let mut out = Vec::new();
    for (persona, list) in file {
        for j in list {
            let mut steps: Vec<Step> = Vec::new();
            let mut prev: Option<String> = None;
            for id in &j.steps {
                let here = match node(rep, s, id) {
                    Ok(here) => here,
                    Err(why) => {
                        steps.push(Step { id: id.clone(), edge: None, problem: Some(why) });
                        prev = None;
                        continue;
                    }
                };
                let mut step = Step { id: id.clone(), edge: None, problem: None };
                if let Some(p) = &prev {
                    // The edges into this step that leave from the step before; one with a control first.
                    let mut found: Vec<&Edge> = edges
                        .list
                        .iter()
                        .filter(|e| Edges::to_id(rep, s, e.to) == here)
                        .filter(|e| Edges::from_ids(rep, s, e.owner, &mut from_cache).contains(p))
                        .collect();
                    found.sort_by_key(|e| e.trigger.is_none());
                    match found.first() {
                        Some(e) => step.edge = Some(*e),
                        None => step.problem = Some(format!("no edge from {p}")),
                    }
                }
                prev = Some(here);
                steps.push(step);
            }
            out.push(Checked { persona: persona.clone(), name: j.name.clone(), steps });
        }
    }
    out
}

pub fn text(rep: &Report, edges: &Edges, checked: &[Checked]) {
    let broken = checked.iter().filter(|c| !c.ok()).count();
    println!(
        "{}",
        rep.b(&format!("Journeys: {} checked, {}", checked.len(), if broken == 0 { "all connect".to_string() } else { format!("{broken} broken") }))
    );
    for c in checked {
        println!("\n{} {}  {}", if c.ok() { "ok " } else { "BROKEN" }, c.name, rep.d(&format!("({})", c.persona)));
        for (i, st) in c.steps.iter().enumerate() {
            let how = match (&st.problem, st.edge) {
                (Some(p), _) => format!("  <- {p}"),
                (None, Some(e)) => rep.d(&format!("  <- {} {}  {}", edges.trigger_text(e.trigger), e.via, Edges::at(rep, e))),
                (None, None) => String::new(),
            };
            println!("  {}. {}{how}", i + 1, st.id);
        }
    }
}

pub fn json(rep: &Report, s: &Surfaces, edges: &Edges, checked: &[Checked]) -> Value {
    let mut cache = HashMap::default();
    json!({
        "schema": crate::report::SCHEMA,
        "waterline": crate::report::VERSION,
        "ok": checked.iter().all(|c| c.ok()),
        "journeys": checked.iter().map(|c| json!({
            "persona": c.persona,
            "name": c.name,
            "ok": c.ok(),
            "steps": c.steps.iter().map(|st| json!({
                "id": st.id,
                "edge": st.edge.map(|e| edges.json(rep, s, e, &mut cache)),
                "problem": st.problem,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}
