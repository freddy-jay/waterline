//! A store that `persist` keeps on the device, when the change may give what it saves another shape: after an update, the
//! app loads what an older version saved.
//!
//! A change inside its actions alone is left out: that is code, and an old copy holds none. So a new shape that only an
//! action writes, with no change to the state it starts with or to its type, is not seen. A store that the change itself
//! adds, or starts to keep, has no old copies.

use std::collections::BTreeSet;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use serde_json::{Value, json};

use super::Item;
use crate::diff::{self, Touched};
use crate::persisted::{self, Kept};
use crate::report::Report;

/// `types`: the changed types. `touched` and `diff`: the changed lines, and the commit and the text of the diff, when the
/// change comes from one.
pub fn find(rep: &Report, items: &[Item], types: &[u32], touched: Option<&Touched>, diff: Option<(&str, &str)>) -> Vec<(u32, Kept)> {
    let makes = |n: &u32| crate::actions::makes_store(rep, *n);
    let mut stores: BTreeSet<u32> = items.iter().filter(|i| i.action.is_none()).map(|i| i.node).filter(makes).collect();
    let types: HashSet<u32> = types.iter().copied().filter(|&n| changes_data(rep, n, touched)).collect();
    if !types.is_empty() {
        let all = (0..rep.built.graph.node_name.len() as u32).filter(makes);
        stores.extend(all.filter(|&n| !crate::config::is_test_file(rep.file(rep.built.graph.node_file[n as usize])) && has_type(rep, n, &types)));
    }
    let mut out: Vec<(u32, Kept)> = persisted::find(rep, &stores.into_iter().collect::<Vec<_>>()).into_iter().collect();
    if let (Some(touched), Some((since, text)), false) = (touched, diff, out.is_empty()) {
        let before = Before::new(rep, touched, since, text, &out);
        out.retain(|(n, k)| !before.is_new(rep, touched, *n, k));
    }
    out.sort_by_key(|k| rep.decl_id(k.0));
    out
}

/// What the diff removes and adds, and the files of the stores as they were.
struct Before {
    removed: String,
    added: String,
    files: HashMap<String, String>,
}

impl Before {
    fn new(rep: &Report, touched: &Touched, since: &str, diff: &str, stores: &[(u32, Kept)]) -> Before {
        let lines = |sign: char| diff.lines().filter_map(|l| l.strip_prefix(sign)).collect::<Vec<_>>().join("\n");
        let mut added = lines('+');
        // A file that git does not know yet is not in the diff.
        for (f, _) in touched.iter().filter(|t| t.1.is_none()) {
            added.push('\n');
            added += &std::fs::read_to_string(rep.cfg.root.join(f)).unwrap_or_default();
        }
        let of: BTreeSet<&str> = stores.iter().map(|s| rep.file(rep.built.graph.node_file[s.0 as usize])).filter(|f| touched.contains_key(*f)).collect();
        let of: Vec<&str> = of.into_iter().collect();
        let was = diff::blobs(&rep.cfg.root, since, &of).unwrap_or_default();
        let files = of.iter().zip(was).filter_map(|(f, t)| Some((f.to_string(), t?))).collect();
        Before { removed: lines('-'), added, files }
    }

    /// Whether no version before the change kept this store. When that cannot be told, it did.
    fn is_new(&self, rep: &Report, touched: &Touched, n: u32, kept: &Kept) -> bool {
        let file = rep.file(rep.built.graph.node_file[n as usize]);
        let name = rep.built.graph.node_name[n as usize].as_str();
        let Some(lines) = touched.get(file) else { return false };
        let has = |text: &str| text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).any(|w| w == name);
        if let Some(was) = self.files.get(file).filter(|t| has(t)) {
            // The store was here: it is new on the device when the file only now says `persist`.
            let now = std::fs::read_to_string(rep.cfg.root.join(file)).unwrap_or_default();
            return now.contains("persist") && !was.contains("persist");
        }
        let written = lines.as_ref().is_none_or(|l| rep.line_of(n).is_some_and(|at| l.contains(&at)));
        // Moved here, or renamed: something of it is gone from elsewhere, or the name on the device was there before.
        let says = |text: &str, key: &str| ['\'', '"', '`'].iter().any(|q| text.contains(&format!("{q}{key}")));
        written && !has(&self.removed) && kept.keys.iter().all(|k| says(&self.added, &k.head) && !says(&self.removed, &k.head))
    }
}

/// Whether a changed line of a type can be about data: `add: (id: string) => void` is an action.
fn changes_data(rep: &Report, n: u32, touched: Option<&Touched>) -> bool {
    let g = &rep.built.graph;
    let file = rep.file(g.node_file[n as usize]);
    // Named by hand, or in a new file: all of it.
    let Some(Some(lines)) = touched.and_then(|t| t.get(file)) else { return true };
    let of: Vec<_> = rep.built.ranges.get(file).into_iter().flatten().filter(|r| r.0 == g.node_name[n as usize]).collect();
    let text = std::fs::read_to_string(rep.cfg.root.join(file)).unwrap_or_default();
    let is_data = |l: &str| !l.is_empty() && !l.contains("=>") && !l.contains('(') && !["//", "/*", "*"].iter().any(|c| l.starts_with(c));
    text.lines().zip(1u32..).any(|(l, i)| lines.contains(&i) && of.iter().any(|r| (r.1..=r.2).contains(&i)) && is_data(l.trim()))
}

/// Whether a store is made with one of `types`, itself or through other types.
fn has_type(rep: &Report, store: u32, types: &HashSet<u32>) -> bool {
    let (mut seen, mut todo) = (HashSet::from_iter([store]), vec![store]);
    while let Some(n) = todo.pop() {
        if types.contains(&n) {
            return true;
        }
        let near = rep.engine.deps(n).map(|d| d.0).filter(|d| rep.built.types.contains(d) || rep.built.reexports.contains(d));
        todo.extend(near.filter(|&d| seen.insert(d)));
    }
    false
}

pub fn text(rep: &Report, list: &[(u32, Kept)], few: usize) {
    if list.is_empty() {
        return;
    }
    println!("  Old copies of this stay on devices");
    for (n, k) in list.iter().take(few) {
        println!("    {}  kept{}  {}", rep.b(&rep.decl_id(*n)), k.place(), rep.d(k.old_copies()));
    }
    if list.len() > few {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", list.len() - few)));
    }
}

pub fn json(rep: &Report, list: &[(u32, Kept)]) -> Value {
    list.iter().map(|(n, k)| json!({ "id": rep.decl_id(*n), "on_device": k.json() })).collect()
}
