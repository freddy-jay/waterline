//! `--impact`: for a change anywhere (a component, an endpoint, a webhook, a job, a database function, a table or a
//! column), what could break, who would notice, how to verify it, and what it depends on. Each answer says how sure
//! it is: confirmed (every link on the way is an import, a call by exact name or a statement that names it), inferred
//! (some link was found by name only), or unknown (the reader met a call it could not follow). A test is conditional when
//! every sure way sits behind a branch (`flag ? <Badge/> : null`): it runs the change only if it makes the branch hold.

pub mod compact;
mod layouts;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use rayon::prelude::*;
use rustc_hash::FxHashSet;
use serde_json::{Value, json};
use waterline_core::{ALL, PLATFORM_BITS, TYPE_ONLY, label_platforms};

use crate::branches::{Branches, Edges, Parents};
use crate::report::Report;
use crate::system::run;
use crate::scenarios::Need;
use crate::system::sql::{Kind, op};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sure {
    Confirmed,
    /// Tests only: every link is sure, but a branch on the way decides whether the test runs the change.
    Conditional,
    Inferred,
    /// Reached only through shared state (a value in a `hubs` file, such as a store): whoever uses it may use another
    /// part of it.
    Shared,
    /// Reached through type imports only: a type check covers it, nothing runs differently.
    Types,
}

impl Sure {
    pub fn word(self) -> &'static str {
        match self {
            Sure::Confirmed => "confirmed",
            Sure::Conditional => "conditional",
            Sure::Inferred => "inferred",
            Sure::Shared => "through shared state",
            Sure::Types => "types only",
        }
    }
}

/// An entry point: a screen of the app, or one of `[system] entry` and the database's jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum At {
    Screen(u32),
    Entry(usize),
}

pub struct Hit {
    pub at: At,
    pub sure: Sure,
    /// For a change to a table or a column: what the entry point does with it (`sql::op`), over any way.
    pub does: u8,
    /// Entry point first, change last.
    pub chain: Vec<u32>,
}

pub struct Dep {
    pub node: u32,
    pub sure: Sure,
    /// Change first, this node last.
    pub chain: Vec<u32>,
}

pub struct TestHit {
    pub node: u32,
    pub sure: Sure,
    /// Test first, change last. For a mocked test: the way it would take without its mocks.
    pub chain: Vec<u32>,
    /// For a mocked test: the first node on `chain` that it mocks.
    pub mock: Option<u32>,
    /// What must hold on `chain` for the test to run the change. Not empty when `sure` is `Conditional`.
    pub needs: Vec<Need>,
}

#[derive(Default)]
pub struct Impact {
    pub hits: Vec<Hit>,
    /// The layouts it reaches: no entry points, but a break in one shows on every screen it wraps.
    pub layouts: Vec<layouts::LayoutHit>,
    /// The ones reached only through shared state (`Sure::Shared`) come last.
    pub depends: Vec<Dep>,
    pub unknown: Vec<(u32, String)>,
    /// The queries it refreshes in the query cache, and the screens that show them.
    pub refreshes: crate::query_cache::Refreshes,
    /// The contexts it gives a value to from a shared layout, and the screens that use them.
    pub contexts: crate::contexts::Shown,
    /// The stores it puts something in, and the screens that show it.
    pub fills: crate::store_fills::Shown,
    /// The keys it saves on the device, and the screens that read them.
    pub kept: crate::device_storage::Kept,
    /// The route parameters it gives to screens, and what reads them there.
    pub passes: crate::route_params::Passed,
    pub tests: Vec<TestHit>,
    /// Code tests that reach the change only through a module they mock: they never run it.
    pub mocked: Vec<TestHit>,
    /// Playwright specs that visit what the change reaches: suggestions, in no count.
    pub playwright: crate::playwright::Suggestions,
    /// Tests that `[[guard]]` rules require for this change.
    pub guards: crate::guards::Guards,
    /// The test files in the graph (code and SQL), for "N of M".
    pub test_total: usize,
}

/// Parent pointers of a breadth-first walk, `u32::MAX` for a start.
struct Walk {
    parent: HashMap<u32, u32>,
    order: Vec<u32>,
    /// It met an edge that only some platforms run.
    limited: bool,
}

impl Walk {
    /// From `nd` back to its start.
    fn chain(&self, nd: u32) -> Vec<u32> {
        let mut out = vec![nd];
        let mut x = nd;
        while let Some(&p) = self.parent.get(&x) {
            if p == u32::MAX {
                break;
            }
            out.push(p);
            x = p;
        }
        out
    }
}

/// A walk back from the change and, when it met a platform-limited edge, the same walk once per platform (web, ios,
/// android): a chain counts only when one platform runs all of it.
struct Reach {
    all: Walk,
    by_platform: Option<[(u8, Walk); 3]>,
}

impl Reach {
    /// `walk` walks over the edges that run on a platform mask.
    fn new(walk: impl Fn(u8) -> Walk) -> Self {
        let all = walk(ALL);
        let by_platform = all.limited.then(|| [1u8, 2, 4].map(|p| (p, walk(p))));
        Reach { all, by_platform }
    }

    /// The shortest chain from one of `nodes` that a platform runs from end to end: its edges and the file it starts in.
    fn chain(&self, rep: &Report, nodes: &[u32]) -> Option<Vec<u32>> {
        let first = |w: &Walk, p: u8| {
            let on = |n: u32| label_platforms(rep.engine.file_label(rep.built.graph.node_file[n as usize]).as_deref()) & p != 0;
            nodes.iter().find(|&&n| w.parent.contains_key(&n) && on(n)).map(|&n| w.chain(n))
        };
        match &self.by_platform {
            None => first(&self.all, ALL),
            Some(walks) => walks.iter().filter_map(|(p, w)| first(w, *p)).min_by_key(Vec::len),
        }
    }
}

/// Whether a walk may go on over the edge `from -> to` when `from` is not its start. Not out of shared state (a hub
/// such as a store): any user of it would look like a user of all of it. A function there that uses `to` on every call
/// is no such state: its caller uses `to` too.
fn open(rep: &Report, from: u32, to: u32) -> bool {
    !rep.engine.is_hub(from)
        || rep.built.whole.contains(&(from, to))
        || rep.built.system.as_ref().is_some_and(|s| s.whole.contains(&(from, to)))
}

struct Graph<'a> {
    rep: &'a Report<'a>,
    /// Reverse edges: (from, flags) per target.
    rev: Vec<Vec<(u32, u32)>>,
    inferred: &'a HashSet<(u32, u32)>,
    /// Edges a walk back does not take.
    cut: HashSet<(u32, u32)>,
}

impl<'a> Graph<'a> {
    fn new(rep: &'a Report<'a>, inferred: &'a HashSet<(u32, u32)>) -> Self {
        let n = rep.built.graph.node_file.len();
        let mut rev = vec![Vec::new(); n];
        for from in 0..n as u32 {
            for (to, flags) in rep.engine.deps(from) {
                rev[to as usize].push((from, flags));
            }
        }
        Graph { rep, rev, inferred, cut: HashSet::default() }
    }

    /// Back from `starts` to what depends on them. `types`: also over type-only edges. `strict`: not over inferred edges.
    fn reach(&self, starts: &[u32], types: bool, strict: bool) -> Reach {
        Reach::new(|on| self.walk_until(starts, true, types, strict, on, true, &|_| false))
    }

    /// As `reach`, through shared state too.
    fn reach_all(&self, starts: &[u32]) -> Reach {
        Reach::new(|on| self.walk_until(starts, true, false, false, on, false, &|_| false))
    }

    /// `back`: walk to what depends on the starts (else what they depend on). `types`: also over type-only edges.
    /// `strict`: not over inferred edges. `on`: only over edges that run on a platform of this mask. `hubs`: not on
    /// through shared state (see `open`). Nodes for which `stop` holds are reached and not walked on from.
    #[allow(clippy::too_many_arguments)]
    fn walk_until(&self, starts: &[u32], back: bool, types: bool, strict: bool, on: u8, hubs: bool, stop: &dyn Fn(u32) -> bool) -> Walk {
        let mut w = Walk { parent: HashMap::default(), order: Vec::new(), limited: false };
        let mut q: VecDeque<u32> = VecDeque::new();
        // Walking back: the nodes reached only over an edge that is not `open`, so not walked on from.
        let mut closed: HashSet<u32> = HashSet::default();
        for &s in starts {
            if w.parent.insert(s, u32::MAX).is_none() {
                w.order.push(s);
                q.push_back(s);
            }
        }
        while let Some(cur) = q.pop_front() {
            let start = w.parent[&cur] == u32::MAX;
            if !start && (stop(cur) || closed.contains(&cur)) {
                continue;
            }
            let next: Vec<(u32, u32)> = if back {
                self.rev[cur as usize].clone()
            } else {
                self.rep.engine.deps(cur).collect()
            };
            for (n, flags) in next {
                if !types && flags & TYPE_ONLY != 0 {
                    continue;
                }
                let e = if back { (n, cur) } else { (cur, n) };
                if strict && self.inferred.contains(&e) || back && self.cut.contains(&e) {
                    continue;
                }
                let runs_on = ((flags & PLATFORM_BITS) >> 3) as u8;
                if runs_on != 0 {
                    // Noted before the visited check: the edge may be the only way a platform has to a visited node.
                    w.limited = true;
                    if runs_on & on == 0 {
                        continue;
                    }
                }
                let seen = w.parent.contains_key(&n);
                if seen && !closed.contains(&n) {
                    continue;
                }
                let open = !hubs || open(self.rep, e.0, e.1);
                if seen {
                    // Reached before over a closed edge. An open one leads on; nothing hangs from the node yet.
                    if open {
                        closed.remove(&n);
                        w.parent.insert(n, cur);
                        q.push_back(n);
                    }
                    continue;
                }
                if !open && back {
                    closed.insert(n);
                } else if !open && !start {
                    continue; // a start in the store itself does reach what the store does
                }
                w.parent.insert(n, cur);
                w.order.push(n);
                q.push_back(n);
            }
        }
        w
    }
}

impl Graph<'_> {
    /// The shortest runtime way forward from `from` to a node of `goal`, never into `blocked` or over `cut`; with
    /// `lazy`, not over those edges (dynamic imports) or inferred ones; with `hubs`, not on through shared state
    /// (see `open`). `useful`: every node with a runtime way to `goal`, the only ones worth going to.
    fn forward(&self, from: &[u32], goal: &HashSet<u32>, useful: &FxHashSet<u32>, blocked: &HashSet<u32>, lazy: Option<&Edges>, hubs: bool, cut: &Edges) -> Option<Vec<u32>> {
        let mut parent = Parents::new(self.rep.built.graph.node_file.len());
        let mut q: VecDeque<u32> = VecDeque::new();
        for &s in from {
            if !blocked.contains(&s) && !parent.has(s) {
                parent.start(s);
                q.push_back(s);
            }
        }
        while let Some(cur) = q.pop_front() {
            if goal.contains(&cur) {
                return Some(parent.chain(cur));
            }
            for (n, flags) in self.rep.engine.deps(cur) {
                if flags & TYPE_ONLY != 0 || parent.has(n) || !useful.contains(&n) || blocked.contains(&n) || cut.contains(&(cur, n)) {
                    continue;
                }
                if lazy.is_some_and(|l| l.contains(&(cur, n)) || self.inferred.contains(&(cur, n))) {
                    continue;
                }
                if hubs && !parent.is_start(cur) && !open(self.rep, cur, n) {
                    continue;
                }
                parent.set(n, cur);
                q.push_back(n);
            }
        }
        None
    }
}

/// The nodes of an entry point.
fn nodes_of(rep: &Report, at: At) -> Vec<u32> {
    match at {
        At::Screen(si) => rep.built.graph.screens[si as usize].nodes.clone(),
        At::Entry(i) => vec![rep.built.system.as_ref().unwrap().entries[i].node],
    }
}

fn all_entries(rep: &Report) -> Vec<At> {
    let screens = (0..rep.built.graph.screens.len() as u32).map(At::Screen);
    let others = (0..rep.built.system.as_ref().map_or(0, |s| s.entries.len())).map(At::Entry);
    screens.chain(others).collect()
}

/// The best walk a node is in: strict, any runtime way, through shared state, or types.
fn sure_of(rep: &Report, nodes: &[u32], walks: [(&Reach, Sure); 4]) -> Option<(Sure, Vec<u32>)> {
    walks.into_iter().find_map(|(w, sure)| w.chain(rep, nodes).map(|c| (sure, c)))
}

/// `changed_tests`: changed code in test files. It reaches no entry point, but the tests it is in are to be run.
pub fn find(rep: &Report, starts: &[u32], changed_tests: &[u32], guards: crate::guards::Guards) -> Impact {
    // The ways that no import shows need nothing of the walks.
    let ((refreshes, (contexts, fills)), ((kept, passes), mut out)) = rayon::join(
        || rayon::join(|| crate::query_cache::find(rep, starts), || rayon::join(|| crate::contexts::find(rep, starts), || crate::store_fills::find(rep, starts))),
        || {
            rayon::join(
                || rayon::join(|| crate::device_storage::find(rep, starts), || crate::route_params::find(rep, starts)),
                || walked(rep, starts, changed_tests, guards),
            )
        },
    );
    out.unknown.extend(refreshes.unknown.iter().cloned());
    Impact { refreshes, contexts, fills, kept, passes, ..out }
}

/// What the graph tells: the entry points, the tests, and what the change depends on.
fn walked(rep: &Report, starts: &[u32], changed_tests: &[u32], guards: crate::guards::Guards) -> Impact {
    let none = HashSet::default();
    let inferred = rep.built.system.as_ref().map_or(&none, |s| &s.inferred);
    let mut g = Graph::new(rep, inferred);
    let strict = g.reach(starts, false, true);
    let any = g.reach(starts, false, false);
    let shared = g.reach_all(starts);
    let types = g.reach(starts, true, false);
    let walks = [(&strict, Sure::Confirmed), (&any, Sure::Inferred), (&shared, Sure::Shared), (&types, Sure::Types)];

    let mut hits: Vec<Hit> = all_entries(rep)
        .into_iter()
        .filter_map(|at| sure_of(rep, &nodes_of(rep, at), walks).map(|(sure, chain)| Hit { at, sure, does: 0, chain }))
        .collect();
    let layouts = layouts::find(rep, starts, walks);
    does(&mut g, starts, &mut hits);
    hits.sort_by_key(|h| (h.sure, kind_rank(rep, h.at), h.chain.len(), h.at));

    // What the change depends on: the system nodes (database, entry points) forward of it.
    // A view, column, policy or trigger is where a dependency ends: a table leads on to its policies and triggers, and
    // they are listed, not everything they read or run in turn.
    let leaf = |n: u32| {
        rep.built.system.as_ref().and_then(|s| s.info.get(&n)).is_some_and(|i| {
            i.role != crate::system::Role::Def || matches!(i.kind, Kind::View | Kind::Column | Kind::Policy | Kind::Trigger)
        })
    };
    // Not on through shared state either: a user of one value in a store does not depend on all the store reaches.
    // A table's own triggers hang on its saves.
    let saves = starts.iter().filter_map(|n| rep.built.system.as_ref()?.saves.get(n)).flatten();
    let from: Vec<u32> = starts.iter().chain(saves).copied().collect();
    let fwd_strict = g.walk_until(&from, false, false, true, ALL, true, &leaf);
    let fwd = g.walk_until(&from, false, false, false, ALL, true, &leaf);
    let fwd_shared = g.walk_until(&from, false, false, false, ALL, false, &leaf);
    let start_set: HashSet<u32> = starts.iter().copied().collect();
    let entry_nodes: HashSet<u32> = rep.built.system.iter().flat_map(|s| s.entries.iter().map(|e| e.node)).collect();
    let mut depends: Vec<Dep> = fwd_shared
        .order
        .iter()
        .copied()
        .filter(|n| !start_set.contains(n))
        .filter(|n| rep.built.system.as_ref().is_some_and(|s| s.info.contains_key(n)) || entry_nodes.contains(n))
        .map(|n| {
            let tiers = [(Sure::Confirmed, &fwd_strict), (Sure::Inferred, &fwd), (Sure::Shared, &fwd_shared)];
            let (sure, w) = tiers.into_iter().find(|(_, w)| w.parent.contains_key(&n)).unwrap();
            let mut chain = w.chain(n);
            chain.reverse();
            Dep { node: n, sure, chain }
        })
        .collect();
    depends.sort_by_key(|d| (d.sure, d.chain.len(), d.node));

    // What the readers could not follow, near the change: in it, in what reaches it, or in what it depends on.
    let near: HashSet<u32> = any.all.order.iter().chain(&fwd.order).copied().collect();
    let mut unknown: Vec<(u32, String)> = rep
        .built
        .system
        .iter()
        .flat_map(|s| s.unknown.iter())
        .filter(|(n, _)| near.contains(n))
        .cloned()
        .collect();
    unknown.sort();
    unknown.dedup();

    // Tests. SQL tests reach a change to the database as entry points do. They run in the database, so they do not run
    // changed code, even when a function they call sends a request to an endpoint. A code test is walked forward from its own code, without
    // the modules it mocks (`vi.mock`, as `--tests` classifies them): a test that reaches the change only through a
    // mock never runs it, so it is listed apart and left out of the run. A dynamic `import()` (a mock factory's
    // `await import('pkg')`) loads a whole module for other code to use: a way over one is inferred, never confirmed.
    let mut by_file: BTreeMap<u32, TestHit> = BTreeMap::new();
    let in_database = |n: &u32| rep.built.system.as_ref().is_some_and(|s| s.info.contains_key(n) || s.sql_tests.contains(n));
    let runs_sql = starts.iter().any(in_database);
    for n in rep.built.system.iter().filter(|_| runs_sql).flat_map(|s| s.sql_tests.iter().copied()) {
        if let Some((sure, chain)) = sure_of(rep, &[n], [(&strict, Sure::Confirmed), (&any, Sure::Inferred), (&shared, Sure::Shared), (&any, Sure::Inferred)]) {
            let f = rep.built.graph.node_file[n as usize];
            let better = by_file.get(&f).is_none_or(|h| (sure, chain.len()) < (h.sure, h.chain.len()));
            if better {
                by_file.insert(f, TestHit { node: n, sure, chain, mock: None, needs: Vec::new() });
            }
        }
    }
    let goal: HashSet<u32> = starts.iter().chain(changed_tests).copied().collect();
    let lazy: Edges = rep.built.graph.lazy.iter().copied().collect();
    let leads: FxHashSet<u32> = shared.all.parent.keys().copied().collect();
    let branches = Branches::new(rep, &leads, &goal);
    let users: Vec<Vec<u32>> = g.rev.iter().map(|to| to.iter().filter(|(_, flags)| flags & TYPE_ONLY == 0).map(|e| e.0).collect()).collect();
    let useful = crate::test_reach::leading(&goal, &users);
    // The way of a test that runs the change, or, as an error, one over what it mocks.
    let way = |&t: &u32| -> Option<Result<TestHit, TestHit>> {
        let own = &rep.engine.file_nodes[t as usize];
        if !own.iter().any(|n| shared.all.parent.contains_key(n) || goal.contains(n)) {
            return None;
        }
        let blocked: HashSet<u32> = rep.built.mocks.get(&t).map(|m| m.iter().copied().collect()).unwrap_or_default();
        let none = HashSet::default();
        let tiers = [(Sure::Confirmed, &blocked, true, true), (Sure::Inferred, &blocked, false, true), (Sure::Shared, &blocked, false, false)];
        let found = tiers.into_iter().find_map(|(sure, blocked, strict, hubs)| branches.way(|cut| g.forward(own, &goal, &useful, blocked, strict.then_some(&lazy), hubs, cut)).map(|w| (sure, w)));
        match found {
            Some((sure, w)) => {
                let sure = if sure == Sure::Confirmed && !w.needs.is_empty() { Sure::Conditional } else { sure };
                Some(Ok(TestHit { node: w.chain[0], sure, chain: w.chain, mock: None, needs: w.needs }))
            }
            None => {
                let chain = g.forward(own, &goal, &useful, &none, None, false, &Edges::default())?;
                let mock = chain.iter().copied().find(|n| blocked.contains(n));
                Some(Err(TestHit { node: chain[0], sure: Sure::Inferred, chain, mock, needs: Vec::new() }))
            }
        }
    };
    let ways: Vec<_> = rep.built.tests.par_iter().filter_map(|t| Some((*t, way(t)?))).collect();
    let mut mocked = Vec::new();
    for (t, way) in ways {
        match way {
            Ok(hit) => drop(by_file.insert(t, hit)),
            Err(hit) => mocked.push(hit),
        }
    }
    let mut tests: Vec<TestHit> = by_file.into_values().collect();
    tests.sort_by_key(|t| (t.sure, t.chain.len(), t.node));
    mocked.sort_by_key(|t| (t.chain.len(), t.node));
    let test_total = rep.built.tests.len() + rep.built.system.as_ref().map_or(0, |s| s.sql_tests.len());
    let confirmed = tests.iter().filter(|t| t.sure <= Sure::Inferred).map(|t| rep.file(rep.built.graph.node_file[t.node as usize]).to_string()).chain(guards.tests(rep)).collect();
    let playwright = crate::playwright::find(rep, starts, &confirmed);
    Impact { hits, layouts, depends, unknown, tests, mocked, playwright, guards, test_total, ..Default::default() }
}

/// For a change to tables or columns: which entry points read them and which save to them. The walk back is made again
/// with only the reads, and with only the saves, as its first step.
fn does(g: &mut Graph, starts: &[u32], hits: &mut [Hit]) {
    let rep = g.rep;
    let Some(s) = &rep.built.system else { return };
    let stored = |n: &u32| s.info.get(n).is_some_and(|i| i.role == crate::system::Role::Def && matches!(i.kind, Kind::Table | Kind::Column));
    if starts.is_empty() || !starts.iter().all(stored) {
        return;
    }
    for ops in [op::READ, op::SAVE] {
        let into = starts.iter().flat_map(|&t| g.rev[t as usize].iter().map(move |&(from, _)| (from, t)));
        // A column leads to its table too, but whoever uses the column has its own edge to the table.
        let column = |n: &u32| s.info.get(n).is_some_and(|i| i.kind == Kind::Column);
        g.cut = into.filter(|e| column(&e.0) || s.access.get(e).is_some_and(|a| a & ops == 0)).collect();
        let reach = g.reach(starts, false, false);
        for h in hits.iter_mut().filter(|h| h.sure <= Sure::Inferred && reach.chain(rep, &nodes_of(rep, h.at)).is_some()) {
            h.does |= ops;
        }
    }
    g.cut.clear();
}

/// `reads it`, `saves to it`, or both.
fn does_text(does: u8) -> &'static str {
    match (does & op::READ != 0, does & op::SAVE != 0) {
        (true, true) => "reads it and saves to it",
        (true, false) => "reads it",
        (false, true) => "saves to it",
        _ => "",
    }
}

/// The same for JSON: `["read", "save"]`.
fn does_json(does: u8) -> Vec<&'static str> {
    [(op::READ, "read"), (op::SAVE, "save")].into_iter().filter(|(o, _)| does & o != 0).map(|(_, w)| w).collect()
}

fn kind_rank(rep: &Report, at: At) -> u8 {
    match at {
        At::Screen(_) => 0,
        At::Entry(i) => match rep.built.system.as_ref().unwrap().entries[i].kind.as_str() {
            "webhook" => 1,
            "endpoint" => 2,
            "worker" => 3,
            _ => 4,
        },
    }
}

fn kind_of<'r>(rep: &'r Report, at: At) -> &'r str {
    match at {
        At::Screen(_) => "screen",
        At::Entry(i) => &rep.built.system.as_ref().unwrap().entries[i].kind,
    }
}

/// As `name_of`, with the tab stack of a screen whose URL is in several.
fn label_of(rep: &Report, at: At) -> String {
    match at {
        At::Screen(si) => rep.screen_label(si),
        _ => name_of(rep, at),
    }
}

fn name_of(rep: &Report, at: At) -> String {
    match at {
        At::Screen(si) => rep.built.graph.screens[si as usize].url.clone(),
        At::Entry(i) => rep.built.system.as_ref().unwrap().entries[i].name.clone(),
    }
}

/// Who would notice a break at an entry point, in a few words.
fn who(rep: &Report, at: At, callers: &[String]) -> String {
    let list = |v: &[String]| {
        let mut shown: Vec<String> = v.iter().take(4).cloned().collect();
        if v.len() > 4 {
            shown.push(format!("+{} more", v.len() - 4));
        }
        shown.join(", ")
    };
    match at {
        At::Screen(si) => format!("people who open {}", rep.built.graph.screens[si as usize].url),
        At::Entry(i) => {
            let e = &rep.built.system.as_ref().unwrap().entries[i];
            if let Some(w) = &e.who {
                return w.clone();
            }
            match e.kind.as_str() {
                "job" => format!("no one sees it run: it runs on its schedule ({}), and a failure shows only in its logs", e.schedule.as_deref().unwrap_or("?")),
                "webhook" => "the outside service that calls it".to_string(),
                _ if callers.is_empty() => "whoever calls its URL (no caller found in the code)".to_string(),
                _ => format!("its callers: {}", list(callers)),
            }
        }
    }
}

/// How to check an entry point by hand.
fn check(rep: &Report, at: At) -> String {
    match at {
        At::Screen(si) => format!("open {}", rep.built.graph.screens[si as usize].url),
        At::Entry(i) => {
            let e = &rep.built.system.as_ref().unwrap().entries[i];
            match e.kind.as_str() {
                "job" => match &e.command {
                    Some(c) => format!("run job {} once: {c}", e.name),
                    None => format!("run job {} once", e.name),
                },
                "webhook" => format!("send {} a test event", e.name),
                _ => format!("call {} with a request it handles", e.name),
            }
        }
    }
}

/// The screens, entry points and layouts that reach an entry point (its callers), by name.
fn callers(rep: &Report, g: &Graph, at: At) -> Vec<String> {
    let At::Entry(_) = at else { return Vec::new() };
    let w = g.reach(&nodes_of(rep, at), false, false);
    let all = &rep.built.graph.layouts;
    let layouts = (0..all.len() as u32).filter(|&l| w.chain(rep, &[all[l as usize].node]).is_some_and(|c| layouts::is_own(rep, &c)));
    all_entries(rep)
        .into_iter()
        .filter(|&o| o != at && w.chain(rep, &nodes_of(rep, o)).is_some())
        .map(|o| name_of(rep, o))
        .chain(layouts.map(|l| layouts::file(rep, l).to_string()))
        .collect()
}

/// The roles of the policies a chain passes through (`authenticated`, `anon`).
fn roles(rep: &Report, chain: &[u32]) -> Vec<String> {
    let Some(s) = &rep.built.system else { return Vec::new() };
    let mut out: BTreeSet<String> = BTreeSet::new();
    for n in chain {
        if let Some(i) = s.info.get(n)
            && i.kind == Kind::Policy
        {
            out.extend(i.roles.iter().cloned());
        }
    }
    out.into_iter().collect()
}

/// A system node for people: `save_order()  supabase/migrations/x.sql:12`.
fn node_text(rep: &Report, n: u32) -> String {
    let g = &rep.built.graph;
    let f = rep.file(g.node_file[n as usize]);
    match rep.line_of(n) {
        Some(l) => format!("{}  {}", g.node_name[n as usize], rep.d(&format!("{f}:{l}"))),
        None => format!("{}  {}", g.node_name[n as usize], rep.d(f)),
    }
}

/// The shared state a chain goes through: `via lib/store.ts:useStore`. Not a function there that always leads on.
fn via_hub(rep: &Report, chain: &[u32]) -> String {
    let state = chain.windows(2).skip(1).find(|e| !open(rep, e[0], e[1])).map(|e| e[0]);
    let hub = state.or_else(|| chain.iter().copied().find(|&n| rep.engine.is_hub(n)));
    format!("via {}", hub.map_or(String::new(), |n| rep.decl_id(n)))
}

/// The commands for tests that reach the change: `[system.run]`, and Playwright's own for its specs. (command, files
/// from the repo root).
fn commands(rep: &Report, files: Vec<String>) -> Vec<(String, Vec<String>)> {
    let (specs, files) = crate::playwright::split(rep.cfg, files);
    let mut out: Vec<(String, Vec<String>)> = run::commands(rep.cfg, &files).0.into_iter().map(|c| (c.line, c.files)).collect();
    out.extend(crate::playwright::commands(rep.cfg, &specs).into_iter().map(|r| {
        let files = r.files.iter().map(|f| crate::resolve::join(&r.dir, f)).collect();
        (r.command, files)
    }));
    out
}

/// The files of `tests`, then the ones guards require, each once.
fn to_run<'a>(rep: &Report, imp: &Impact, tests: impl Iterator<Item = &'a TestHit>) -> Vec<String> {
    let mut files: Vec<String> = tests.map(|t| rep.file(rep.built.graph.node_file[t.node as usize]).to_string()).collect();
    for f in imp.guards.tests(rep) {
        if !files.contains(&f) {
            files.push(f);
        }
    }
    files
}

pub fn text(rep: &Report, label: &str, imp: &Impact, all: bool, actions: (&crate::actions::Actions, &[u32])) {
    let none = HashSet::default();
    let inferred = rep.built.system.as_ref().map_or(&none, |s| &s.inferred);
    let g = Graph::new(rep, inferred);
    let limit = if all { usize::MAX } else { 12 };
    println!("{}", rep.b(&format!("Impact · {label}")));

    let runs: Vec<&Hit> = imp.hits.iter().filter(|h| h.sure <= Sure::Inferred).collect();
    let shared: Vec<&Hit> = imp.hits.iter().filter(|h| h.sure == Sure::Shared).collect();
    let typed = imp.hits.iter().filter(|h| h.sure == Sure::Types).count();
    let count = |s: Sure| runs.iter().filter(|h| h.sure == s).count();
    let wrapping = layouts::running(&imp.layouts);
    let mut also = layouts::headline(&imp.layouts);
    if !shared.is_empty() {
        also.push(format!("{} more only through shared state", shared.len()));
    }
    if typed > 0 {
        also.push(format!("{typed} more through types only"));
    }
    println!(
        "\n{}",
        rep.b(&format!(
            "What could break: {} entry points ({} confirmed, {} inferred){}",
            runs.len(),
            count(Sure::Confirmed),
            count(Sure::Inferred),
            if also.is_empty() { String::new() } else { format!("; {}", also.join(", ")) }
        ))
    );
    if runs.is_empty() && wrapping.is_empty() {
        println!("  {}", rep.d("nothing that runs reaches it"));
    }
    let mut by_kind: BTreeMap<(u8, String), Vec<&Hit>> = BTreeMap::new();
    for h in &runs {
        by_kind.entry((kind_rank(rep, h.at), kind_of(rep, h.at).to_string())).or_default().push(h);
    }
    for ((_, kind), list) in &by_kind {
        println!("  {} {}", rep.b(&format!("{kind}s:")), list.len());
        for h in list.iter().take(limit) {
            let does = if h.does == 0 { String::new() } else { format!("  {}", does_text(h.does)) };
            println!("    {}  {}{does}", label_of(rep, h.at), rep.d(h.sure.word()));
            println!("      {} {}", rep.d("why:"), rep.hops_text(&h.chain));
        }
        if list.len() > limit {
            println!("    {}", rep.d(&format!("+{} more (--all lists them)", list.len() - limit)));
        }
    }
    layouts::text(rep, &imp.layouts, all, limit);
    if !shared.is_empty() {
        println!("  {} {}", rep.b("only through shared state:"), shared.len());
        if all {
            for h in &shared {
                println!("    {} {}  {}", kind_of(rep, h.at), label_of(rep, h.at), rep.d(&via_hub(rep, &h.chain)));
            }
        } else {
            println!("    {}", rep.d("they use a store or other shared module that also reaches it; --all lists them"));
        }
    }

    imp.refreshes.text(rep, all);
    imp.contexts.text(rep, all);
    imp.fills.text(rep, all);
    imp.kept.text(rep, all);
    imp.passes.text(rep, all);

    println!("\n{}", rep.b("Who would notice"));
    let mut said: BTreeSet<String> = BTreeSet::new();
    let mut jobs: Vec<&Hit> = Vec::new();
    for h in runs.iter().filter(|h| !matches!(h.at, At::Screen(_))) {
        if kind_of(rep, h.at) == "job" {
            jobs.push(h);
            continue;
        }
        let c = callers(rep, &g, h.at);
        let r = roles(rep, &h.chain);
        let as_roles = if r.is_empty() { String::new() } else { format!(" (as {})", r.join(", ")) };
        let line = format!("{} {}: {}{as_roles}", kind_of(rep, h.at), name_of(rep, h.at), who(rep, h.at, &c));
        if said.insert(line.clone()) && said.len() <= limit {
            println!("  {line}");
        }
    }
    if said.len() > limit {
        println!("  {}", rep.d(&format!("+{} more (--all lists them)", said.len() - limit)));
    }
    if !jobs.is_empty() {
        let names: Vec<String> = jobs
            .iter()
            .take(6)
            .map(|h| {
                let At::Entry(i) = h.at else { unreachable!() };
                let e = &rep.built.system.as_ref().unwrap().entries[i];
                format!("{} ({})", e.name, e.schedule.as_deref().unwrap_or("?"))
            })
            .collect();
        let more = if jobs.len() > 6 { format!(", +{} more", jobs.len() - 6) } else { String::new() };
        let (s, them, their) = if jobs.len() == 1 { ("", "it", "its") } else { ("s", "them", "their") };
        println!(
            "  {} scheduled job{s}: {}{more}. No one sees {them} run: a failure shows only in {their} logs, or later as data that is missing or stale",
            jobs.len(),
            names.join(", ")
        );
    }
    let screens: Vec<&&Hit> = runs.iter().filter(|h| matches!(h.at, At::Screen(_))).collect();
    if !screens.is_empty() {
        let mut r: BTreeSet<String> = BTreeSet::new();
        for h in &screens {
            r.extend(roles(rep, &h.chain));
        }
        let as_roles = if r.is_empty() { String::new() } else { format!(", signed in as {}", r.into_iter().collect::<Vec<_>>().join(" or ")) };
        println!("  people on {} screen{}{as_roles}", screens.len(), if screens.len() == 1 { "" } else { "s" });
    }
    if !wrapping.is_empty() {
        println!("  {}", layouts::who(rep, &wrapping));
    }
    if runs.is_empty() && wrapping.is_empty() {
        println!("  {}", rep.d("no one, as far as the graph shows"));
    }

    println!("\n{}", rep.b("How to verify"));
    let n_tests = imp.tests.iter().filter(|t| t.sure <= Sure::Inferred).count();
    let n_shared = imp.tests.len() - n_tests;
    let shared_note = if n_shared > 0 { format!(" (+{n_shared} only through shared state)") } else { String::new() };
    println!("  {} {n_tests} of {} test files reach it{shared_note}", rep.b("tests:"), imp.test_total);
    for t in imp.tests.iter().filter(|t| all || t.sure <= Sure::Inferred).take(limit) {
        let f = rep.file(rep.built.graph.node_file[t.node as usize]);
        let via = if t.chain.len() > 2 { rep.d(&format!("  via {}", rep.built.graph.node_name[t.chain[1] as usize])) } else { String::new() };
        println!("    {f}  {}{via}", rep.d(t.sure.word()));
        for l in t.needs.iter().flat_map(|n| n.lines(rep, "only")) {
            println!("      {l}");
        }
    }
    let listed = if all { imp.tests.len() } else { n_tests };
    if listed > limit {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", listed - limit)));
    }
    if !imp.mocked.is_empty() {
        println!("    {}", rep.d(&format!("{} more mock it away, so they never run it (left out of the run):", imp.mocked.len())));
        for t in imp.mocked.iter().take(if all { usize::MAX } else { 4 }) {
            let f = rep.file(rep.built.graph.node_file[t.node as usize]);
            println!("      {f}{}", rep.d(&t.mock.map_or(String::new(), |m| format!("  mocks {}", rep.decl_id(m)))));
        }
        if !all && imp.mocked.len() > 4 {
            println!("      {}", rep.d(&format!("+{} more (--all lists them)", imp.mocked.len() - 4)));
        }
    }
    imp.guards.text(rep, all);
    let files = to_run(rep, imp, imp.tests.iter().filter(|t| t.sure <= Sure::Inferred));
    for (line, _) in commands(rep, files) {
        println!("    {} {line}", rep.d("run:"));
    }
    if imp.test_total == 0 {
        println!("    {}", rep.d("no test files in the graph: add --tests for code tests, [system] sql_tests for SQL tests"));
    }
    imp.playwright.text(rep, all, "  ", limit);
    let checks: Vec<String> = runs.iter().filter(|h| !matches!(h.at, At::Screen(_))).map(|h| check(rep, h.at)).collect();
    // Opening a screen that only reads a store does not run its changed action: name the ones that call it.
    let screen_checks: Vec<String> = match actions.0.screens(rep, actions.1) {
        Some(urls) => urls,
        None => screens.iter().map(|h| name_of(rep, h.at)).collect(),
    };
    let opened: Vec<u32> = screens
        .iter()
        .filter(|h| screen_checks.iter().take(6).any(|c| *c == name_of(rep, h.at)))
        .filter_map(|h| if let At::Screen(si) = h.at { Some(si) } else { None })
        .collect();
    let layout_checks = layouts::checks(rep, &wrapping, &opened);
    if !checks.is_empty() || !screen_checks.is_empty() || !layout_checks.is_empty() {
        println!("  {}", rep.b("by hand:"));
        for c in checks.iter().take(limit) {
            println!("    {c}");
        }
        if !screen_checks.is_empty() {
            let shown: Vec<String> = screen_checks.iter().take(6).cloned().collect();
            let more = if screen_checks.len() > 6 { format!(" +{} more", screen_checks.len() - 6) } else { String::new() };
            println!("    open {}{more}", shown.join(", "));
            // Opening a screen shows what it reads. What it only saves needs the action that saves it.
            let only_save: Vec<String> = screens.iter().filter(|h| h.does & op::READ == 0 && h.does & op::SAVE != 0).map(|h| name_of(rep, h.at)).filter(|u| shown.contains(u)).collect();
            if !only_save.is_empty() {
                println!("      {} only saves: do what saves it there, opening it is not enough", only_save.join(", "));
            }
            // What a screen must have on for the change to draw there.
            let seen = crate::states::Seen::new(rep);
            for h in screens.iter().take(6) {
                for l in rep.needs(&seen, &h.chain).iter().flat_map(|n| n.lines(rep, "first:")) {
                    println!("      {}{l}", if screens.len() > 1 { format!("{} ", name_of(rep, h.at)) } else { String::new() });
                }
            }
        }
        for c in layout_checks.iter().take(limit) {
            println!("    {c}");
        }
    }
    if typed > 0 {
        println!("  {} {typed} entry points use it as a type only: a type check covers them", rep.b("types:"));
    }

    println!("\n{}", rep.b("What it depends on"));
    let (direct, shared): (Vec<&Dep>, Vec<&Dep>) = imp.depends.iter().partition(|d| d.sure != Sure::Shared);
    if direct.is_empty() {
        println!("  {}", rep.d("no database object or entry point"));
    }
    let is_change = |n: u32| rep.built.system.as_ref().and_then(|s| s.info.get(&n)).is_some_and(|i| i.role == crate::system::Role::Change);
    let defs: Vec<&Dep> = direct.iter().copied().filter(|d| !is_change(d.node)).collect();
    for d in defs.iter().take(limit) {
        println!("  {}  {}", node_text(rep, d.node), rep.d(d.sure.word()));
    }
    if defs.len() > limit {
        println!("  {}", rep.d(&format!("+{} more (--all lists them)", defs.len() - limit)));
    }
    let mut verbs: BTreeMap<String, usize> = BTreeMap::new();
    for d in direct.iter().filter(|d| is_change(d.node)) {
        let name = &rep.built.graph.node_name[d.node as usize];
        let verb = ["grant", "revoke", "alter table", "alter column", "alter function", "create index", "insert into", "update", "delete from", "drop", "rename", "add column", "alter policy", "alter view"]
            .into_iter()
            .find(|v| name.starts_with(v))
            .unwrap_or("other");
        *verbs.entry(verb.to_string()).or_default() += 1;
    }
    if !verbs.is_empty() {
        let list: Vec<String> = verbs.iter().map(|(v, n)| format!("{n} {v}")).collect();
        println!("  {}", rep.d(&format!("and later statements that change them: {} (--json lists them)", list.join(", "))));
    }
    if !shared.is_empty() {
        println!("  {} {}", rep.b("only through shared state:"), shared.len());
        if all {
            for d in &shared {
                println!("    {}  {}", node_text(rep, d.node), rep.d(&via_hub(rep, &d.chain)));
            }
        } else {
            println!("    {}", rep.d("a store or other shared module it uses also reaches them; --all lists them"));
        }
    }

    if !imp.unknown.is_empty() {
        println!("\n{}", rep.b("Unknown: links the readers could not follow (missing evidence, not a break)"));
        for (n, why) in imp.unknown.iter().take(limit) {
            println!("  {}: {why}", rep.decl_id(*n));
        }
        if imp.unknown.len() > limit {
            println!("  {}", rep.d(&format!("+{} more (--all lists them)", imp.unknown.len() - limit)));
        }
    }
}

pub fn json(rep: &Report, imp: &Impact) -> Value {
    let none = HashSet::default();
    let inferred = rep.built.system.as_ref().map_or(&none, |s| &s.inferred);
    let g = Graph::new(rep, inferred);
    let hit = |h: &Hit| {
        let c = callers(rep, &g, h.at);
        json!({
            "kind": kind_of(rep, h.at),
            "name": name_of(rep, h.at),
            "sure": h.sure.word(),
            "does": does_json(h.does),
            "who": if h.sure == Sure::Types { Value::Null } else { json!(who(rep, h.at, &c)) },
            "label": label_of(rep, h.at),
            "roles": roles(rep, &h.chain),
            "check": check(rep, h.at),
            "chain": rep.hops_json(&h.chain),
        })
    };
    let dep = |d: &Dep| {
        let info = rep.built.system.as_ref().and_then(|s| s.info.get(&d.node));
        json!({
            "id": rep.decl_id(d.node),
            "name": rep.built.graph.node_name[d.node as usize],
            "kind": info.map_or("entry", |i| i.kind.word()),
            "sure": d.sure.word(),
            "chain": rep.hops_json(&d.chain),
        })
    };
    let files = to_run(rep, imp, imp.tests.iter());
    json!({
        "could_break": imp.hits.iter().filter(|h| h.sure <= Sure::Inferred).map(hit).collect::<Vec<_>>(),
        "layouts": layouts::json(rep, &imp.layouts),
        "refreshes": imp.refreshes.json(rep, false),
        "contexts": imp.contexts.json(rep, false),
        "fills": imp.fills.json(rep, false),
        "kept": imp.kept.json(rep, false),
        "passes": imp.passes.json(rep, false),
        "through_shared_state": imp.hits.iter().filter(|h| h.sure == Sure::Shared).map(hit).collect::<Vec<_>>(),
        "types_only": imp.hits.iter().filter(|h| h.sure == Sure::Types).map(hit).collect::<Vec<_>>(),
        "verify": {
            "test_files": imp.test_total,
            "tests": imp.tests.iter().map(|t| json!({
                "file": rep.file(rep.built.graph.node_file[t.node as usize]),
                "sure": t.sure.word(),
                "needs": t.needs.iter().map(Need::json).collect::<Vec<_>>(),
                "chain": rep.hops_json(&t.chain),
            })).collect::<Vec<_>>(),
            "mocked": imp.mocked.iter().map(|t| json!({
                "file": rep.file(rep.built.graph.node_file[t.node as usize]),
                "mock": t.mock.map(|m| rep.decl_id(m)),
                "chain": rep.hops_json(&t.chain),
            })).collect::<Vec<_>>(),
            "guards": imp.guards.json(rep),
            "playwright": imp.playwright.json(rep),
            "run": commands(rep, files).into_iter().map(|(c, f)| json!({ "command": c, "files": f })).collect::<Vec<_>>(),
        },
        "depends_on": imp.depends.iter().filter(|d| d.sure != Sure::Shared).map(dep).collect::<Vec<_>>(),
        "depends_through_shared_state": imp.depends.iter().filter(|d| d.sure == Sure::Shared).map(dep).collect::<Vec<_>>(),
        "unknown": imp.unknown.iter().map(|(n, why)| json!({ "at": rep.decl_id(*n), "why": why })).collect::<Vec<_>>(),
    })
}

/// A target that names a system object: `db:save_order`, `db:profiles`, `db:profiles.name`, `db:job purge`,
/// `entry:courier-webhook`. None when `raw` is not one of these forms.
pub fn target(rep: &Report, raw: &str) -> Option<Result<Vec<u32>, String>> {
    if let Some(name) = raw.strip_prefix("entry:") {
        let s = rep.built.system.as_ref()?;
        let nodes: Vec<u32> = s.entries.iter().filter(|e| e.name == name).map(|e| e.node).collect();
        return Some(if nodes.is_empty() { Err(format!("no entry point {name}")) } else { Ok(nodes) });
    }
    let name = raw.strip_prefix("db:")?;
    let Some(s) = rep.built.system.as_ref() else {
        return Some(Err("db: targets need SQL migrations: there is no supabase/migrations here, and no [system] table in waterline.toml that names another directory".into()));
    };
    let name = name.strip_suffix("()").unwrap_or(name);
    let key = crate::system::sql::norm(name);
    let (kind, key) = match key.split_once(' ') {
        Some(("job", k)) => (Some(Kind::Job), k.to_string()),
        Some(("table", k)) => (Some(Kind::Table), k.to_string()),
        Some(("view", k)) => (Some(Kind::View), k.to_string()),
        Some(("policy", k)) => (Some(Kind::Policy), k.to_string()),
        Some(("trigger", k)) => (Some(Kind::Trigger), k.to_string()),
        _ => (None, key),
    };
    // The live definition (not a replaced one, not a later change); every overload of a function.
    let mut nodes: Vec<u32> = s
        .info
        .iter()
        .filter(|(_, i)| {
            let k = if i.kind == Kind::Function { i.key.rsplit_once('/').map_or(i.key.as_str(), |(n, _)| n) } else { i.key.as_str() };
            k == key && kind.is_none_or(|w| w == i.kind) && i.role == crate::system::Role::Def
        })
        .map(|(n, _)| *n)
        .collect();
    nodes.sort();
    Some(if nodes.is_empty() { Err(format!("no database object {name} in the migrations")) } else { Ok(nodes) })
}
