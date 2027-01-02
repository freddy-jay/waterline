//! What else touches the data a change saves: two pieces of code that both change a row are where the surprises are, and
//! each can have its own tests while no test runs the two together. For `--test-plan`.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashSet as HashSet;

use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::TYPE_ONLY;

use super::later::Later;
use super::removed::Removals;
use super::out::{name, on, place, some, urls};
use super::{Data, Screens, Views};
use crate::actions::Actions;
use crate::actions::results::late::Late;
use crate::actions::state::StateKeys;
use crate::device_storage::Does;
use crate::report::Report;
use crate::system::sql::op;

/// Other savers and readers shown, and pairs looked up in the tests, for each piece of data without `--all`.
const FIRST: usize = 5;
const FIRST_URLS: usize = 3;

/// Another declaration that saves the same data.
struct Other {
    node: u32,
    does: Vec<&'static str>,
    screens: Screens,
    /// The tests that run it together with the change; None when they were not looked up.
    together: Option<Vec<u32>>,
}

/// One piece of data that the change saves.
pub struct Same {
    data: Data,
    /// The changed declarations that save it: id, name, and what they do.
    by: Vec<(String, String, Vec<&'static str>)>,
    /// The keys they write, for a store.
    keys: BTreeSet<String>,
    savers: Vec<Other>,
    readers: Vec<(u32, Screens)>,
}

/// A changed declaration, or one action of a store.
pub struct Change {
    pub node: u32,
    pub action: Option<String>,
    /// For a database object: its changed columns, policies and triggers.
    pub parts: Vec<u32>,
}

fn words(ops: u8) -> Vec<&'static str> {
    op::SAVES.iter().filter(|(o, _)| ops & o != 0).map(|(_, w)| *w).collect()
}

/// What deletes comes first: what is gone surprises the most.
fn rank(does: &[&str]) -> usize {
    if does.contains(&"delete") || does.contains(&"remove") { 0 } else { 1 }
}

fn past(does: &[&str]) -> String {
    let one = |d: &&str| match *d {
        "insert" => "inserted",
        "update" => "updated",
        "delete" => "deleted",
        "remove" => "removed",
        _ => "written",
    };
    does.iter().map(one).collect::<Vec<_>>().join(", ")
}

/// Per test file that runs one of `changed`: which of `wanted` it runs too, past everything it mocks.
fn runs(rep: &Report, users: &[Vec<u32>], changed: &[u32], wanted: &HashSet<u32>) -> Vec<(u32, HashSet<u32>)> {
    let g = &rep.built.graph;
    let is_test: HashSet<u32> = rep.built.tests.iter().copied().collect();
    let (mut seen, mut todo, mut tests): (HashSet<u32>, Vec<u32>, BTreeSet<u32>) = (changed.iter().copied().collect(), changed.to_vec(), BTreeSet::new());
    while let Some(n) = todo.pop() {
        let f = g.node_file[n as usize];
        if is_test.contains(&f) {
            tests.insert(f);
        }
        todo.extend(users[n as usize].iter().copied().filter(|&u| seen.insert(u)));
    }
    // Only through code that leads to one of them.
    let useful = crate::test_reach::leading(wanted, users);
    let of = |t: u32| {
        let mocked: HashSet<u32> = rep.built.mocks.get(&t).into_iter().flatten().copied().collect();
        let mut seen = vec![false; g.node_name.len()];
        let mut todo = rep.engine.file_nodes[t as usize].clone();
        let mut out = HashSet::default();
        while let Some(n) = todo.pop() {
            if std::mem::replace(&mut seen[n as usize], true) || mocked.contains(&n) {
                continue;
            }
            if wanted.contains(&n) {
                out.insert(n);
            }
            todo.extend(rep.engine.deps(n).filter(|d| d.1 & TYPE_ONLY == 0 && useful.contains(&d.0)).map(|d| d.0));
        }
        (t, out)
    };
    tests.into_iter().collect::<Vec<_>>().into_par_iter().map(of).collect()
}

/// What the test plan reads from one set of views: they are slow to make.
pub struct Around {
    pub same: Vec<Same>,
    /// Queues on the device that send the same data later.
    pub later: Vec<Later>,
    pub removed: Removals,
    /// For each change, the answers in it that may come too late.
    pub late: Vec<Vec<Late>>,
}

pub fn find(rep: &Report, changes: &[Change], all: bool) -> Around {
    let (actions, files) = (Actions::default(), rep.built.graph.files.iter().cloned().collect());
    let mut views = Views::new(rep, &actions, &files);
    let whole = || changes.iter().filter(|c| c.action.is_none()).map(|c| c.node);
    let on_device = crate::device_storage::may_save(rep, whole());
    let queues = if changes.is_empty() { Vec::new() } else { super::later::stores(&mut views) };
    let any_device = on_device || !changes.is_empty() && (super::later::has_storage(rep) || super::named_queues::names_a_key(rep));
    let mut device = Vec::new();
    rayon::in_place_scope(|s| {
        if any_device {
            s.spawn(|_| device = crate::device_storage::uses(rep));
        }
        views.results.read_stores_of(whole(), &queues);
    });
    // What each change saves: a table with the operations, or a store with its keys.
    let tables: Vec<BTreeMap<u32, u8>> = changes.iter().map(|c| super::tables::saved(rep, c.node)).collect();
    let mut saved: BTreeMap<Data, Vec<(usize, u8, StateKeys)>> = BTreeMap::new();
    for (i, c) in changes.iter().enumerate() {
        if c.action.is_none() {
            for (&t, &ops) in &tables[i] {
                saved.entry(Data::Table(t)).or_default().push((i, ops, StateKeys::default()));
            }
        }
        for (s, keys) in views.results.stores_written(c.node, c.action.as_deref()) {
            saved.entry(Data::Store(s)).or_default().push((i, 0, keys));
        }
    }
    if any_device {
        views.keep_device(device);
    }
    if on_device {
        for u in views.device().iter().filter(|u| u.does != Does::Read) {
            for i in changes.iter().enumerate().filter(|(_, c)| c.action.is_none() && c.node == u.node).map(|c| c.0) {
                let by = saved.entry(Data::Device(u.shelf, u.key.clone())).or_default();
                if by.iter().all(|b| b.0 != i) {
                    by.push((i, 0, StateKeys::default()));
                }
            }
        }
    }
    let first = if all { usize::MAX } else { FIRST };
    let (mut out, mut owners): (Vec<Same>, Vec<BTreeSet<u32>>) = Default::default();
    for (data, by) in saved {
        let own: BTreeSet<u32> = by.iter().map(|b| changes[b.0].node).collect();
        let mut keys = StateKeys::default();
        by.iter().for_each(|b| keys.add(&b.2));
        let (savers, readers): (Vec<(u32, Vec<&'static str>)>, Vec<u32>) = match data {
            Data::Table(t) => {
                // A database function that the change calls to save is not other code.
                let through: HashSet<u32> = own.iter().flat_map(|&n| super::tables::through(rep, n)).collect();
                let savers = views.table_savers(t).into_iter().filter(|(n, _)| !own.contains(n) && !through.contains(n)).map(|(n, a)| (n, words(a))).collect();
                (savers, views.table_readers(t))
            }
            Data::Store(s) => {
                let used = views.results.of_store(s);
                let meets = |k: &StateKeys| k.any || keys.any || !k.named.is_disjoint(&keys.named);
                let changed: BTreeSet<&str> = by.iter().filter_map(|b| changes[b.0].action.as_deref()).map(|a| a.rsplit('.').next().unwrap_or(a)).collect();
                // What only calls the changed action runs the change itself.
                let runs = |w: &crate::actions::results::StoreWrite| !w.actions.is_empty() && w.actions.iter().all(|a| changed.contains(a.as_str()));
                let savers = used.writes.iter().filter(|w| !w.keys.is_empty() && meets(&w.keys) && !runs(w)).map(|w| (w.node, vec!["write"])).collect();
                (savers, used.reads.iter().filter(|r| meets(&r.keys)).map(|r| r.node).collect())
            }
            Data::Device(shelf, ref key) => {
                let mut savers: BTreeMap<u32, BTreeSet<Does>> = BTreeMap::new();
                for u in views.device_uses(shelf, key, true) {
                    savers.entry(u.node).or_default().insert(u.does);
                }
                (savers.into_iter().map(|(n, does)| (n, does.into_iter().map(Does::word).collect())).collect(), views.device_uses(shelf, key, false).iter().map(|u| u.node).collect())
            }
            Data::Query(_) | Data::Context(_) => continue,
        };
        let mut savers: Vec<_> = savers.into_iter().filter(|(n, _)| !own.contains(n) && !views.is_test(*n)).collect();
        savers.sort_by_key(|(n, does)| (rank(does), views.is_sql(*n)));
        // A store has many savers, and none deletes. Those that run without a tap are the ones nobody thinks of.
        if let Data::Store(s) = data
            && savers.len() > FIRST
        {
            let mut alone: HashSet<u32> = HashSet::default();
            let mut writes = views.results.of_store(s).writes;
            writes.retain(|w| savers.iter().any(|(n, _)| *n == w.node));
            for several in writes.chunks(super::at_once()) {
                if alone.len() >= FIRST {
                    break;
                }
                views.read_ahead(several.iter().map(|w| (w.node, views.words_of(s, w))).collect());
                for w in several {
                    if alone.len() < FIRST && views.store_starts(s, w, true).iter().any(|s| s.cause.is_alone()) {
                        alone.insert(w.node);
                    }
                }
            }
            savers.sort_by_key(|(n, _)| !alone.contains(n));
        }
        let mut readers: Vec<u32> = readers.into_iter().filter(|n| !own.contains(n) && !views.is_test(*n)).collect();
        readers.sort_unstable();
        readers.dedup();
        if savers.is_empty() && readers.is_empty() {
            continue;
        }
        views.find_all_screens(savers.iter().map(|s| s.0).chain(readers.iter().copied()));
        let savers = savers
            .into_iter()
            .enumerate()
            .map(|(i, (node, does))| Other { node, does, screens: views.screens(node), together: (i < first).then(Vec::new) })
            .collect();
        let by = by
            .iter()
            .map(|(i, ops, _)| {
                let c = &changes[*i];
                let does = match &data {
                    Data::Device(s, k) => views.device_uses(*s, k, true).iter().filter(|u| u.node == c.node).map(|u| u.does).collect::<BTreeSet<_>>().into_iter().map(Does::word).collect(),
                    Data::Store(_) => vec!["write"],
                    _ => words(*ops),
                };
                let action = c.action.as_ref().map_or(String::new(), |a| format!(".{a}"));
                (format!("{}{action}", rep.decl_id(c.node)), format!("{}{action}", name(rep, c.node)), does)
            })
            .collect();
        let keys = if keys.any { BTreeSet::from(["*".to_string()]) } else { keys.named };
        let readers = readers.into_iter().map(|n| (n, views.screens(n))).collect();
        owners.push(own);
        out.push(Same { data, by, keys, savers, readers });
    }
    // One walk of each test answers for every pair.
    let changed: Vec<u32> = owners.iter().flatten().copied().collect::<BTreeSet<_>>().into_iter().collect();
    let wanted = out.iter().flat_map(|s| &s.savers).filter(|o| o.together.is_some()).map(|o| o.node).chain(changed.iter().copied()).collect();
    let runs = runs(rep, &views.users, &changed, &wanted);
    for (s, own) in out.iter_mut().zip(&owners) {
        for o in &mut s.savers {
            if let Some(t) = &mut o.together {
                t.extend(runs.iter().filter(|(_, r)| r.contains(&o.node) && own.iter().any(|n| r.contains(n))).map(|r| r.0));
            }
        }
    }
    let later = super::later::find(&mut views, changes, &tables, &queues);
    let removed = super::removed::find(&mut views, changes, &tables);
    let late = views.results.late(&changes.iter().map(|c| (c.node, c.action.clone())).collect::<Vec<_>>());
    Around { same: out, later, removed, late }
}

/// `  on /orders, in 1 shared layout`
fn shown(rep: &Report, s: &Screens, first: usize) -> String {
    let on = on(rep, s, first);
    if on.is_empty() { on } else { format!("  {on}") }
}

pub fn text(rep: &Report, list: &[Same], all: bool) {
    if list.is_empty() {
        return;
    }
    let (first, first_urls) = if all { (usize::MAX, usize::MAX) } else { (FIRST, FIRST_URLS) };
    println!("\n{}", rep.b("Same data"));
    for s in list.iter().take(first) {
        let does = |d: &Vec<&str>| d.iter().map(|d| format!("{d}s")).collect::<Vec<_>>().join(", ");
        let by: Vec<String> = s.by.iter().map(|b| format!("{} {}", b.1, does(&b.2))).collect();
        let keys = if s.keys.is_empty() { String::new() } else { format!(": {}", some(s.keys.iter().cloned().collect(), first)) };
        println!("  {}  {}", rep.b(&format!("{} {}{keys}", s.data.kind(), s.data.name(rep))), some(by, first));
        let row = |head: &str, n: u32, screens: &Screens| {
            println!("    {head} by  {}  {}{}", name(rep, n), rep.d(&place(rep, n, rep.line_of(n))), shown(rep, screens, first_urls));
        };
        s.savers.iter().take(first).for_each(|o| row(&past(&o.does), o.node, &o.screens));
        let more = s.savers.len().saturating_sub(first);
        if more > 0 {
            println!("    {}", rep.d(&format!("+{more} more that save it (--all lists them)")));
        }
        s.readers.iter().take(first).for_each(|(n, screens)| row("read", *n, screens));
        let more = s.readers.len().saturating_sub(first);
        if more > 0 {
            println!("    {}", rep.d(&format!("+{more} more that read it (--all lists them)")));
        }
        let apart: Vec<String> = s.savers.iter().filter(|o| o.together.as_ref().is_some_and(Vec::is_empty)).map(|o| name(rep, o.node).to_string()).collect();
        if !apart.is_empty() {
            let own = s.by.iter().map(|b| b.1.as_str()).collect::<Vec<_>>().join(" or ");
            println!("    {}", rep.b(&format!("no test runs {own} together with {}", some(apart, first))));
        }
    }
    if list.len() > first {
        println!("  {}", rep.d(&format!("+{} more (--all lists them)", list.len() - first)));
    }
}

pub fn json(rep: &Report, list: &[Same]) -> Value {
    let one = |s: &Same| {
        json!({
            "kind": s.data.kind(),
            "name": s.data.name(rep),
            "keys": s.keys,
            "changed": s.by.iter().map(|b| json!({ "id": b.0, "does": b.2 })).collect::<Vec<_>>(),
            "saved_by": s.savers.iter().map(|o| json!({
                "id": rep.decl_id(o.node),
                "line": rep.line_of(o.node),
                "does": o.does,
                "screens": urls(rep, &o.screens.list),
                "tests_with_both": o.together.as_ref().map(|t| t.iter().map(|&f| rep.file(f)).collect::<Vec<_>>()),
            })).collect::<Vec<_>>(),
            "read_by": s.readers.iter().map(|(n, x)| json!({ "id": rep.decl_id(*n), "line": rep.line_of(*n), "screens": urls(rep, &x.list) })).collect::<Vec<_>>(),
        })
    };
    list.iter().map(one).collect()
}
