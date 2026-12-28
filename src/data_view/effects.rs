//! What a save does to a list that the app keeps in a store or on the device: it adds to it, changes it, removes from
//! it, or empties it. The function or the action of the store is played with three items in the list (`play`). Where the
//! play does not tell, it is a write.

use std::collections::{BTreeMap, BTreeSet};

use oxc_allocator::Allocator;
use rayon::prelude::*;

use super::first::First;
use super::{Data, Does};
use crate::actions::results::StoreWrite;
use crate::device_storage::Use;
use crate::play::{self, Call, Code, Guess, Left, Place, State};
use crate::report::Report;
use crate::test_plan;

/// How many calls may stand between a function and the one that saves for it.
const UP: usize = 2;
/// How much is played of one call, over all the lists of a store.
const MOST: usize = 2 * play::BUDGET;

/// And to see whether what it takes out was sent.
const SOME: usize = play::BUDGET / 6;

/// What something does, each with the line that does it.
pub type Found = BTreeMap<Effect, Option<u32>>;

/// Which lists of a store are looked at, by their key. Empty: all of them.
pub type Keys = BTreeSet<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effect {
    Adds,
    Changes,
    Removes,
    Empties,
    /// Some of what it does could not be told.
    Writes,
}

impl Effect {
    pub fn word(self) -> &'static str {
        match self {
            Effect::Adds => "add",
            Effect::Changes => "change",
            Effect::Removes => "remove",
            Effect::Empties => "empty",
            Effect::Writes => "write",
        }
    }
}

/// Where `data` is kept. `uses`: every use of a key on the device.
pub(super) fn place_of(rep: &Report, data: &Data, part: Option<&str>, uses: &[Use]) -> Option<Place> {
    let g = &rep.built.graph;
    let file = |n: u32| rep.file(g.node_file[n as usize]).to_string();
    match data {
        Data::Store(s) => Some(Place::Store { file: file(*s), name: g.node_name[*s as usize].clone(), part: part.map(String::from) }),
        // What the calls of a database do is not played.
        Data::Device(shelf, _) if shelf.is_database() => None,
        Data::Device(shelf, key) => Some(Place::Device { key: key.clone(), uses: uses.iter().filter(|u| u.shelf == *shelf && u.key == *key).map(|u| (file(u.node), u.at.1)).collect() }),
        _ => None,
    }
}

/// Whether taking out what was sent just before counts as removing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sent {
    Counts,
    /// It is a change like another: asked is what leaves unsent.
    IsDone,
}

/// What one call does to the lists at a place, each with the line that does it. `asks`: whether a list is looked at.
fn of_call(code: &Code, at: &Place, call: Call, asks: &dyn Fn(&str) -> bool, sent: Sent) -> Vec<(Option<String>, Found)> {
    let slots: Vec<_> = play::slots(code, at).into_iter().filter(|s| s.is_list() && s.key.as_deref().is_none_or(asks)).collect();
    let mut out = Vec::new();
    for slot in &slots {
        // It is as long for each list.
        if code.played.get() > MOST {
            break;
        }
        out.push((slot.key.clone(), effects(play::leaves(code, at, call, slot, false), sent)));
    }
    // One that is there already is changed, taken out or left as it is; another one may be added. After the rest, so that
    // it takes no room from it.
    for (slot, (_, one)) in slots.iter().zip(&mut out) {
        let empties = one.contains_key(&Effect::Empties) && one.len() == 1;
        if !one.contains_key(&Effect::Adds) && !empties && code.played.get() <= MOST {
            one.extend(effects(play::leaves(code, at, call, slot, true), sent).into_iter().filter(|e| e.0 == Effect::Adds));
        }
    }
    out
}

fn joined<'f>(found: impl Iterator<Item = &'f Found>) -> Found {
    let mut out = Found::new();
    for (e, line) in found.flatten() {
        out.entry(*e).or_insert(*line);
    }
    out
}

fn effects(ways: Vec<Left>, sent: Sent) -> Found {
    let empties = |w: &Left| !w.unsure && w.count == Some(0) && w.after.iter().all(|s| matches!(s, State::Gone | State::Moved(_)));
    // Which ones go depends on what they are, unless they also go when the condition is the other way round.
    let picks = |w: &Left| w.choices.iter().any(|c| c.is_of_item() && !ways.iter().any(|o| empties(o) && o.choices.iter().any(|d| d.is_opposite(c))));
    let mut out = BTreeMap::new();
    // `Array.isArray(rows) ? rows : []` puts other data in its place, and nothing only when there is none.
    let replaces = ways.iter().any(|w| w.count != Some(0) && w.after.iter().all(|s| matches!(s, State::Gone | State::Unsure)));
    for w in ways.iter().filter(|w| !w.unsure && !w.after.contains(&State::Unsure)) {
        let gone = w.after.iter().filter(|s| matches!(s, State::Gone | State::Moved(_))).count();
        let Some(count) = w.count else { continue };
        let found = match gone {
            1.. if sent == Sent::IsDone && w.only_sent_ones_left() => Effect::Changes,
            // Old ones, or those of one user.
            3 if count == 0 && picks(w) => Effect::Removes,
            3 if count == 0 && !replaces => Effect::Empties,
            // Other data in its place.
            3 => continue,
            // Only what it was given is left: `setItems([item])`.
            2 if matches!(w.after[1], State::There(_)) => continue,
            1 | 2 => Effect::Removes,
            _ if w.grew => Effect::Adds,
            _ if w.after != w.before => Effect::Changes,
            _ => continue,
        };
        out.entry(found).or_insert(w.line);
    }
    // Both, and never without asking what they are: it removes some.
    if out.contains_key(&Effect::Removes) && !ways.iter().any(|w| empties(w) && !w.choices.iter().any(|c| c.is_of_item())) {
        out.remove(&Effect::Empties);
    }
    out
}

fn of_function(rep: &Report, at: &Place, n: u32, asks: &dyn Fn(&str) -> bool, sent: Sent) -> Vec<(Option<String>, Found)> {
    let g = &rep.built.graph;
    let name = g.node_name[n as usize].as_str();
    // What a component does on a press is not played.
    if !test_plan::is_function(name) {
        return Vec::new();
    }
    let alloc = Allocator::default();
    of_call(&Code::new(rep, &alloc, Guess::AsWritten), at, Call::Function { file: rep.file(g.node_file[n as usize]), name }, asks, sent)
}

/// What the play sees of an item that a function takes out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Unsent {
    /// It left unsent, and the function that was asked about took it out.
    pub there: bool,
    /// It left unsent, and something else took it out.
    pub elsewhere: bool,
    /// It went to a function that this one was given: `cancel(id).then(() => remove(id))`. What calls it says what that does.
    pub asks: bool,
}

/// Whether a function takes something out of these lists that it did not send, and whether it does so in `by`.
pub(super) fn unsent(rep: &Report, at: &Place, n: u32, by: u32, keys: &Keys) -> Unsent {
    let g = &rep.built.graph;
    let alloc = Allocator::default();
    let code = Code::new(rep, &alloc, Guess::AsWritten);
    let of = |n: u32| (rep.file(g.node_file[n as usize]), g.node_name[n as usize].as_str());
    let (file, name) = of(n);
    let mut out = Unsent::default();
    for slot in play::slots(&code, at).into_iter().filter(|s| s.is_list() && s.key.as_ref().is_none_or(|k| keys.is_empty() || keys.contains(k))) {
        let start = code.played.get();
        // For the function itself, one such way is enough.
        let done = |w: &Left| n == by && w.takes_out() && !w.may_have_sent() || code.played.get() - start > SOME;
        for w in play::leaves_until(&code, at, Call::Function { file, name }, &slot, false, done).iter().filter(|w| w.takes_out()) {
            if w.may_have_sent() {
                out.asks |= !w.only_sent_ones_left();
            } else if w.took_unsent_in(&code, of(by).0, of(by).1) {
                out.there = true;
            } else {
                out.elsewhere = true;
            }
        }
    }
    out
}

/// What each function does to a key on the device, for those that the play can tell. `write(list)` only saves what it is
/// given: then it is what calls it that adds or removes (`callers`).
pub(super) fn on_device(rep: &Report, data: &Data, nodes: &BTreeSet<u32>, uses: &[Use], callers: impl Fn(u32) -> Vec<u32>, sent: Sent) -> BTreeMap<u32, Found> {
    let Some(at) = place_of(rep, data, None, uses) else { return BTreeMap::new() };
    let mut out: BTreeMap<u32, Found> = BTreeMap::new();
    let mut seen = nodes.clone();
    let mut left: Vec<u32> = nodes.iter().copied().collect();
    for _ in 0..=UP {
        let found: Vec<(u32, Found)> = left.par_iter().map(|&n| (n, joined(of_function(rep, &at, n, &|_| true, sent).iter().map(|f| &f.1)))).collect();
        left = found.iter().filter(|f| f.1.is_empty()).flat_map(|f| callers(f.0)).filter(|&n| seen.insert(n)).collect();
        out.extend(found.into_iter().filter(|f| !f.1.is_empty()));
    }
    // A key that nothing adds to, changes or takes one from holds no list: a token is removed, not emptied.
    if out.values().flat_map(|f| f.keys()).all(|e| *e == Effect::Empties) { BTreeMap::new() } else { out }
}

/// Something that writes to a store.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Writer {
    Function(u32),
    Action(String),
}

/// What was played of one of them.
#[derive(Default)]
struct Played {
    /// The lists that were looked at, or all.
    keys: Keys,
    all: bool,
    found: Vec<(Option<String>, Found)>,
}

impl Played {
    fn has(&self, key: &str) -> bool {
        self.all || self.keys.contains(key)
    }

    fn of(&self, keys: &Keys) -> Found {
        joined(self.found.iter().filter(|(k, _)| keys.is_empty() || k.as_ref().is_none_or(|k| keys.contains(k))).map(|f| &f.1))
    }
}

/// What the writes to stores do, each played once with each list, however many queues ask for it.
pub(super) struct Plays<'r> {
    rep: &'r Report<'r>,
    done: BTreeMap<(u32, Writer), Played>,
    sent: Sent,
    pub first: First,
}

impl<'r> Plays<'r> {
    pub fn new(rep: &'r Report<'r>, sent: Sent) -> Plays<'r> {
        Plays { rep, done: BTreeMap::new(), sent, first: First::default() }
    }

    /// Plays the writes to the `keys` of a store, those that were not yet. A write is only played with the lists that it
    /// may write.
    pub fn ask<'x>(&mut self, asked: impl Iterator<Item = (u32, &'x [StoreWrite], &'x Keys)>) {
        let asked: Vec<_> = asked.collect();
        let mut actions = BTreeMap::new();
        for (store, w, keys) in asked.iter().flat_map(|(s, writes, keys)| writes.iter().map(move |w| (*s, w, *keys))) {
            for a in &w.actions {
                want(&mut actions, (store, Writer::Action(a.clone())), w, keys);
            }
        }
        self.play(actions);
        // `setItems([])`: only the call says what it does.
        let mut own = BTreeMap::new();
        for (store, w, keys) in asked.iter().flat_map(|(s, writes, keys)| writes.iter().map(move |w| (*s, w, *keys))) {
            if self.is_open(store, w, keys) {
                want(&mut own, (store, Writer::Function(w.node)), w, keys);
            }
        }
        self.play(own);
    }

    /// Whether the actions of a write do not tell all it does.
    fn is_open(&self, store: u32, w: &StoreWrite, keys: &Keys) -> bool {
        w.actions.is_empty() || w.actions.iter().any(|a| self.found(store, Writer::Action(a.clone()), keys).is_empty())
    }

    fn found(&self, store: u32, by: Writer, keys: &Keys) -> Found {
        self.done.get(&(store, by)).map_or(Found::new(), |p| p.of(keys))
    }

    fn play(&mut self, wanted: BTreeMap<(u32, Writer), Played>) {
        let rep = self.rep;
        let (done, sent) = (&self.done, self.sent);
        let one = |((store, by), w): ((u32, Writer), Played)| {
            let before = done.get(&(store, by.clone()));
            let asks = |k: &str| w.has(k) && !before.is_some_and(|b| b.has(k));
            if !w.all && !w.keys.iter().any(|k| asks(k)) || before.is_some_and(|b| b.all) {
                return None;
            }
            let at = place_of(rep, &Data::Store(store), None, &[])?;
            let found = match &by {
                Writer::Function(n) => of_function(rep, &at, *n, &asks, sent),
                Writer::Action(a) => {
                    let alloc = Allocator::default();
                    of_call(&Code::new(rep, &alloc, Guess::AsWritten), &at, Call::Action(a), &asks, sent)
                }
            };
            Some(((store, by), Played { found, ..w }))
        };
        let new: Vec<_> = wanted.into_par_iter().filter_map(one).collect();
        for (k, p) in new {
            let e = self.done.entry(k).or_default();
            e.keys.extend(p.keys);
            e.all |= p.all;
            e.found.extend(p.found);
        }
    }

    /// What each of these does to the `keys` of the store, once they were asked.
    pub fn of(&self, store: u32, writes: &[StoreWrite], keys: &Keys) -> BTreeMap<u32, Found> {
        let one = |w: &StoreWrite| {
            let mut found: Found = w.actions.iter().flat_map(|a| self.found(store, Writer::Action(a.clone()), keys)).collect();
            if self.is_open(store, w, keys) {
                let own = self.found(store, Writer::Function(w.node), keys);
                if own.is_empty() && !w.actions.is_empty() {
                    found.insert(Effect::Writes, None);
                }
                found.extend(own);
            }
            Some((w.node, found)).filter(|f| !f.1.is_empty())
        };
        writes.iter().filter_map(one).collect()
    }

    /// What one write does to each of its keys. `all`: what it does to them together. Empty when that has a part of which
    /// it is not known to which key it belongs.
    fn lists(&self, store: u32, w: &StoreWrite, all: &Found) -> Vec<(String, Found)> {
        if w.keys.any {
            return Vec::new();
        }
        let by = || w.actions.iter().cloned().map(Writer::Action).chain([Writer::Function(w.node)]);
        let one = |k: &String| {
            let keys = Keys::from([k.clone()]);
            let mut found: Found = by().flat_map(|b| self.found(store, b, &keys)).collect();
            if found.is_empty() {
                found.insert(Effect::Writes, None);
            }
            (k.clone(), found)
        };
        let out: Vec<_> = w.keys.named.iter().map(one).collect();
        if all.contains_key(&Effect::Writes) && !out.iter().any(|f| f.1.contains_key(&Effect::Writes)) { Vec::new() } else { out }
    }
}

fn want(out: &mut BTreeMap<(u32, Writer), Played>, by: (u32, Writer), w: &StoreWrite, keys: &Keys) {
    let e = out.entry(by).or_default();
    if !w.keys.any {
        e.keys.extend(w.keys.named.iter().filter(|k| keys.is_empty() || keys.contains(*k)).cloned());
    } else if keys.is_empty() {
        e.all = true;
    } else {
        e.keys.extend(keys.iter().cloned());
    }
}

/// What each write does to a store: by the actions it runs, or itself. Beside it, the same for each list or value, where
/// it is known.
pub(super) fn on_store(rep: &Report, store: u32, writes: &[StoreWrite]) -> BTreeMap<u32, (Found, Vec<(String, Found)>)> {
    let mut plays = Plays::new(rep, Sent::Counts);
    let all = Keys::new();
    plays.ask([(store, writes, &all)].into_iter());
    let mut found = plays.of(store, writes, &all);
    writes.iter().filter_map(|w| found.remove(&w.node).map(|f| (w.node, (plays.lists(store, w, &f), f)))).map(|(n, (l, f))| (n, (f, l))).collect()
}

/// The words for what a function does with a key: what the play found, else as its calls say.
pub(super) fn words(found: Option<&Found>, calls: &BTreeSet<Does>) -> Vec<&'static str> {
    match found {
        Some(f) => f.keys().map(|e| e.word()).collect(),
        None => calls.iter().map(|d| d.word()).collect(),
    }
}
