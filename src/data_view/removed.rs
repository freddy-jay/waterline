//! A change that removes something, or records that it was removed: what can bring it back. Another device still has the
//! item and saves its own copy, and Undo saves it again. A test on one device that only removes sees neither. For
//! `--test-plan`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::out::{name, place, some};
use super::same::Change;
use super::{Data, Views};
use crate::actions::state::StateKeys;
use crate::report::Report;
use crate::system::sql::{Kind, op};
use crate::system::Role;
use crate::test_plan;

/// Names of a removal: `removeLine`, `deleted_at`, `leftOut`.
const REMOVES: [&str; 8] = ["remove", "delete", "leftout", "tombstone", "archive", "discard", "trash", "takenout"];
/// Names of what takes one back.
const BACK: [&str; 5] = ["undo", "restore", "undelete", "unarchive", "putback"];
/// How many calls may stand between Undo and the save.
const UP: u32 = 2;
const FIRST: usize = 3;

/// One table or store that something is removed from.
pub struct Removed {
    data: Data,
    /// The changed declarations: id and name.
    by: BTreeSet<(String, String)>,
    /// The new columns that record it.
    columns: Vec<String>,
    /// What saves it again by its name: Undo.
    back: Vec<u32>,
    /// The other code that puts rows in, or for a store or a removal kept in a column, saves to it.
    saves: Vec<u32>,
}

pub struct Removals {
    pub list: Vec<Removed>,
    /// Something in the app is called Undo.
    undo: bool,
}

/// Whether a name has one of `words` at the start of a word, `_` and capitals aside.
fn says(name: &str, words: &[&str]) -> bool {
    let mut low = String::new();
    let mut starts = Vec::new();
    let mut before = ' ';
    for c in name.chars() {
        if c.is_alphanumeric() {
            starts.push(!before.is_alphanumeric() || c.is_uppercase() && !before.is_uppercase());
            low.push(c.to_ascii_lowercase());
        }
        before = c;
    }
    low.is_ascii() && words.iter().any(|w| low.match_indices(w).any(|(i, _)| starts[i]))
}

fn meets(a: &StateKeys, b: &StateKeys) -> bool {
    a.any || b.any || !a.named.is_disjoint(&b.named)
}

/// `saved`: the tables that each change saves.
pub(super) fn find(views: &mut Views, changes: &[Change], saved: &[BTreeMap<u32, u8>]) -> Removals {
    let rep = views.rep;
    let sys = rep.built.system.as_ref();
    let mut found: BTreeMap<Data, Removed> = BTreeMap::new();
    let mut own: BTreeMap<Data, BTreeSet<u32>> = BTreeMap::new();
    let mut keys: BTreeMap<u32, StateKeys> = BTreeMap::new();
    for (c, saved) in changes.iter().zip(saved) {
        let label = c.action.as_deref().unwrap_or(views.name(c.node));
        let named = says(label.split('(').next().unwrap_or(label), &REMOVES);
        let mut add = |data: Data, column: Option<String>| {
            let r = found.entry(data.clone()).or_insert_with(|| Removed { data: data.clone(), by: BTreeSet::new(), columns: Vec::new(), back: Vec::new(), saves: Vec::new() });
            let action = c.action.as_ref().map_or(String::new(), |a| format!(".{a}"));
            r.by.insert((format!("{}{action}", rep.decl_id(c.node)), format!("{}{action}", name(rep, c.node))));
            r.columns.extend(column);
            own.entry(data).or_default().insert(c.node);
        };
        for &p in &c.parts {
            let Some(i) = sys.and_then(|s| s.info.get(&p)).filter(|i| i.kind == Kind::Column && i.role == Role::Def) else { continue };
            if says(i.key.rsplit('.').next().unwrap_or(&i.key), &REMOVES) {
                add(Data::Table(c.node), Some(i.key.clone()));
            }
        }
        if c.action.is_none() {
            for (&t, &ops) in saved {
                // Deleting and adding again is how a save replaces a list.
                if ops & op::DELETE != 0 && ops & op::INSERT == 0 || named && ops & op::UPDATE != 0 {
                    add(Data::Table(t), None);
                }
            }
        }
        if named {
            for (s, k) in views.results.stores_written(c.node, c.action.as_deref()) {
                if views.kept(s).is_some() {
                    add(Data::Store(s), None);
                    keys.entry(s).or_default().add(&k);
                }
            }
        }
    }
    let undo = !found.is_empty() && rep.built.graph.node_name.iter().any(|n| says(n, &BACK[..1]));
    for (data, r) in &mut found {
        let own = &own[data];
        let savers: Vec<(u32, bool)> = match data {
            &Data::Table(t) => views.table_savers(t).into_iter().map(|(n, ops)| (n, ops & if r.columns.is_empty() { op::INSERT } else { op::INSERT | op::UPDATE } != 0)).collect(),
            &Data::Store(s) => views.results.of_store(s).writes.into_iter().filter(|w| !w.keys.is_empty() && meets(&w.keys, &keys[&s])).map(|w| (w.node, true)).collect(),
            _ => continue,
        };
        // From each save up to what calls it: Undo is often a few lines in the code of the button.
        let (mut seen, mut level): (BTreeSet<u32>, Vec<u32>) = (savers.iter().map(|s| s.0).collect(), savers.iter().map(|s| s.0).collect());
        for _ in 0..UP {
            level = level.iter().flat_map(|&n| views.users[n as usize].iter().copied()).filter(|&u| seen.insert(u)).collect();
        }
        let app = |n: u32| !own.contains(&n) && !test_plan::in_tests(views.file(n));
        r.back = seen.into_iter().filter(|&n| app(n) && says(views.name(n), &BACK)).collect();
        r.saves = savers.into_iter().filter(|&(n, adds)| adds && app(n) && !r.back.contains(&n)).map(|s| s.0).collect();
        r.back.sort_by_key(|&n| rep.decl_id(n));
    }
    // What the database works out for itself: no device holds a copy that it saves.
    found.retain(|data, r| own[data].iter().chain(&r.back).chain(&r.saves).any(|&n| !views.is_sql(n)) || !r.columns.is_empty());
    Removals { list: found.into_values().collect(), undo }
}

pub fn text(rep: &Report, r: &Removals, all: bool) {
    if r.list.is_empty() {
        return;
    }
    let first = if all { usize::MAX } else { FIRST };
    let at = |list: &[u32]| some(list.iter().map(|&n| format!("{} ({})", name(rep, n), place(rep, n, rep.line_of(n)))).collect(), first);
    println!("  Removes something");
    for x in r.list.iter().take(first) {
        let by = if x.columns.is_empty() { some(x.by.iter().map(|b| b.1.clone()).collect(), first) } else { some(x.columns.clone(), first) };
        println!("    {}  by {by}", rep.b(&format!("{} {}", x.data.kind(), x.data.name(rep))));
        if !x.back.is_empty() {
            println!("      put back by {}", at(&x.back));
        }
        if !x.saves.is_empty() {
            let head = if x.columns.is_empty() && matches!(x.data, Data::Table(_)) { "added" } else { "saved" };
            println!("      {head} by {}", at(&x.saves));
        }
    }
    if r.list.len() > first {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", r.list.len() - first)));
    }
    let undo = if r.undo || r.list.iter().any(|x| !x.back.is_empty()) { " When it is undone, does it come back everywhere?" } else { "" };
    println!("    Does it stay removed when another device still has it and saves?{undo}");
}

pub fn json(rep: &Report, r: &Removals) -> Value {
    let ids = |l: &[u32]| l.iter().map(|&n| json!({ "id": rep.decl_id(n), "line": rep.line_of(n) })).collect::<Vec<_>>();
    let one = |x: &Removed| json!({ "kind": x.data.kind(), "name": x.data.name(rep), "changed": x.by.iter().map(|b| &b.0).collect::<Vec<_>>(), "columns": x.columns, "put_back_by": ids(&x.back), "saved_by": ids(&x.saves) });
    r.list.iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_a_removal() {
        for n in ["removeLine", "deleted_at", "left_out", "leftOut", "withoutLeftOut", "ordersDeleted", "is_archived"] {
            assert!(says(n, &REMOVES), "{n}");
        }
        for n in ["undeletedCount", "orders", "leftOver"] {
            assert!(!says(n, &REMOVES), "{n}");
        }
        assert!(says("useUndoToast", &BACK) && !says("foundOrders", &BACK));
    }
}
