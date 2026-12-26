//! The keys of a store that a declaration fills with what a function or a table gives it (`carry`).

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashSet as HashSet;
use std::rc::Rc;

use rayon::prelude::*;

use super::super::carry::{self, Arg, Ask, Carried, Word};
use super::super::read::{Keys, Member};
use super::super::state::StateKeys;
use super::{DEPTH, Results, WIDE};
use crate::test_plan::How;

/// What one declaration does with the data.
#[derive(Default)]
pub struct Filled {
    /// The store, its action when the declaration is the store itself, and the keys.
    pub keys: Vec<(u32, Option<String>, StateKeys)>,
    /// It gives the data back to what calls it, or what the data chooses.
    pub returned: bool,
    /// It gives the data itself back.
    pub gives: bool,
    /// Only an id of it.
    pub returned_id: bool,
    /// The calls that the data goes through on the way, with the functions they may be.
    pub through: Vec<((String, Arg), Vec<u32>)>,
    /// Of a function that is handed it: it only decides something there, or is sent.
    pub decides: bool,
    /// The functions it calls with the data, each with what stands for the data there. Only those that may write a store.
    pub handed: Vec<(u32, Word)>,
    /// The same with all the functions, whether they may write a store or not, and whether each gets more than an id.
    pub passed: Vec<(u32, Word, bool)>,
    /// The stores that it puts the data itself in, not only what the data decides: with the action when it is a store.
    /// Here and below: and whether that is more than an id of it.
    pub sets: Vec<(u32, Option<String>, bool)>,
    /// The actions it runs with the data itself, as the store and their name.
    pub runs: Vec<(u32, String, bool)>,
    /// The calls that save it: how, the line, and the action when the declaration is a store.
    pub saved: Vec<(How, u32, Option<String>, bool)>,
}

impl Filled {
    /// Whether it saves the data itself.
    pub fn saves(&self) -> bool {
        !self.saved.is_empty() || !self.sets.is_empty() || !self.runs.is_empty()
    }
}

/// A store that a caller fills with what a function gives it, and how many calls away the caller is. A function that a
/// caller hands it to is one more call away.
pub(super) struct Fill {
    pub store: u32,
    pub keys: StateKeys,
    pub by: u32,
    pub calls: u32,
    /// The caller was only given the data by another caller.
    handed: bool,
}

/// A search for `Fill`s: the declarations it saw, the functions it is at, and what it found.
struct Way {
    seen: HashSet<u32>,
    from: Vec<u32>,
    /// The functions that are called with the data, to read next, and all that were.
    handed: Vec<(u32, Word)>,
    given: HashSet<(u32, Word)>,
    out: Vec<Fill>,
}

impl Results<'_> {
    /// The stores that get what `n` gives back: `useBag.setState({ orders: sorted(rows) })`. None for a helper whose
    /// value goes to many stores, such as one that makes ids. When only the functions it is handed to make them many, those
    /// are left out.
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
        let mut ways: Vec<Way> = nodes.iter().map(|&n| Way { seen: HashSet::from_iter([n]), from: vec![n], handed: Vec::new(), given: HashSet::default(), out: Vec::new() }).collect();
        for calls in 1..=DEPTH {
            let code: Vec<Vec<(u32, Word)>> = ways.iter_mut().map(|w| self.callers(&mut w.seen, std::mem::take(&mut w.from)).into_iter().chain(std::mem::take(&mut w.handed)).collect()).collect();
            let mut filled = self.all_filled(&code.concat()).into_iter();
            for ((way, code), &start) in ways.iter_mut().zip(code).zip(nodes) {
                for ((c, word), f) in code.into_iter().zip(filled.by_ref()) {
                    let handed = word.is_given();
                    way.out.extend(f.keys.iter().cloned().map(|(store, _, keys)| Fill { store, keys, by: c, calls, handed }));
                    // What the change writes itself is told already.
                    way.handed.extend(f.handed.iter().filter(|&h| h.0 != start && way.given.insert(h.clone())).cloned());
                    // What is handed the data has other callers, with other data.
                    if f.returned && !handed && self.calls(c) {
                        way.from.push(c);
                    }
                }
            }
        }
        let few = |out: &[Fill]| out.iter().map(|f| f.store).collect::<BTreeSet<_>>().len() <= WIDE;
        let told = |Way { mut out, .. }: Way| {
            if !few(&out) {
                out.retain(|f| !f.handed);
            }
            if few(&out) { out } else { Vec::new() }
        };
        ways.into_iter().map(told).collect()
    }

    /// What calls these functions and was not seen, with the name it calls each by.
    pub(super) fn callers(&self, seen: &mut HashSet<u32>, of: Vec<u32>) -> Vec<(u32, Word)> {
        let mut code: Vec<(u32, Word)> = Vec::new();
        for f in of {
            let stand = self.fd.stand(f);
            let callers: BTreeSet<u32> = stand.iter().flat_map(|&t| self.fd.users[t as usize].iter().copied()).collect();
            let used = callers.into_iter().filter(|&c| !self.rep.built.reexports.contains(&c) && !crate::config::is_test_file(self.fd.file(c)) && seen.insert(c));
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
                carry::read_part(file, &text, rep.built.ranges.get(file).map_or(&[], Vec::as_slice), &asks)
            };
            let mut read = if asks.is_empty() { None } else { read() }.map(Vec::into_iter);
            asked.into_iter().map(|a| (a, if stores.contains(&a.0) { None } else { read.as_mut().and_then(Iterator::next) })).collect::<Vec<_>>()
        });
        let read: Vec<(&(u32, Word), Option<Carried>)> = read.collect::<Vec<Vec<_>>>().into_iter().flatten().collect();
        // All at once, so that a file is read once for all of them.
        let run = read.iter().filter_map(|(ask, c)| Some(self.stores_run(ask.0, c.as_ref()?).into_iter().map(|s| (s, ask.0)))).flatten().collect();
        self.read_runs(&run);
        for (ask, c) in read {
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
            let (mut handed, mut ids) = (BTreeSet::new(), BTreeSet::new());
            let mut through = BTreeSet::new();
            for (m, c) in actions.iter().zip(carry::read(file, &text, &asks).into_iter().flatten()) {
                ids.retain(|h| c.handed_ids.contains(h) || !c.handed.contains(h));
                ids.extend(c.handed_ids.into_iter().filter(|h| !handed.contains(h)));
                handed.extend(c.handed);
                through.extend(c.through);
                out.saved.extend(c.saved.into_iter().map(|(how, line, more)| (how, line, Some(m.path.join(".")), more)));
                let mut keys = StateKeys::default();
                for (store, k) in c.sets {
                    if store.is_none_or(|s| s == name) {
                        keys.add(&k);
                    }
                }
                if !keys.is_empty() {
                    let itself = [c.itself.get(""), c.itself.get(name)];
                    if let Some(more) = itself.into_iter().flatten().copied().reduce(|a, b| a || b) {
                        out.sets.extend(stores.iter().map(|&s| (s, Some(m.path.join(".")), more)));
                    }
                    out.keys.extend(stores.iter().map(|&s| (s, Some(m.path.join(".")), keys.clone())));
                }
            }
            out.passed = self.passed(n, handed, &ids);
            out.through = self.through(n, through);
            out.handed = self.writing(&out.passed);
            return out;
        }
        let Some(c) = c else { return out };
        (out.returned, out.gives, out.returned_id) = (c.returned, c.gives, c.returned_id);
        out.decides = c.decides;
        out.through = self.through(n, c.through);
        out.saved = c.saved.into_iter().map(|(how, line, more)| (how, line, None, more)).collect();
        out.passed = self.passed(n, c.handed, &c.handed_ids);
        out.handed = self.writing(&out.passed);
        if c.sets.is_empty() && c.given.is_empty() {
            return out;
        }
        for s in self.fd.uses(n).into_iter().filter(|u| self.fd.stores.contains(u)).collect::<Vec<_>>() {
            let mut keys = StateKeys::default();
            c.sets.iter().filter(|(store, _)| store.as_deref() == Some(self.fd.name(s))).for_each(|(_, k)| keys.add(k));
            if let Some(&more) = c.itself.get(self.fd.name(s)).filter(|_| !keys.is_empty()) {
                out.sets.push((s, None, more));
            }
            let runs: Vec<String> = if !self.has_action(s, &c.given) { Vec::new() } else { self.runs_by(s, n).into_iter().filter(|a| c.given.contains(a.rsplit('.').next().unwrap_or(a))).collect() };
            for a in runs {
                let path: Keys = a.split('.').map(String::from).collect();
                keys.add(&self.fd.action_keys(s, &path));
                if let Some(&more) = c.itself.get(a.rsplit('.').next().unwrap_or(&a)) {
                    out.runs.push((s, a, more));
                }
            }
            if !keys.is_empty() {
                out.keys.push((s, None, keys));
            }
        }
        out
    }

    /// The stores that `n` uses and may run an action of with the data.
    fn stores_run(&self, n: u32, c: &Carried) -> Vec<u32> {
        if c.given.is_empty() {
            return Vec::new();
        }
        self.fd.uses(n).into_iter().filter(|&s| self.fd.stores.contains(&s) && self.has_action(s, &c.given)).collect()
    }

    /// Whether an action of a store has one of these names. Reading what runs them is slow, so this is asked first.
    fn has_action(&self, store: u32, names: &BTreeSet<String>) -> bool {
        let named = |p: u32| self.fd.def(p).is_some_and(|d| d.actions().any(|m| m.path.last().is_some_and(|l| names.contains(l))));
        !names.is_empty() && std::iter::once(store).chain(self.fd.parts(store)).any(named)
    }

    /// Those that may write a store.
    fn writing(&mut self, passed: &[(u32, Word, bool)]) -> Vec<(u32, Word)> {
        passed.iter().filter(|p| self.may_write(p.0, DEPTH - 2)).map(|p| (p.0, p.1.clone())).collect()
    }

    /// The functions that `n` calls by these names. `ids`: those that get only an id.
    fn passed(&mut self, n: u32, names: BTreeSet<(String, Arg)>, ids: &BTreeSet<(String, Arg)>) -> Vec<(u32, Word, bool)> {
        let mut out = Vec::new();
        for called in names {
            let more = !ids.contains(&called);
            let (name, arg) = called;
            for t in self.fd.called(n, &name) {
                if self.calls(t) && self.fd.stores_of(t).is_empty() {
                    out.push((t, Word::Given(self.fd.name(t).to_string(), arg.clone()), more));
                }
            }
        }
        out
    }

    fn through(&self, n: u32, calls: BTreeSet<(String, Arg)>) -> Vec<((String, Arg), Vec<u32>)> {
        let of = |c: (String, Arg)| (self.fd.called(n, &c.0), c);
        calls.into_iter().map(of).filter(|(to, _)| !to.is_empty()).map(|(to, c)| (c, to.into_iter().collect())).collect()
    }

    /// `all_filled`, but the data is not followed through a call that gives nothing of it back: with
    /// `const same = (order) => all.find((o) => o.id === order.id)`, `keep(same(order))` does not keep `order`. That takes
    /// two more reads, so only where `counts` says that what was found is used.
    pub fn all_kept(&mut self, list: &[(u32, Word)], mut counts: impl FnMut(&Self, &(u32, Word), &Filled) -> bool) -> Vec<Rc<Filled>> {
        let mut filled = self.all_filled(list);
        let names = &self.rep.built.graph.node_name;
        let given = |t: u32, arg: &Arg| (t, Word::Given(names[t as usize].clone(), arg.clone()));
        let used: Vec<bool> = list.iter().zip(&filled).map(|(a, f)| !f.through.is_empty() && counts(self, a, f)).collect();
        let asks: BTreeSet<(u32, Word)> = filled.iter().zip(&used).filter(|(_, used)| **used).flat_map(|(f, _)| &f.through).flat_map(|((_, arg), to)| to.iter().map(|&t| given(t, arg))).collect();
        let asks: Vec<(u32, Word)> = asks.into_iter().collect();
        if asks.is_empty() {
            return filled;
        }
        let decides: HashSet<&(u32, Word)> = asks.iter().zip(self.all_filled(&asks)).filter(|(_, f)| f.decides).map(|(a, _)| a).collect();
        let mut again: Vec<(usize, (u32, Word))> = Vec::new();
        for (i, ((n, word), f)) in list.iter().zip(&filled).enumerate().filter(|(i, _)| used[*i]) {
            let past: Vec<_> = f.through.iter().filter(|((_, arg), to)| to.iter().all(|&t| decides.contains(&given(t, arg)))).map(|(c, _)| c.clone()).collect();
            if !past.is_empty() {
                again.push((i, (*n, Word::Past(Box::new(word.clone()), past))));
            }
        }
        let (at, asks): (Vec<usize>, Vec<(u32, Word)>) = again.into_iter().unzip();
        for (i, f) in at.into_iter().zip(self.all_filled(&asks)) {
            filled[i] = f;
        }
        filled
    }

    /// Whether a function uses a store, itself or in a function at most `more` calls away: only then its file is read.
    fn may_write(&mut self, n: u32, more: u32) -> bool {
        if let Some(&known) = self.may_write.get(&(n, more)) {
            return known;
        }
        let uses = self.fd.uses(n);
        let may = uses.iter().any(|u| self.fd.stores.contains(u)) || (more > 0 && uses.into_iter().any(|u| self.calls(u) && self.may_write(u, more - 1)));
        self.may_write.insert((n, more), may);
        may
    }
}
