//! A store as a way data takes: `pull()` loads the orders and puts them in a store, and another screen shows the store.
//! The graph only goes from `pull` to the screens that run it.
//!
//! Inferred, not proven: what the change gives is followed through functions to the key it is written to
//! (`actions::carry`), and a component reads that key. What the change writes to a store itself counts whole.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::Timing;

use crate::actions::Actions;
use crate::actions::carry::Word;
use crate::actions::results::{Results, StoreRead};
use crate::actions::state::StateKeys;
use crate::report::Report;
use crate::system::Role;
use crate::system::sql::{Kind, op};

/// How many calls away from the change a store may be filled.
const DEPTH: u32 = 3;
/// A function that writes to more stores than this, such as one that clears the app on sign out, is left out.
const WIDE: usize = 3;
const FIRST: usize = 6;
const FIRST_COMPACT: usize = 10;

/// One store that gets something from the change.
struct Fill {
    store: u32,
    /// Who writes it, and the action it is when that is the store itself.
    by: u32,
    action: Option<String>,
    keys: StateKeys,
    calls: u32,
    /// Each screen with the declaration that reads one of the keys on it.
    screens: Vec<(u32, u32)>,
}

#[derive(Default)]
pub struct Shown(Vec<Fill>);

struct Walk<'r> {
    rep: &'r Report<'r>,
    users: Vec<Vec<u32>>,
}

impl Walk<'_> {
    fn name(&self, n: u32) -> &str {
        &self.rep.built.graph.node_name[n as usize]
    }

    fn in_database(&self, n: u32) -> bool {
        self.rep.built.system.as_ref().is_some_and(|s| s.info.contains_key(&n))
    }

    /// What stands for a declaration in the code that uses it.
    fn word(&self, n: u32) -> Word {
        match self.rep.built.system.as_ref().and_then(|s| s.info.get(&n)) {
            Some(i) => Word::Text(i.key.split('/').next().unwrap_or(&i.key).rsplit('.').next().unwrap_or_default().to_string()),
            None => Word::Name(self.name(n).to_string()),
        }
    }

    fn is_test(&self, n: u32) -> bool {
        crate::config::is_test_file(self.rep.file(self.rep.built.graph.node_file[n as usize]))
    }

    /// It hands on all that is behind it, without a call in the code: a table, a view, a re-export.
    fn passes(&self, n: u32) -> bool {
        let info = self.rep.built.system.as_ref().and_then(|s| s.info.get(&n));
        info.is_some_and(|i| i.role == Role::Def && matches!(i.kind, Kind::Table | Kind::View | Kind::Column | Kind::Function)) || self.rep.built.reexports.contains(&n)
    }

    /// A component gives nothing to what draws it.
    fn is_function(&self, n: u32) -> bool {
        let name = self.name(n);
        name.starts_with(|c: char| c.is_lowercase()) && name != "default" && !crate::actions::makes_store(self.rep, n)
    }

    /// `from` only saves to the table `n`: nothing comes back.
    fn only_saves(&self, from: u32, n: u32) -> bool {
        self.rep.built.system.as_ref().and_then(|s| s.access.get(&(from, n))).is_some_and(|a| a & op::READ == 0)
    }
}

pub fn find(rep: &Report, starts: &[u32]) -> Shown {
    let mut out = Shown::default();
    let any = (0..rep.built.graph.node_name.len() as u32).any(|n| crate::actions::makes_store(rep, n));
    if starts.is_empty() || !any {
        return out;
    }
    let (actions, files) = (Actions::default(), rep.built.graph.files.iter().cloned().collect());
    let mut results = Results::new(rep, &actions, &files);
    let walk = Walk { rep, users: crate::test_reach::users(rep) };
    let mut fills: Vec<Fill> = Vec::new();
    let mut seen: HashSet<u32> = starts.iter().copied().collect();
    // Each with what stands for the data in the code that uses it, and how many calls away it is.
    let mut todo: VecDeque<(u32, Word, u32)> = VecDeque::new();
    let next = |n: u32, word: Word, calls: u32, seen: &mut HashSet<u32>, todo: &mut VecDeque<(u32, Word, u32)>| {
        if calls <= DEPTH {
            let users = walk.users[n as usize].iter().copied().filter(|&u| !walk.is_test(u) && !walk.only_saves(u, n) && seen.insert(u));
            todo.extend(users.map(|u| (u, word.clone(), calls)));
        }
    };
    for &n in starts {
        if walk.passes(n) {
            next(n, walk.word(n), 1, &mut seen, &mut todo);
        } else if walk.is_function(n) {
            let written = results.stores_written(n, None);
            if written.len() <= WIDE {
                fills.extend(written.into_iter().map(|(store, keys)| Fill { store, by: n, action: None, keys, calls: 0, screens: Vec::new() }));
            }
            next(n, walk.word(n), 1, &mut seen, &mut todo);
        }
    }
    // The functions that are called with the data.
    let mut given: HashSet<(u32, Word)> = HashSet::default();
    while !todo.is_empty() {
        let mut code: Vec<(u32, Word)> = Vec::new();
        let mut far: Vec<u32> = Vec::new();
        while let Some((n, word, calls)) = todo.pop_front() {
            if walk.passes(n) {
                next(n, walk.word(n), calls, &mut seen, &mut todo);
            } else if !walk.in_database(n) {
                code.push((n, word));
                far.push(calls);
            }
        }
        for (((n, word), calls), found) in code.iter().zip(far).zip(results.all_filled(&code)) {
            let n = *n;
            fills.extend(found.keys.iter().cloned().map(|(store, action, keys)| Fill { store, by: n, action, keys, calls, screens: Vec::new() }));
            if calls < DEPTH {
                todo.extend(found.handed.iter().filter(|&h| !starts.contains(&h.0) && given.insert(h.clone())).map(|(t, word)| (*t, word.clone(), calls + 1)));
            }
            if found.returned && !word.is_given() && walk.is_function(n) {
                next(n, walk.word(n), calls + 1, &mut seen, &mut todo);
            }
        }
    }
    let reads: HashMap<u32, Vec<StoreRead>> = fills.iter().map(|f| f.store).collect::<BTreeSet<_>>().into_iter().map(|s| (s, results.of_store(s).reads)).collect();
    let shows = |f: &Fill, r: &StoreRead| r.live && r.node != f.by && (r.keys.any || f.keys.any || r.keys.named.iter().any(|k| f.keys.named.contains(k)));
    let readers: BTreeSet<u32> = fills.iter().flat_map(|f| reads[&f.store].iter().filter(|r| shows(f, r)).map(|r| r.node)).collect();
    // Per reader, each screen that draws it with the length of its chain.
    let drawn: HashMap<u32, Vec<(u32, usize)>> = readers
        .into_par_iter()
        .map(|r| (r, rep.engine.impact(&[r]).draws.iter().filter(|h| h.timing != Timing::Later).map(|h| (h.screen, h.chain.len())).collect()))
        .collect();
    for mut f in fills {
        // Screen to: the length of its chain, the reader.
        let mut screens: BTreeMap<u32, (usize, u32)> = BTreeMap::new();
        for r in reads[&f.store].iter().filter(|r| shows(&f, r)) {
            for &(screen, chain) in &drawn[&r.node] {
                let e = screens.entry(screen).or_insert((chain, r.node));
                *e = (*e).min((chain, r.node));
            }
        }
        f.screens = screens.into_iter().map(|(s, (_, r))| (s, r)).collect();
        if !f.screens.is_empty() {
            out.0.push(f);
        }
    }
    out.0.sort_by_key(|f| (f.calls, f.store, f.by));
    out
}

impl Fill {
    fn keys(&self) -> BTreeSet<&str> {
        if self.keys.any { BTreeSet::from(["*"]) } else { self.keys.named.iter().map(String::as_str).collect() }
    }

    fn by(&self, rep: &Report) -> String {
        let id = rep.decl_id(self.by);
        self.action.as_ref().map_or(id.clone(), |a| format!("{id}.{a}"))
    }
}

impl Shown {
    pub fn json(&self, rep: &Report, compact: bool) -> Value {
        let first = if compact { FIRST_COMPACT } else { usize::MAX };
        let screen = |&(s, reader): &(u32, u32)| {
            let mut v = if compact { json!({ "url": rep.built.graph.screens[s as usize].url }) } else { json!({ "screen": rep.screen_json(s) }) };
            v["reader"] = json!(rep.decl_id(reader));
            v
        };
        let one = |f: &Fill| {
            json!({
                "id": rep.decl_id(f.store),
                "keys": f.keys(),
                "by": f.by(rep),
                "calls": f.calls,
                "screens": f.screens.iter().take(first).map(screen).collect::<Vec<_>>(),
                "screens_more": f.screens.len().saturating_sub(first),
            })
        };
        self.0.iter().map(one).collect()
    }

    pub fn text(&self, rep: &Report, all: bool) {
        if self.0.is_empty() {
            return;
        }
        let first = if all { usize::MAX } else { FIRST };
        let some = |list: Vec<String>| {
            let more = if list.len() > first { format!(" +{} more", list.len() - first) } else { String::new() };
            format!("{}{more}", list.into_iter().take(first).collect::<Vec<_>>().join(", "))
        };
        println!("\n{}", rep.b("Who shows what it puts in a store (inferred)"));
        for f in self.0.iter().take(first) {
            let store = &rep.built.graph.node_name[f.store as usize];
            println!("  {store}: {}  {}", some(f.keys().into_iter().map(String::from).collect()), rep.d(&format!("from {}", f.by(rep))));
            let mut urls: Vec<String> = Vec::new();
            for u in f.screens.iter().map(|s| rep.screen_label(s.0)) {
                if !urls.contains(&u) {
                    urls.push(u);
                }
            }
            println!("    shown on {}", some(urls));
        }
        if self.0.len() > first {
            println!("  {}", rep.d(&format!("+{} more (--all lists them)", self.0.len() - first)));
        }
    }
}
