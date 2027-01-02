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
pub mod kept;
pub mod late;
pub mod main_screens;
pub mod tables;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::rc::Rc;
use std::sync::Arc;

use oxc_span::Span;
use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::{Hit, INIT, Timing, label_has};

use fills::{Fill, Filled};

use super::carry::Word;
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
/// A result that more screens draw than this, with none named in the config, points at no single one to open first.
const FEW: usize = 5;
/// How many calls away the write may be for its screen to come first with none named in the config. What lies further is
/// mostly a log or a message that all code writes, or a helper such as one for dates.
const CLOSE: u32 = 1;
const FIRST_COMPACT: usize = 10;

/// Where a change writes to. Its keys: of the store's state, of the cached queries, or the names of the tables.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
enum Place {
    Store(u32),
    Cache(Lib),
    Tables,
}

/// What changed and may write to a store.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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
    /// How many calls away the nearest write is that a picked screen shows, and whether one is a main screen.
    near_pick: Option<(u32, bool)>,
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
    /// How many of them may draw it: the others only check it.
    drawing: usize,
    /// How many calls away the nearest write is: 0 in the changed function itself.
    calls: u32,
    /// The config names its first screen as where people look at it. It is always told, and first.
    main: bool,
    /// Some change has no nearer write that a screen shows.
    nearest: bool,
    /// A picked screen shows these keys too. It may only use them for a detail, so the others are named as well.
    on_pick: bool,
}

impl Found {
    /// The screen to open first to see the result, when it is clear which, and the place it shows: a main screen from the
    /// config, or the best one when few screens draw what is written close by. None when a picked screen shows it as well.
    pub fn lead(&self, rep: &Report) -> Option<(u32, &Shown)> {
        if let Some(s) = self.list.first().filter(|s| s.main) {
            return self.near_pick.is_none_or(|(calls, main)| !main && s.calls <= calls).then(|| (s.screens[0].0, s));
        }
        // Many screens read a table, for many reasons.
        let near = || self.list.iter().filter(|s| s.nearest && s.place != Place::Tables);
        // One URL in several tabs is one screen to look at.
        let drawn: BTreeSet<&str> = near().flat_map(|s| s.screens.iter().take(s.drawing)).map(|x| rep.built.graph.screens[x.0 as usize].url.as_str()).collect();
        if self.on_pick || drawn.len() > FEW {
            return None;
        }
        near().find(|s| s.drawing > 0 && s.calls <= CLOSE).map(|s| (s.screens[0].0, s))
    }
}

impl Shown {
    /// Whether a changed declaration writes it, itself or through what it calls.
    pub fn is_by(&self, id: &str) -> bool {
        self.by.iter().any(|b| b.0 == id)
    }

    /// Its screens as the text names them, each once.
    fn urls(&self, rep: &Report) -> Vec<String> {
        let mut seen = HashSet::default();
        self.screens.iter().map(|x| rep.screen_label(x.0)).filter(|u| seen.insert(u.clone())).collect()
    }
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

/// The places a change writes to, and the functions it calls that were not followed: how many stores each writes, and how
/// many calls away it is.
struct Writes {
    places: BTreeMap<Place, Written>,
    wide: Vec<(u32, usize, u32)>,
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

#[derive(Clone)]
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
    /// The answers of `runs_by`, by store and declaration, and the files that were read for a store.
    runs: HashMap<(u32, u32), BTreeSet<String>>,
    runs_read: HashSet<(u32, &'r str)>,
    /// The query cache, when the app has one, and the keys its writes were given.
    cache: Option<QueryCache<'r>>,
    refreshed: HashMap<(Lib, String), Vec<Write>>,
    /// The tables by name.
    tables: HashMap<String, u32>,
    saves: HashMap<u32, bool>,
    /// Place and key (None: any), with the hits of what reads it.
    hits: HashMap<(Place, Option<String>), Rc<Vec<Reads>>>,
    /// The answers of `step`, `wide` and `written`: changes share the functions they call, and each platform asks
    /// for the same changes.
    steps: HashMap<u32, Rc<Step>>,
    wide: HashMap<u32, Option<usize>>,
    written: HashMap<Writer, Rc<Writes>>,
    /// The answers of `tables::reads_most`.
    most: HashMap<u32, bool>,
    /// The answers of `all_filled`, and those of `fills` that were asked for ahead.
    filled: HashMap<(u32, Word), Rc<Filled>>,
    fills: HashMap<u32, Vec<Fill>>,
    /// The answers of `may_write`.
    may_write: HashMap<(u32, u32), bool>,
}

/// What a function writes itself, and the functions it calls.
struct Step {
    writes: Vec<(Place, StateKeys)>,
    calls: Vec<u32>,
}

impl Step {
    fn stores(&self) -> impl Iterator<Item = u32> + '_ {
        self.writes.iter().filter_map(|w| if let Place::Store(s) = w.0 { Some(s) } else { None })
    }
}

/// What finds the uses of one store.
struct Asked<'a> {
    store: u32,
    /// Its actions.
    paths: Vec<Keys>,
    /// What other files import it by.
    names: HashSet<(String, String)>,
    files: BTreeSet<&'a str>,
}

/// The uses of one store in one file: the actions by their place in `Asked::paths`, with the declaration.
struct InFile {
    file: String,
    touches: Touches,
    runs: Vec<(String, usize)>,
}

impl Finder<'_> {
    /// The keys an action of a store writes, itself or through other actions.
    fn action_keys(&self, store: u32, path: &Keys) -> StateKeys {
        let parts: Vec<u32> = std::iter::once(store).chain(self.parts(store)).collect();
        let mut out = StateKeys::default();
        let (mut seen, mut todo) = (HashSet::from_iter([path.clone()]), vec![path.clone()]);
        while let Some(path) = todo.pop() {
            for &p in &parts {
                let Some(found) = self.action_writes(p, &path) else { continue };
                out.add(&found.0);
                todo.extend(found.1.iter().filter(|r| seen.insert((*r).clone())).cloned());
            }
        }
        out
    }

    /// The keys an action writes itself, and the actions it runs. Read once: changes share the actions they call.
    fn action_writes(&self, holder: u32, path: &Keys) -> Option<Arc<(StateKeys, Vec<Keys>)>> {
        let key = (holder, path.clone());
        if let Some(known) = self.writes.lock().unwrap().get(&key) {
            return known.clone();
        }
        let read = || {
            let def = self.def(holder)?;
            let m = def.actions().find(|m| m.path == *path)?;
            let file = self.file(holder);
            state::action_writes(file, &self.text(file)?, self.name(holder), m).map(Arc::new)
        };
        let found = read();
        self.writes.lock().unwrap().insert(key, found.clone());
        found
    }

    /// What a value the store derives is made from: `open()` gives `orders` for `open: () => get().orders.filter(...)`.
    fn derived(&self, store: u32, keys: &mut StateKeys) {
        let parts: Vec<u32> = std::iter::once(store).chain(self.parts(store)).collect();
        // Each with whether its value may be drawn: what it is made from is then drawn too.
        let called = |k: &StateKeys, drawn: bool| -> Vec<(String, bool)> { k.named.iter().filter_map(|n| Some((n.strip_suffix(CALLED)?.to_string(), drawn && k.drawn.contains(n)))).collect() };
        let mut todo = called(keys, true);
        let mut seen = HashSet::default();
        while let Some((name, drawn)) = todo.pop() {
            if !seen.insert((name.clone(), drawn)) {
                continue;
            }
            for &p in &parts {
                let Some(def) = self.def(p) else { continue };
                let Some(m) = def.actions().find(|m| m.path == [name.clone()]) else { continue };
                let (file, of) = (self.file(p), self.name(p));
                let Some(text) = self.text(file) else { continue };
                let mut read = state::action_reads(file, &text, of, m);
                read.drawn = if drawn { read.named.clone() } else { BTreeSet::new() };
                todo.extend(called(&read, drawn));
                keys.add(&read);
            }
        }
    }

    /// Who writes and who reads the state of each store. A file that uses several of them is read once.
    fn uses_of(&self, stores: &[u32]) -> Vec<Uses> {
        let asked: Vec<Asked> = stores.par_iter().map(|&s| self.asked(s)).collect();
        asked.par_iter().zip(self.read_asked(&asked, true)).map(|(a, read)| self.uses_in(a, read)).collect()
    }

    /// Only the actions of each store that these files run, by declaration.
    fn runs_of(&self, stores: &BTreeMap<u32, BTreeSet<&str>>) -> Vec<((u32, u32), String)> {
        let mut asked: Vec<Asked> = stores.keys().map(|&s| self.asked(s)).collect();
        asked.iter_mut().zip(stores.values()).for_each(|(a, files)| a.files.retain(|f| files.contains(f)));
        let runs = |(a, read): (&Asked, Vec<InFile>)| {
            let of = |f: InFile| f.runs.into_iter().filter_map(|(decl, i)| Some(((a.store, self.named(&f.file, &decl)?), a.paths[i].join(".")))).collect::<Vec<_>>();
            read.into_iter().flat_map(of).collect::<Vec<_>>()
        };
        asked.iter().zip(self.read_asked(&asked, false)).flat_map(runs).collect()
    }

    /// The declaration of a file with this name.
    fn named(&self, file: &str, name: &str) -> Option<u32> {
        let nodes = &self.rep.engine.file_nodes[self.rep.built.file_index[file] as usize];
        nodes.iter().copied().find(|&n| self.name(n) == name)
    }

    /// The uses of each store in its files. `state`: also of its state, not only of its actions.
    fn read_asked(&self, asked: &[Asked], state: bool) -> Vec<Vec<InFile>> {
        let rep = self.rep;
        let mut files: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, a) in asked.iter().enumerate() {
            for f in &a.files {
                files.entry(f).or_default().push(i);
            }
        }
        let read = |(file, of): (&str, Vec<usize>)| {
            let text = std::fs::read_to_string(rep.cfg.root.join(file)).ok()?;
            let one = |f: &read::File, a: &Asked| {
                let import = |spec: &str, imported: &str| -> Vec<String> {
                    read::imported_as(&a.names, imported, || self.resolver.resolve(file, spec))
                };
                let own = (file == self.file(a.store)).then_some(self.name(a.store));
                let ask = Ask { source: Source::Store, paths: &a.paths, own, import: &import, parts: &[] };
                let touches = if state { state::touches(f, own, &|s, i| !import(s, i).is_empty()) } else { Default::default() };
                let found = read::uses_in(f, &ask);
                InFile { file: file.to_string(), touches, runs: found.uses.into_iter().map(|(i, p)| (p.decl, i)).collect() }
            };
            read::with_file(file, &text, |f| of.iter().map(|&i| (i, one(f, &asked[i]))).collect::<Vec<_>>())
        };
        let read: Vec<_> = files.into_iter().collect::<Vec<_>>().into_par_iter().filter_map(read).collect();
        let mut by_store: Vec<Vec<InFile>> = asked.iter().map(|_| Vec::new()).collect();
        for (i, f) in read.into_iter().flatten() {
            by_store[i].push(f);
        }
        by_store
    }

    /// What to look for to find the uses of a store, and where.
    fn asked(&self, store: u32) -> Asked<'_> {
        let mut paths: Vec<Keys> = Vec::new();
        for p in std::iter::once(store).chain(self.parts(store)) {
            paths.extend(self.def(p).iter().flat_map(|d| d.actions()).map(|m| m.path.clone()));
        }
        let (names, stand) = self.names(store);
        let files = stand
            .iter()
            .flat_map(|&t| &self.users[t as usize])
            .map(|&u| self.file(u))
            .chain([self.file(store)])
            .filter(|f| !crate::config::is_test_file(f))
            .collect();
        Asked { store, paths, names, files }
    }

    fn uses_in(&self, &Asked { store, ref paths, .. }: &Asked, read: Vec<InFile>) -> Uses {
        let mut out = Uses { actions: paths.iter().filter(|p| p.len() == 1).map(|p| p[0].clone()).collect(), ..Default::default() };
        let mut of_action: HashMap<usize, StateKeys> = HashMap::default();
        for InFile { file, touches, runs } in read {
            let named = |name: &str| self.named(&file, name);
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
        out
    }
}

impl<'r> Results<'r> {
    pub fn new(rep: &'r Report<'r>, actions: &'r Actions, files: &'r HashSet<String>) -> Results<'r> {
        let stores: Vec<u32> = (0..rep.built.graph.node_name.len() as u32).filter(|&n| makes_store(rep, n)).collect();
        Results {
            rep,
            actions,
            fd: Finder::new(rep, stores),
            uses: HashMap::default(),
            runs: HashMap::default(),
            runs_read: HashSet::default(),
            cache: crate::query_cache::used(rep).then(|| QueryCache::new(rep, files)),
            refreshed: HashMap::default(),
            tables: HashMap::default(),
            saves: HashMap::default(),
            hits: HashMap::default(),
            steps: HashMap::default(),
            wide: HashMap::default(),
            written: HashMap::default(),
            most: HashMap::default(),
            filled: HashMap::default(),
            fills: HashMap::default(),
            may_write: HashMap::default(),
        }
    }

    fn uses(&mut self, store: u32) -> Rc<Uses> {
        self.read_uses(&[store].into());
        self.uses[&store].clone()
    }

    /// Reads the uses of several stores at the same time, for `uses` to answer from.
    fn read_uses(&mut self, stores: &BTreeSet<u32>) {
        let new: Vec<u32> = stores.iter().copied().filter(|s| !self.uses.contains_key(s)).collect();
        let read = self.fd.uses_of(&new);
        self.uses.extend(new.into_iter().zip(read.into_iter().map(Rc::new)));
    }

    /// The actions of a store that a declaration runs. Only its file is read, unless the whole store was.
    fn runs_by(&mut self, store: u32, n: u32) -> BTreeSet<String> {
        self.read_runs(&[(store, n)].into());
        match self.uses.get(&store) {
            Some(u) => u.runs.get(&n).cloned(),
            None => self.runs.get(&(store, n)).cloned(),
        }
        .unwrap_or_default()
    }

    /// Reads several at the same time, for `runs_by` to answer from.
    fn read_runs(&mut self, list: &BTreeSet<(u32, u32)>) {
        let mut new: BTreeMap<u32, BTreeSet<&str>> = BTreeMap::new();
        for &(store, n) in list.iter().filter(|a| !self.uses.contains_key(&a.0)) {
            let file = self.fd.file(n);
            if self.runs_read.insert((store, file)) {
                new.entry(store).or_default().insert(file);
            }
        }
        for (at, action) in self.fd.runs_of(&new) {
            self.runs.entry(at).or_default().insert(action);
        }
    }

    /// Reads the stores that these declarations use, for `stores_written` to answer from, and `more` of them. All at
    /// once: many files use several stores, and each is read once.
    pub fn read_stores_of(&mut self, nodes: impl Iterator<Item = u32>, more: &[u32]) {
        let stores = nodes.flat_map(|n| self.fd.uses(n)).filter(|u| self.fd.stores.contains(u)).chain(more.iter().copied()).collect();
        self.read_uses(&stores);
    }

    /// Reads the stores and the refreshes that `step` and `wide` ask for next, of all these functions.
    fn read_ahead(&mut self, nodes: &[u32]) {
        let of = |n: u32| self.fd.uses(n).into_iter();
        let near: BTreeSet<u32> = nodes.iter().filter(|n| !self.steps.contains_key(n)).flat_map(|&n| of(n)).collect();
        let next: BTreeSet<u32> = near.iter().filter(|n| self.calls(**n) && !self.steps.contains_key(n)).flat_map(|&n| of(n)).collect();
        let stores = near.union(&next).copied().filter(|n| self.fd.stores.contains(n)).collect();
        self.read_uses(&stores);
        let steps: Vec<u32> = nodes.iter().chain(near.iter().filter(|n| self.calls(**n))).copied().filter(|n| !self.steps.contains_key(n)).collect();
        if let Some(cache) = &mut self.cache {
            cache.read_ahead(&steps);
        }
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
            return self.fd.stores_of(n).into_iter().map(|s| (s, self.fd.action_keys(s, &path))).filter(|k| !k.1.is_empty()).collect();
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

    /// Whether `n` is a store or a slice of one.
    pub fn is_store(&self, n: u32) -> bool {
        !self.fd.stores_of(n).is_empty()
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

    fn step(&mut self, n: u32) -> Rc<Step> {
        if let Some(s) = self.steps.get(&n) {
            return s.clone();
        }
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
        let out = Rc::new(Step { writes, calls });
        self.steps.insert(n, out.clone());
        out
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
        let stand = self.fd.stand(n);
        let callers: BTreeSet<u32> = stand.iter().flat_map(|&t| self.fd.users[t as usize].iter().copied()).collect();
        self.read_ahead(&callers.iter().copied().filter(|&c| c != n && self.calls(c)).collect::<Vec<_>>());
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
                out.extend(self.step(c).writes.iter().filter(|w| matches!(w.0, Place::Store(_))).map(|(p, k)| (c, *p, k.clone())));
            }
        }
        out
    }

    /// How many stores it writes to, itself or in the functions it calls, when they are many. A function that only calls
    /// such a one is not wide for it.
    fn wide(&mut self, n: u32) -> Option<usize> {
        if let Some(&w) = self.wide.get(&n) {
            return w;
        }
        let step = self.step(n);
        let mut stores: BTreeSet<u32> = step.stores().collect();
        for &c in step.calls.iter().filter(|&&c| c != n) {
            let own: Vec<u32> = self.step(c).stores().collect();
            if own.len() <= WIDE {
                stores.extend(own);
            }
        }
        let wide = Some(stores.len()).filter(|&n| n > WIDE);
        self.wide.insert(n, wide);
        wide
    }

    fn written(&mut self, w: Writer) -> Rc<Writes> {
        if let Some(known) = self.written.get(&w) {
            return known.clone();
        }
        let (places, wide) = self.find_written(w);
        let out = Rc::new(Writes { places, wide });
        self.written.insert(w, out.clone());
        out
    }

    /// The places a change writes to, and the functions it calls that were not followed: how many stores each writes, and
    /// how many calls away it is.
    fn find_written(&mut self, w: Writer) -> (BTreeMap<Place, Written>, Vec<(u32, usize, u32)>) {
        let mut out: BTreeMap<Place, Written> = BTreeMap::new();
        let start = match w {
            Writer::Action(a) => {
                let a = &self.actions.list[a];
                let path: Keys = a.name.split('.').map(String::from).collect();
                for s in self.fd.stores_of(a.node) {
                    let keys = self.fd.action_keys(s, &path);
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
        let (mut seen, mut todo) = (HashSet::from_iter([start]), VecDeque::from([(start, 0)]));
        let mut level = None;
        while let Some((n, depth)) = todo.pop_front() {
            if level != Some(depth) {
                level = Some(depth);
                self.read_ahead(&todo.iter().map(|t| t.0).chain([n]).collect::<Vec<_>>());
            }
            if n != start && let Some(stores) = self.wide(n) {
                wide.push((n, stores, depth));
                continue;
            }
            let step = self.step(n);
            for (place, keys) in &step.writes {
                // Breadth first: the first write found is the nearest.
                out.entry(*place).or_insert_with(|| Written { calls: depth, ..Default::default() }).keys.add(keys);
            }
            if depth < DEPTH {
                todo.extend(step.calls.iter().filter(|&&c| seen.insert(c)).map(|&c| (c, depth + 1)));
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
        let (mut seen, mut todo) = (HashSet::from_iter([wide]), VecDeque::from([(wide, depth)]));
        while let Some((n, depth)) = todo.pop_front() {
            let step = self.step(n);
            for (place, keys) in step.writes.iter().filter(|w| !self.main(w.0).is_empty()) {
                found = true;
                out.entry(*place).or_insert_with(|| Written { calls: depth, wide: true, ..Default::default() }).keys.add(keys);
            }
            if depth < DEPTH {
                todo.extend(step.calls.iter().filter(|&&c| !known.contains(&c) && seen.insert(c)).map(|&c| (c, depth + 1)));
            }
        }
        found
    }

    /// The screens that draw what reads a key of a place.
    fn readers(&mut self, place: Place, key: Option<&String>) -> Rc<Vec<Reads>> {
        let at = (place, key.cloned());
        self.find_readers(vec![at.clone()]);
        self.hits[&at].clone()
    }

    /// Finds the screens that draw what reads each of these at the same time, for `readers` to answer from.
    fn find_readers(&mut self, mut list: Vec<(Place, Option<String>)>) {
        list.retain(|at| !self.hits.contains_key(at));
        let nodes: Vec<(Vec<u32>, Vec<u32>)> = list.iter().map(|(place, key)| self.reading(*place, key.as_ref())).collect();
        let rep = self.rep;
        let reach = |nodes: &[u32], checks: bool| {
            let hits = if nodes.is_empty() { Vec::new() } else { rep.engine.drawn_by(nodes).draws };
            hits.into_iter().filter(|h| h.timing != Timing::Later).map(move |hit| Reads { hit, checks })
        };
        let found: Vec<Vec<Reads>> = nodes.par_iter().map(|(drawing, checking)| reach(drawing, false).chain(reach(checking, true)).collect()).collect();
        self.hits.extend(list.into_iter().zip(found.into_iter().map(Rc::new)));
    }

    /// The declarations that read a key of a place: those that may draw it, and those that only check it.
    fn reading(&mut self, place: Place, key: Option<&String>) -> (Vec<u32>, Vec<u32>) {
        // Of a store: the readers that may draw the value.
        let mut draw: HashSet<u32> = HashSet::default();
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
                read.retain(|&n| !*self.most.entry(n).or_insert_with(|| tables::reads_most(self.rep, n)));
                read
            }
            (Place::Tables, None) => Vec::new(),
        };
        nodes.into_iter().partition(|n| !matches!(place, Place::Store(_)) || draw.contains(n))
    }

    /// The screens of one platform that draw what reads a key, each once, and whether that is at least half of the app.
    /// What the config gives a main screen for says enough, however many read it.
    fn shown(&mut self, place: Place, key: Option<&String>, plat: &str) -> (Vec<Reads>, bool) {
        let mut seen = HashSet::default();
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
            let found = self.written(w);
            let Writes { places: written, wide: not_followed } = &*found;
            self.find_readers(written.iter().flat_map(|(&place, x)| each(&x.keys).map(move |k| (place, k.cloned()))).collect());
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
            for &(node, stores, _) in not_followed {
                wide.entry(node).or_insert(Wide { node, stores, alone: false }).alone |= near[1].or(near[2]).is_none();
            }
            for (&place, &Written { ref keys, calls, caller, .. }) in written {
                let (id, name) = match w {
                    Writer::Decl(n) if self.fd.name(n) == INIT => (self.rep.decl_id(n), "(top-level code)".to_string()),
                    Writer::Decl(n) => (self.rep.decl_id(n), self.fd.name(n).to_string()),
                    Writer::Action(a) => (self.actions.list[a].id(self.rep), self.actions.list[a].label(self.rep)),
                };
                let e = by_place.entry(place).or_default();
                e.0.add(keys);
                let nearest = if place == Place::Tables { near[0] } else { near[1].or(near[2]) };
                e.1.push(By { id, name, keys: keys.clone(), calls, nearest: nearest == Some(calls), caller });
            }
        }
        let (mut out, mut near_pick, mut everywhere) = (Vec::new(), None::<(u32, bool)>, false);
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
                if picks && !aside && hits.iter().any(|r| picked.contains(&r.hit.screen) && (!named || is_main(r))) {
                    let calls = by.iter().filter(|b| b.keys.any || key.is_none_or(|k| b.keys.named.contains(k))).map(|b| b.calls).min().unwrap_or(0);
                    near_pick = Some(near_pick.map_or((calls, named), |(c, m)| (c.min(calls), m || named)));
                }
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
                let drawing = screens.iter().filter(|s| !s.1.0.checks).count();
                let mut by: Vec<&By> = by.iter().filter(|b| (b.keys.any && keys.any) || !b.keys.named.is_disjoint(&keys.named)).collect();
                // A changed function that writes says enough: what else changed that it calls is not told.
                let own: HashSet<&str> = by.iter().filter(|b| b.caller.is_none()).map(|b| b.id.as_str()).collect();
                by.retain(|b| b.caller.is_none_or(|c| !own.contains(self.rep.decl_id(c).as_str())));
                // Where a suggested screen shows it as well, a quarter of the app and the readers of a table say little more.
                let quiet = !main && (aside || (picks && (place == Place::Tables || self.rep.is_many(screens.len() * 2))));
                let calls = by.iter().map(|b| b.calls).min().unwrap_or(0);
                let nearest = main || (!quiet && by.iter().any(|b| b.nearest));
                let by = by.into_iter().map(|b| (b.id.clone(), b.name.clone(), b.caller.map(|c| (c, b.calls)))).collect();
                out.push(Shown { place, keys, by, drawing, calls, main, nearest, on_pick: picks, screens: screens.into_iter().map(|(s, (_, r))| (s, r)).collect() });
            }
        }
        out.sort_by_key(|s| (!s.main, !s.nearest, s.calls, s.on_pick, s.place));
        // One that is itself changed was followed.
        let wide: Vec<Wide> = wide.into_values().filter(|x| !writers.iter().any(|w| matches!(w, Writer::Decl(n) if *n == x.node))).collect();
        let on_pick = near_pick.is_some();
        let none = writes && !on_pick && !everywhere && out.is_empty() && wide.is_empty();
        Found { list: out, on_pick, near_pick, none, wide }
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

/// The screens that read the places of `rest` and are not among the first ones of `told`: the best of each place, then
/// the second of each. What half of the app reads points at no screen, so it is left out.
fn other_screens(rep: &Report, told: &[&Shown], rest: &[&Shown]) -> Vec<String> {
    let lists: Vec<Vec<String>> = rest.iter().filter(|s| s.main || !rep.is_many(s.screens.len())).map(|s| s.urls(rep)).collect();
    let known: HashSet<String> = told.iter().flat_map(|s| s.urls(rep).into_iter().take(FIRST)).collect();
    let mut out: Vec<String> = Vec::new();
    for i in 0..lists.iter().map(Vec::len).max().unwrap_or(0) {
        for u in lists.iter().filter_map(|l| l.get(i)) {
            if !known.contains(u) && !out.contains(u) {
                out.push(u.clone());
            }
        }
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
    let (told, rest): (Vec<&Shown>, Vec<&Shown>) = list.iter().partition(|s| all || s.nearest);
    let rest: Vec<&Shown> = told.iter().skip(first).copied().chain(rest).collect();
    let mut out: Vec<String> = told
        .iter()
        .take(first)
        .map(|s| {
            let name = |n: u32| &rep.built.graph.node_name[n as usize];
            let urls = s.urls(rep);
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
    if !rest.is_empty() {
        let more = rest.len();
        let stores = match (list.iter().all(|s| matches!(s.place, Place::Store(_))), more) {
            (true, 1) => "store",
            (true, _) => "stores",
            (false, 1) => "place it writes to",
            (false, _) => "places it writes to",
        };
        let on = some(other_screens(rep, &told[..told.len().min(first)], &rest));
        // With no line above: a suggested screen shows the nearest result, and only distant writes are left.
        out.push(match (out.is_empty(), on.is_empty()) {
            (true, true) => format!("may also show on screens that read {more} other {stores} (--all lists them)"),
            (true, false) => format!("may also show on {on}: they read {more} other {stores} (--all lists them)"),
            (false, true) => format!("shows the result: +{more} more {stores} (--all lists them)"),
            (false, false) => format!("shows the result: +{more} more {stores}, read on {on} (--all lists them)"),
        });
    }
    out
}
