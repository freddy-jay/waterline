//! `[[refresh]]`: things outside the app that are made from it, such as a website guide built from screenshots, and
//! that need refreshing after a change ships. Each entry is declared in `waterline.toml` with the declarations it
//! shows, the journeys (from `waterline.journeys.json`) it walks, or both. An entry is listed when the change reaches
//! one of them: the declaration changed, or it uses a changed declaration at runtime; for a journey, a step's screen
//! or popup, or the control that leads to the step, does. Only declared entries are listed, nothing is guessed, and nothing is run or written: the
//! entries are not screens, edges or tests, so no count changes.

use std::collections::VecDeque;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use waterline_core::TYPE_ONLY;

use crate::report::Report;

/// One `[[refresh]]` table as written.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryFile {
    /// What it is: `Picker guide`.
    pub name: String,
    /// The files or pages to refresh: `website/guide/en/picker.html`.
    pub parts: Vec<String>,
    /// What makes it, so the reader knows what to run: a Playwright file, a script.
    pub made_by: Option<String>,
    /// The declarations it shows: `file:Name`, or a file for every declaration in it.
    #[serde(default)]
    pub uses: Vec<String>,
    /// The journeys it walks, by name (`Finish a workout`) or `persona/name`, from the journeys file.
    #[serde(default)]
    pub journeys: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub parts: Vec<String>,
    pub made_by: Option<String>,
    pub uses: Vec<String>,
    pub journeys: Vec<String>,
}

pub fn from_file(list: Option<Vec<EntryFile>>) -> Result<Vec<Entry>> {
    let mut out: Vec<Entry> = Vec::new();
    for e in list.unwrap_or_default() {
        let name = e.name.trim().to_string();
        if name.is_empty() {
            bail!("refresh: every entry needs a name");
        }
        if out.iter().any(|o| o.name == name) {
            bail!("refresh: two entries are named {name}");
        }
        if e.parts.is_empty() {
            bail!("refresh {name}: parts is empty: list the files or pages to refresh");
        }
        if e.uses.is_empty() && e.journeys.is_empty() {
            bail!("refresh {name}: list what it shows in uses (file:Name or a file) or journeys (journey names)");
        }
        let uses = e.uses.iter().map(|u| u.trim().trim_start_matches("./").to_string()).collect();
        let journeys = e.journeys.iter().map(|j| j.trim().to_string()).collect();
        out.push(Entry { name, parts: e.parts, made_by: e.made_by, uses, journeys });
    }
    Ok(out)
}

/// What an entry declares: a use (`file:Name`) or a journey, as written.
#[derive(Clone)]
pub enum Declared {
    Uses(String),
    Journey(String),
}

/// One declared use or journey that the change reaches.
pub struct Reached {
    pub what: Declared,
    /// For a journey: the step whose screen, popup or control reaches the change.
    pub step: Option<String>,
    /// The declared declaration (or the step's) first, the changed one last.
    pub chain: Vec<u32>,
}

pub struct Hit {
    pub entry: usize,
    pub reached: Vec<Reached>,
}

pub struct Refresh {
    pub hits: Vec<Hit>,
    /// Entry and use or journey that names nothing, with why.
    pub unresolved: Vec<(usize, Declared, String)>,
}

/// `ui/Picker.tsx:Picker` to its nodes, or why it names none.
fn resolve(rep: &Report, raw: &str) -> Result<Vec<u32>, String> {
    let (path, sym) = match raw.rsplit_once(':') {
        Some((p, s)) if !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') => (p, Some(s)),
        _ => (raw, None),
    };
    let Some(&fi) = rep.built.file_index.get(path) else {
        return Err("not in the graph".into());
    };
    let g = &rep.built.graph;
    let nodes: Vec<u32> = rep.engine.file_nodes[fi as usize]
        .iter()
        .copied()
        .filter(|&n| sym.is_none_or(|s| g.node_name[n as usize] == s))
        .collect();
    if nodes.is_empty() {
        return Err(format!("no top-level declaration {} in {path}", sym.unwrap_or("?")));
    }
    Ok(nodes)
}

/// The shortest runtime chain from `from` to a node in `goal`, inside `useful`.
fn walk(rep: &Report, from: &[u32], goal: &HashSet<u32>, useful: &HashSet<u32>) -> Option<Vec<u32>> {
    let mut parent: HashMap<u32, u32> = from.iter().map(|&n| (n, u32::MAX)).collect();
    let mut queue: VecDeque<u32> = from.iter().copied().filter(|n| useful.contains(n)).collect();
    while let Some(cur) = queue.pop_front() {
        if goal.contains(&cur) {
            let mut chain = vec![cur];
            let mut at = cur;
            while parent[&at] != u32::MAX {
                at = parent[&at];
                chain.push(at);
            }
            chain.reverse();
            return Some(chain);
        }
        for (to, flags) in rep.engine.deps(cur) {
            if flags & TYPE_ONLY != 0 || !useful.contains(&to) || parent.contains_key(&to) {
                continue;
            }
            parent.insert(to, cur);
            queue.push_back(to);
        }
    }
    None
}

/// A journey's persona, name and steps: each step's id and the nodes that make it: the screen's route files or the
/// popup's declarations, and the declaration whose control leads to it from the step before.
pub(crate) type JourneySteps = (String, String, Vec<(String, Vec<u32>)>);

/// Every journey in the journeys file, with the nodes of its steps. A step that names nothing has none.
pub(crate) fn journey_steps(rep: &Report) -> Result<Vec<JourneySteps>, String> {
    use crate::surfaces::{self, journeys};
    let path = rep.cfg.root.join(journeys::DEFAULT_FILE);
    if !path.exists() {
        return Err(format!("not found: there is no {}", journeys::DEFAULT_FILE));
    }
    let file = journeys::load(&path).map_err(|e| format!("not read: {e:#}"))?;
    let found = surfaces::find(rep);
    let edges = surfaces::edges::resolve(rep, &found);
    let g = &rep.built.graph;
    Ok(journeys::check(rep, &found, &edges, &file)
        .into_iter()
        .map(|c| {
            let steps = c
                .steps
                .iter()
                .map(|st| {
                    let mut nodes: Vec<u32> = match st.id.strip_prefix("screen:") {
                        Some(url) => g.screens.iter().filter(|s| s.url == url || s.id == url).flat_map(|s| s.nodes.iter().copied()).collect(),
                        None => found.get(&st.id).map(|s| s.nodes.clone()).unwrap_or_default(),
                    };
                    nodes.extend(st.edge.map(|e| e.owner));
                    (st.id.clone(), nodes)
                })
                .collect();
            (c.persona, c.name, steps)
        })
        .collect())
}

/// The steps of the journey `name` or `persona/name`.
pub(crate) fn named<'a>(all: &'a [JourneySteps], name: &str) -> Result<&'a [(String, Vec<u32>)], String> {
    let found: Vec<&JourneySteps> = all.iter().filter(|(p, n, _)| n == name || format!("{p}/{n}") == name).collect();
    match found[..] {
        [] => Err("not a journey in the journeys file".into()),
        [one] => Ok(&one.2),
        _ => Err("the name of several journeys: write persona/name".into()),
    }
}

pub fn find(rep: &Report, starts: &[u32]) -> Refresh {
    let g = &rep.built.graph;
    let goal: HashSet<u32> = starts.iter().copied().collect();
    // Every node with a runtime way to the change.
    let mut rev: Vec<Vec<u32>> = vec![Vec::new(); g.node_file.len()];
    for from in 0..g.node_file.len() as u32 {
        for (to, flags) in rep.engine.deps(from) {
            if flags & TYPE_ONLY == 0 {
                rev[to as usize].push(from);
            }
        }
    }
    let mut useful = goal.clone();
    let mut stack = starts.to_vec();
    while let Some(n) = stack.pop() {
        for &from in &rev[n as usize] {
            if useful.insert(from) {
                stack.push(from);
            }
        }
    }
    let journeys = if rep.cfg.refresh.iter().any(|e| !e.journeys.is_empty()) { journey_steps(rep) } else { Ok(Vec::new()) };
    let mut hits = Vec::new();
    let mut unresolved = Vec::new();
    for (i, e) in rep.cfg.refresh.iter().enumerate() {
        let mut reached = Vec::new();
        for u in &e.uses {
            match resolve(rep, u) {
                Err(why) => unresolved.push((i, Declared::Uses(u.clone()), why)),
                Ok(nodes) => {
                    if let Some(chain) = walk(rep, &nodes, &goal, &useful) {
                        reached.push(Reached { what: Declared::Uses(u.clone()), step: None, chain });
                    }
                }
            }
        }
        for j in &e.journeys {
            let steps = match &journeys {
                Err(why) => Err(why.clone()),
                Ok(all) => named(all, j),
            };
            match steps {
                Err(why) => unresolved.push((i, Declared::Journey(j.clone()), why)),
                Ok(steps) => {
                    // The step nearest the change; the earliest of equals.
                    let best = steps
                        .iter()
                        .filter_map(|(id, nodes)| walk(rep, nodes, &goal, &useful).map(|c| (id, c)))
                        .min_by_key(|(_, c)| c.len());
                    if let Some((id, chain)) = best {
                        reached.push(Reached { what: Declared::Journey(j.clone()), step: Some(id.clone()), chain });
                    }
                }
            }
        }
        if !reached.is_empty() {
            hits.push(Hit { entry: i, reached });
        }
    }
    Refresh { hits, unresolved }
}

impl Declared {
    /// (`uses`, `journey`) for JSON: one of them is null.
    fn split(&self) -> (Option<&str>, Option<&str>) {
        match self {
            Declared::Uses(u) => (Some(u), None),
            Declared::Journey(j) => (None, Some(j)),
        }
    }
}

impl Refresh {
    pub fn text(&self, rep: &Report, all: bool) {
        let entries = &rep.cfg.refresh;
        if self.hits.is_empty() && self.unresolved.is_empty() {
            return;
        }
        println!("\n{}", rep.b(&format!("Refresh after release: {} of {} declared", self.hits.len(), entries.len())));
        for h in &self.hits {
            let e = &entries[h.entry];
            let by = e.made_by.as_ref().map_or(String::new(), |m| rep.d(&format!("  made by {m}")));
            println!("  {}{by}", e.name);
            println!("    {}", e.parts.join(", "));
            let limit = if all { usize::MAX } else { 5 };
            for r in h.reached.iter().take(limit) {
                let changed = *r.chain.last().unwrap();
                let what = match (&r.what, &r.step) {
                    (Declared::Uses(u), _) => u.clone(),
                    (Declared::Journey(j), Some(st)) => format!("journey {j}, step {st}"),
                    (Declared::Journey(j), None) => format!("journey {j}"),
                };
                let how = if r.chain.len() == 1 && matches!(r.what, Declared::Uses(_)) {
                    "changed".to_string()
                } else if all {
                    format!("uses {}: {}", rep.decl_id(changed), rep.hops_text(&r.chain))
                } else {
                    format!("uses {}", rep.decl_id(changed))
                };
                println!("    {what}  {}", rep.d(&how));
            }
            if h.reached.len() > limit {
                println!("    {}", rep.d(&format!("+{} more (--all lists them)", h.reached.len() - limit)));
            }
        }
        for (i, what, why) in &self.unresolved {
            let what = match what {
                Declared::Uses(u) => u.clone(),
                Declared::Journey(j) => format!("journey {j}"),
            };
            println!("  {}", rep.d(&format!("{}: {what} is {why}; fix [[refresh]] in waterline.toml", entries[*i].name)));
        }
    }

    /// For `--json`. `compact`: no chains.
    pub fn json(&self, rep: &Report, compact: bool) -> Value {
        let entries = &rep.cfg.refresh;
        let hits: Vec<Value> = self
            .hits
            .iter()
            .map(|h| {
                let e = &entries[h.entry];
                let reached: Vec<Value> = h
                    .reached
                    .iter()
                    .map(|r| {
                        let (uses, journey) = r.what.split();
                        let mut v = json!({ "uses": uses, "journey": journey, "step": r.step, "changed": rep.decl_id(*r.chain.last().unwrap()) });
                        if !compact {
                            v["chain"] = rep.hops_json(&r.chain);
                        }
                        v
                    })
                    .collect();
                json!({ "name": e.name, "parts": e.parts, "made_by": e.made_by, "reached": reached })
            })
            .collect();
        json!({
            "declared": entries.len(),
            "entries": hits,
            "unresolved": self.unresolved.iter().map(|(i, what, why)| {
                let (uses, journey) = what.split();
                json!({ "name": entries[*i].name, "uses": uses, "journey": journey, "reason": why })
            }).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, parts: &[&str], uses: &[&str]) -> EntryFile {
        EntryFile {
            name: name.into(),
            parts: parts.iter().map(|s| s.to_string()).collect(),
            made_by: None,
            uses: uses.iter().map(|s| s.to_string()).collect(),
            journeys: vec![],
        }
    }

    #[test]
    fn entries_need_a_name_parts_and_uses() {
        assert!(from_file(None).unwrap().is_empty());
        assert!(from_file(Some(vec![entry(" ", &["a.html"], &["ui/A.tsx"])])).is_err());
        assert!(from_file(Some(vec![entry("Guide", &[], &["ui/A.tsx"])])).is_err());
        assert!(from_file(Some(vec![entry("Guide", &["a.html"], &[])])).is_err());
        assert!(from_file(Some(vec![entry("Guide", &["a.html"], &["x"]), entry("Guide", &["b.html"], &["y"])])).is_err());
        let ok = from_file(Some(vec![entry("Guide", &["a.html"], &["./ui/A.tsx:A"])])).unwrap();
        assert_eq!(ok[0].uses, ["ui/A.tsx:A"]);
    }
}
