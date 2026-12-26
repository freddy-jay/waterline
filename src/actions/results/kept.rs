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
    /// The same one call after the last that is followed. What it hands the data to is not read.
    pub far: Vec<Kept>,
}

/// A search for `Kept`s: the functions and the handed data it saw, the code to read next, and what it found.
struct Way {
    start: u32,
    /// The functions whose callers were read, each with whether it gives back only an id.
    seen: HashSet<(u32, bool)>,
    given: HashSet<(u32, Word, bool)>,
    code: Vec<At>,
    out: BTreeSet<Kept>,
}

impl<'r> Results<'r> {
    /// What saves the data that each of these functions returns. All are followed at the same time, so that a file on the way of several is read once.
    pub fn kept(&mut self, nodes: &[u32]) -> Vec<Found> {
        let mut ways: Vec<Way> = nodes.iter().map(|&start| Way { start, seen: HashSet::default(), given: HashSet::default(), code: Vec::new(), out: BTreeSet::new() }).collect();
        for w in &mut ways {
            w.code = self.calling(w.start, &mut w.seen, vec![(w.start, false)]);
        }
        let mut files = HashMap::default();
        for calls in 1..=DEPTH {
            // Only the callers of the last ones are not read any more.
            if calls == DEPTH {
                ways.iter_mut().for_each(|w| w.code.retain(|c| self.is_read(c.node, &c.word, calls, &mut files)));
            }
            let asks: Vec<(u32, Word)> = ways.iter().flat_map(|w| &w.code).map(|c| (c.node, c.word.clone())).collect();
            let mut filled = self.all_kept(&asks, |r, a, f| f.saves() || r.goes_on(a, f, calls + 1, &mut files)).into_iter();
            for way in &mut ways {
                self.follow(way, calls, &mut filled);
            }
        }
        // What comes after that is read too, but only for what it saves itself.
        ways.iter_mut().for_each(|w| w.code.retain(|c| !c.only_id && self.is_read(c.node, &c.word, DEPTH + 1, &mut files)));
        let asks: Vec<(u32, Word)> = ways.iter().flat_map(|w| &w.code).map(|c| (c.node, c.word.clone())).collect();
        let mut filled = self.all_kept(&asks, |_, _, f| f.saves()).into_iter();
        let mut last = |w: Way| {
            let mut far = BTreeSet::new();
            for (at, f) in w.code.iter().zip(&mut filled) {
                self.saves_itself(at, &f, DEPTH + 1, &mut far);
            }
            // One that saves it nearer by is told already.
            let told: HashSet<_> = w.out.iter().filter(|k| !k.only_id).map(|k| (k.by, k.action.clone())).collect();
            Found { list: w.out.into_iter().collect(), far: far.into_iter().filter(|k| !k.only_id && !told.contains(&(k.by, k.action.clone()))).collect() }
        };
        ways.into_iter().map(&mut last).collect()
    }

    /// Whether a declaration uses a store, or its file has the name of a call that saves. `files`: the answers by file.
    fn may_keep(&self, n: u32, files: &mut HashMap<&'r str, bool>) -> bool {
        let store = |n: &u32| self.fd.stores.contains(n);
        let file = self.fd.file(n);
        self.fd.uses(n).iter().any(store) || !self.fd.stores_of(n).is_empty() || *files.entry(file).or_insert_with(|| self.fd.text(file).is_some_and(|t| crate::test_plan::may_save(&t)))
    }

    /// The same for it and for what it calls.
    fn leads(&self, n: u32, files: &mut HashMap<&'r str, bool>) -> bool {
        self.may_keep(n, files) || self.fd.uses(n).into_iter().any(|u| self.calls(u) && self.may_keep(u, files))
    }

    /// Whether code that has the data is read, `calls` calls away.
    fn is_read(&self, n: u32, word: &Word, calls: u32, files: &mut HashMap<&'r str, bool>) -> bool {
        match calls {
            ..DEPTH => true,
            DEPTH => self.leads(n, files) || !word.is_given() && self.calls(n),
            _ => self.may_keep(n, files),
        }
    }

    /// Whether any code that this hands the data to, or gives it back to, is read. `calls`: how many calls away that is.
    fn goes_on(&self, (n, word): &(u32, Word), f: &Filled, calls: u32, files: &mut HashMap<&'r str, bool>) -> bool {
        let mut read = |(n, word): (u32, &Word)| self.is_read(n, word, calls, files);
        f.passed.iter().any(|p| read((p.0, &p.1)))
            || f.gives && !word.is_given() && self.calls(*n) && self.callers(&mut HashSet::from_iter([*n]), vec![*n]).iter().any(|(c, w)| read((*c, w)))
    }

    /// The callers of these functions, each with whether it gives back only an id. One that calls two of them is read for
    /// both: `list.filter((a) => same(a, row))` keeps nothing of `same`, and may still keep the row.
    fn calling(&self, start: u32, seen: &mut HashSet<(u32, bool)>, of: Vec<(u32, bool)>) -> Vec<At> {
        let mut code = Vec::new();
        for (n, only_id) in of {
            // With only an id there is nothing to add to the data.
            if !seen.contains(&(n, false)) && seen.insert((n, only_id)) {
                let callers = self.callers(&mut HashSet::from_iter([start, n]), vec![n]);
                let promise = self.is_async(n);
                let word = |w: Word| if let (Word::Name(f), true) = (&w, promise) { Word::Promise(f.clone()) } else { w };
                code.extend(callers.into_iter().map(|(node, w)| (node, word(w))).map(|(node, word)| At { node, word, from: None, only_id }));
            }
        }
        code
    }

    /// Whether a function is written as `async function load`, or `load = async`.
    fn is_async(&self, n: u32) -> bool {
        let name = self.fd.name(n);
        let after = |t: &str| t.match_indices(name).any(|(i, _)| {
            let next = t[i + name.len()..].trim_start();
            t[..i].ends_with("async function ") || next.strip_prefix('=').is_some_and(|v| v.trim_start().starts_with("async"))
        });
        self.fd.text(self.fd.file(n)).is_some_and(|t| after(&t))
    }

    /// Takes in what its code does with the data, which `filled` says in the same order.
    fn follow(&self, way: &mut Way, calls: u32, filled: &mut impl Iterator<Item = Rc<Filled>>) {
        let (mut back, mut next): (Vec<(u32, bool)>, Vec<At>) = Default::default();
        for (at, f) in std::mem::take(&mut way.code).into_iter().zip(filled) {
            self.saves_itself(&at, &f, calls, &mut way.out);
            let At { node: n, word, from, only_id } = at;
            for (node, word, more) in &f.passed {
                let only_id = only_id || !more;
                // What got the data already has nothing to add with only an id.
                let new = *node != way.start && !(only_id && way.given.contains(&(*node, word.clone(), false))) && way.given.insert((*node, word.clone(), only_id));
                if new {
                    next.push(At { node: *node, word: word.clone(), from: from.or(Some(n)), only_id });
                }
            }
            // What is handed the data has other callers, with other data.
            if f.gives && !word.is_given() && self.calls(n) {
                back.push((n, only_id || f.returned_id));
            }
        }
        // Those that give back the data come before those that give an id.
        back.sort_by_key(|b| b.1);
        next.extend(self.calling(way.start, &mut way.seen, back));
        way.code = next;
    }

    /// Where a declaration saves the data itself.
    fn saves_itself(&self, &At { node: n, from, only_id, .. }: &At, f: &Filled, calls: u32, out: &mut BTreeSet<Kept>) {
        let one = |by, action: Option<String>, to, line, from, more: bool| Kept { only_id: only_id || !more, calls, to, by, action, line, from };
        out.extend(f.saved.iter().map(|(how, line, action, more)| one(n, action.clone(), To::Call(how.clone()), Some(*line), from, *more)));
        out.extend(f.sets.iter().map(|(store, action, more)| one(n, action.clone(), To::Store(*store), None, from, *more)));
        for (store, action, more) in &f.runs {
            let (holder, line) = self.holder(*store, action);
            out.insert(one(holder, Some(action.clone()), To::Store(*store), line, from.or(Some(n)), *more));
        }
    }

    /// The declaration that an action of a store is written in, the store or a slice of it, and its line.
    fn holder(&self, store: u32, action: &str) -> (u32, Option<u32>) {
        let at = |p: u32| Some((p, Some(self.fd.def(p)?.actions().find(|m| m.path.join(".") == action)?.line)));
        std::iter::once(store).chain(self.fd.parts(store)).find_map(at).unwrap_or((store, None))
    }
}
