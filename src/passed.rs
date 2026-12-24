//! Changed lines that only re-export (`export { x } from './x'`, `export * from './x'`). A name that a file did not
//! export before, or that still stands for the same declaration, changes nothing for whoever draws it: moving files
//! into folders with an `index.ts` each is no change to any screen. When the declaration itself changed, it is reported
//! at its own file, and its reach goes through every re-export anyway.
//!
//! A name that now stands for another, unchanged declaration is still a change: every importer gets something else. So
//! is one in a new file that takes the place of another for the same import.

use std::collections::BTreeSet;
use rustc_hash::FxHashSet as HashSet;

use serde_json::{Value, json};

use crate::moved::Moved;
use crate::report::Report;
use crate::versions::{Files, Tree};

/// The note of a changed file where nothing else changed.
pub const NOTE: &str = "re-exports only";

struct Row {
    file: String,
    line: Option<u32>,
    name: String,
    /// The files of the declarations behind it, or the package.
    from: Vec<String>,
}

/// The changed re-exports that are no change of their own.
#[derive(Default)]
pub struct Passed {
    nodes: HashSet<u32>,
    rows: Vec<Row>,
}

/// Finds them among `starts`, the declarations a diff changes, without the ones in `moved`.
pub fn find(rep: &Report, files: &Files, now: &Tree, was: &Tree, moved: &Moved, starts: &[u32]) -> Passed {
    let g = &rep.built.graph;
    let mut out = Passed::default();
    let started: HashSet<(&str, &str)> = starts
        .iter()
        .filter(|n| !rep.built.reexports.contains(n) && !moved.has(**n))
        .map(|&n| (rep.file(g.node_file[n as usize]), g.node_name[n as usize].as_str()))
        .collect();
    for n in candidates(rep, starts) {
        let (file, name) = (rep.file(g.node_file[n as usize]), g.node_name[n as usize].as_str());
        let Some(to) = now.origins(file, name, &mut HashSet::default()).filter(|o| !o.is_empty()) else { continue };
        let old = files.old_path(file);
        let same = || {
            let before = if was.files.contains(old) {
                was.origins(old, name, &mut HashSet::default())
            } else {
                was.replaced(old, name)
            };
            before.is_some_and(|b| b.is_empty() || moved.same(files, &b, &to))
        };
        // A changed declaration is reported at its own file.
        if to.iter().all(|(f, n)| started.contains(&(f, n))) || same() {
            out.nodes.insert(n);
            let from: BTreeSet<String> = to.into_iter().map(|o| o.0).collect();
            out.rows.push(Row { file: file.to_string(), line: rep.line_of(n), name: name.to_string(), from: from.into_iter().collect() });
        }
    }
    out.rows.sort_by(|a, b| (&a.file, a.line, &a.name).cmp(&(&b.file, b.line, &b.name)));
    out
}

/// The changed re-exports, without those of test files.
pub fn candidates(rep: &Report, starts: &[u32]) -> Vec<u32> {
    let is_test = |n: u32| rep.built.tests.contains(&rep.built.graph.node_file[n as usize]);
    starts.iter().copied().filter(|&n| rep.built.reexports.contains(&n) && !is_test(n)).collect()
}

impl Passed {
    pub fn has(&self, node: u32) -> bool {
        self.nodes.contains(&node)
    }

    pub fn nodes(&self) -> impl Iterator<Item = u32> + '_ {
        self.nodes.iter().copied()
    }

    pub fn json(&self) -> Option<Value> {
        let row = |r: &Row| json!({ "file": r.file, "line": r.line, "name": r.name, "from": r.from });
        (!self.rows.is_empty()).then(|| Value::Array(self.rows.iter().map(row).collect()))
    }

    /// One line per file and what it re-exports from.
    pub fn text(&self, rep: &Report, all: bool) {
        let rows = self.rows.iter().map(|r| (r.file.as_str(), r.line, r.name.as_str(), r.from.as_slice()));
        crate::unchanged::list(rep, "Re-exports only (no change of their own)", rows, all);
    }
}
