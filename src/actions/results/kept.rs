//! What saves the data that a function returns: `const rows = await fetchOrders(); await saveOrders(rows)`. Followed as
//! in `fills`, but to every place that keeps data, not only to a store.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::super::carry::Word;
use super::fills::Filled;
use super::{DEPTH, Results};
use crate::test_plan::How;

/// Where the data ends up.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum To {
    Call(How),
    Store(u32),
}

/// One function that saves the data.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Kept {
    /// It gets only an id of the data: `keep(order.id)`.
    pub only_id: bool,
    /// How many calls away from the changed function.
    calls: u32,
    pub to: To,
    pub by: u32,
    /// The action, when `by` is a store.
    pub action: Option<String>,
    /// Of the call that saves it, or of the action. None for other code that writes a store.
    pub line: Option<u32>,
    /// What loads the data and hands it to `by`. None when `by` loads it itself.
    pub from: Option<u32>,
}

/// Code to read.
struct At {
    node: u32,
    /// What stands for the data there.
    word: Word,
    /// What handed it on first.
    from: Option<u32>,
    only_id: bool,
}

/// What saves the data of one function, the nearest first and what gets only an id last. One may be there for several
/// calls.
#[derive(Default)]
pub struct Found {
    pub list: Vec<Kept>,
    /// What gets the data after the last call that is read, and may save it, itself or further on. The likeliest first.
    pub stopped: Vec<u32>,
}

/// A search for `Kept`s: the declarations and the handed data it saw, the code to read next, and what it found.
struct Way {
    start: u32,
    seen: HashSet<u32>,
    given: HashSet<(u32, Word, bool)>,
    code: Vec<At>,
    out: BTreeSet<Kept>,
}

impl<'r> Results<'r> {
    /// What saves the data that each of these functions returns. All are followed at the same time, so that a file on the way of several is read once.
    pub fn kept(&mut self, nodes: &[u32]) -> Vec<Found> {
        let mut ways: Vec<Way> = nodes.iter().map(|&start| Way { start, seen: HashSet::from_iter([start]), given: HashSet::default(), code: Vec::new(), out: BTreeSet::new() }).collect();
        for w in &mut ways {
            w.code = self.calling(&mut w.seen, vec![(w.start, false)]);
        }
        let (mut files, mut leads) = (HashMap::default(), HashMap::default());
        for calls in 1..=DEPTH {
            // Only the callers of the last ones are not read any more.
            if calls == DEPTH {
                ways.iter_mut().for_each(|w| w.code.retain(|c| self.leads(c.node, DEPTH, &mut files, &mut leads) || !c.word.is_given() && self.calls(c.node)));
            }
            let asks: Vec<(u32, Word)> = ways.iter().flat_map(|w| &w.code).map(|c| (c.node, c.word.clone())).collect();
            let mut filled = self.all_filled(&asks).into_iter();
            for way in &mut ways {
                self.follow(way, calls, &mut filled);
            }
        }
        let mut last = |w: Way| {
            // First what is handed the data, and what may save it itself.
            let mut near = |c: &At| (!c.word.is_given(), !self.may_keep(c.node, &mut files), c.node);
            let mut stopped: BTreeMap<u32, (bool, bool, u32)> = BTreeMap::new();
            for c in w.code.iter().filter(|c| !c.only_id) {
                let at = near(c);
                stopped.entry(c.node).and_modify(|k| *k = at.min(*k)).or_insert(at);
            }
            // One that saves it nearer by is told already.
            let told: HashSet<u32> = w.out.iter().map(|k| k.by).collect();
            let mut stopped: Vec<_> = stopped.into_values().filter(|k| !told.contains(&k.2) && self.leads(k.2, DEPTH, &mut files, &mut leads)).collect();
            stopped.sort_unstable();
            Found { list: w.out.into_iter().collect(), stopped: stopped.into_iter().map(|k| k.2).collect() }
        };
        ways.into_iter().map(&mut last).collect()
    }

    /// Whether a declaration uses a store, or its file has the name of a call that saves. `files`: the answers by file.
    fn may_keep(&self, n: u32, files: &mut HashMap<&'r str, bool>) -> bool {
        let store = |n: &u32| self.fd.stores.contains(n);
        let file = self.fd.file(n);
        self.fd.uses(n).iter().any(store) || !self.fd.stores_of(n).is_empty() || *files.entry(file).or_insert_with(|| self.fd.text(file).is_some_and(|t| crate::test_plan::may_save(&t)))
    }

    /// The same for what it uses, so many calls further. `known`: the answers.
    fn leads(&self, n: u32, more: u32, files: &mut HashMap<&'r str, bool>, known: &mut HashMap<(u32, u32), bool>) -> bool {
        if let Some(&k) = known.get(&(n, more)) {
            return k;
        }
        let found = self.may_keep(n, files) || more > 0 && self.fd.uses(n).into_iter().any(|u| self.calls(u) && self.leads(u, more - 1, files, known));
        known.insert((n, more), found);
        found
    }

    /// The callers of these functions, each with whether it gives back only an id.
    fn calling(&self, seen: &mut HashSet<u32>, of: Vec<(u32, bool)>) -> Vec<At> {
        let one = |(n, only_id)| self.callers(seen, vec![n]).into_iter().map(move |(node, word)| At { node, word, from: None, only_id });
        of.into_iter().flat_map(one).collect()
    }

    /// Takes in what its code does with the data, which `filled` says in the same order.
    fn follow(&self, way: &mut Way, calls: u32, filled: &mut impl Iterator<Item = Rc<Filled>>) {
        let (mut back, mut next): (Vec<(u32, bool)>, Vec<At>) = Default::default();
        for (At { node: n, word, from, only_id }, f) in std::mem::take(&mut way.code).into_iter().zip(filled) {
            let one = |by, action: Option<String>, to, line, from, more: bool| Kept { only_id: only_id || !more, calls, to, by, action, line, from };
            way.out.extend(f.saved.iter().map(|(how, line, action, more)| one(n, action.clone(), To::Call(how.clone()), Some(*line), from, *more)));
            way.out.extend(f.sets.iter().map(|(store, action, more)| one(n, action.clone(), To::Store(*store), None, from, *more)));
            for (store, action, more) in &f.runs {
                let (holder, line) = self.holder(*store, action);
                way.out.insert(one(holder, Some(action.clone()), To::Store(*store), line, from.or(Some(n)), *more));
            }
            for (node, word, more) in &f.passed {
                let only_id = only_id || !more;
                // What got the data already has nothing to add with only an id.
                let new = *node != way.start && !(only_id && way.given.contains(&(*node, word.clone(), false))) && way.given.insert((*node, word.clone(), only_id));
                if new {
                    next.push(At { node: *node, word: word.clone(), from: from.or(Some(n)), only_id });
                }
            }
            // What is handed the data has other callers, with other data.
            if f.returned && !word.is_given() && self.calls(n) {
                back.push((n, only_id || f.returned_id));
            }
        }
        // The callers that get the data come before those that get an id: one is read once.
        back.sort_by_key(|b| b.1);
        next.extend(self.calling(&mut way.seen, back));
        way.code = next;
    }

    /// The declaration that an action of a store is written in, the store or a slice of it, and its line.
    fn holder(&self, store: u32, action: &str) -> (u32, Option<u32>) {
        let at = |p: u32| Some((p, Some(self.fd.def(p)?.actions().find(|m| m.path.join(".") == action)?.line)));
        std::iter::once(store).chain(self.fd.parts(store)).find_map(at).unwrap_or((store, None))
    }
}
