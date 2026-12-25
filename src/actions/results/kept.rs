//! What saves the data that a function returns: `const rows = await fetchOrders(); await saveOrders(rows)`. Followed as
//! in `fills`, but to every place that keeps data, not only to a store.

use std::collections::BTreeSet;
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

/// Code to read: what stands for the data there, and what handed it on first.
type At = (u32, Word, Option<u32>);

/// A search for `Kept`s: the declarations and the handed data it saw, the code to read next, and what it found.
struct Way {
    start: u32,
    seen: HashSet<u32>,
    given: HashSet<(u32, Word)>,
    code: Vec<At>,
    out: BTreeSet<Kept>,
}

impl<'r> Results<'r> {
    /// What saves the data that each of these functions returns, the nearest first. One function may be there for several
    /// calls. All are followed at the same time, so that a file on the way of several is read once.
    pub fn kept(&mut self, nodes: &[u32]) -> Vec<Vec<Kept>> {
        let mut ways: Vec<Way> = nodes.iter().map(|&start| Way { start, seen: HashSet::from_iter([start]), given: HashSet::default(), code: Vec::new(), out: BTreeSet::new() }).collect();
        for w in &mut ways {
            w.code = self.calling(&mut w.seen, vec![w.start]);
        }
        let mut files: HashMap<&'r str, bool> = HashMap::default();
        for calls in 1..=DEPTH {
            // What the last ones hand on is not read any more, so only those that may save something are.
            if calls == DEPTH {
                ways.iter_mut().for_each(|w| w.code.retain(|c| self.may_keep(c.0, &mut files)));
            }
            let asks: Vec<(u32, Word)> = ways.iter().flat_map(|w| &w.code).map(|(n, w, _)| (*n, w.clone())).collect();
            let mut filled = self.all_filled(&asks).into_iter();
            for way in &mut ways {
                self.follow(way, calls, &mut filled);
            }
        }
        ways.into_iter().map(|w| w.out.into_iter().collect()).collect()
    }

    /// Whether a declaration uses a store, or its file has the name of a call that saves. `files`: the answers by file.
    fn may_keep(&self, n: u32, files: &mut HashMap<&'r str, bool>) -> bool {
        let store = |n: &u32| self.fd.stores.contains(n);
        let file = self.fd.file(n);
        self.fd.uses(n).iter().any(store) || !self.fd.stores_of(n).is_empty() || *files.entry(file).or_insert_with(|| self.fd.text(file).is_some_and(|t| crate::test_plan::may_save(&t)))
    }

    fn calling(&self, seen: &mut HashSet<u32>, of: Vec<u32>) -> Vec<At> {
        self.callers(seen, of).into_iter().map(|(n, w)| (n, w, None)).collect()
    }

    /// Takes in what its code does with the data, which `filled` says in the same order.
    fn follow(&self, way: &mut Way, calls: u32, filled: &mut impl Iterator<Item = Rc<Filled>>) {
        let (mut back, mut next): (Vec<u32>, Vec<At>) = Default::default();
        for ((n, word, from), f) in std::mem::take(&mut way.code).into_iter().zip(filled) {
            let one = |by, action: Option<String>, to, line, from| Kept { calls, to, by, action, line, from };
            way.out.extend(f.saved.iter().map(|(how, line, action)| one(n, action.clone(), To::Call(how.clone()), Some(*line), from)));
            way.out.extend(f.sets.iter().map(|(store, action)| one(n, action.clone(), To::Store(*store), None, from)));
            for (store, action) in &f.runs {
                let (holder, line) = self.holder(*store, action);
                way.out.insert(one(holder, Some(action.clone()), To::Store(*store), line, from.or(Some(n))));
            }
            next.extend(f.passed.iter().filter(|p| p.0 != way.start && way.given.insert((*p).clone())).map(|(t, w)| (*t, w.clone(), from.or(Some(n)))));
            // What is handed the data has other callers, with other data.
            if f.returned && !word.is_given() && self.calls(n) {
                back.push(n);
            }
        }
        // Nothing is read after the last call.
        if calls < DEPTH {
            next.extend(self.calling(&mut way.seen, back));
            way.code = next;
        }
    }

    /// The declaration that an action of a store is written in, the store or a slice of it, and its line.
    fn holder(&self, store: u32, action: &str) -> (u32, Option<u32>) {
        let at = |p: u32| Some((p, Some(self.fd.def(p)?.actions().find(|m| m.path.join(".") == action)?.line)));
        std::iter::once(store).chain(self.fd.parts(store)).find_map(at).unwrap_or((store, None))
    }
}
