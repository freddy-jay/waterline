//! What a save does to a list that the app keeps in a store or on the device: it adds to it, changes it, removes from
//! it, or empties it. The function or the action of the store is played with three items in the list (`play`). Where the
//! play does not tell, it is a write.

use std::collections::{BTreeMap, BTreeSet};

use oxc_allocator::Allocator;
use rayon::prelude::*;

use super::{Data, Does};
use crate::actions::results::StoreWrite;
use crate::device_storage::Use;
use crate::play::{self, Call, Code, Left, Place, State};
use crate::report::Report;
use crate::test_plan;

/// How many calls may stand between a function and the one that saves for it.
const UP: usize = 2;

/// What something does, each with the line that does it.
pub type Found = BTreeMap<Effect, Option<u32>>;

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

/// What one call does to the lists at a place, each with the line that does it.
fn of_call(code: &Code, at: &Place, call: Call) -> Found {
    let mut out = BTreeMap::new();
    for slot in play::slots(code, at).into_iter().filter(play::Slot::is_list) {
        let mut one = effects(play::leaves(code, at, call, &slot, false));
        // One that is there already is changed; another one may be added.
        if one.contains_key(&Effect::Changes) && !one.contains_key(&Effect::Adds) {
            one.extend(effects(play::leaves(code, at, call, &slot, true)).into_iter().filter(|e| e.0 == Effect::Adds));
        }
        for (e, line) in one {
            out.entry(e).or_insert(line);
        }
    }
    out
}

fn effects(ways: Vec<Left>) -> Found {
    let mut out = BTreeMap::new();
    // `Array.isArray(rows) ? rows : []` puts other data in its place, and nothing only when there is none.
    let replaces = ways.iter().any(|w| w.count != Some(0) && w.after.iter().all(|s| matches!(s, State::Gone | State::Unsure)));
    for w in ways.into_iter().filter(|w| !w.unsure && !w.after.contains(&State::Unsure)) {
        let gone = w.after.iter().filter(|s| matches!(s, State::Gone | State::Moved(_))).count();
        let Some(count) = w.count else { continue };
        let found = match gone {
            // Which ones go depends on what they are: old ones, or those of one user.
            3 if count == 0 && w.choices.iter().any(|c| c.is_of_item()) => Effect::Removes,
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
    out
}

fn of_function(rep: &Report, at: &Place, n: u32) -> Found {
    let g = &rep.built.graph;
    let name = g.node_name[n as usize].as_str();
    // What a component does on a press is not played.
    if !test_plan::is_function(name) {
        return Found::new();
    }
    let alloc = Allocator::default();
    of_call(&Code::new(rep, &alloc, false), at, Call::Function { file: rep.file(g.node_file[n as usize]), name })
}

/// What each function does to a key on the device, for those that the play can tell. `write(list)` only saves what it is
/// given: then it is what calls it that adds or removes (`callers`).
pub(super) fn on_device(rep: &Report, data: &Data, nodes: &BTreeSet<u32>, uses: &[Use], callers: impl Fn(u32) -> Vec<u32>) -> BTreeMap<u32, Found> {
    let Some(at) = place_of(rep, data, None, uses) else { return BTreeMap::new() };
    let mut out: BTreeMap<u32, Found> = BTreeMap::new();
    let mut seen = nodes.clone();
    let mut left: Vec<u32> = nodes.iter().copied().collect();
    for _ in 0..=UP {
        let found: Vec<(u32, Found)> = left.par_iter().map(|&n| (n, of_function(rep, &at, n))).collect();
        left = found.iter().filter(|f| f.1.is_empty()).flat_map(|f| callers(f.0)).filter(|&n| seen.insert(n)).collect();
        out.extend(found.into_iter().filter(|f| !f.1.is_empty()));
    }
    // A key that nothing adds to, changes or takes one from holds no list: a token is removed, not emptied.
    if out.values().flat_map(|f| f.keys()).all(|e| *e == Effect::Empties) { BTreeMap::new() } else { out }
}

/// What each write does to the lists of a store: by the actions it runs, or itself.
pub(super) fn on_store(rep: &Report, store: u32, writes: &[StoreWrite]) -> BTreeMap<u32, Found> {
    let Some(at) = place_of(rep, &Data::Store(store), None, &[]) else { return BTreeMap::new() };
    let actions: BTreeSet<&str> = writes.iter().flat_map(|w| &w.actions).map(String::as_str).collect();
    let of_action = |a: &str| {
        let alloc = Allocator::default();
        of_call(&Code::new(rep, &alloc, false), &at, Call::Action(a))
    };
    let actions: Vec<&str> = actions.into_iter().collect();
    let by_action: BTreeMap<&str, Found> = actions.into_par_iter().map(|a| (a, of_action(a))).collect();
    let one = |w: &StoreWrite| {
        let mut found: Found = w.actions.iter().flat_map(|a| by_action[a.as_str()].clone()).collect();
        // `setItems([])`: only the call says what it does.
        if w.actions.is_empty() || w.actions.iter().any(|a| by_action[a.as_str()].is_empty()) {
            let own = of_function(rep, &at, w.node);
            if own.is_empty() && !w.actions.is_empty() {
                found.insert(Effect::Writes, None);
            }
            found.extend(own);
        }
        Some((w.node, found)).filter(|f| !f.1.is_empty())
    };
    writes.par_iter().filter_map(one).collect()
}

/// The words for what a function does with a key: what the play found, else as its calls say.
pub(super) fn words(found: Option<&Found>, calls: &BTreeSet<Does>) -> Vec<&'static str> {
    match found {
        Some(f) => f.keys().map(|e| e.word()).collect(),
        None => calls.iter().map(|d| d.word()).collect(),
    }
}
