//! The keys of a store that a declaration fills with what a function or a table gives it (`carry`).

use std::collections::{BTreeSet, HashSet};

use rayon::prelude::*;

use super::super::carry::{self, Carried, Word};
use super::super::read::Keys;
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

impl Results<'_> {
    /// The stores that get what `n` gives back: `useBag.setState({ orders: sorted(rows) })`. None for a helper whose
    /// value goes to many stores, such as one that makes ids.
    pub(super) fn fills(&mut self, n: u32) -> Vec<Fill> {
        let mut out: Vec<Fill> = Vec::new();
        if self.fd.stores.is_empty() {
            return out;
        }
        let (mut seen, mut from) = (HashSet::from([n]), vec![n]);
        for calls in 1..=DEPTH {
            let mut code: Vec<(u32, Word)> = Vec::new();
            for f in from {
                let (_, stand) = self.fd.names(f);
                let callers: BTreeSet<u32> = stand.iter().flat_map(|&t| self.fd.users[t as usize].iter().copied()).collect();
                let used = callers.into_iter().filter(|&c| !self.rep.built.reexports.contains(&c) && !crate::config::is_test_file(self.fd.file(c)) && seen.insert(c));
                code.extend(used.map(|c| (c, Word::Name(self.fd.name(f).to_string()))));
            }
            let filled = self.all_filled(&code);
            from = Vec::new();
            for ((c, _), f) in code.into_iter().zip(filled) {
                out.extend(f.keys.into_iter().map(|(store, _, keys)| Fill { store, keys, by: c, calls }));
                if f.returned && self.calls(c) {
                    from.push(c);
                }
            }
        }
        if out.iter().map(|f| f.store).collect::<BTreeSet<_>>().len() > WIDE { Vec::new() } else { out }
    }

    /// `filled` for each of `list`: the files are read at the same time.
    pub fn all_filled(&mut self, list: &[(u32, Word)]) -> Vec<Filled> {
        let (rep, stores) = (self.rep, &self.fd.stores);
        let g = &rep.built.graph;
        let code = |(n, word): &(u32, Word)| {
            // A store is read action by action.
            if stores.contains(n) {
                return None;
            }
            let file = rep.file(g.node_file[*n as usize]);
            let text = std::fs::read_to_string(rep.cfg.root.join(file)).ok()?;
            carry::read(file, &text, &g.node_name[*n as usize], None, word)
        };
        let read: Vec<Option<Carried>> = list.par_iter().map(code).collect();
        list.iter().zip(read).map(|((n, word), c)| self.filled(*n, word, c)).collect()
    }

    fn filled(&mut self, n: u32, word: &Word, c: Option<Carried>) -> Filled {
        let mut out = Filled::default();
        let (file, name) = (self.fd.file(n), self.fd.name(n));
        let stores = self.fd.stores_of(n);
        if !stores.is_empty() {
            let Some(text) = self.fd.text(file) else { return out };
            let Some(def) = self.fd.def(n) else { return out };
            for m in def.actions() {
                let mut keys = StateKeys::default();
                for (store, k) in carry::read(file, &text, name, Some(m), word).into_iter().flat_map(|c| c.sets) {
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
                keys.add(&self.action_keys(s, &path));
            }
            if !keys.is_empty() {
                out.keys.push((s, None, keys));
            }
        }
        out
    }
}
