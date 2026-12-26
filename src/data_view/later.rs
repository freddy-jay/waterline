//! What waits on the device and is sent later: a queue of saves made without a connection. A save that waited arrives
//! after others changed the same row, and one whose answer was lost is sent twice. Tests that send at once see neither.
//! For `--test-plan`.
//!
//! A queue is a Zustand store that `persist` keeps, or a key on the device, that says so by its name or by the name of
//! what it holds (`WORDS`), with a function that reads it, sends, and writes it again.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashMap as HashMap;

use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::TYPE_ONLY;

use super::out::{name, place, some};
use super::same::Change;
use super::{Data, Does, Views, def};
use crate::actions::results::tables;
use crate::report::Report;
use crate::system::sql::Kind;
use crate::test_plan;

/// Names of what waits to be sent.
const WORDS: [&str; 10] = ["outbox", "queue", "pending", "unsent", "unsynced", "dirty", "offline", "waiting", "tosend", "tosync"];
/// A function that sends from more queues than this only starts the ones that do.
const MANY_QUEUES: usize = 3;
/// What more functions call than this is a log or a client: it says nothing about what waits.
const MANY_USERS: usize = 25;
const FIRST: usize = 3;

/// One queue that the change has to do with.
pub struct Later {
    queue: Data,
    /// The functions that send what waits.
    by: Vec<u32>,
    /// The tables that both they and the change save.
    tables: BTreeSet<u32>,
    /// The changed declarations: id and name.
    changed: BTreeSet<(String, String)>,
}

/// Whether a name has one of `WORDS` in it, at the start of a word: `retryQueue`, `useOutbox`, not `spending`.
fn says(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    let starts = |i: usize| i == 0 || !name.as_bytes()[i - 1].is_ascii_alphanumeric() || name.as_bytes()[i].is_ascii_uppercase();
    WORDS.iter().any(|w| low.match_indices(w).any(|(i, _)| starts(i)))
}

struct Sender {
    /// The tables it saves, itself or in what it calls.
    tables: BTreeSet<u32>,
    /// The functions that send for it, itself included.
    sends: BTreeSet<u32>,
}

/// The functions `n` calls.
fn calls(views: &Views, n: u32) -> Vec<u32> {
    let rep = views.rep;
    let of = rep.engine.deps(n).filter(|d| d.1 & TYPE_ONLY == 0).map(|d| test_plan::named(rep, d.0));
    of.filter(|&d| d != n && !views.is_sql(d) && test_plan::is_function(views.name(d)) && !views.results.is_store(d)).collect()
}

/// Finds which of `starts`, and of what they call, send themselves, for `sender` to answer from.
fn read_ahead(views: &Views, starts: &BTreeSet<u32>, network: &mut HashMap<u32, bool>) {
    let near = starts.iter().flat_map(|&f| calls(views, f)).filter(|&f| views.users[f as usize].len() <= MANY_USERS);
    let all: BTreeSet<u32> = starts.iter().copied().chain(near).filter(|f| !network.contains_key(f) && tables::saved(views.rep, *f).is_empty()).collect();
    network.extend(test_plan::send_themselves(views.rep, &all.into_iter().collect::<Vec<_>>()));
}

/// What `n` sends over the network. None: nothing.
fn sender(views: &Views, n: u32, network: &mut HashMap<u32, bool>) -> Option<Sender> {
    let mut out = Sender { tables: BTreeSet::new(), sends: BTreeSet::new() };
    let mut at = vec![n];
    for depth in 0..3 {
        if depth == 2 && !out.sends.is_empty() {
            break;
        }
        for &f in &at {
            if depth > 0 && views.users[f as usize].len() > MANY_USERS {
                continue;
            }
            let saved = tables::saved(views.rep, f);
            if !saved.is_empty() || *network.entry(f).or_insert_with(|| test_plan::send_themselves(views.rep, &[f])[0].1) {
                out.sends.insert(f);
                out.tables.extend(saved.into_keys());
            }
        }
        at = at.iter().flat_map(|&f| calls(views, f)).collect::<BTreeSet<_>>().into_iter().collect();
    }
    (!out.sends.is_empty()).then_some(out)
}

struct Queue {
    data: Data,
    /// Its own name says so, not only that of a part.
    whole: bool,
    reads: BTreeSet<u32>,
    writes: BTreeSet<u32>,
}

/// The stores that may be a queue: kept on the device, in a file with such a name in it. The uses of each are slow to
/// read, so the caller reads them all at once.
pub(super) fn stores(views: &mut Views) -> Vec<u32> {
    let rep = views.rep;
    if !crate::persisted::used(rep) {
        return Vec::new();
    }
    let all = views.stores();
    let files: Vec<&str> = all.iter().map(|&s| views.file(s)).collect::<BTreeSet<_>>().into_iter().collect();
    let named = |f: &&str| std::fs::read_to_string(rep.cfg.root.join(f)).is_ok_and(|t| t.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(says));
    let named: BTreeSet<&str> = files.into_par_iter().filter(named).collect();
    all.into_iter().filter(|&s| named.contains(views.file(s)) && views.kept(s).is_some()).collect()
}

/// The keys on the device are read from every file, so only in an app that has such a storage.
pub(super) fn has_storage(rep: &Report) -> bool {
    rep.built.packages.values().flatten().any(|(spec, _)| spec.contains("async-storage") || spec.contains("mmkv"))
}

/// The queues, each with the functions that read it and write it again, themselves or through what they call.
fn queues(views: &mut Views, stores: &[u32]) -> Vec<Queue> {
    let mut out = Vec::new();
    for &s in stores {
        let u = views.results.of_store(s);
        let whole = says(views.name(s));
        let ok = |k: &crate::actions::state::StateKeys| if whole { !k.is_empty() } else { k.named.iter().any(|k| says(k)) };
        let reads = u.reads.iter().filter(|r| !r.live && r.node != s && ok(&r.keys)).map(|r| r.node).collect();
        let writes = u.writes.iter().filter(|w| w.node != s && ok(&w.keys)).map(|w| w.node).collect();
        out.push(Queue { data: Data::Store(s), whole, reads, writes });
    }
    if views.device.is_some() {
        let mut keys: BTreeMap<_, (BTreeSet<u32>, BTreeSet<u32>)> = BTreeMap::new();
        for u in views.device().iter().filter(|u| says(&u.key.to_string())) {
            let e = keys.entry((u.shelf, u.key.clone())).or_default();
            if u.does == Does::Read { e.0.insert(u.node) } else { e.1.insert(u.node) };
        }
        out.extend(keys.into_iter().map(|((s, k), (reads, writes))| Queue { data: Data::Device(s, k), whole: true, reads, writes }));
    }
    out.retain(|q| !q.reads.is_empty() && !q.writes.is_empty());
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
    // Who sends from each: it reads the queue and writes it again, itself or in a function it calls.
    let mut from: Vec<Vec<u32>> = Vec::new();
    let mut times: HashMap<u32, usize> = HashMap::default();
    let mut network: HashMap<u32, bool> = HashMap::default();
    let mut senders: HashMap<u32, Option<Sender>> = HashMap::default();
    let views = &*views;
    let follow = |n: &u32| !test_plan::in_tests(views.file(*n)) && test_plan::is_function(views.name(*n)) && !views.results.is_store(*n);
    read_ahead(views, &queues.iter().flat_map(|q| q.reads.intersection(&q.writes)).copied().filter(follow).collect(), &mut network);
    for Queue { whole, reads, writes, .. } in &queues {
        // One that does both itself, before one that only calls what does: a tap may add to the queue and start it.
        let mut sending = |of: BTreeSet<u32>| -> Vec<u32> {
            read_ahead(views, &of, &mut network);
            of.into_iter().filter(|&n| senders.entry(n).or_insert_with(|| sender(views, n, &mut network)).is_some()).collect()
        };
        let mut found = sending(reads.intersection(writes).copied().filter(follow).collect());
        // A store with many parts: calling something that uses it says too little about this one.
        if found.is_empty() && *whole {
            let around = |of: &BTreeSet<u32>| -> BTreeSet<u32> {
                let up = of.iter().flat_map(|&n| views.users[n as usize].iter().copied()).filter(|&u| calls(views, u).iter().any(|c| of.contains(c)));
                of.iter().copied().chain(up.collect::<Vec<_>>()).collect()
            };
            found = sending(around(reads).intersection(&around(writes)).copied().filter(follow).collect());
        }
        found.iter().for_each(|&n| *times.entry(n).or_default() += 1);
        from.push(found);
    }
    let is_table = |n: u32| rep.built.system.as_ref().is_some_and(|s| def(s, n) == Some(Kind::Table));
    let saved: Vec<BTreeSet<u32>> = changes.iter().zip(saved).map(|(c, t)| if is_table(c.node) { BTreeSet::from([c.node]) } else { t.keys().copied().collect() }).collect();
    let mut out = Vec::new();
    for (q, both) in queues.into_iter().zip(from) {
        let mut found = Later { queue: q.data, by: Vec::new(), tables: BTreeSet::new(), changed: BTreeSet::new() };
        // The ones that send the change itself first, then those that save the most of the same tables.
        let mut by: Vec<(std::cmp::Reverse<usize>, u32)> = Vec::new();
        for f in both.into_iter().filter(|f| times[f] <= MANY_QUEUES) {
            let Some(Some(sender)) = senders.get(&f) else { continue };
            let mut near = None;
            for (c, saved) in changes.iter().zip(&saved) {
                let shared: Vec<u32> = saved.intersection(&sender.tables).copied().collect();
                let sends = c.node == f || sender.sends.contains(&c.node);
                let fills = q.writes.contains(&c.node) || matches!(found.queue, Data::Store(s) if s == c.node);
                if shared.is_empty() && !fills && !sends {
                    continue;
                }
                near = near.max(Some(if sends { usize::MAX } else { shared.len() }));
                found.tables.extend(shared);
                let action = c.action.as_ref().map_or(String::new(), |a| format!(".{a}"));
                found.changed.insert((format!("{}{action}", rep.decl_id(c.node)), format!("{}{action}", name(rep, c.node))));
            }
            by.extend(near.map(|n| (std::cmp::Reverse(n), f)));
        }
        if let Some(best) = by.iter().map(|b| b.0).min() {
            by.sort_by_key(|b| (b.0, rep.decl_id(b.1)));
            found.by = by.into_iter().map(|b| b.1).collect();
            out.push(((!q.whole, best, std::cmp::Reverse(found.tables.len())), found));
        }
    }
    out.sort_by_key(|o| o.0);
    out.into_iter().map(|o| o.1).collect()
}

pub fn text(rep: &Report, list: &[Later], all: bool) {
    if list.is_empty() {
        return;
    }
    let first = if all { usize::MAX } else { FIRST };
    println!("  Waits on the device and is sent later");
    for l in list.iter().take(first) {
        let by: Vec<String> = l.by.iter().map(|&n| format!("{} ({})", name(rep, n), place(rep, n, rep.line_of(n)))).collect();
        let tables: Vec<String> = l.tables.iter().map(|&t| Data::Table(t).name(rep)).collect();
        let saves = if tables.is_empty() { String::new() } else { format!("; saves {}", some(tables, first)) };
        let changed: Vec<String> = l.changed.iter().map(|c| c.1.clone()).collect();
        println!("    {}  sent by {}{saves}  {}", rep.b(&l.queue.name(rep)), some(by, first), rep.d(&format!("changed: {}", some(changed, first))));
    }
    if list.len() > first {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", list.len() - first)));
    }
    println!("    Is it right when it arrives after the row was closed, changed or deleted? When its answer is lost and it is sent again?");
}

pub fn json(rep: &Report, list: &[Later]) -> Value {
    let one = |l: &Later| {
        json!({
            "kind": l.queue.kind(),
            "name": l.queue.name(rep),
            "sent_by": l.by.iter().map(|&n| json!({ "id": rep.decl_id(n), "line": rep.line_of(n) })).collect::<Vec<_>>(),
            "tables": l.tables.iter().map(|&t| Data::Table(t).name(rep)).collect::<Vec<_>>(),
            "changed": l.changed.iter().map(|c| &c.0).collect::<Vec<_>>(),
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
