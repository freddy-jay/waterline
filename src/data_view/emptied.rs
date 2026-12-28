//! What takes something out of a queue that was not sent: a sign-out that empties it, a button that deletes one. For
//! `--test-plan`. What each function does to the queue comes from `effects`; what is left out here is the code that
//! sends, and what only that code calls.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::effects::{self, Effect, Found, Plays, Sent, Unsent};
use super::first;
use super::later::{By, calls};
use super::out::{name, place, some};
use super::{Data, Does, Views};
use crate::actions::results::{StoreWrite, tables};
use crate::report::Report;
use crate::test_plan;

/// How many calls may stand between what takes out and what says with which function.
const UP: usize = 3;

/// One place that takes things out without sending them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Out {
    /// All of them, or some.
    all: bool,
    node: u32,
    /// Where it does so.
    line: Option<u32>,
    /// What calls it, the code that sends left out.
    callers: Vec<u32>,
}

/// The writes that are worth playing: not what sends, nor what writes other parts of the store. `near`: only these.
pub(super) fn may_take(writes: &[StoreWrite], parts: &BTreeSet<String>, senders: &BTreeSet<u32>, near: Option<&BTreeSet<u32>>) -> Vec<StoreWrite> {
    let may = |w: &&StoreWrite| !senders.contains(&w.node) && near.is_none_or(|n| n.contains(&w.node)) && (parts.is_empty() || w.keys.any || !parts.is_disjoint(&w.keys.named));
    writes.iter().filter(may).cloned().collect()
}

/// Who takes things out of `queue`. `parts`: the lists of the store that are sent; empty when that is not known.
/// `writes`: those of the store that `may_take` gives, played already. `senders`: what sends from it, and what sends for that.
/// `flushers`: only the first of these.
pub(super) fn find(views: &Views, plays: &Plays, queue: &Data, parts: &BTreeSet<String>, writes: &[StoreWrite], readers: &BTreeSet<u32>, senders: &BTreeSet<u32>, flushers: &[By]) -> Vec<Out> {
    let rep = views.rep;
    let uses = views.device.as_ref().map_or(&[][..], |d| &d[..]);
    let users = |n: u32| -> Vec<u32> { views.users[n as usize].iter().copied().filter(|&u| u != n && !views.is_test(u) && !views.is_sql(u)).collect() };
    let mut found: BTreeMap<u32, Found> = match queue {
        Data::Store(s) => plays.of(*s, writes, parts),
        // Which rows a call takes out is not known.
        Data::Device(shelf, _) if shelf.is_database() => return Vec::new(),
        Data::Device(shelf, key) => {
            let own = || uses.iter().filter(|u| u.shelf == *shelf && u.key == *key && u.does != Does::Read);
            let mut found = effects::on_device(rep, queue, &own().map(|u| u.node).collect(), uses, users, Sent::IsDone);
            // In a component, only the call itself says it.
            for u in own().filter(|u| u.does == Does::Remove) {
                found.entry(u.node).or_insert_with(|| Found::from([(Effect::Empties, Some(u.at.0))]));
            }
            found
        }
        _ => return Vec::new(),
    };
    found.retain(|n, f| !senders.contains(n) && (f.contains_key(&Effect::Empties) || f.contains_key(&Effect::Removes)));
    if found.is_empty() {
        return Vec::new();
    }
    // A screen that starts the queue on one button may still delete from it on another.
    let sends = |n: u32| {
        let runs = test_plan::is_function(views.name(n));
        let near: Vec<u32> = std::iter::once(n).chain(rep.engine.deps(n).map(|d| d.0).filter(|&d| test_plan::is_function(views.name(d)) && (runs || !flushers.iter().any(|f| f.node == d)))).collect();
        runs && near.iter().any(|&d| d != n && flushers.iter().any(|f| f.node == d)) || near.iter().any(|&n| !tables::saved(rep, n).is_empty()) || test_plan::send_themselves(rep, &near).iter().any(|s| s.1)
    };
    let reads = |n: u32| readers.contains(&n) || rep.engine.deps(n).any(|d| readers.contains(&d.0));
    // One that sends too takes out what it sent. Emptying is another matter: an account that is deleted sends that.
    let own_send = |n: u32, all: bool| senders.contains(&n) || (!all || test_plan::is_function(views.name(n)) && reads(n)) && sends(n);
    // `forget(); await flush()`: what it sends then is nothing.
    let at = effects::place_of(rep, queue, None, uses);
    let first = |n: u32, all: bool, empties: Option<u32>| {
        let flush = flushers.iter().find(|f| all && f.node != n && !senders.contains(&n) && calls(views, n).contains(&f.node));
        flush.zip(at.as_ref()).is_some_and(|(f, at)| plays.first.empties(rep, (queue, at), parts, n, empties, f))
    };
    // `add` starts a sync, and that empties it for another user: said of what does it, not of what adds.
    let within = |node: u32, f: &Found| {
        let Some(&Some(line)) = f.get(&Effect::Empties) else { return false };
        let empties = |c: &u32| *c != node && found.get(c).is_some_and(|f| f.contains_key(&Effect::Empties));
        let to: Vec<u32> = calls(views, node).into_iter().filter(|c| empties(c) || calls(views, *c).iter().any(empties)).collect();
        // The line is that of the call.
        let text = (!to.is_empty()).then(|| std::fs::read_to_string(rep.cfg.root.join(views.file(node))).ok()).flatten();
        let line = text.as_ref().and_then(|t| t.lines().nth(line as usize - 1)).unwrap_or_default();
        to.iter().any(|&c| line.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$').any(|w| w == views.name(c)))
    };
    let waits = |n: u32| {
        let own = first::own_text(rep, n);
        own.contains("await ") || own.contains(".then(")
    };
    let mut out: Vec<Out> = Vec::new();
    let mut own = BTreeSet::new();
    for (&node, f) in &found {
        let all = f.contains_key(&Effect::Empties);
        if all && within(node, f) || own_send(node, all) && !first(node, all, None) {
            continue;
        }
        let mut callers = Vec::new();
        if test_plan::is_function(views.name(node)) {
            callers = users(node);
            callers.retain(|&u| {
                // `flush` calls `done`, and that calls this.
                let up = users(u);
                (!own_send(u, all) || first(u, all, Some(node))) && !(test_plan::is_function(views.name(u)) && !up.is_empty() && up.iter().all(|u| senders.contains(u)))
            });
            if callers.is_empty() {
                continue;
            }
            callers.sort_by_key(|&u| rep.decl_id(u));
        }
        // Another function sends for it: only those count that give it one that does not.
        let asks = |n: u32| at.as_ref().map(|at| effects::unsent(rep, at, n, node, parts)).unwrap_or_default();
        if test_plan::is_function(views.name(node)) && waits(node) && matches!(asks(node), Unsent { there: false, asks: true, .. }) {
            let mut seen = BTreeSet::from([node]);
            let mut left = std::mem::take(&mut callers);
            for _ in 0..UP {
                let up: Vec<(u32, Unsent)> = left.into_iter().filter(|&u| test_plan::is_function(views.name(u)) && seen.insert(u)).map(|u| (u, asks(u))).collect();
                callers.extend(up.iter().filter(|u| u.1.there).map(|u| u.0));
                // `if (isDone(id)) remove(id); else cancelAndForget(id, cancel)`: that one takes it out itself on another way.
                own.extend(up.iter().filter(|u| u.1.elsewhere && found.contains_key(&u.0)).map(|u| u.0));
                left = up.iter().filter(|u| u.1.asks).flat_map(|u| users(u.0)).filter(|u| !senders.contains(u)).collect();
            }
            if callers.is_empty() {
                continue;
            }
            callers.sort_by_key(|&u| rep.decl_id(u));
        }
        // The line in an action of the store is in another file.
        let line = f.get(if all { &Effect::Empties } else { &Effect::Removes }).copied().flatten().filter(|_| matches!(queue, Data::Device(..)));
        out.push(Out { all, node, line: line.or(rep.line_of(node)), callers });
    }
    // What calls these may seem to have sent it, as it gives them the function that does.
    for node in own {
        if !out.iter().any(|o| o.node == node) {
            let callers = users(node).into_iter().filter(|u| !senders.contains(u)).collect();
            out.push(Out { all: false, node, line: rep.line_of(node), callers });
        }
    }
    out.sort_by_key(|o| (!o.all, rep.decl_id(o.node)));
    out
}

impl Out {
    pub fn empties(&self, n: u32) -> bool {
        self.all && (self.node == n || self.callers.contains(&n))
    }
}

pub(super) fn text(rep: &Report, list: &[Out], first: usize) {
    for (all, head) in [(true, "emptied without sending by"), (false, "one taken out without sending by")] {
        let of: Vec<&Out> = list.iter().filter(|o| o.all == all).collect();
        for o in of.iter().take(first) {
            let callers = if o.callers.is_empty() { String::new() } else { format!(", called by {}", some(o.callers.iter().map(|&u| name(rep, u).to_string()).collect(), first)) };
            println!("      {head} {} ({}){callers}", name(rep, o.node), place(rep, o.node, o.line));
        }
        if of.len() > first {
            println!("      {}", rep.d(&format!("+{} more (--all lists them)", of.len() - first)));
        }
    }
}

pub(super) fn json(rep: &Report, list: &[Out], all: bool) -> Value {
    list.iter().filter(|o| o.all == all).map(|o| json!({ "id": rep.decl_id(o.node), "line": o.line, "called_by": o.callers.iter().map(|&u| rep.decl_id(u)).collect::<Vec<_>>() })).collect()
}
