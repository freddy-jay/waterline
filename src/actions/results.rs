//! The screens that show what a changed function writes. A change to a sync is run by the screens that start it, and
//! seen on the screens that read the store it writes to. The review picks from the first, so it also names the second
//! when no screen it picked is one of them, and says where else it shows when one is.
//!
//! A sync may also call a function that touches many stores at once, such as one that clears the local data on sign
//! out. That says little about the change, so of such a function only the stores with a main screen (`main_screens`) are
//! followed, and the review says so when there is none. The nearest writes come first.
//!
//! What is written is a key of a Zustand store, a query in the query cache, or a table. Often the changed function only
//! sends the data, and the one that calls it writes the store or refreshes the query after, so the writes of its callers
//! count too when it saves something itself.
//!
//! The value of a helper may also be what is written: `setState({ orders: sorted(rows) })` (`fills`).
//!
//! Inferred, not proven: the function writes a key, itself or through functions it calls, and a component reads that key.
//! A changed component gets no answer, since the edit is often to what it draws.

mod fills;
pub mod main_screens;
pub mod tables;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;

use oxc_span::Span;
use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::{Hit, INIT, Timing, label_has};

use super::read::{self, Ask, Keys, Source};
use super::state::{self, CALLED, StateKeys, Touches};
use super::{Actions, Finder, makes_store};
use crate::query_cache::{Lib, QueryCache, What, Write};
use crate::report::Report;

/// How many calls away from the changed function a write is looked for.
pub const DEPTH: u32 = 3;
/// Of a called function that writes to more stores than this, itself or in the functions it calls, only the stores that
/// the config names a main screen for are followed.
const WIDE: usize = 3;
const FIRST: usize = 3;
const FIRST_COMPACT: usize = 10;

/// Where a change writes to. Its keys: of the store's state, of the cached queries, or the names of the tables.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
enum Place {
    Store(u32),
    Cache(Lib),
    Tables,
}

/// What changed and may write to a store.
#[derive(Clone, Copy)]
pub enum Writer {
    Decl(u32),
    /// A changed action, by its place in `Actions::list`.
    Action(usize),
}

/// What a pick's changes write, and the screens that show it.
#[derive(PartialEq, Default)]
pub struct Found {
    pub list: Vec<Shown>,
    /// A picked screen shows some of it.
    pub on_pick: bool,
    /// They write or send something, and no screen was found that shows it.
    pub none: bool,
    /// Functions they call that write to too many stores to be followed.
    pub wide: Vec<Wide>,
}

/// A called function that was not followed, as it writes to many stores and the config names a main screen for none.
#[derive(PartialEq)]
pub struct Wide {
    node: u32,
    stores: usize,
    /// No screen is named for some change that calls it.
    alone: bool,
}

/// One place a pick's changes write to, and the screens that read what they write.
#[derive(PartialEq)]
pub struct Shown {
    place: Place,
    keys: StateKeys,
    /// Ids and names of the changes that write it, and what writes it for them when they do not: a function that uses
    /// them, and how many calls away it is.
    by: Vec<(String, String, Option<(u32, u32)>)>,
    /// Each screen with the declaration that reads the store on it, the best first.
    screens: Vec<(u32, u32)>,
    /// How many calls away the nearest write is: 0 in the changed function itself.
    calls: u32,
    /// The config names its first screen as where people look at it. It is always told, and first.
    main: bool,
    /// Some change has no nearer write that a screen shows.
    nearest: bool,
    /// A picked screen shows these keys too. It may only use them for a detail, so the others are named as well.
    on_pick: bool,
}

/// A screen that reads a key.
#[derive(Clone)]
struct Reads {
    hit: Hit,
    /// It only decides something with it, such as whether a button is disabled.
    checks: bool,
}

/// How well a screen shows what is written; the least is the best.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    /// Not one that the config names for the store.
    other: bool,
    checks: bool,
    /// How many of the keys it reads.
    keys: std::cmp::Reverse<usize>,
    chain: usize,
}

/// Written keys, and how many calls away the nearest write is.
#[derive(Default)]
struct Written {
    keys: StateKeys,
    calls: u32,
    /// The function that writes it after it calls the change.
    caller: Option<u32>,
    /// Found only past a function that writes to many stores: it does not hide a write further away.
    wide: bool,
}

/// A change that writes to a store: its id, its name and what it writes. `nearest`: it writes nothing nearer.
struct By {
    id: String,
    name: String,
    keys: StateKeys,
    calls: u32,
    nearest: bool,
    caller: Option<u32>,
}

/// Who writes and who reads the state of one store.
#[derive(Default)]
struct Uses {
    writes: HashMap<u32, StateKeys>,
    reads: Vec<(u32, StateKeys)>,
    /// Read once, when the code runs (`getState()`).
    asks: Vec<(u32, StateKeys)>,
    /// The names of the store's actions.
    actions: BTreeSet<String>,
    /// The actions that write some of its state, by name.
    writing: BTreeSet<String>,
    /// The actions each declaration runs, by name (`cart.add`).
    runs: HashMap<u32, BTreeSet<String>>,
}

/// What the app does with one store, declaration by declaration.
pub struct StoreUses {
    pub writes: Vec<StoreWrite>,
    pub reads: Vec<StoreRead>,
}

pub struct StoreRead {
    pub node: u32,
    /// Of the state; a declaration that only takes an action from the store reads nothing.
    pub keys: StateKeys,
    /// It draws again when the state changes. Else it reads once, when it runs.
    pub live: bool,
}

pub struct StoreWrite {
    pub node: u32,
    pub keys: StateKeys,
    /// The last names of the actions that write for it; none when it writes the state itself.
    pub actions: BTreeSet<String>,
}

pub struct Results<'r> {
    rep: &'r Report<'r>,
    actions: &'r Actions,
    fd: Finder<'r>,
    uses: HashMap<u32, Rc<Uses>>,
    /// The query cache, when the app has one, and the keys its writes were given.
    cache: Option<QueryCache<'r>>,
    refreshed: HashMap<(Lib, String), Vec<Write>>,
    /// The tables by name.
    tables: HashMap<String, u32>,
    saves: HashMap<u32, bool>,
    /// Place and key (None: any), with the hits of what reads it.
    hits: HashMap<(Place, Option<String>), Rc<Vec<Reads>>>,
}

impl<'r> Results<'r> {
    pub fn new(rep: &'r Report<'r>, actions: &'r Actions, files: &'r HashSet<String>) -> Results<'r> {
        let stores: Vec<u32> = (0..rep.built.graph.node_name.len() as u32).filter(|&n| makes_store(rep, n)).collect();
        Results {
            rep,
            actions,
            fd: Finder::new(rep, stores),
            uses: HashMap::new(),
            cache: crate::query_cache::used(rep).then(|| QueryCache::new(rep, files)),
            refreshed: HashMap::new(),
            tables: HashMap::new(),
            saves: HashMap::new(),
            hits: HashMap::new(),
        }
    }

    /// The keys an action of a store writes, itself or through other actions.
    fn action_keys(&mut self, store: u32, path: &Keys) -> StateKeys {
        let parts: Vec<u32> = std::iter::once(store).chain(self.fd.parts(store)).collect();
        let mut out = StateKeys::default();
        let (mut seen, mut todo) = (HashSet::from([path.clone()]), vec![path.clone()]);
        while let Some(path) = todo.pop() {
            for &p in &parts {
                let Some(def) = self.fd.def(p) else { continue };
                let Some(m) = def.actions().find(|m| m.path == path) else { continue };
                let (file, name) = (self.fd.file(p), self.fd.name(p));
                let Some((keys, runs)) = self.fd.text(file).and_then(|t| state::action_writes(file, &t, name, m)) else { continue };
                out.add(&keys);
                todo.extend(runs.into_iter().filter(|r| seen.insert(r.clone())));
            }
        }
        out
    }

    /// What a value the store derives is made from: `open()` gives `orders` for `open: () => get().orders.filter(...)`.
    fn derived(&mut self, store: u32, keys: &mut StateKeys) {
        let parts: Vec<u32> = std::iter::once(store).chain(self.fd.parts(store)).collect();
        // Each with whether its value may be drawn: what it is made from is then drawn too.
        let called = |k: &StateKeys, drawn: bool| -> Vec<(String, bool)> { k.named.iter().filter_map(|n| Some((n.strip_suffix(CALLED)?.to_string(), drawn && k.drawn.contains(n)))).collect() };
        let mut todo = called(keys, true);
        let mut seen = HashSet::new();
        while let Some((name, drawn)) = todo.pop() {
            if !seen.insert((name.clone(), drawn)) {
                continue;
            }
            for &p in &parts {
                let Some(def) = self.fd.def(p) else { continue };
                let Some(m) = def.actions().find(|m| m.path == [name.clone()]) else { continue };
                let (file, of) = (self.fd.file(p), self.fd.name(p));
                let Some(text) = self.fd.text(file) else { continue };
                let mut read = state::action_reads(file, &text, of, m);
                read.drawn = if drawn { read.named.clone() } else { BTreeSet::new() };
                todo.extend(called(&read, drawn));
                keys.add(&read);
            }
        }
    }

    fn uses(&mut self, store: u32) -> Rc<Uses> {
        if let Some(u) = self.uses.get(&store) {
            return u.clone();
        }
        let rep = self.rep;
        let mut paths: Vec<Keys> = Vec::new();
        for p in std::iter::once(store).chain(self.fd.parts(store)) {
            paths.extend(self.fd.def(p).iter().flat_map(|d| d.actions()).map(|m| m.path.clone()));
        }
        let (names, stand) = self.fd.names(store);
        let own_file = self.fd.file(store);
        let files: BTreeSet<&str> = stand
            .iter()
            .flat_map(|&t| &self.fd.users[t as usize])
            .map(|&u| self.fd.file(u))
            .chain([own_file])
            .filter(|f| !crate::config::is_test_file(f))
            .collect();
        let resolver = &self.fd.resolver;
        let (store_name, paths_ref) = (self.fd.name(store), &paths);
        let read: Vec<(&str, Touches, Vec<(String, usize)>)> = files
            .into_iter()
            .collect::<Vec<_>>()
            .into_par_iter()
            .filter_map(|file| {
                let text = std::fs::read_to_string(rep.cfg.root.join(file)).ok()?;
                let import = |spec: &str, imported: &str| -> Vec<String> {
                    read::imported_as(&names, imported, || resolver.resolve(file, spec))
                };
                let own = (file == own_file).then_some(store_name);
                let ask = Ask { source: Source::Store, paths: paths_ref, own, import: &import, parts: &[] };
                let (touches, found) = read::with_file(file, &text, |f| (state::touches(f, own, &|s, i| !import(s, i).is_empty()), read::uses_in(f, &ask))).unwrap_or_default();
                Some((file, touches, found.uses.into_iter().map(|(i, p)| (p.decl, i)).collect()))
            })
            .collect();
        let mut out = Uses { actions: paths.iter().filter(|p| p.len() == 1).map(|p| p[0].clone()).collect(), ..Default::default() };
        let mut of_action: HashMap<usize, StateKeys> = HashMap::new();
        for (file, touches, runs) in read {
            let nodes = &rep.engine.file_nodes[rep.built.file_index[file] as usize];
            let named = |name: &str| nodes.iter().copied().find(|&n| rep.built.graph.node_name[n as usize] == name);
            for (decl, keys) in touches.writes {
                if let Some(n) = named(&decl) {
                    out.writes.entry(n).or_default().add(&keys);
                }
            }
            out.reads.extend(touches.reads.into_iter().filter_map(|(decl, keys)| Some((named(&decl)?, keys))));
            out.asks.extend(touches.asks.into_iter().filter_map(|(decl, keys)| Some((named(&decl)?, keys))));
            for (decl, i) in runs {
                if let Some(n) = named(&decl) {
                    out.runs.entry(n).or_default().insert(paths[i].join("."));
                    let keys = of_action.entry(i).or_insert_with(|| self.action_keys(store, &paths[i]));
                    if !keys.is_empty() {
                        out.writing.insert(paths[i].join("."));
                    }
                    out.writes.entry(n).or_default().add(keys);
                }
            }
        }
        for i in 0..out.reads.len() {
            self.derived(store, &mut out.reads[i].1);
        }
        let out = Rc::new(out);
        self.uses.insert(store, out.clone());
        out
    }

    /// The code that writes and reads a store.
    pub fn of_store(&mut self, store: u32) -> StoreUses {
        let u = self.uses(store);
        let last = |a: &String| a.rsplit('.').next().unwrap_or(a).to_string();
        let write = |(&node, keys): (&u32, &StateKeys)| StoreWrite { node, keys: keys.clone(), actions: u.runs.get(&node).into_iter().flatten().filter(|a| u.writing.contains(*a)).map(last).collect() };
        let mut writes: Vec<StoreWrite> = u.writes.iter().map(write).collect();
        writes.sort_by_key(|w| self.rep.decl_id(w.node));
        let state = |(node, k): &(u32, StateKeys), live| {
            let named: BTreeSet<String> = k.named.iter().filter(|k| !u.actions.contains(k.strip_suffix(CALLED).unwrap_or(k))).cloned().collect();
            StoreRead { node: *node, keys: StateKeys { named, any: k.any, ..Default::default() }, live }
        };
        let reads = u.reads.iter().map(|r| state(r, true)).chain(u.asks.iter().map(|r| state(r, false))).filter(|r| !r.keys.is_empty()).collect();
        StoreUses { writes, reads }
    }

    /// The stores a declaration writes itself, or that an action of the store `n` does, with the keys.
    pub fn stores_written(&mut self, n: u32, action: Option<&str>) -> Vec<(u32, StateKeys)> {
        if let Some(a) = action {
            let path: Keys = a.split('.').map(String::from).collect();
            return self.fd.stores_of(n).into_iter().map(|s| (s, self.action_keys(s, &path))).filter(|k| !k.1.is_empty()).collect();
        }
        let stores: Vec<u32> = self.fd.uses(n).into_iter().filter(|u| self.fd.stores.contains(u)).collect();
        stores.into_iter().filter_map(|s| self.uses(s).writes.get(&n).filter(|k| !k.is_empty()).map(|k| (s, k.clone()))).collect()
    }

    /// The actions of the store or slice `n` whose source has one of `words`.
    fn actions_with(&mut self, n: u32, words: &[&str]) -> Option<Vec<Keys>> {
        let (def, text) = (self.fd.def(n)?, self.fd.text(self.fd.file(n))?);
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        let names = |src: &str| words.iter().any(|w| src.match_indices(w).any(|(i, _)| !src[..i].ends_with(word) && !src[i + w.len()..].starts_with(word)));
        Some(def.actions().filter(|m| m.spans.iter().any(|&(a, b)| names(&text[a as usize..b as usize]))).map(|m| m.path.clone()).collect())
    }

    /// When `n` is a store or a slice of one: the code that runs its actions whose source has one of `words`, with the
    /// last names of these actions. None when it is neither.
    pub fn runs(&mut self, n: u32, words: &[&str]) -> Option<Vec<(u32, BTreeSet<String>)>> {
        let stores = self.fd.stores_of(n);
        if stores.is_empty() {
            return None;
        }
        let actions: HashSet<String> = self.actions_with(n, words)?.into_iter().map(|p| p.join(".")).collect();
        let mut out: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
        for s in stores {
            for (&d, run) in &self.uses(s).runs {
                for a in run.iter().filter(|a| actions.contains(*a)) {
                    out.entry(d).or_default().insert(a.rsplit('.').next().unwrap_or(a).to_string());
                }
            }
        }
        out.remove(&n);
        Some(out.into_iter().collect())
    }

    /// A function that can be followed: not a component, not a store.
    fn calls(&self, n: u32) -> bool {
        let name = self.fd.name(n);
        name != "default" && name.starts_with(|c: char| c.is_lowercase()) && !self.fd.stores.contains(&n)
    }

    /// The top-level code that a diff changes. It can write as a function does, but nothing calls it.
    fn is_changed_top(&self, n: u32) -> bool {
        self.fd.name(n) == INIT && self.rep.top.get(self.fd.file(n)).is_some_and(|t| !t.now.is_empty())
    }

    /// What a function writes itself, and the functions it calls.
    fn step(&mut self, n: u32) -> (Vec<(Place, StateKeys)>, Vec<u32>) {
        let (mut writes, mut calls) = (Vec::new(), Vec::new());
        for u in self.fd.uses(n) {
            if self.fd.stores.contains(&u) {
                writes.extend(self.uses(u).writes.get(&n).filter(|k| !k.is_empty()).map(|k| (Place::Store(u), k.clone())));
            } else if self.calls(u) {
                calls.push(u);
            }
        }
        writes.extend(self.refreshes(n, None));
        let tables = tables::saved(self.rep, n);
        if !tables.is_empty() {
            let mut keys = StateKeys::default();
            for t in tables.into_keys() {
                let name = self.rep.built.system.as_ref().map_or_else(String::new, |s| s.info[&t].key.clone());
                keys.named.insert(name.clone());
                self.tables.insert(name, t);
            }
            writes.push((Place::Tables, keys));
        }
        (writes, calls)
    }

    /// The queries a declaration refreshes itself, inside `span`.
    fn refreshes(&mut self, n: u32, span: Option<Span>) -> Vec<(Place, StateKeys)> {
        let mut out: BTreeMap<Place, StateKeys> = BTreeMap::new();
        for w in self.cache.iter_mut().flat_map(|c| c.writes(n)).filter(|w| span.is_none_or(|s| s.start <= w.at && w.at < s.end)) {
            let keys = out.entry(Place::Cache(w.lib)).or_default();
            match &w.what {
                What::Unread => {}
                What::All => keys.any = true,
                What::Key(k, _) => {
                    keys.named.insert(k.to_string());
                    // The same key may be refreshed alone (`exact`) or with all that start with it.
                    let of = self.refreshed.entry((w.lib, k.to_string())).or_default();
                    if !of.iter().any(|x| x.what == w.what) {
                        of.push(w.clone());
                    }
                }
            }
        }
        out.into_iter().filter(|(_, k)| !k.is_empty()).collect()
    }

    /// Whether a declaration saves or sends something itself.
    fn saves(&mut self, n: u32) -> bool {
        let rep = self.rep;
        *self.saves.entry(n).or_insert_with(|| crate::test_plan::saves_itself(rep, n))
    }

    /// What the functions that call `n` write once it is done: `await sendOrder(order); markSent(order.id)`, or
    /// `useMutation({ mutationFn: sendOrder, onSuccess: () => refresh() })`.
    fn after(&mut self, n: u32) -> Vec<(u32, Place, StateKeys)> {
        let name = self.fd.name(n);
        let (_, stand) = self.fd.names(n);
        let callers: BTreeSet<u32> = stand.iter().flat_map(|&t| self.fd.users[t as usize].iter().copied()).collect();
        let mut out = Vec::new();
        for c in callers {
            if c == n || self.rep.built.reexports.contains(&c) || crate::config::is_test_file(self.fd.file(c)) {
                continue;
            }
            for g in self.cache.as_ref().map_or(Vec::new(), |q| q.beside(c, name)) {
                out.extend(self.refreshes(c, Some(g.span)).into_iter().map(|(p, k)| (c, p, k)));
                for helper in self.fd.uses(c).into_iter().filter(|&h| h != n && g.names.contains(self.fd.name(h)) && self.calls(h)).collect::<Vec<_>>() {
                    out.extend(self.refreshes(helper, None).into_iter().map(|(p, k)| (c, p, k)));
                }
            }
            // A component also writes what has nothing to do with this save.
            if self.calls(c) && self.wide(c).is_none() {
                out.extend(self.step(c).0.into_iter().filter(|w| matches!(w.0, Place::Store(_))).map(|(p, k)| (c, p, k)));
            }
        }
        out
    }

    /// How many stores it writes to, itself or in the functions it calls, when they are many. A function that only calls
    /// such a one is not wide for it.
    fn wide(&mut self, n: u32) -> Option<usize> {
        let (writes, calls) = self.step(n);
        let of = |w: (Place, StateKeys)| if let Place::Store(s) = w.0 { Some(s) } else { None };
        let mut stores: BTreeSet<u32> = writes.into_iter().filter_map(of).collect();
        for c in calls.into_iter().filter(|&c| c != n) {
            let own: Vec<u32> = self.step(c).0.into_iter().filter_map(of).collect();
            if own.len() <= WIDE {
                stores.extend(own);
            }
        }
        Some(stores.len()).filter(|&n| n > WIDE)
    }

    /// The places a change writes to, and the functions it calls that were not followed: how many stores each writes, and
    /// how many calls away it is.
    fn written(&mut self, w: Writer) -> (BTreeMap<Place, Written>, Vec<(u32, usize, u32)>) {
        let mut out: BTreeMap<Place, Written> = BTreeMap::new();
        let start = match w {
            Writer::Action(a) => {
                let a = &self.actions.list[a];
                let path: Keys = a.name.split('.').map(String::from).collect();
                for s in self.fd.stores_of(a.node) {
                    let keys = self.action_keys(s, &path);
                    if !keys.is_empty() {
                        out.insert(Place::Store(s), Written { keys, ..Default::default() });
                    }
                }
                return (out, Vec::new());
            }
            Writer::Decl(n) => n,
        };
        let top = self.is_changed_top(start);
        if !self.calls(start) && !top {
            return (out, Vec::new());
        }
        let mut wide = Vec::new();
        let (mut seen, mut todo) = (HashSet::from([start]), VecDeque::from([(start, 0)]));
        while let Some((n, depth)) = todo.pop_front() {
            if n != start && let Some(stores) = self.wide(n) {
                wide.push((n, stores, depth));
                continue;
            }
            let (writes, calls) = self.step(n);
            for (place, keys) in writes {
                // Breadth first: the first write found is the nearest.
                out.entry(place).or_insert_with(|| Written { calls: depth, ..Default::default() }).keys.add(&keys);
            }
            if depth < DEPTH {
                todo.extend(calls.into_iter().filter(|&c| seen.insert(c)).map(|c| (c, depth + 1)));
            }
        }
        if !self.rep.cfg.verify.shown_on.is_empty() {
            wide.retain(|&(n, _, depth)| !self.past(n, depth, &seen, &mut out));
        }
        if top {
            return (out, wide);
        }
        if self.saves(start) {
            for (c, place, keys) in self.after(start) {
                let w = out.entry(place).or_insert_with(|| Written { calls: 1, caller: Some(c), ..Default::default() });
                if w.caller.is_some() {
                    w.keys.add(&keys);
                }
            }
        }
        for f in self.fills(start) {
            let w = out.entry(Place::Store(f.store)).or_insert_with(|| Written { calls: f.calls, caller: Some(f.by), ..Default::default() });
            if w.caller.is_some() {
                w.keys.add(&f.keys);
            }
        }
        (out, wide)
    }

    /// Adds what a function that writes to many stores, `depth` calls away, writes to those with a main screen. Whether
    /// there is any. `known`: functions that were read already.
    fn past(&mut self, wide: u32, depth: u32, known: &HashSet<u32>, out: &mut BTreeMap<Place, Written>) -> bool {
        let mut found = false;
        let (mut seen, mut todo) = (HashSet::from([wide]), VecDeque::from([(wide, depth)]));
        while let Some((n, depth)) = todo.pop_front() {
            let (writes, calls) = self.step(n);
            for (place, keys) in writes.into_iter().filter(|w| !self.main(w.0).is_empty()) {
                found = true;
                out.entry(place).or_insert_with(|| Written { calls: depth, wide: true, ..Default::default() }).keys.add(&keys);
            }
            if depth < DEPTH {
                todo.extend(calls.into_iter().filter(|&c| !known.contains(&c) && seen.insert(c)).map(|c| (c, depth + 1)));
            }
        }
        found
    }

    /// The screens that draw what reads a key of a place.
    fn readers(&mut self, place: Place, key: Option<&String>) -> Rc<Vec<Reads>> {
        let at = (place, key.cloned());
        if let Some(h) = self.hits.get(&at) {
            return h.clone();
        }
        // Of a store: the readers that may draw the value.
        let mut draw: HashSet<u32> = HashSet::new();
        let nodes: Vec<u32> = match (place, key) {
            (Place::Store(store), _) => {
                let uses = self.uses(store);
                let read: Vec<_> = uses.reads.iter().filter(|(_, k)| k.any || key.is_none_or(|key| k.named.contains(key))).collect();
                draw.extend(read.iter().filter(|(_, k)| k.any || key.map_or(!k.drawn.is_empty(), |key| k.drawn.contains(key))).map(|r| r.0));
                read.into_iter().map(|r| r.0).collect()
            }
            (Place::Cache(lib), _) => {
                let writes = key.map_or(vec![Write { node: 0, at: 0, line: 0, lib, what: What::All }], |k| self.refreshed[&(lib, k.clone())].clone());
                let read: BTreeSet<u32> = self.cache.iter_mut().flat_map(|c| writes.iter().flat_map(|w| c.readers_of(w)).collect::<Vec<_>>()).map(|r| r.0).collect();
                read.into_iter().collect()
            }
            (Place::Tables, Some(t)) => {
                let mut read = tables::readers(self.rep, self.tables[t], &self.fd.users);
                read.retain(|&n| !tables::reads_most(self.rep, n));
                read
            }
            (Place::Tables, None) => Vec::new(),
        };
        let reach = |nodes: &[u32], checks: bool| {
            let hits = if nodes.is_empty() { Vec::new() } else { self.rep.engine.impact(nodes).draws };
            hits.into_iter().filter(|h| h.timing != Timing::Later).map(move |hit| Reads { hit, checks })
        };
        let (drawing, checking): (Vec<u32>, Vec<u32>) = nodes.into_iter().partition(|n| !matches!(place, Place::Store(_)) || draw.contains(n));
        let out: Rc<Vec<Reads>> = Rc::new(reach(&drawing, false).chain(reach(&checking, true)).collect());
        self.hits.insert(at, out.clone());
        out
    }

    /// The screens of one platform that draw what reads a key, each once, and whether that is at least half of the app.
    /// What the config gives a main screen for says enough, however many read it.
    fn shown(&mut self, place: Place, key: Option<&String>, plat: &str) -> (Vec<Reads>, bool) {
        let mut seen = HashSet::new();
        // One that draws the value comes before one that checks it.
        let reads: Vec<Reads> = self.readers(place, key).iter().filter(|r| label_has(r.hit.platform.as_deref(), plat) && seen.insert(r.hit.screen)).cloned().collect();
        let main = self.main(place);
        let many = self.rep.is_many(reads.len()) && !reads.iter().any(|r| main_screens::has(self.rep, main, r.hit.screen));
        (reads, many)
    }

    /// The main screens of a store, from the config.
    fn main(&self, place: Place) -> &'r [String] {
        if let Place::Store(s) = place { main_screens::of(self.rep, s) } else { &[] }
    }

    /// What `writers` write that some screen shows which is none of the `picked` ones.
    pub fn missed(&mut self, writers: &[Writer], picked: &BTreeSet<u32>, plat: &str) -> Found {
        let rep = self.rep;
        let mut by_place: BTreeMap<Place, (StateKeys, Vec<By>)> = BTreeMap::new();
        let mut writes = false;
        // Something is written that points at some screens, not at half of the app.
        let mut narrow = false;
        let mut wide: BTreeMap<u32, Wide> = BTreeMap::new();
        for &w in writers {
            let (written, not_followed) = self.written(w);
            writes |= !written.is_empty() || matches!(w, Writer::Decl(n) if (self.calls(n) || self.is_changed_top(n)) && self.saves(n));
            // The nearest that a screen shows. A table is read by many screens and says less, so it does not hide a
            // store. A store that half of the app reads (is it busy?) does not hide another one either.
            let mut near: [Option<u32>; 3] = [None; 3];
            for (&place, x) in written.iter().filter(|(_, x)| !x.wide) {
                for k in each(&x.keys) {
                    let (hits, many) = self.shown(place, k, plat);
                    if !hits.is_empty() {
                        let n = &mut near[if place == Place::Tables { 0 } else { 1 + usize::from(many) }];
                        *n = Some(n.map_or(x.calls, |n| n.min(x.calls)));
                    }
                }
            }
            narrow |= near[1].is_some();
            for (node, stores, _) in not_followed {
                wide.entry(node).or_insert(Wide { node, stores, alone: false }).alone |= near[1].or(near[2]).is_none();
            }
            for (place, Written { keys, calls, caller, .. }) in written {
                let (id, name) = match w {
                    Writer::Decl(n) if self.fd.name(n) == INIT => (self.rep.decl_id(n), "(top-level code)".to_string()),
                    Writer::Decl(n) => (self.rep.decl_id(n), self.fd.name(n).to_string()),
                    Writer::Action(a) => (self.actions.list[a].id(self.rep), self.actions.list[a].label(self.rep)),
                };
                let e = by_place.entry(place).or_default();
                e.0.add(&keys);
                let nearest = if place == Place::Tables { near[0] } else { near[1].or(near[2]) };
                e.1.push(By { id, name, keys, calls, nearest: nearest == Some(calls), caller });
            }
        }
        let (mut out, mut on_pick, mut everywhere) = (Vec::new(), false, false);
        for (place, (all, by)) in by_place {
            // By what a picked screen shows, and what half of the app does: the keys, and each screen with how well it
            // shows them and its reader.
            let mut groups: BTreeMap<(bool, bool), (StateKeys, BTreeMap<u32, (Rank, u32)>)> = BTreeMap::new();
            let main = self.main(place);
            for key in each(&all) {
                let (hits, many) = self.shown(place, key, plat);
                if hits.is_empty() {
                    continue;
                }
                // A table that half of the app reads points at no screen, nor does it say that none shows it.
                if place == Place::Tables && many {
                    everywhere = true;
                    continue;
                }
                let is_main = |r: &Reads| main_screens::has(rep, main, r.hit.screen);
                let picks = hits.iter().any(|r| picked.contains(&r.hit.screen));
                // A mark in a header is not the result when there is another one.
                let aside = many && narrow;
                // With a main screen, only that one shows the result.
                let named = hits.iter().any(is_main);
                on_pick |= picks && !aside && hits.iter().any(|r| picked.contains(&r.hit.screen) && (!named || is_main(r)));
                let (keys, screens) = groups.entry((picks, aside)).or_default();
                match key {
                    Some(k) => drop(keys.named.insert(k.clone())),
                    None => keys.any = true,
                }
                for r in hits.iter().filter(|r| !picked.contains(&r.hit.screen)) {
                    let Some(&reader) = r.hit.chain.last() else { continue };
                    let len = r.hit.chain.len();
                    let new = || (Rank { other: !is_main(r), checks: r.checks, keys: std::cmp::Reverse(0), chain: len }, reader);
                    let (rank, by) = screens.entry(r.hit.screen).or_insert_with(new);
                    rank.keys.0 += 1;
                    // The reader that shows it best, then the nearest.
                    if (r.checks, len) < (rank.checks, rank.chain) {
                        (rank.checks, rank.chain, *by) = (r.checks, len, reader);
                    }
                }
            }
            for ((picks, aside), (keys, screens)) in groups {
                if screens.is_empty() {
                    continue;
                }
                let mut screens: Vec<_> = screens.into_iter().collect();
                screens.sort_by(|a, b| (&a.1.0, a.0).cmp(&(&b.1.0, b.0)));
                let main = !screens[0].1.0.other;
                let mut by: Vec<&By> = by.iter().filter(|b| (b.keys.any && keys.any) || !b.keys.named.is_disjoint(&keys.named)).collect();
                // A changed function that writes says enough: what else changed that it calls is not told.
                let own: HashSet<&str> = by.iter().filter(|b| b.caller.is_none()).map(|b| b.id.as_str()).collect();
                by.retain(|b| b.caller.is_none_or(|c| !own.contains(self.rep.decl_id(c).as_str())));
                // Where a suggested screen shows it as well, a quarter of the app and the readers of a table say little more.
                let quiet = !main && (aside || (picks && (place == Place::Tables || self.rep.is_many(screens.len() * 2))));
                let calls = by.iter().map(|b| b.calls).min().unwrap_or(0);
                let nearest = main || (!quiet && by.iter().any(|b| b.nearest));
                let by = by.into_iter().map(|b| (b.id.clone(), b.name.clone(), b.caller.map(|c| (c, b.calls)))).collect();
                out.push(Shown { place, keys, by, calls, main, nearest, on_pick: picks, screens: screens.into_iter().map(|(s, (_, r))| (s, r)).collect() });
            }
        }
        out.sort_by_key(|s| (!s.main, !s.nearest, s.calls, s.on_pick, s.place));
        // One that is itself changed was followed.
        let wide: Vec<Wide> = wide.into_values().filter(|x| !writers.iter().any(|w| matches!(w, Writer::Decl(n) if *n == x.node))).collect();
        let none = writes && !on_pick && !everywhere && out.is_empty() && wide.is_empty();
        Found { list: out, on_pick, none, wide }
    }
}

/// Each named key, then None for any key.
fn each(keys: &StateKeys) -> impl Iterator<Item = Option<&String>> {
    keys.named.iter().map(Some).chain(keys.any.then_some(None))
}

pub fn json(rep: &Report, list: &[Shown], compact: bool) -> Value {
    let one = |s: &Shown| {
        let first = if compact { FIRST_COMPACT } else { usize::MAX };
        let screen = |&(si, reader): &(u32, u32)| {
            if compact {
                json!({ "url": rep.built.graph.screens[si as usize].url, "reader": rep.decl_id(reader) })
            } else {
                json!({ "screen": rep.screen_json(si), "reader": rep.decl_id(reader) })
            }
        };
        json!({
            "kind": match s.place {
                Place::Store(_) => "store",
                Place::Cache(_) => "query cache",
                Place::Tables => "tables",
            },
            "store": if let Place::Store(n) = s.place { json!(rep.decl_id(n)) } else { Value::Null },
            "keys": s.keys.named,
            "any_key": s.keys.any,
            "calls": s.calls,
            "on_suggested": s.on_pick,
            "written_by": s.by.iter().map(|b| &b.0).collect::<Vec<_>>(),
            "after": s.by.iter().filter_map(|b| b.2).map(|c| rep.decl_id(c.0)).collect::<BTreeSet<_>>(),
            "screens": s.screens.iter().take(first).map(screen).collect::<Vec<_>>(),
            "screens_more": s.screens.len().saturating_sub(first),
        })
    };
    json!(list.iter().map(one).collect::<Vec<_>>())
}

pub fn wide_json(rep: &Report, wide: &[Wide]) -> Value {
    json!(wide.iter().map(|w| json!({ "id": rep.decl_id(w.node), "stores": w.stores })).collect::<Vec<_>>())
}

/// `sendOrder writes 4 stores, not followed: review it by name`. Without `all`, only where no screen is named.
pub fn wide_text(rep: &Report, wide: &[Wide], all: bool) -> Vec<String> {
    let told: Vec<&Wide> = wide.iter().filter(|w| all || w.alone).collect();
    let first = if all { usize::MAX } else { FIRST };
    let mut out: Vec<String> = told.iter().take(first).map(|w| format!("{} writes {} stores, not followed: review it by name", rep.built.graph.node_name[w.node as usize], w.stores)).collect();
    if told.len() > first {
        out.push(format!("+{} more functions not followed (--all lists them)", told.len() - first));
    }
    out
}

/// `shows the result (inferred): /history, which reads records of useRecords, written by sync`
pub fn text(rep: &Report, list: &[Shown], all: bool) -> Vec<String> {
    let first = if all { usize::MAX } else { FIRST };
    let some = |names: Vec<String>| {
        let more = names.len().saturating_sub(first);
        let mut out = names.into_iter().take(first).collect::<Vec<_>>().join(", ");
        if more > 0 {
            out += &format!(" +{more} more");
        }
        out
    };
    let mut out: Vec<String> = list
        .iter()
        .filter(|s| all || s.nearest)
        .take(first)
        .map(|s| {
            let name = |n: u32| &rep.built.graph.node_name[n as usize];
            let mut urls: Vec<String> = Vec::new();
            for u in s.screens.iter().map(|x| rep.screen_label(x.0)) {
                if !urls.contains(&u) {
                    urls.push(u);
                }
            }
            let reads = if urls.len() == 1 { "which reads" } else { "which read" };
            let keys = some(s.keys.named.iter().cloned().collect());
            let what = match s.place {
                Place::Store(n) if s.keys.any => name(n).clone(),
                Place::Store(n) => format!("{keys} of {}", name(n)),
                Place::Cache(_) if s.keys.any => "the query cache".into(),
                Place::Cache(_) => format!("{keys} in the query cache"),
                Place::Tables => format!("table{} {keys}", if s.keys.named.len() > 1 { "s" } else { "" }),
            };
            let did = match s.place {
                Place::Store(_) => "written",
                Place::Cache(_) => "refreshed",
                Place::Tables => "saved",
            };
            let writer = |(_, own, other): &(String, String, Option<(u32, u32)>)| match other {
                None => own.clone(),
                Some((c, 1)) => format!("{}, which calls {own}", name(*c)),
                Some((c, _)) => format!("{} from what {own} gives", name(*c)),
            };
            let by = some(s.by.iter().map(writer).collect());
            let how = if s.on_pick { "also shows" } else { "shows" };
            format!("{how} the result (inferred): {}, {reads} {what}, {did} by {by}", some(urls))
        })
        .collect();
    let more = list.len() - out.len();
    if more > 0 {
        let stores = match (list.iter().all(|s| matches!(s.place, Place::Store(_))), more) {
            (true, 1) => "store",
            (true, _) => "stores",
            (false, 1) => "place it writes to",
            (false, _) => "places it writes to",
        };
        // With no line above: a suggested screen shows the nearest result, and only distant writes are left.
        out.push(if out.is_empty() {
            format!("may also show on screens that read {more} other {stores} (--all lists them)")
        } else {
            format!("shows the result: +{more} more {stores} (--all lists them)")
        });
    }
    out
}
