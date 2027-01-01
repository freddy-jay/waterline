//! `--data NAME`: one piece of data and everything around it. Who saves a table, a store, a context or a query key,
//! which control starts that save, and which screens show the data. Without a name: everything the app keeps.
//!
//! Made of what the other reports know: the reads and saves of the SQL (`system`), the keys of the query cache
//! (`query_cache`), the uses of a store (`actions`). The controls are read from the source (`control`).

mod after_failure;
mod control;
mod effects;
mod emptied;
mod first;
mod out;
pub mod later;
pub mod named_queues;
mod played;
pub mod removed;
pub mod same;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::rc::Rc;

use anyhow::{Result, bail};
use rayon::prelude::*;
use waterline_core::{INIT, Timing};

use crate::actions::results::{Results, StoreWrite, tables};
use crate::actions::{Actions, makes_store};
use crate::contexts::Contexts;
use crate::device_storage::{self, Does, Shelf};
use crate::persisted::{self, Kept};
use crate::query_cache::{Key, Lib, QueryCache, What as Refreshed, Write};
use crate::report::Report;
use crate::surfaces::triggers::Trigger;
use crate::system::sql::{Kind, op};
use crate::system::{Role, SystemBuilt};
use crate::values::Text;
use control::{What, Words};

/// How many declarations may stand between a control and the save.
const DEPTH: u32 = 8;

/// A piece of data the app keeps.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Data {
    /// A table or a view, by its node.
    Table(u32),
    Store(u32),
    /// Every key of the query cache that starts with this text.
    Query(String),
    Context(u32),
    /// A key on the device.
    Device(Shelf, Text),
}

/// What makes a save run.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Cause {
    /// The element, and the prop that holds the handler.
    Control(Trigger, String),
    Effect,
    /// An endpoint, a webhook, a worker or a job, by its place in `SystemBuilt::entries`.
    Entry(usize),
    /// Top-level code, which runs when its file loads.
    Load,
    /// A component or a function that nothing was found to start.
    Code,
}

impl Cause {
    /// It is no press: an effect, a job, a file that loads.
    fn is_alone(&self) -> bool {
        matches!(self, Cause::Effect | Cause::Entry(_) | Cause::Load)
    }
}

/// What starts a save, and where.
pub struct Start {
    pub cause: Cause,
    pub node: u32,
    pub line: Option<u32>,
    pub screens: Screens,
}

/// The screens that draw a declaration.
#[derive(Default, Clone)]
pub struct Screens {
    pub list: Vec<u32>,
    /// Of these, the ones that use it only on an event or in an effect.
    pub later: Vec<u32>,
    /// Shared layouts that draw it.
    pub layouts: usize,
}

pub struct Saver {
    pub node: u32,
    /// `insert`, `update`, `delete`, `write` for a store, `refresh` for a query, `give` for the provider of a context.
    pub does: Vec<&'static str>,
    /// The same for each list or value of a store, where it is known.
    pub lists: Vec<(String, Vec<&'static str>)>,
    /// The keys of the store or of the query cache; else empty.
    pub keys: BTreeSet<String>,
    pub starts: Vec<Start>,
}

pub struct Reader {
    pub node: u32,
    pub keys: BTreeSet<String>,
    /// It draws again when the data changes. A table is read once, when the code runs.
    pub live: bool,
    pub screens: Screens,
    /// Entry points that run it.
    pub entries: Vec<usize>,
}

pub struct View {
    pub data: Data,
    pub savers: Vec<Saver>,
    pub readers: Vec<Reader>,
    /// Queries whose key could not be read: they may read it too.
    pub unread: Vec<u32>,
    /// For a store that `persist` keeps on the device.
    pub kept: Option<Kept>,
}

/// One line of the list of everything: how many declarations save and read it.
pub struct Row {
    pub kind: &'static str,
    pub name: String,
    pub node: Option<u32>,
    pub savers: usize,
    pub readers: usize,
    /// Everything that reads it is in the database.
    pub inside: bool,
    /// For a store that `persist` keeps on the device.
    pub kept: Option<Kept>,
}

pub struct Views<'r> {
    rep: &'r Report<'r>,
    results: Results<'r>,
    cache: Option<QueryCache<'r>>,
    contexts: Option<Contexts<'r>>,
    device: Option<Rc<Vec<device_storage::Use>>>,
    kept: Option<HashMap<u32, Kept>>,
    users: Vec<Vec<u32>>,
    entries: HashMap<u32, usize>,
    screens: HashMap<u32, Screens>,
    /// What `read_ahead` found, for `controls` to take.
    ahead: HashMap<(u32, Words), control::Found>,
}

fn def(s: &SystemBuilt, n: u32) -> Option<Kind> {
    s.info.get(&n).filter(|i| i.role == Role::Def).map(|i| i.kind)
}

/// Whether a key of the query cache is what `name` asks for: its first text, or the start of the key as written.
fn asks(name: &str, k: &Key) -> bool {
    let first = k.parts.first().is_some_and(|p| p.whole && p.head == name);
    first || name.starts_with('[') && k.to_string().trim_end_matches(']').starts_with(name.trim_end_matches(']'))
}

/// How many files to read at the same time where the first may already hold the answer.
fn at_once() -> usize {
    rayon::current_num_threads().clamp(1, 16)
}

fn find_controls(rep: &Report, n: u32, words: Words) -> control::Found {
    let file = rep.file(rep.built.graph.node_file[n as usize]);
    let Some(&(_, a, b)) = rep.built.ranges.get(file).and_then(|r| r.iter().find(|r| r.0 == rep.built.graph.node_name[n as usize])) else { return Default::default() };
    std::fs::read_to_string(rep.cfg.root.join(file)).map(|t| control::find(file, &t, (a, b), words)).unwrap_or_default()
}

impl<'r> Views<'r> {
    pub fn new(rep: &'r Report<'r>, actions: &'r Actions, files: &'r HashSet<String>) -> Views<'r> {
        Views {
            rep,
            results: Results::new(rep, actions, files),
            cache: crate::query_cache::used(rep).then(|| QueryCache::new(rep, files)),
            contexts: None,
            device: None,
            kept: None,
            users: crate::test_reach::users(rep),
            entries: rep.built.system.iter().flat_map(|s| s.entries.iter().enumerate()).map(|(i, e)| (e.node, i)).collect(),
            screens: HashMap::default(),
            ahead: HashMap::default(),
        }
    }

    fn name(&self, n: u32) -> &'r str {
        &self.rep.built.graph.node_name[n as usize]
    }

    fn file(&self, n: u32) -> &'r str {
        self.rep.file(self.rep.built.graph.node_file[n as usize])
    }

    fn is_sql(&self, n: u32) -> bool {
        self.file(n).ends_with(".sql")
    }

    fn is_test(&self, n: u32) -> bool {
        crate::config::is_test_file(self.file(n)) || self.rep.built.system.as_ref().is_some_and(|s| s.sql_tests.contains(&n))
    }

    /// The tables and views, with their names.
    fn tables(&self) -> Vec<(u32, &'r str)> {
        let all = self.rep.built.system.iter().flat_map(|s| &s.info);
        let mut out: Vec<_> = all.filter(|(_, i)| i.role == Role::Def && matches!(i.kind, Kind::Table | Kind::View)).map(|(&n, i)| (n, i.key.as_str())).collect();
        out.sort_by_key(|t| t.1);
        out
    }

    fn stores(&self) -> Vec<u32> {
        (0..self.rep.built.graph.node_name.len() as u32).filter(|&n| makes_store(self.rep, n) && !self.is_test(n)).collect()
    }

    /// How a store is kept on the device, when it is.
    fn kept(&mut self, store: u32) -> Option<Kept> {
        if self.kept.is_none() {
            self.kept = Some(persisted::find(self.rep, &self.stores()));
        }
        self.kept.as_ref()?.get(&store).cloned()
    }

    fn contexts_made(&self) -> Vec<u32> {
        let mut out: Vec<u32> = self.rep.built.context.iter().copied().filter(|&n| !self.is_test(n)).collect();
        out.sort_unstable();
        out
    }

    /// The keys on the device, and who reads and saves each.
    fn device(&mut self) -> Rc<Vec<device_storage::Use>> {
        if self.device.is_none() {
            self.keep_device(device_storage::uses(self.rep));
        }
        self.device.clone().unwrap_or_default()
    }

    fn keep_device(&mut self, uses: Vec<device_storage::Use>) {
        self.device = Some(Rc::new(uses.into_iter().filter(|u| u.is_known()).collect()));
    }

    /// The uses of a key, and of the ones that may be the same: `draft:*` and `draft:7`.
    fn device_uses(&mut self, shelf: Shelf, key: &Text, saves: bool) -> Vec<device_storage::Use> {
        let own = |u: &&device_storage::Use| u.shelf == shelf && (u.does != Does::Read) == saves && u.key.same(key).is_some();
        self.device().iter().filter(own).cloned().collect()
    }

    /// Who gives a context its value, and who takes it.
    fn around(&mut self, context: u32) -> (BTreeSet<u32>, BTreeSet<u32>) {
        let rep = self.rep;
        self.contexts.get_or_insert_with(|| Contexts::new(rep)).around(context)
    }

    /// What a name stands for: `orders`, `db:orders`, `useCart`, `store/cart.ts:useCart`, `['orders', 'open']`.
    pub fn named(&mut self, name: &str) -> Vec<Data> {
        let table = name.strip_prefix("db:").unwrap_or(name);
        let mut out: Vec<Data> = self.tables().into_iter().filter(|(_, k)| *k == table || k.strip_prefix("public.") == Some(table) || table.strip_prefix("public.") == Some(*k)).map(|t| Data::Table(t.0)).collect();
        if name.starts_with("db:") {
            return out;
        }
        // A store also by its name on the device.
        for n in self.stores() {
            if self.name(n) == name || self.rep.decl_id(n) == name || self.kept(n).is_some_and(|k| k.is(name)) {
                out.push(Data::Store(n));
            }
        }
        out.extend(self.contexts_made().into_iter().filter(|&n| self.name(n) == name || self.rep.decl_id(n) == name).map(Data::Context));
        // `draft`, or as the list prints it: `AsyncStorage 'draft'`.
        let keys: BTreeSet<(Shelf, Text)> = self.device().iter().map(|u| (u.shelf, u.key.clone())).collect();
        out.extend(keys.into_iter().filter(|(s, k)| k.head == name || format!("{} {k}", s.name()) == name || k.to_string() == name).map(|(s, k)| Data::Device(s, k)));
        if self.query_keys().iter().any(|k| asks(name, k)) {
            out.push(Data::Query(name.to_string()));
        }
        out
    }

    /// Every key that a query reads or a save refreshes.
    fn query_keys(&mut self) -> BTreeSet<Key> {
        let Some(c) = &mut self.cache else { return BTreeSet::new() };
        let written: Vec<Key> = c.all_writes().into_iter().filter_map(|w| if let Refreshed::Key(k, _) = w.what { Some(k) } else { None }).collect();
        c.reads().into_iter().filter_map(|r| r.2).chain(written).collect()
    }

    fn screens(&mut self, n: u32) -> Screens {
        if let Some(s) = self.screens.get(&n) {
            return s.clone();
        }
        let s = Self::find_screens(self.rep, n);
        self.screens.insert(n, s.clone());
        s
    }

    /// Finds the screens of many declarations at the same time, for `screens` to answer from.
    fn find_all_screens(&mut self, nodes: impl Iterator<Item = u32>) {
        let rep = self.rep;
        let new: BTreeSet<u32> = nodes.filter(|n| !self.screens.contains_key(n)).collect();
        let found: Vec<_> = new.into_par_iter().map(|n| (n, Self::find_screens(rep, n))).collect();
        self.screens.extend(found);
    }

    fn find_screens(rep: &Report, n: u32) -> Screens {
        let hit = rep.engine.drawn_by(&[n]);
        // A screen that uses it both ways shows it at once.
        let mut by: BTreeMap<u32, bool> = BTreeMap::new();
        for h in &hit.draws {
            let later = h.timing == Timing::Later;
            by.entry(h.screen).and_modify(|l| *l &= later).or_insert(later);
        }
        let layouts = hit.layouts.iter().filter(|l| l.tier == waterline_core::Tier::Draws).map(|l| l.layout).collect::<BTreeSet<_>>().len();
        Screens { list: by.keys().copied().collect(), later: by.iter().filter(|b| *b.1).map(|b| *b.0).collect(), layouts }
    }

    /// The entry points that run a declaration.
    fn behind(&self, n: u32) -> Vec<usize> {
        let (mut seen, mut todo, mut out) = (HashSet::from_iter([n]), vec![n], BTreeSet::new());
        while let Some(n) = todo.pop() {
            match self.entries.get(&n) {
                // What requests an entry point does not run its code.
                Some(&i) => drop(out.insert(i)),
                None => todo.extend(self.users[n as usize].iter().copied().filter(|&u| seen.insert(u))),
            }
        }
        out.into_iter().collect()
    }

    /// The words the code that uses `n` has for it.
    fn words(&self, n: u32, so_far: &Words) -> Words {
        let Some(s) = &self.rep.built.system else { return Words::name(self.name(n)) };
        if let Some(&i) = self.entries.get(&n) {
            return Words::text(&s.entries[i].name);
        }
        match s.info.get(&n) {
            // An overload has its number of arguments in its key: `save_order/2`.
            Some(i) if i.kind == Kind::Function => Words::text(i.key.split('/').next().unwrap_or(&i.key)),
            // A trigger or a policy: what saves to its table runs it. The next node says which one.
            Some(_) => Words::default(),
            None => match self.name(n).rsplit_once(" on ").filter(|_| self.is_sql(n)) {
                Some((_, table)) => Words::text(table),
                None if self.rep.built.reexports.contains(&n) => {
                    let mut w = so_far.clone();
                    w.names.insert(self.name(n).to_string());
                    w
                }
                None => Words::name(self.name(n)),
            },
        }
    }

    /// What starts a save made in `saver`, the nearest first.
    fn starts(&mut self, saver: u32, first: Words) -> Vec<Start> {
        self.starts_until(saver, first, false)
    }

    /// `alone`: stops at the first cause that is no press, and leaves the screens out.
    fn starts_until(&mut self, saver: u32, first: Words, alone: bool) -> Vec<Start> {
        let mut out: Vec<Start> = Vec::new();
        let mut seen = HashSet::from_iter([saver]);
        // The last: an effect on the way starts it already, so a component without a control says nothing more.
        let mut todo: VecDeque<(u32, Words, u32, bool)> = VecDeque::from([(saver, first, 0, false)]);
        let mut read = 0;
        while let Some((n, words, depth, mut started)) = todo.pop_front() {
            if alone && out.iter().any(|s| s.cause.is_alone()) {
                break;
            }
            if read == 0 {
                let next: Vec<(u32, Words)> = todo.iter().take(at_once() - 1).map(|t| (t.0, t.1.clone())).chain([(n, words.clone())]).collect();
                read = next.len();
                self.read_ahead(next);
            }
            read -= 1;
            let mut add = |me: &mut Self, cause: Cause, line: Option<u32>| {
                let screens = if alone || matches!(cause, Cause::Entry(_)) { Screens::default() } else { me.screens(n) };
                out.push(Start { cause, node: n, line, screens });
            };
            if let Some(&i) = self.entries.get(&n) {
                add(self, Cause::Entry(i), self.rep.line_of(n));
            } else if self.name(n) == INIT {
                add(self, Cause::Load, None);
                continue;
            } else if let Some(runs) = self.results.runs(n, &words.names.iter().chain(&words.texts).map(String::as_str).collect::<Vec<_>>()) {
                // An action of a store: the code that calls that action.
                if runs.is_empty() && !started {
                    add(self, Cause::Code, self.rep.line_of(n));
                }
                for (u, fields) in runs {
                    if depth < DEPTH && !self.is_test(u) && seen.insert(u) {
                        todo.push_back((u, Words { fields, ..Default::default() }, depth + 1, started));
                    }
                }
                continue;
            } else if !self.is_sql(n) && !self.rep.built.reexports.contains(&n) {
                let found = self.controls(n, words.clone());
                let (draws, effect) = (found.draws, found.starts.iter().any(|s| s.1 == What::Effect));
                let none = found.starts.is_empty();
                started |= effect;
                for (line, what) in found.starts {
                    add(self, if let What::Control(t, p) = what { Cause::Control(t, p) } else { Cause::Effect }, Some(line));
                }
                if draws {
                    if none && !started {
                        add(self, Cause::Code, self.rep.line_of(n));
                    }
                    continue;
                }
                // A hook whose effect saves, and that gives no save to its caller.
                if effect && !found.given {
                    continue;
                }
            }
            let next = self.words(n, &words);
            let users: Vec<u32> = self.users[n as usize].iter().copied().filter(|&u| !self.is_test(u)).collect();
            if users.is_empty() && !self.entries.contains_key(&n) && n != saver && !self.is_sql(n) {
                out.push(Start { cause: Cause::Code, node: n, line: self.rep.line_of(n), screens: Screens::default() });
            }
            if depth < DEPTH {
                todo.extend(users.into_iter().filter(|&u| seen.insert(u)).map(|u| (u, next.clone(), depth + 1, started)));
            }
        }
        out
    }

    /// How the code that writes to a store names the write.
    fn words_of(&self, store: u32, w: &StoreWrite) -> Words {
        if w.actions.is_empty() { Words::name(self.name(store)) } else { Words { fields: w.actions.clone(), ..Default::default() } }
    }

    /// What starts a write to a store. Several actions in one place, each with its own keys, count as one save.
    fn store_starts(&mut self, store: u32, w: &StoreWrite, alone: bool) -> Vec<Start> {
        self.starts_until(w.node, self.words_of(store, w), alone)
    }

    /// Reads the controls of several declarations at the same time, for `controls` to answer from.
    fn read_ahead(&mut self, mut of: Vec<(u32, Words)>) {
        // Only what `starts_until` asks `controls` for.
        let asks = |n: u32| !self.entries.contains_key(&n) && self.name(n) != INIT && !self.is_sql(n) && !self.rep.built.reexports.contains(&n) && !self.results.is_store(n);
        of.retain(|k| asks(k.0) && !self.ahead.contains_key(k));
        // One alone is read when it is asked for.
        if of.len() > 1 {
            let rep = self.rep;
            let found: Vec<_> = of.into_par_iter().map(|(n, words)| ((n, words.clone()), find_controls(rep, n, words))).collect();
            self.ahead.extend(found);
        }
    }

    fn controls(&mut self, n: u32, words: Words) -> control::Found {
        let key = (n, words);
        self.ahead.remove(&key).unwrap_or_else(|| find_controls(self.rep, n, key.1))
    }

    /// The declarations that save to a table themselves, with what they do to it.
    fn table_savers(&self, t: u32) -> Vec<(u32, u8)> {
        let Some(s) = &self.rep.built.system else { return Vec::new() };
        let mut out: Vec<(u32, u8)> = s.access.iter().filter(|((_, to), a)| *to == t && *a & op::SAVE != 0).map(|(&(from, _), &a)| (from, a & op::SAVE)).collect();
        // A change of the schema is no save the app makes.
        out.retain(|&(n, _)| !self.is_test(n) && s.info.get(&n).is_none_or(|i| i.role == Role::Def));
        out.sort_by_key(|&(n, _)| (s.info.contains_key(&n), self.rep.decl_id(n)));
        out
    }

    /// The code that reads a table. When there is none, what reads it inside the database, such as a function that a
    /// trigger runs before each save.
    fn table_readers(&self, t: u32) -> Vec<u32> {
        let mut out: Vec<u32> = tables::readers(self.rep, t, &self.users).into_iter().filter(|&n| !self.is_test(n)).collect();
        if let (true, Some(s)) = (out.is_empty(), &self.rep.built.system) {
            let reads = |&&n: &&u32| def(s, n).is_some() && s.access.get(&(n, t)).is_some_and(|a| a & op::READ != 0);
            out.extend(self.users[t as usize].iter().filter(reads));
        }
        out.sort_by_key(|&n| self.rep.decl_id(n));
        out
    }

    pub fn view(&mut self, data: Data) -> View {
        let mut savers: Vec<Saver> = Vec::new();
        // The keys, and whether what reads it draws again when the data changes.
        let mut reads: BTreeMap<u32, (BTreeSet<String>, bool)> = BTreeMap::new();
        let mut unread = Vec::new();
        match &data {
            &Data::Table(t) => {
                let key = self.rep.built.system.as_ref().map_or("", |s| s.info[&t].key.as_str());
                for (node, ops) in self.table_savers(t) {
                    let does = op::SAVES.iter().filter(|(o, _)| ops & o != 0).map(|(_, w)| *w).collect();
                    let starts = self.starts(node, Words::text(key));
                    savers.push(Saver { node, does, lists: Vec::new(), keys: BTreeSet::new(), starts });
                }
                reads.extend(self.table_readers(t).into_iter().map(|n| (n, (BTreeSet::new(), false))));
            }
            &Data::Store(s) => {
                let used = self.results.of_store(s);
                let any = |k: &crate::actions::state::StateKeys| if k.any { BTreeSet::from(["*".to_string()]) } else { k.named.clone() };
                let writes: Vec<StoreWrite> = used.writes.iter().filter(|w| !w.keys.is_empty() && !self.is_test(w.node)).cloned().collect();
                let found = effects::on_store(self.rep, s, &writes);
                for w in &writes {
                    let starts = self.store_starts(s, w, false);
                    savers.push(Saver { node: w.node, does: effects::words(found.get(&w.node).map(|f| &f.0), &BTreeSet::from([Does::Write])), lists: found.get(&w.node).map_or(Vec::new(), |f| f.1.iter().map(|(k, f)| (k.clone(), effects::words(Some(f), &BTreeSet::new()))).collect()), keys: any(&w.keys), starts });
                }
                for r in used.reads.iter().filter(|r| !self.is_test(r.node)) {
                    let e = reads.entry(r.node).or_default();
                    e.0.extend(any(&r.keys));
                    e.1 |= r.live;
                }
            }
            &Data::Context(c) => {
                let (givers, takers) = self.around(c);
                savers.extend(givers.into_iter().map(|node| Saver { node, does: vec!["give"], lists: Vec::new(), keys: BTreeSet::new(), starts: Vec::new() }));
                reads.extend(takers.into_iter().map(|n| (n, (BTreeSet::new(), true))));
            }
            Data::Device(shelf, key) => {
                let mut by: BTreeMap<u32, Vec<device_storage::Use>> = BTreeMap::new();
                for u in self.device_uses(*shelf, key, true) {
                    by.entry(u.node).or_default().push(u);
                }
                let callers = |n: u32| self.users[n as usize].iter().copied().filter(|&u| !self.is_test(u)).collect();
                let found = effects::on_device(self.rep, &data, &by.keys().copied().collect(), self.device.as_ref().map_or(&[], |d| &d[..]), callers, effects::Sent::Counts);
                for n in found.keys() {
                    by.entry(*n).or_default();
                }
                for (node, uses) in by {
                    let does = effects::words(found.get(&node), &uses.iter().map(|u| u.does).collect());
                    let keys = uses.iter().map(|u| u.key.to_string()).filter(|k| *k != key.to_string()).collect();
                    let starts = self.starts(node, Words { at: uses.iter().map(|u| u.at.1).collect(), ..Default::default() });
                    savers.push(Saver { node, does, lists: Vec::new(), keys, starts });
                }
                for u in self.device_uses(*shelf, key, false) {
                    let e = reads.entry(u.node).or_default();
                    e.0.extend(Some(u.key.to_string()).filter(|k| *k != key.to_string()));
                }
            }
            Data::Query(name) => {
                let Some(mut cache) = self.cache.take() else { return View { data, savers, readers: Vec::new(), unread, kept: None } };
                let mut by: BTreeMap<u32, Vec<Write>> = BTreeMap::new();
                for w in cache.all_writes() {
                    if matches!(&w.what, Refreshed::Key(k, _) if asks(name, k)) {
                        by.entry(w.node).or_default().push(w);
                    }
                }
                let mut libs: BTreeSet<Lib> = by.values().flatten().map(|w| w.lib).collect();
                for (n, lib, key) in cache.reads() {
                    if let Some(k) = key.filter(|k| asks(name, k)) {
                        libs.insert(lib);
                        let e = reads.entry(n).or_default();
                        e.0.insert(k.to_string());
                        e.1 = true;
                    }
                }
                unread = libs.into_iter().flat_map(|l| cache.unread(l)).collect();
                self.cache = Some(cache);
                for (node, writes) in by {
                    let keys = writes.iter().map(|w| w.what.name()).collect();
                    let starts = self.starts(node, Words { at: writes.iter().map(|w| w.at).collect(), ..Default::default() });
                    savers.push(Saver { node, does: vec!["refresh"], lists: Vec::new(), keys, starts });
                }
            }
        }
        self.find_all_screens(reads.keys().copied());
        let readers = reads.into_iter().map(|(node, (keys, live))| Reader { node, keys, live, screens: self.screens(node), entries: self.behind(node) }).collect();
        let kept = if let Data::Store(s) = data { self.kept(s) } else { None };
        View { data, savers, readers, unread, kept }
    }

    /// Everything the app keeps, with how many declarations save and read it.
    pub fn list(&mut self) -> Vec<Row> {
        let mut out: Vec<Row> = Vec::new();
        let kind = |me: &Self, n: u32| if me.rep.built.system.as_ref().and_then(|s| def(s, n)) == Some(Kind::View) { "view" } else { "table" };
        for (n, name) in self.tables() {
            let readers = self.table_readers(n);
            let inside = readers.first().is_some_and(|&r| self.is_sql(r));
            out.push(Row { kind: kind(self, n), name: name.to_string(), node: Some(n), savers: self.table_savers(n).len(), readers: readers.len(), inside, kept: None });
        }
        for s in self.stores() {
            let used = self.results.of_store(s);
            let of = |l: Vec<u32>| l.into_iter().filter(|&n| !self.is_test(n)).collect::<BTreeSet<_>>().len();
            let savers = of(used.writes.iter().filter(|w| !w.keys.is_empty()).map(|w| w.node).collect());
            let readers = of(used.reads.iter().map(|r| r.node).collect());
            out.push(Row { kind: "store", name: self.name(s).to_string(), node: Some(s), savers, readers, inside: false, kept: self.kept(s) });
        }
        for c in self.contexts_made() {
            let (givers, takers) = self.around(c);
            out.push(Row { kind: "context", name: self.name(c).to_string(), node: Some(c), savers: givers.len(), readers: takers.len(), inside: false, kept: None });
        }
        let keys: BTreeSet<(Shelf, Text)> = self.device().iter().map(|u| (u.shelf, u.key.clone())).collect();
        for (s, k) in keys {
            let mut of = |saves| self.device_uses(s, &k, saves).iter().map(|u| u.node).collect::<BTreeSet<_>>().len();
            out.push(Row { kind: "device", name: format!("{} {k}", s.name()), node: None, savers: of(true), readers: of(false), inside: false, kept: None });
        }
        let keys = self.query_keys();
        if let Some(c) = &mut self.cache {
            let writes = c.all_writes();
            let reads = c.reads();
            for k in keys {
                // A key alone is refreshed by a save of a shorter one too.
                let refreshes = |w: &&Write| match &w.what {
                    Refreshed::Key(x, exact) => x == &k || x.reaches(&k, *exact).is_some(),
                    _ => false,
                };
                let savers = writes.iter().filter(refreshes).map(|w| w.node).collect::<BTreeSet<_>>().len();
                let readers = reads.iter().filter(|r| r.2.as_ref().is_some_and(|q| q == &k || k.reaches(q, false).is_some())).map(|r| r.0).collect::<BTreeSet<_>>().len();
                out.push(Row { kind: "query", name: k.to_string(), node: None, savers, readers, inside: false, kept: None });
            }
        }
        out
    }
}

/// The report. `name`: empty for the list of everything.
pub fn run(rep: &Report, name: &str, json: bool, all: bool) -> Result<()> {
    let (actions, files) = (Actions::default(), rep.built.graph.files.iter().cloned().collect());
    let mut views = Views::new(rep, &actions, &files);
    let print = |v: serde_json::Value| println!("{}", serde_json::to_string_pretty(&v).unwrap());
    if name.is_empty() {
        let private = crate::private::all(rep, None);
        let rows = views.list();
        if json {
            let mut v = out::list_json(rep, &rows);
            v["private"] = crate::private::list_json(&private);
            print(v);
        } else {
            out::list_text(rep, &rows);
            crate::private::list_text(rep, &private);
        }
        return Ok(());
    }
    let found = views.named(name);
    let private = crate::private::find(rep, &crate::private::named(rep, name).into_iter().collect::<Vec<_>>(), None);
    if found.is_empty() && private.is_empty() {
        bail!("no table, store, key or context {name}: `waterline --data` lists them. To see where a field of that name leaves the device, name it under [[private]] in waterline.toml");
    }
    let found: Vec<View> = found.into_iter().map(|d| views.view(d)).collect();
    let locale = crate::surfaces::locale(rep);
    if json {
        let mut v = out::views_json(rep, &found, locale.as_ref());
        v["private"] = crate::private::json(rep, &private);
        print(v);
        return Ok(());
    }
    for (i, v) in found.iter().enumerate() {
        if i > 0 {
            println!();
        }
        v.text(rep, locale.as_ref(), all);
    }
    crate::private::text(rep, &private, all, !found.is_empty());
    Ok(())
}
