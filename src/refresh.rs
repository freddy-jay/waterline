//! `[[refresh]]`: things outside the app that are made from it, such as a website guide built from screenshots, and
//! that need refreshing after a change ships. Each entry is declared in `waterline.toml` with the declarations it
//! shows. An entry is listed when the change reaches one of them: the declaration changed, or it uses a changed
//! declaration at runtime. Only declared entries are listed, nothing is guessed, and nothing is run or written: the
//! entries are not screens, edges or tests, so no count changes.

use std::collections::{HashMap, HashSet, VecDeque};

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
    pub uses: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub parts: Vec<String>,
    pub made_by: Option<String>,
    pub uses: Vec<String>,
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
        if e.uses.is_empty() {
            bail!("refresh {name}: uses is empty: list the declarations it shows (file:Name or a file)");
        }
        let uses = e.uses.iter().map(|u| u.trim().trim_start_matches("./").to_string()).collect();
        out.push(Entry { name, parts: e.parts, made_by: e.made_by, uses });
    }
    Ok(out)
}

/// One declared use that the change reaches.
pub struct Reached {
    /// As written in `uses`.
    pub uses: String,
    /// The declared declaration first, the changed one last.
    pub chain: Vec<u32>,
}

pub struct Hit {
    pub entry: usize,
    pub reached: Vec<Reached>,
}

pub struct Refresh {
    pub hits: Vec<Hit>,
    /// Entry and use that names no declaration in the graph, with why.
    pub unresolved: Vec<(usize, String, String)>,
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
    let mut hits = Vec::new();
    let mut unresolved = Vec::new();
    for (i, e) in rep.cfg.refresh.iter().enumerate() {
        let mut reached = Vec::new();
        for u in &e.uses {
            match resolve(rep, u) {
                Err(why) => unresolved.push((i, u.clone(), why)),
                Ok(nodes) => {
                    if let Some(chain) = walk(rep, &nodes, &goal, &useful) {
                        reached.push(Reached { uses: u.clone(), chain });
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
                if r.chain.len() == 1 {
                    println!("    {}  {}", r.uses, rep.d("changed"));
                } else if all {
                    println!("    {}  {}", r.uses, rep.d(&format!("uses {}: {}", rep.decl_id(changed), rep.hops_text(&r.chain))));
                } else {
                    println!("    {}  {}", r.uses, rep.d(&format!("uses {}", rep.decl_id(changed))));
                }
            }
            if h.reached.len() > limit {
                println!("    {}", rep.d(&format!("+{} more (--all lists them)", h.reached.len() - limit)));
            }
        }
        for (i, u, why) in &self.unresolved {
            println!("  {}", rep.d(&format!("{}: {u} is {why}; fix [[refresh]] in waterline.toml", entries[*i].name)));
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
                        let mut v = json!({ "uses": r.uses, "changed": rep.decl_id(*r.chain.last().unwrap()) });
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
            "unresolved": self.unresolved.iter().map(|(i, u, why)| json!({ "name": entries[*i].name, "uses": u, "reason": why })).collect::<Vec<_>>(),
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
