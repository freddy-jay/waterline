//! The declarations on changed lines that are no change of their own: moved to another file word for word (`moved`), or
//! only re-exported (`passed`).

use std::collections::{BTreeMap, BTreeSet};

use waterline_core::WHOLE;

use crate::diff::Touched;
use crate::graph::Built;
use crate::moved::{self, Moved};
use crate::passed::{self, Passed};
use crate::report::Report;
use crate::versions::Files;

#[derive(Default)]
pub struct Unchanged {
    pub moved: Moved,
    pub passed: Passed,
}

/// Finds them among the lines of a diff. `diff`: its text; `starts`: the declarations it changes.
pub fn find(rep: &Report, diff: &str, touched: &Touched, starts: &[u32]) -> Unchanged {
    let look = moved::look(rep, diff, starts);
    if look.is_empty() && passed::candidates(rep, starts).is_empty() {
        return Unchanged::default();
    }
    let files = Files::new(rep, diff, touched);
    let (now, was) = (files.now(), files.was());
    let names: Vec<&str> = touched.keys().map(String::as_str).collect();
    let moved = if look.is_empty() { Moved::default() } else { moved::find(rep, &files, &now, &was, &look, &names, starts) };
    let passed = passed::find(rep, &files, &now, &was, &moved, starts);
    let mut out = Unchanged { moved, passed };
    // `import * as x` of a new file that holds nothing else.
    let g = &rep.built.graph;
    for &n in starts.iter().filter(|&&n| g.node_name[n as usize] == WHOLE) {
        let file = g.node_file[n as usize];
        let nodes = &rep.engine.file_nodes[file as usize];
        if nodes.iter().any(|&m| out.moved.has(m)) && nodes.iter().all(|&m| m == n || out.has(m)) {
            out.moved.add_whole(n);
        }
    }
    out
}

impl Unchanged {
    pub fn has(&self, node: u32) -> bool {
        self.moved.has(node) || self.passed.has(node)
    }

    /// The note of a changed file with these of its declarations on its changed lines, and no other.
    pub fn note(&self, nodes: &[u32]) -> &'static str {
        let moved = nodes.iter().any(|&n| self.moved.has(n));
        let passed = nodes.iter().any(|&n| self.passed.has(n));
        match (moved, passed) {
            (true, true) => "moved code and re-exports only",
            (true, false) => moved::NOTE,
            _ => passed::NOTE,
        }
    }

    /// Their ids, `file:name`; for moved code also the ids it had.
    pub fn ids(&self, built: &Built) -> BTreeSet<String> {
        let g = &built.graph;
        let id = |n: u32| format!("{}:{}", g.files[g.node_file[n as usize] as usize], g.node_name[n as usize]);
        self.moved.ids().flat_map(|(was, is)| [was, is]).chain(self.passed.nodes().map(id)).collect()
    }

    pub fn text(&self, rep: &Report, all: bool) {
        self.moved.text(rep, all);
        self.passed.text(rep, all);
    }
}

/// One line per file and where its declarations are from: `src/lib/format.ts:2  priceOf  from src/lib/orders.ts`.
pub fn list<'r>(rep: &Report, title: &str, rows: impl Iterator<Item = (&'r str, Option<u32>, &'r str, &'r [String])>, all: bool) {
    let mut groups: BTreeMap<(&str, &[String]), Vec<(Option<u32>, &str)>> = BTreeMap::new();
    for (file, line, name, from) in rows {
        groups.entry((file, from)).or_default().push((line, name));
    }
    if groups.is_empty() {
        return;
    }
    let most = if all { usize::MAX } else { 12 };
    println!("\n{}", rep.b(title));
    for ((file, from), rows) in groups.iter_mut().take(most) {
        rows.sort_unstable();
        let names = if all { rows.len() } else { 6 };
        let mut shown: Vec<&str> = rows.iter().take(names).map(|r| r.1).collect();
        let more = format!("+{} more", rows.len().saturating_sub(names));
        if rows.len() > names {
            shown.push(&more);
        }
        let line = rows[0].0.map_or(String::new(), |l| format!(":{l}"));
        let from: Vec<&str> = from.iter().map(|f| rep.short(f)).collect();
        println!("  {}{line}  {}  {}", rep.short(file), shown.join(", "), rep.d(&format!("from {}", from.join(", "))));
    }
    if groups.len() > most {
        println!("  {}", rep.d(&format!("+{} more lines (--all prints each)", groups.len() - most)));
    }
}
