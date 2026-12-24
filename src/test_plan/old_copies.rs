//! A store that `persist` keeps on the device, when the change may give what it saves another shape: after an update, the
//! app loads what an older version saved.
//!
//! A change inside its actions alone is left out: that is code, and an old copy holds none. So a new shape that only an
//! action writes, with no change to the state it starts with or to its type, is not seen.

use std::collections::{BTreeSet, HashSet};

use serde_json::{Value, json};

use super::Item;
use crate::diff::Touched;
use crate::persisted::{self, Kept};
use crate::report::Report;

/// `types`: the changed types. `touched`: the changed lines, when the change comes from a diff.
pub fn find(rep: &Report, items: &[Item], types: &[u32], touched: Option<&Touched>) -> Vec<(u32, Kept)> {
    let makes = |n: &u32| crate::actions::makes_store(rep, *n);
    let mut stores: BTreeSet<u32> = items.iter().filter(|i| i.action.is_none()).map(|i| i.node).filter(makes).collect();
    let types: HashSet<u32> = types.iter().copied().filter(|&n| changes_data(rep, n, touched)).collect();
    if !types.is_empty() {
        let all = (0..rep.built.graph.node_name.len() as u32).filter(makes);
        stores.extend(all.filter(|&n| !crate::config::is_test_file(rep.file(rep.built.graph.node_file[n as usize])) && has_type(rep, n, &types)));
    }
    let mut out: Vec<(u32, Kept)> = persisted::find(rep, &stores.into_iter().collect::<Vec<_>>()).into_iter().collect();
    out.sort_by_key(|k| rep.decl_id(k.0));
    out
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
    let (mut seen, mut todo) = (HashSet::from([store]), vec![store]);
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
