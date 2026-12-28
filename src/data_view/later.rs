//! What waits on the device and is sent later: a queue of saves made without a connection. A save that waited arrives
//! after others changed the same row, and one whose answer was lost is sent twice. Tests that send at once see neither.
//! For `--test-plan`.
//!
//! A queue is a Zustand store that `persist` keeps, or a key on the device, that says so by its name or by the name of
//! what it holds (`WORDS`) or is named in the config (`named_queues`), with a function that reads it, sends, and writes it
//! again.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashMap as HashMap;

use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::TYPE_ONLY;

use super::effects::{Plays, Sent};
use super::out::{name, place, some};
use super::same::Change;
use super::{Data, Does, Views, after_failure, def, emptied, named_queues, played};
use crate::actions::carry::{self, Ask, Word};
use crate::actions::results::{StoreWrite, tables};
use crate::actions::state::StateKeys;
use crate::play::Call;
use crate::report::Report;
use crate::system::sql::Kind;
use crate::test_plan;

/// Names of what waits to be sent.
const WORDS: [&str; 10] = ["outbox", "queue", "pending", "unsent", "unsynced", "dirty", "offline", "waiting", "tosend", "tosync"];
/// Names of a function that sends what waits, with those: `flushOrders`, `sendQueuedOrders`.
const SENDS: [&str; 3] = ["flush", "drain", "resend"];
/// A function that sends from more queues than this only starts the ones that do.
const MANY_QUEUES: usize = 3;
/// What more functions call than this is a log or a client: it says nothing about what waits.
const MANY_USERS: usize = 25;
const FIRST: usize = 3;
/// Of how many queues it says what stays after a failed send, beside those that the config names.
const PLAYED: usize = 8;

/// One queue that the change has to do with.
pub struct Later {
    queue: Data,
    /// The part of the store that waits, when the config names one.
    part: Option<String>,
    /// The functions that send what waits. Empty: the config names it, and none was found.
    by: Vec<By>,
    /// The tables that both they and the change save.
    tables: BTreeSet<u32>,
    /// The changed declarations: id and name.
    changed: BTreeSet<(String, String)>,
    /// What each of `by` leaves in it after a send failed.
    after: Vec<after_failure::After>,
    /// What takes something out without sending it.
    out: Vec<emptied::Out>,
}

/// A function that sends what waits, or an action of the store.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct By {
    pub node: u32,
    /// Its name, and its line.
    pub action: Option<(String, u32)>,
}

impl By {
    pub fn from(node: u32) -> By {
        By { node, action: None }
    }

    fn with(&self, of: &str) -> String {
        of.to_string() + &self.action.as_ref().map_or(String::new(), |a| format!(".{}", a.0))
    }

    pub fn name(&self, rep: &Report) -> String {
        self.with(name(rep, self.node))
    }

    pub fn id(&self, rep: &Report) -> String {
        self.with(&rep.decl_id(self.node))
    }

    fn line(&self, rep: &Report) -> Option<u32> {
        self.action.as_ref().map(|a| a.1).or(rep.line_of(self.node))
    }

    pub fn call<'x>(&'x self, rep: &'x Report) -> Call<'x> {
        let g = &rep.built.graph;
        match &self.action {
            Some((a, _)) => Call::Action(a),
            None => Call::Function { file: rep.file(g.node_file[self.node as usize]), name: &g.node_name[self.node as usize] },
        }
    }
}

/// Whether a name has one of `WORDS` in it, at the start of a word: `retryQueue`, `useOutbox`, not `spending`.
fn says(name: &str) -> bool {
    has(name, &WORDS)
}

fn has(name: &str, words: &[&str]) -> bool {
    let low = name.to_ascii_lowercase();
    let starts = |i: usize| i == 0 || !name.as_bytes()[i - 1].is_ascii_alphanumeric() || name.as_bytes()[i].is_ascii_uppercase();
    words.iter().any(|w| low.match_indices(w).any(|(i, _)| starts(i)))
}

pub(super) struct Sender {
    /// The tables it saves, itself or in what it calls.
    pub tables: BTreeSet<u32>,
    /// The functions that send for it, itself included.
    pub sends: BTreeSet<u32>,
}

/// The functions `n` calls.
pub(super) fn calls(views: &Views, n: u32) -> Vec<u32> {
    let rep = views.rep;
    let of = rep.engine.deps(n).filter(|d| d.1 & TYPE_ONLY == 0).map(|d| test_plan::named(rep, d.0));
    of.filter(|&d| d != n && !views.is_sql(d) && test_plan::is_function(views.name(d)) && !views.results.is_store(d)).collect()
}

/// What a function does with what it reads from a queue.
struct Handed {
    /// The names of what it is given to.
    to: BTreeSet<String>,
    /// It saves or sends it itself, as far as its calls tell.
    saved: bool,
}

/// Follows what each function reads from its queue: `of` has the queue, by its place in `queues`, and the function. A
/// function that queues a photo and also saves the order sends no order from the queue.
fn follow(views: &Views, queues: &[Queue], of: &BTreeSet<(usize, u32)>) -> HashMap<(usize, u32), Handed> {
    let mut files: BTreeMap<u32, Vec<(usize, u32, Vec<Word>)>> = BTreeMap::new();
    for &(q, n) in of {
        let queue = &queues[q];
        let mut words: Vec<Word> = calls(views, n).into_iter().filter(|c| queue.readers.contains(c)).map(|c| Word::Caller(views.name(c).to_string())).collect();
        match &queue.data {
            &Data::Store(s) => words.push(Word::Name(views.name(s).to_string())),
            // `db.outbox.toArray()` has the name of the table in it.
            Data::Device(shelf, key) if shelf.is_database() && (queue.readers.contains(&n) || queue.named.contains(&n)) => {
                words.push(Word::Name(key.head.clone()));
                words.extend(DATABASE_READS.map(|w| Word::Name(w.to_string())));
            }
            _ if queue.readers.contains(&n) || queue.named.contains(&n) => words.extend(DEVICE_READS.map(|w| Word::Name(w.to_string()))),
            _ => {}
        }
        files.entry(views.rep.built.graph.node_file[n as usize]).or_default().push((q, n, words));
    }
    let rep = views.rep;
    let read = |(file, of): (u32, Vec<(usize, u32, Vec<Word>)>)| {
        let path = rep.file(file);
        let asks: Vec<Ask> = of.iter().flat_map(|(_, n, words)| words.iter().map(|word| Ask { decl: &rep.built.graph.node_name[*n as usize], action: None, word })).collect();
        let found = std::fs::read_to_string(rep.cfg.root.join(path)).ok().and_then(|t| carry::read(path, &t, &asks));
        let mut found = found.unwrap_or_default().into_iter();
        let one = |(q, n, words): &(usize, u32, Vec<Word>)| {
            let mut out = Handed { to: BTreeSet::new(), saved: false };
            for c in found.by_ref().take(words.len()) {
                out.saved |= !c.saved.is_empty() || c.given.iter().any(|g| PICKS.contains(&g.as_str()));
                out.to.extend(c.given);
            }
            ((*q, *n), out)
        };
        of.iter().map(one).collect::<Vec<_>>()
    };
    files.into_iter().collect::<Vec<_>>().into_par_iter().flat_map_iter(read).collect()
}

/// What `n` sends of what it is handed from the queue. None: nothing.
fn sender(views: &Views, n: u32, handed: &Handed, network: &HashMap<u32, bool>) -> Option<Sender> {
    let mut out = Sender { tables: BTreeSet::new(), sends: BTreeSet::new() };
    let mut at = vec![n];
    for depth in 0..3 {
        if depth == 2 && !out.sends.is_empty() {
            break;
        }
        for &f in &at {
            if depth == 0 && !handed.saved || depth > 0 && views.users[f as usize].len() > MANY_USERS {
                continue;
            }
            let saved = tables::saved(views.rep, f);
            if !saved.is_empty() || network.get(&f).copied().unwrap_or_else(|| test_plan::send_themselves(views.rep, &[f])[0].1) {
                out.sends.insert(f);
                out.tables.extend(saved.into_keys());
            }
        }
        at = at.iter().flat_map(|&f| calls(views, f)).filter(|&f| depth > 0 || handed.to.contains(views.name(f))).collect::<BTreeSet<_>>().into_iter().collect();
    }
    (!out.sends.is_empty()).then_some(out)
}

/// The senders among `of`, by queue and function.
fn senders(views: &Views, queues: &[Queue], of: &BTreeSet<(usize, u32)>) -> HashMap<(usize, u32), Sender> {
    let handed = follow(views, queues, of);
    // What may send, all read at once.
    let near = handed.iter().flat_map(|(&(_, n), h)| calls(views, n).into_iter().filter(|&f| h.to.contains(views.name(f)) && views.users[f as usize].len() <= MANY_USERS).chain(h.saved.then_some(n)));
    let near: BTreeSet<u32> = near.filter(|&f| tables::saved(views.rep, f).is_empty()).collect();
    let network = test_plan::send_themselves(views.rep, &near.into_iter().collect::<Vec<_>>()).into_iter().collect();
    handed.iter().filter_map(|(&at, h)| Some((at, sender(views, at.1, h, &network)?))).collect()
}

struct Queue {
    data: Data,
    /// The part of the store that waits, when the config names one.
    part: Option<String>,
    /// The config names it.
    told: bool,
    /// Its own name says so, not only that of a part.
    whole: bool,
    /// The functions that read it, and the ones that write it.
    readers: BTreeSet<u32>,
    writers: BTreeSet<u32>,
    /// All that writes to the store.
    writes: Vec<StoreWrite>,
    /// What each one reads of the store.
    reads: Vec<(u32, StateKeys)>,
    /// It has no such name, and these functions do: they read it and write it again.
    named: BTreeSet<u32>,
}

/// How a key on the device is read.
const DEVICE_READS: [&str; 5] = ["getItem", "getItemAsync", "multiGet", "getString", "getObject"];
/// How the items of an object store or a table on the device are read.
const DATABASE_READS: [&str; 8] = ["getAll", "getAllFromIndex", "getAllAsync", "getAllSync", "getEachAsync", "getFirstAsync", "getFirstSync", "executeSql"];
/// Calls that say which rows a save is about: `delete().in('id', ids)`.
const PICKS: [&str; 5] = ["in", "eq", "match", "where", "rpc"];

/// Whether a function says by its name that it sends what waits.
fn sends_waiting(views: &Views, n: u32) -> bool {
    let name = views.name(n);
    (says(name) || has(name, &SENDS)) && follows(views, n)
}

/// A function of the app that may send.
fn follows(views: &Views, n: u32) -> bool {
    !test_plan::in_tests(views.file(n)) && !views.is_sql(n) && test_plan::is_function(views.name(n)) && !views.results.is_store(n)
}

/// The stores that may be a queue: kept on the device, in a file with such a name in it or used by a function with one. The uses of each are slow to
/// read, so the caller reads them all at once.
pub(super) fn stores(views: &mut Views) -> Vec<u32> {
    let rep = views.rep;
    let mut out: Vec<u32> = named_queues::stores(rep).into_keys().collect();
    if !crate::persisted::used(rep) {
        return out;
    }
    let mut all = views.stores();
    all.retain(|s| !out.contains(s));
    let files: Vec<&str> = all.iter().map(|&s| views.file(s)).collect::<BTreeSet<_>>().into_iter().collect();
    let named = |f: &&str| std::fs::read_to_string(rep.cfg.root.join(f)).is_ok_and(|t| t.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(says));
    let named: BTreeSet<&str> = files.into_par_iter().filter(named).collect();
    let sent: BTreeSet<u32> = (0..rep.built.graph.node_name.len() as u32).filter(|&n| sends_waiting(views, n)).flat_map(|n| rep.engine.deps(n).map(|d| test_plan::named(rep, d.0)).collect::<Vec<_>>()).collect();
    out.extend(all.into_iter().filter(|&s| (named.contains(views.file(s)) || sent.contains(&s)) && views.kept(s).is_some()));
    out
}

/// A queue that a change may have to do with.
struct Near<'c> {
    q: Queue,
    /// Who sends from it: those that the change has to do with, and all of them.
    by: Vec<(Reverse<usize>, By)>,
    all: Vec<By>,
    /// Those, and what sends for them.
    sending: BTreeSet<u32>,
    /// The lists of the store that are sent; empty when that is not known.
    parts: BTreeSet<String>,
    /// The changes to what may take something out of it.
    may: Vec<&'c Change>,
    found: Later,
}

impl<'c> Near<'c> {
    /// The changes to what empties it.
    fn hits(&self, out: &[emptied::Out]) -> Vec<&'c Change> {
        self.may.iter().copied().filter(|c| out.iter().any(|o| o.empties(c.node))).collect()
    }
}

impl Queue {
    fn store(&self) -> Option<u32> {
        if let Data::Store(s) = self.data { Some(s) } else { None }
    }

    /// The parts of the store that `senders` read; empty when that is not known.
    fn sent(&self, senders: &BTreeSet<u32>, part: Option<&str>) -> BTreeSet<String> {
        if let Some(p) = part {
            return BTreeSet::from([p.to_string()]);
        }
        let read: Vec<&StateKeys> = self.reads.iter().filter(|r| senders.contains(&r.0)).map(|r| &r.1).collect();
        if read.iter().any(|k| k.any) {
            return BTreeSet::new();
        }
        let lists: BTreeSet<&String> = self.writes.iter().flat_map(|w| &w.keys.named).collect();
        read.iter().flat_map(|k| &k.named).filter(|k| lists.contains(k)).cloned().collect()
    }
}

/// The keys on the device are read from every file, so only in an app that has such a storage.
pub(super) fn has_storage(rep: &Report) -> bool {
    rep.built.packages.values().flatten().any(|(spec, _)| spec.contains("async-storage") || spec.contains("mmkv")) || crate::device_storage::tables::has(rep).any()
}

/// The queues, each with the functions that read it and write it again, themselves or through what they call.
fn queues(views: &mut Views, stores: &[u32]) -> Vec<Queue> {
    let mut out = Vec::new();
    let told = named_queues::stores(views.rep);
    for &s in stores {
        let u = views.results.of_store(s);
        let own: Vec<StoreWrite> = u.writes.iter().filter(|w| w.node != s && !w.keys.is_empty() && !test_plan::in_tests(views.file(w.node))).cloned().collect();
        let reads: Vec<(u32, StateKeys)> = u.reads.iter().map(|r| (r.node, r.keys.clone())).collect();
        let told = told.get(&s);
        let live = |r: &&crate::actions::results::StoreRead| !r.live && r.node != s;
        for part in told.iter().flat_map(|t| &t.parts) {
            let readers: BTreeSet<u32> = u.reads.iter().filter(live).filter(|r| r.keys.any || r.keys.named.contains(part)).map(|r| r.node).collect();
            let writers: BTreeSet<u32> = u.writes.iter().filter(|w| w.node != s && w.keys.named.contains(part)).map(|w| w.node).collect();
            out.push(Queue { data: Data::Store(s), part: Some(part.clone()), told: true, whole: true, readers, writers, writes: own.clone(), reads: reads.clone(), named: BTreeSet::new() });
        }
        // Once the config names lists of a store, its name says nothing about the others.
        let some = told.is_some_and(|t| !t.parts.is_empty() && !t.whole);
        let whole = !some && (says(views.name(s)) || told.is_some_and(|t| t.whole));
        let ok = |k: &StateKeys| if whole { !k.is_empty() } else { k.named.iter().any(|k| says(k) && told.is_none_or(|t| !t.parts.contains(k))) };
        let readers: BTreeSet<u32> = u.reads.iter().filter(live).filter(|r| ok(&r.keys)).map(|r| r.node).collect();
        let writers: BTreeSet<u32> = u.writes.iter().filter(|w| w.node != s && ok(&w.keys)).map(|w| w.node).collect();
        if !readers.is_empty() && !writers.is_empty() {
            out.push(Queue { data: Data::Store(s), part: None, told: told.is_some_and(|t| t.whole), whole, readers, writers, writes: own, reads, named: BTreeSet::new() });
            continue;
        }
        let writes: BTreeSet<u32> = u.writes.iter().filter(|w| !w.keys.is_empty()).map(|w| w.node).collect();
        let other = |k: &StateKeys| !some || !k.any && k.named.iter().any(|k| told.is_none_or(|t| !t.parts.contains(k)));
        let named = u.reads.iter().filter(live).filter(|r| other(&r.keys)).map(|r| r.node).filter(|&n| writes.contains(&n) && sends_waiting(views, n)).collect();
        let told = told.is_some_and(|t| t.whole);
        let (readers, writers) = if told { (readers, writers) } else { Default::default() };
        out.push(Queue { data: Data::Store(s), part: None, told, whole: told, readers, writers, writes: own, reads, named });
    }
    if views.device.is_some() {
        let mut keys: BTreeMap<_, (BTreeSet<u32>, BTreeSet<u32>)> = BTreeMap::new();
        for u in views.device().iter() {
            let e = keys.entry((u.shelf, u.key.clone())).or_default();
            if u.does == Does::Read { e.0.insert(u.node) } else { e.1.insert(u.node) };
        }
        for ((s, k), (readers, writers)) in keys {
            let told = named_queues::has_key(views.rep, s, &k);
            let whole = told || says(&k.to_string());
            let named = readers.intersection(&writers).copied().filter(|&n| !whole && sends_waiting(views, n)).collect();
            let (readers, writers) = if whole { (readers, writers) } else { Default::default() };
            out.push(Queue { data: Data::Device(s, k), part: None, told, whole, readers, writers, writes: Vec::new(), reads: Vec::new(), named });
        }
    }
    out.retain(|q| q.told || !q.readers.is_empty() && !q.writers.is_empty() || !q.named.is_empty());
    out
}

/// `saved`: the tables that each change saves. `stores`: those that may be a queue.
pub(super) fn find(views: &mut Views, changes: &[Change], saved: &[BTreeMap<u32, u8>], stores: &[u32]) -> Vec<Later> {
    let rep = views.rep;
    if changes.is_empty() {
        return Vec::new();
    }
    let queues = queues(views, stores);
    if queues.is_empty() {
        return Vec::new();
    }
    // Who sends from each. One that reads it and writes it again itself, before one that only calls what does: a tap may
    // add to the queue and start it.
    let views = &*views;
    let both = |(i, q): (usize, &Queue)| q.readers.intersection(&q.writers).chain(&q.named).filter(|&&n| follows(views, n)).map(|&n| (i, n)).collect::<Vec<_>>();
    let mut senders = senders(views, &queues, &queues.iter().enumerate().flat_map(both).collect());
    let found: BTreeSet<usize> = senders.keys().map(|k| k.0).collect();
    // A store with many parts: calling something that uses it says too little about this one.
    let around = |(i, q): (usize, &Queue)| {
        let near = |of: &BTreeSet<u32>| -> BTreeSet<u32> {
            let up = of.iter().flat_map(|&n| views.users[n as usize].iter().copied()).filter(|&u| calls(views, u).iter().any(|c| of.contains(c)));
            of.iter().copied().chain(up.collect::<Vec<_>>()).collect()
        };
        // `flush` calls `remove(id)`, and that calls `write(list)`, which knows the key.
        let writers = if let Data::Device(..) = q.data { near(&near(&q.writers)) } else { near(&q.writers) };
        near(&q.readers).intersection(&writers).filter(|&&n| follows(views, n)).map(|&n| (i, n)).collect::<Vec<_>>()
    };
    let rest = queues.iter().enumerate().filter(|(i, q)| q.whole && !found.contains(i)).flat_map(around).collect();
    senders.extend(self::senders(views, &queues, &rest));
    let mut times: HashMap<u32, usize> = HashMap::default();
    let mut from: Vec<BTreeMap<By, Sender>> = queues.iter().map(|_| BTreeMap::new()).collect();
    for ((i, n), s) in senders {
        // One that the config names is a queue for sure.
        *times.entry(n).or_default() += usize::from(!queues[i].told);
        from[i].insert(By::from(n), s);
    }
    // The config names it, so something sends it: where the names and calls do not tell, what uses it is played.
    let open: Vec<(usize, played::Asked)> = queues.iter().enumerate().filter(|(i, q)| q.told && from[*i].is_empty()).map(|(i, q)| (i, played::Asked { data: &q.data, part: q.part.as_deref(), readers: &q.readers, writers: &q.writers })).collect();
    for (i, by, s) in played::find(views, &open) {
        from[i].insert(by, s);
    }
    let is_table = |n: u32| rep.built.system.as_ref().is_some_and(|s| def(s, n) == Some(Kind::Table));
    let saved: Vec<BTreeSet<u32>> = changes.iter().zip(saved).map(|(c, t)| if is_table(c.node) { BTreeSet::from([c.node]) } else { t.keys().copied().collect() }).collect();
    let uses = views.device.clone().unwrap_or_default();
    let uses = &uses[..];
    let change = |found: &mut Later, c: &Change| {
        let action = c.action.as_ref().map_or(String::new(), |a| format!(".{a}"));
        found.changed.insert((format!("{}{action}", rep.decl_id(c.node)), format!("{}{action}", name(rep, c.node))));
    };
    let mut near = Vec::new();
    // Those of which it is not known what sends them.
    let mut unknown = Vec::new();
    for (q, both) in queues.into_iter().zip(from) {
        let sending: BTreeSet<u32> = both.iter().flat_map(|(f, s)| s.sends.iter().copied().chain([f.node])).collect();
        let both: Vec<(By, Sender)> = both.into_iter().filter(|s| q.told || times[&s.0.node] <= MANY_QUEUES).collect();
        if both.is_empty() {
            // The config says that it is a queue: silence would read as if all was well.
            if q.told {
                let uses = |c: &&Change| q.readers.contains(&c.node) || q.writers.contains(&c.node) || q.store() == Some(c.node);
                let mut found = Later::new(&q);
                changes.iter().filter(uses).for_each(|c| change(&mut found, c));
                unknown.push(found);
            }
            continue;
        }
        let mut found = Later::new(&q);
        // The ones that send the change itself first, then those that save the most of the same tables.
        let mut by: Vec<(Reverse<usize>, By)> = Vec::new();
        for (f, sender) in &both {
            let mut near = None;
            for (c, saved) in changes.iter().zip(&saved) {
                let shared: Vec<u32> = saved.intersection(&sender.tables).copied().collect();
                let sends = c.node == f.node || sender.sends.contains(&c.node);
                // A screen or a hook that adds to it does much else.
                let fills = q.writers.contains(&c.node) && test_plan::is_function(views.name(c.node)) || matches!(found.queue, Data::Store(s) if s == c.node && q.named.is_empty());
                if shared.is_empty() && !fills && !sends {
                    continue;
                }
                near = near.max(Some(if sends { usize::MAX } else { shared.len() }));
                found.tables.extend(shared);
                change(&mut found, c);
            }
            by.extend(near.map(|n| (Reverse(n), f.clone())));
        }
        let may = changes.iter().filter(|c| !sending.contains(&c.node) && !is_table(c.node)).collect();
        near.push(Near { parts: q.sent(&sending, q.part.as_deref()), all: both.iter().map(|b| b.0.clone()).collect(), q, by, sending, may, found });
    }
    let mut plays = Plays::new(rep, Sent::IsDone);
    // Most changes are near some store and empty nothing: this is asked first, and only of what they reach.
    let with = |n: u32| -> BTreeSet<u32> { [n].into_iter().chain(calls(views, n)).collect() };
    let reach = |n: &Near| -> BTreeSet<u32> { n.may.iter().flat_map(|c| with(c.node)).collect() };
    let first: Vec<Option<Vec<StoreWrite>>> = near.iter().map(|n| n.by.is_empty().then(|| emptied::may_take(&n.q.writes, &n.parts, &n.sending, Some(&reach(n))))).collect();
    plays.ask(near.iter().zip(&first).filter_map(|(n, w)| Some((n.q.store()?, w.as_deref()?, &n.parts))));
    let is_near = |n: &mut Near, writes: Option<&[StoreWrite]>| {
        let Some(writes) = writes else { return true };
        if n.q.store().is_none() {
            // The same for every change: kept for below.
            if reach(n).iter().any(|&r| with(r).iter().any(|d| n.q.writers.contains(d))) {
                n.found.out = emptied::find(views, &plays, &n.found.queue, &n.parts, &[], &n.q.readers, &n.sending, &n.all);
            }
            return !n.hits(&n.found.out).is_empty();
        }
        !writes.is_empty() && !n.hits(&emptied::find(views, &plays, &n.found.queue, &n.parts, writes, &n.q.readers, &n.sending, &n.all)).is_empty()
    };
    let mut near: Vec<Near> = near.into_iter().zip(first).filter_map(|(mut n, w)| is_near(&mut n, w.as_deref()).then_some(n)).collect();
    for n in &mut near {
        if n.by.is_empty() {
            n.by = n.all.iter().map(|f| (Reverse(0), f.clone())).collect();
        }
        n.by.sort_by_cached_key(|b| (b.0, b.1.id(rep)));
        n.found.by = n.by.iter().map(|b| b.1.clone()).collect();
    }
    near.sort_by_key(|n| (!n.q.told, !n.q.whole, n.by[0].0, Reverse(n.found.tables.len())));
    // Those that the config names are all played, however many there are, and take no room from the others.
    let named = near.iter().filter(|n| n.q.told).count();
    near.par_iter_mut().enumerate().for_each(|(i, n)| {
        let l = &mut n.found;
        l.after = if i < named + PLAYED { after_failure::find(rep, &l.queue, l.part.as_deref(), &l.by, uses) } else { after_failure::unclear(&l.by, true) };
        let told: BTreeSet<String> = l.after.iter().filter_map(|a| a.part()).map(String::from).collect();
        // Not told by the play: what the ones that send read.
        if !told.is_empty() {
            n.parts = told;
        }
    });
    let writes: Vec<Vec<StoreWrite>> = near.iter().map(|n| emptied::may_take(&n.q.writes, &n.parts, &n.sending, None)).collect();
    // Another list of the store may be emptied for any reason.
    let asks = |n: &Near| n.found.out.is_empty() && (n.q.whole || !n.parts.is_empty() || n.q.store().is_none());
    plays.ask(near.iter().zip(&writes).filter(|(n, _)| asks(n)).filter_map(|(n, w)| Some((n.q.store()?, &w[..], &n.parts))));
    for (n, writes) in near.iter_mut().zip(&writes) {
        if asks(n) {
            n.found.out = emptied::find(views, &plays, &n.found.queue, &n.parts, writes, &n.q.readers, &n.sending, &n.all);
        }
        for c in n.hits(&n.found.out) {
            change(&mut n.found, c);
        }
    }
    near.into_iter().map(|n| n.found).chain(unknown).filter(|l| !l.changed.is_empty()).collect()
}

impl Later {
    fn new(q: &Queue) -> Later {
        Later { queue: q.data.clone(), part: q.part.clone(), by: Vec::new(), tables: BTreeSet::new(), changed: BTreeSet::new(), after: Vec::new(), out: Vec::new() }
    }

    /// `useOutbox`, or `useOrders.unsent` for a part of a store.
    fn name(&self, rep: &Report) -> String {
        self.queue.name(rep) + &self.part.as_ref().map_or(String::new(), |p| format!(".{p}"))
    }
}

pub fn text(rep: &Report, list: &[Later], all: bool) {
    if list.is_empty() {
        return;
    }
    let first = if all { usize::MAX } else { FIRST };
    println!("  Waits on the device and is sent later");
    for l in list.iter().take(first) {
        let by: Vec<String> = l.by.iter().map(|n| format!("{} ({})", n.name(rep), place(rep, n.node, n.line(rep)))).collect();
        let tables: Vec<String> = l.tables.iter().map(|&t| Data::Table(t).name(rep)).collect();
        let saves = if tables.is_empty() { String::new() } else { format!("; saves {}", some(tables, first)) };
        let changed: Vec<String> = l.changed.iter().map(|c| c.1.clone()).collect();
        let by = if by.is_empty() { "what sends it was not found, so it is not followed from here".into() } else { format!("sent by {}", some(by, first)) };
        println!("    {}  {by}{saves}  {}", rep.b(&l.name(rep)), rep.d(&format!("changed: {}", some(changed, first))));
        after_failure::text(rep, &l.after, l.by.len() > 1);
        emptied::text(rep, &l.out, first);
    }
    if list.len() > first {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", list.len() - first)));
    }
    if list.iter().any(|l| !l.by.is_empty()) {
        println!("    Is it right when it arrives after the row was closed, changed or deleted? When its answer is lost and it is sent again?");
    }
}

pub fn json(rep: &Report, list: &[Later]) -> Value {
    let one = |l: &Later| {
        json!({
            "kind": l.queue.kind(),
            "name": l.name(rep),
            "sent_by": l.by.iter().map(|n| json!({ "id": n.id(rep), "line": n.line(rep) })).collect::<Vec<_>>(),
            "tables": l.tables.iter().map(|&t| Data::Table(t).name(rep)).collect::<Vec<_>>(),
            "changed": l.changed.iter().map(|c| &c.0).collect::<Vec<_>>(),
            "after_failed_send": after_failure::json(rep, &l.after),
            "emptied_by": emptied::json(rep, &l.out, true),
            "taken_out_by": emptied::json(rep, &l.out, false),
        })
    };
    list.iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::says;

    #[test]
    fn names_of_a_queue() {
        for n in ["useOutbox", "syncQueue", "offline-orders", "pending", "ordersToSend", "PENDING_ORDERS"] {
            assert!(says(n), "{n}");
        }
        for n in ["useSpending", "orders", "depending"] {
            assert!(!says(n), "{n}");
        }
    }
}
