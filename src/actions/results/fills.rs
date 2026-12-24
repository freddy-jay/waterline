//! The keys of a store that a declaration fills with what a function or a table gives it (`carry`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;

use rayon::prelude::*;

use super::super::carry::{self, Ask, Carried, Word};
use super::super::read::{Keys, Member};
use super::super::state::StateKeys;
use super::{DEPTH, Results, WIDE};

/// What one declaration does with the data.
#[derive(Default)]
pub struct Filled {
    /// The store, its action when the declaration is the store itself, and the keys.
    pub keys: Vec<(u32, Option<String>, StateKeys)>,
    /// It gives the data back to what calls it.
    pub returned: bool,
}

/// A store that a caller fills with what a function gives it, and how many calls away the caller is.
pub(super) struct Fill {
    pub store: u32,
    pub keys: StateKeys,
    pub by: u32,
    pub calls: u32,
}

/// A search for `Fill`s: the declarations it saw, the functions it is at, and what it found.
struct Way {
    seen: HashSet<u32>,
    from: Vec<u32>,
    out: Vec<Fill>,
}

impl Results<'_> {
    /// The stores that get what `n` gives back: `useBag.setState({ orders: sorted(rows) })`. None for a helper whose
    /// value goes to many stores, such as one that makes ids.
    pub(super) fn fills(&mut self, n: u32) -> Vec<Fill> {
        match self.fills.remove(&n) {
            Some(known) => known,
            None => self.fills_of(&[n]).remove(0),
        }
    }

    /// Finds the `fills` of all these changes in one go, so that each file on the way is read once for all of them.
    pub fn fills_ahead(&mut self, nodes: impl Iterator<Item = u32>) {
        let new: Vec<u32> = nodes.collect::<BTreeSet<_>>().into_iter().filter(|&n| self.calls(n) && !self.is_changed_top(n)).collect();
        let found = self.fills_of(&new);
        self.fills.extend(new.into_iter().zip(found));
    }

    fn fills_of(&mut self, nodes: &[u32]) -> Vec<Vec<Fill>> {
        if self.fd.stores.is_empty() {
            return nodes.iter().map(|_| Vec::new()).collect();
        }
        let mut ways: Vec<Way> = nodes.iter().map(|&n| Way { seen: HashSet::from([n]), from: vec![n], out: Vec::new() }).collect();
        for calls in 1..=DEPTH {
            let code: Vec<Vec<(u32, Word)>> = ways.iter_mut().map(|w| self.callers(w)).collect();
            let mut filled = self.all_filled(&code.concat()).into_iter();
            for (way, code) in ways.iter_mut().zip(code) {
                for ((c, _), f) in code.into_iter().zip(filled.by_ref()) {
                    way.out.extend(f.keys.iter().cloned().map(|(store, _, keys)| Fill { store, keys, by: c, calls }));
                    if f.returned && self.calls(c) {
                        way.from.push(c);
                    }
                }
            }
        }
        let few = |out: &Vec<Fill>| out.iter().map(|f| f.store).collect::<BTreeSet<_>>().len() <= WIDE;
        ways.into_iter().map(|w| if few(&w.out) { w.out } else { Vec::new() }).collect()
    }

    /// What calls the functions the search is at, with the name it calls each by.
    fn callers(&self, way: &mut Way) -> Vec<(u32, Word)> {
        let mut code: Vec<(u32, Word)> = Vec::new();
        for f in std::mem::take(&mut way.from) {
            let stand = self.fd.stand(f);
            let callers: BTreeSet<u32> = stand.iter().flat_map(|&t| self.fd.users[t as usize].iter().copied()).collect();
            let used = callers.into_iter().filter(|&c| !self.rep.built.reexports.contains(&c) && !crate::config::is_test_file(self.fd.file(c)) && way.seen.insert(c));
            code.extend(used.map(|c| (c, Word::Name(self.fd.name(f).to_string()))));
        }
        code
    }

    /// `filled` for each of `list`: each file is read once, and several at the same time.
    pub fn all_filled(&mut self, list: &[(u32, Word)]) -> Vec<Rc<Filled>> {
        let (rep, stores) = (self.rep, &self.fd.stores);
        let g = &rep.built.graph;
        let mut by_file: BTreeMap<u32, BTreeSet<&(u32, Word)>> = BTreeMap::new();
        for ask in list.iter().filter(|a| !self.filled.contains_key(a)) {
            by_file.entry(g.node_file[ask.0 as usize]).or_default().insert(ask);
        }
        let read = by_file.into_iter().collect::<Vec<_>>().into_par_iter().map(|(file, asked)| {
            // A store is read action by action.
            let asks: Vec<Ask> = asked.iter().filter(|a| !stores.contains(&a.0)).map(|(n, word)| Ask { decl: &g.node_name[*n as usize], action: None, word }).collect();
            let read = || {
                let file = rep.file(file);
                let text = std::fs::read_to_string(rep.cfg.root.join(file)).ok()?;
                carry::read(file, &text, &asks)
            };
            let mut read = if asks.is_empty() { None } else { read() }.map(Vec::into_iter);
            asked.into_iter().map(|a| (a, if stores.contains(&a.0) { None } else { read.as_mut().and_then(Iterator::next) })).collect::<Vec<_>>()
        });
        let read: Vec<Vec<(&(u32, Word), Option<Carried>)>> = read.collect();
        for (ask, c) in read.into_iter().flatten() {
            let found = self.filled(ask.0, &ask.1, c);
            self.filled.insert(ask.clone(), Rc::new(found));
        }
        list.iter().map(|a| self.filled[a].clone()).collect()
    }

    fn filled(&mut self, n: u32, word: &Word, c: Option<Carried>) -> Filled {
        let mut out = Filled::default();
        let (file, name) = (self.fd.file(n), self.fd.name(n));
        let stores = self.fd.stores_of(n);
        if !stores.is_empty() {
            let Some(text) = self.fd.text(file) else { return out };
            let Some(def) = self.fd.def(n) else { return out };
            let actions: Vec<&Member> = def.actions().collect();
            let asks: Vec<Ask> = actions.iter().map(|&m| Ask { decl: name, action: Some(m), word }).collect();
            for (m, c) in actions.iter().zip(carry::read(file, &text, &asks).into_iter().flatten()) {
                let mut keys = StateKeys::default();
                for (store, k) in c.sets {
                    if store.is_none_or(|s| s == name) {
                        keys.add(&k);
                    }
                }
                if !keys.is_empty() {
                    out.keys.extend(stores.iter().map(|&s| (s, Some(m.path.join(".")), keys.clone())));
                }
            }
            return out;
        }
        let Some(c) = c else { return out };
        out.returned = c.returned;
        if c.sets.is_empty() && c.given.is_empty() {
            return out;
        }
        for s in self.fd.uses(n).into_iter().filter(|u| self.fd.stores.contains(u)).collect::<Vec<_>>() {
            let mut keys = StateKeys::default();
            c.sets.iter().filter(|(store, _)| store.as_deref() == Some(self.fd.name(s))).for_each(|(_, k)| keys.add(k));
            // Reading every use of a store is slow, so only when one of its actions has such a name.
            let named = std::iter::once(s).chain(self.fd.parts(s)).collect::<Vec<_>>().into_iter().any(|p| self.fd.def(p).is_some_and(|d| d.actions().any(|m| m.path.last().is_some_and(|l| c.given.contains(l)))));
            let runs: Vec<String> = if !named { Vec::new() } else { self.uses(s).runs.get(&n).into_iter().flatten().filter(|a| c.given.contains(a.rsplit('.').next().unwrap_or(a))).cloned().collect() };
            for a in runs {
                let path: Keys = a.split('.').map(String::from).collect();
                keys.add(&self.fd.action_keys(s, &path));
            }
            if !keys.is_empty() {
                out.keys.push((s, None, keys));
            }
        }
        out
    }
}
