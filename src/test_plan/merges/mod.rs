//! An item that keeps its id and is about something else now: `swapProduct` gives an order line another `productId`. A merge
//! of two devices that matches the lines by id, takes `productId` from one and adds the counts of both, then puts the
//! counts of the old product under the new one. For each such change, this names those merges.
//!
//! Almost every edit keeps the id, so the rule is narrow. The field names another thing (`productId`), the merge makes
//! another field from both copies without comparing what they are about, and both work on the same list: one of the same type,
//! or of the same name in the same store.

mod read;

use std::collections::BTreeSet;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::ops::Bound;

use oxc_semantic::SymbolId;
use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::TYPE_ONLY;

use super::paths::Form;
use super::{Item, saves};
use crate::actions::results::Results;
use crate::actions::{Actions, makes_store};
use crate::diff::Touched;
use crate::report::Report;
pub(crate) use read::is_id;
use read::{Arg, Change, Facts, List, Merge, read};

/// How often what a call hands over is followed into the function it calls.
const ROUNDS: usize = 5;
/// How many calls may stand between a change, or a merge, and the code that writes the store.
const CHANGED_BY: usize = 2;
const MERGED_BY: usize = 3;
/// How many calls further a helper may stand that such code hands its lists to.
const USES: usize = 2;
/// Merges shown without `--all`.
const FIRST: usize = 3;

/// A merge that mixes what the change makes two things.
pub struct Mixed {
    /// The fields that say what the item is about.
    pub fields: Vec<String>,
    pub line: u32,
    pub merge: u32,
    pub merge_line: u32,
    /// What the merge finds the copies by.
    pub by: String,
    pub combines: Vec<String>,
}

/// A variable of a file.
type Var = (usize, SymbolId);

struct Repo<'r> {
    rep: &'r Report<'r>,
    files: Vec<(u32, Facts)>,
    /// Functions by the file and name of their declaration.
    named: HashMap<(u32, String), (usize, usize)>,
    /// The names of them.
    functions: HashSet<String>,
    /// Copies of the same item, and the field that says so.
    same: HashMap<(usize, SymbolId, SymbolId), BTreeSet<String>>,
    lists: HashMap<Var, BTreeSet<String>>,
    items: HashMap<Var, BTreeSet<String>>,
    users: &'r [Vec<u32>],
}

/// A parameter that is a function, and what it is called with: its place, then per argument the item it is.
type Handed = HashMap<(usize, usize, usize), Vec<(usize, SymbolId)>>;

impl<'r> Repo<'r> {
    /// Reads the files that can hold a merge that takes one of `fields`, by name or with a spread.
    fn new(rep: &'r Report<'r>, users: &'r [Vec<u32>], fields: &BTreeSet<&str>) -> Self {
        let mut out = Repo { rep, users, files: Vec::new(), named: HashMap::default(), functions: HashSet::default(), same: HashMap::default(), lists: HashMap::default(), items: HashMap::default() };
        out.read((0..rep.built.graph.files.len() as u32).collect(), &|t| t.contains("...") || t.contains("+=") || fields.iter().any(|f| t.contains(f)));
        out
    }

    fn read(&mut self, wanted: Vec<u32>, may: &(dyn Fn(&str) -> bool + Sync)) {
        let rep = self.rep;
        let code = |f: &u32| {
            let p = rep.file(*f);
            !crate::config::is_test_file(p) && [".ts", ".tsx", ".js", ".jsx", ".mjs"].iter().any(|e| p.ends_with(e))
        };
        let known: HashSet<u32> = self.files.iter().map(|f| f.0).collect();
        let new: Vec<(u32, Facts)> = wanted.into_par_iter().filter(|f| code(f) && !known.contains(f)).filter_map(|f| {
            let text = std::fs::read_to_string(rep.cfg.root.join(rep.file(f))).ok().filter(|t| may(t))?;
            Some((f, read(rep.file(f), &text)?))
        }).collect();
        self.files.extend(new);
    }

    /// Keeps the files that can say which lists these declarations work on: the code that calls them, and what that uses.
    fn keep_near(&mut self, nodes: impl Iterator<Item = u32>) {
        let mut at: Vec<u32> = nodes.collect();
        let mut seen: HashSet<u32> = at.iter().copied().collect();
        for _ in 0..MERGED_BY {
            // What uses a store does not call it.
            let up = at.iter().filter(|&&n| !makes_store(self.rep, n)).flat_map(|&n| &self.users[n as usize]).copied();
            at = up.filter(|&u| seen.insert(u)).collect();
        }
        at = seen.iter().copied().collect();
        for _ in 0..USES {
            let down = at.iter().flat_map(|&n| self.rep.engine.deps(n)).filter(|d| d.1 & TYPE_ONLY == 0).map(|d| super::named(self.rep, d.0));
            at = down.filter(|&d| seen.insert(d)).collect();
        }
        let near: BTreeSet<u32> = seen.iter().map(|&n| self.rep.built.graph.node_file[n as usize]).collect();
        self.files.retain(|f| near.contains(&f.0));
        self.read(near.into_iter().collect(), &|_| true);
        self.named = self.files.iter().enumerate().flat_map(|(i, (f, x))| x.funs.iter().enumerate().filter_map(move |(j, u)| Some(((*f, u.name.clone()?), (i, j))))).collect();
        self.functions = self.named.keys().map(|k| k.1.clone()).collect();
    }

    /// The declaration a line is in.
    fn node(&self, file: usize, line: u32) -> Option<u32> {
        let (rep, f) = (self.rep, self.files[file].0);
        let at = rep.built.ranges.get(rep.file(f))?.iter().filter(|r| r.1 <= line && line <= r.2).min_by_key(|r| r.2 - r.1)?;
        rep.engine.file_nodes[f as usize].iter().copied().find(|&n| rep.built.graph.node_name[n as usize] == at.0)
    }

    /// The function of another file that `name` is, where this line uses it.
    fn other(&self, file: usize, line: u32, name: &str) -> Option<(usize, usize)> {
        if !self.functions.contains(name) {
            return None;
        }
        let g = &self.rep.built.graph;
        let from = self.node(file, line)?;
        let to = self.rep.engine.deps(from).filter(|d| d.1 & TYPE_ONLY == 0).map(|d| super::named(self.rep, d.0)).find(|&n| g.node_name[n as usize] == name)?;
        self.named.get(&(g.node_file[to as usize], name.to_string())).copied()
    }

    fn settle(&mut self) {
        // Calls whose function is known, once.
        let mut calls: Vec<(usize, usize, (usize, usize))> = Vec::new();
        let mut through: Vec<(usize, usize, SymbolId)> = Vec::new();
        for (i, (_, x)) in self.files.iter().enumerate() {
            for (c, call) in x.calls.iter().enumerate() {
                match &call.callee {
                    Arg::Fun(f) => calls.push((i, c, (i, *f))),
                    Arg::Name(n) => calls.extend(self.other(i, call.line, n).map(|f| (i, c, f))),
                    Arg::Var(v) => through.push((i, c, *v)),
                    _ => {}
                }
            }
            for (a, b, k) in &x.same {
                self.same.entry((i, *a.min(b), *a.max(b))).or_default().insert(k.clone());
            }
        }
        // Which parameter of which function is called.
        let param: HashMap<Var, (usize, usize)> = self.files.iter().enumerate().flat_map(|(i, (_, x))| {
            x.funs.iter().enumerate().flat_map(move |(f, u)| u.params.iter().enumerate().filter_map(move |(n, p)| Some(((i, (*p)?), (f, n)))))
        }).collect();
        for _ in 0..ROUNDS {
            let before = (self.same.values().map(BTreeSet::len).sum::<usize>(), self.lists.values().map(BTreeSet::len).sum::<usize>(), self.items.values().map(BTreeSet::len).sum::<usize>());
            for i in 0..self.files.len() {
                self.inside(i);
            }
            let mut handed: Handed = HashMap::default();
            let mut pairs: HashMap<(usize, usize, usize), Vec<(usize, usize, String)>> = HashMap::default();
            for &(i, c, v) in &through {
                let Some(&(f, n)) = param.get(&(i, v)) else { continue };
                handed.entry((i, f, n)).or_default().extend(self.files[i].1.calls[c].args.iter().enumerate().filter_map(|(a, x)| if let Arg::Var(v) = x { Some((a, *v)) } else { None }));
                pairs.entry((i, f, n)).or_default().extend(self.pairs(i, c));
            }
            for &(i, c, (ti, tf)) in &calls {
                for (a, b, k) in self.pairs(i, c) {
                    self.meet(ti, tf, a, b, k);
                }
                for a in 0..self.files[i].1.calls[c].args.len() {
                    let given = self.files[i].1.calls[c].args[a].clone();
                    let to = self.files[ti].1.funs[tf].params.get(a).copied().flatten().map(|p| (ti, p));
                    match (given, to) {
                        (Arg::Var(v), Some(to)) => self.flow((i, v), to),
                        (Arg::Field(n), Some(to)) => {
                            self.lists.entry(to).or_default().insert(n);
                        }
                        (f @ (Arg::Fun(_) | Arg::Name(_)), _) => {
                            let line = self.files[i].1.calls[c].line;
                            let Some((fi, ff)) = (match &f { Arg::Fun(f) => Some((i, *f)), Arg::Name(n) => self.other(i, line, n), _ => None }) else { continue };
                            for (x, y, k) in pairs.get(&(ti, tf, a)).into_iter().flatten() {
                                self.meet(fi, ff, *x, *y, k.clone());
                            }
                            for (at, v) in handed.get(&(ti, tf, a)).into_iter().flatten() {
                                if let Some(Some(p)) = self.files[fi].1.funs[ff].params.get(*at) {
                                    let p = (fi, *p);
                                    self.flow((ti, *v), p);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if before == (self.same.values().map(BTreeSet::len).sum(), self.lists.values().map(BTreeSet::len).sum(), self.items.values().map(BTreeSet::len).sum()) {
                break;
            }
        }
    }

    /// The arguments of a call that are copies of one item.
    fn pairs(&self, i: usize, c: usize) -> Vec<(usize, usize, String)> {
        let call = &self.files[i].1.calls[c];
        let mut out = call.same.clone();
        let vars: Vec<(usize, SymbolId)> = call.args.iter().enumerate().filter_map(|(a, x)| if let Arg::Var(v) = x { Some((a, *v)) } else { None }).collect();
        if vars.len() > 1 {
            for (a, x) in &vars {
                for (b, y) in vars.iter().filter(|(b, _)| b > a) {
                    out.extend(self.same.get(&(i, *x.min(y), *x.max(y))).into_iter().flatten().map(|k| (*a, *b, k.clone())));
                }
            }
        }
        out
    }

    fn meet(&mut self, i: usize, f: usize, a: usize, b: usize, k: String) {
        let p = &self.files[i].1.funs[f].params;
        if let (Some(Some(x)), Some(Some(y))) = (p.get(a), p.get(b)) {
            self.same.entry((i, *x.min(y), *x.max(y))).or_default().insert(k);
        }
    }

    fn flow(&mut self, from: Var, to: Var) {
        for m in [&mut self.lists, &mut self.items] {
            if let Some(n) = m.get(&from).cloned() {
                m.entry(to).or_default().extend(n);
            }
        }
    }

    fn inside(&mut self, i: usize) {
        let x = &self.files[i].1;
        for (v, l) in &x.lists {
            let names = names(&self.lists, i, l);
            self.lists.entry((i, *v)).or_default().extend(names);
        }
        for (v, l) in &x.items {
            let names = names(&self.lists, i, l);
            self.items.entry((i, *v)).or_default().extend(names);
        }
        for (v, of) in &x.parts {
            for m in [&mut self.lists, &mut self.items] {
                if let Some(n) = m.get(&(i, *of)).cloned() {
                    m.entry((i, *v)).or_default().extend(n);
                }
            }
        }
    }

    /// The names of the lists that an item is of. A list that nothing else names goes by its variable.
    fn of(&self, i: usize, v: SymbolId) -> BTreeSet<String> {
        let mut out = self.items.get(&(i, v)).cloned().unwrap_or_default();
        if out.is_empty() {
            let x = &self.files[i].1;
            out.extend(x.items.iter().filter(|l| l.0 == v).filter_map(|l| if let List::Var(l) = l.1 { x.names.get(&l).cloned() } else { None }));
        }
        out
    }

    /// What says that the copies are of one item.
    fn by(&self, i: usize, m: &Merge) -> Option<&str> {
        let pairs = m.items.iter().flat_map(|a| m.items.range((Bound::Excluded(a), Bound::Unbounded)).map(move |b| (i, *a, *b)));
        pairs.filter_map(|p| self.same.get(&p)?.iter().min_by_key(|k| (k.as_str() != "id", k.len()))).map(String::as_str).next()
    }
}

fn names(lists: &HashMap<Var, BTreeSet<String>>, i: usize, l: &List) -> BTreeSet<String> {
    match l {
        List::Named(n) => BTreeSet::from([n.clone()]),
        List::Var(v) => lists.get(&(i, *v)).cloned().unwrap_or_default(),
    }
}

/// The changes in these lines that make an item be about something else.
fn changes<'f>(x: &'f Facts, lines: &'f BTreeSet<u32>) -> impl Iterator<Item = &'f Change> {
    x.changes.iter().filter(|c| lines.contains(&c.line) && !own(&c.field))
}

/// The id of the item itself, here or elsewhere: `remoteId` says nothing about what the item is about.
fn own(field: &str) -> bool {
    let f = field.to_ascii_lowercase();
    matches!(f.as_str(), "id" | "_id" | "uuid" | "guid" | "uid" | "key") || ["remote", "server", "local", "external"].iter().any(|p| f.starts_with(p))
}

/// Whether a merge takes this field from one copy, without a look at what the copies are about.
fn takes(x: &Facts, m: &Merge, c: &Change) -> bool {
    let compares = x.compared.iter().any(|e| !own(&e.2) && is_id(&e.2) && m.items.contains(&e.0) && m.items.contains(&e.1));
    (m.takes.contains(&c.field) || m.spreads && !m.names.contains(&c.field)) && !compares
}

/// Per item, the merges that mix what it changes.
pub(super) fn find(rep: &Report, items: &[Item], users: &[Vec<u32>], touched: Option<&Touched>) -> Vec<Vec<Mixed>> {
    let g = &rep.built.graph;
    let mut out: Vec<Vec<Mixed>> = items.iter().map(|_| Vec::new()).collect();
    let mut found: Vec<(usize, u32, BTreeSet<u32>)> = Vec::new();
    let mut known: HashMap<u32, Option<Facts>> = HashMap::default();
    for (i, it) in items.iter().enumerate().filter(|(_, it)| matches!(it.form, Some(Form::Component | Form::Hook | Form::Code))) {
        let f = g.node_file[it.node as usize];
        let path = rep.file(f);
        let Ok(text) = std::fs::read_to_string(rep.cfg.root.join(path)) else { continue };
        let Some(x) = known.entry(f).or_insert_with(|| read(path, &text)) else { continue };
        let own: BTreeSet<u32> = it.ranges.iter().flat_map(|&(a, b)| a..=b).collect();
        if changes(x, &own).next().is_none() {
            continue;
        }
        let changed = touched.and_then(|t| t.get(path)).and_then(|l| l.as_deref());
        let lines = saves::read(path, &text).map(|s| s.around(&it.ranges, changed)).unwrap_or_default();
        if changes(x, &lines).next().is_some() {
            found.push((i, f, lines));
        }
    }
    if found.is_empty() {
        return out;
    }
    let wanted: Vec<&Change> = found.iter().filter_map(|(_, f, lines)| Some(changes(known.get(f)?.as_ref()?, lines))).flatten().collect();
    let mut repo = Repo::new(rep, users, &wanted.iter().map(|c| c.field.as_str()).collect());
    // Most apps have no merge that takes such a field.
    let mut near: BTreeSet<u32> = BTreeSet::new();
    for (i, (_, x)) in repo.files.iter().enumerate() {
        near.extend(x.merges.iter().filter(|m| wanted.iter().any(|c| takes(x, m, c))).filter_map(|m| repo.node(i, m.line)));
    }
    if near.is_empty() {
        return out;
    }
    repo.keep_near(near.into_iter().chain(found.iter().map(|f| items[f.0].node)));
    repo.settle();
    let at: HashMap<u32, usize> = repo.files.iter().enumerate().map(|(i, f)| (f.0, i)).collect();
    let merges = repo.merges();
    let (actions, files) = (Actions::default(), g.files.iter().cloned().collect());
    let mut results = Results::new(rep, &actions, &files);
    for (i, f, lines) in found {
        let Some(&at) = at.get(&f) else { continue };
        for c in changes(&repo.files[at].1, &lines) {
            for m in repo.mixed(&mut results, at, items[i].node, c, &merges) {
                match out[i].iter_mut().find(|o: &&mut Mixed| (o.merge, o.merge_line) == (m.merge, m.merge_line)) {
                    Some(o) if o.fields.contains(&m.fields[0]) => {}
                    Some(o) => o.fields.extend(m.fields),
                    None => out[i].push(m),
                }
            }
        }
    }
    out
}

/// A merge of two copies that are found by their id.
struct Found<'f> {
    file: usize,
    merge: &'f Merge,
    by: &'f str,
    /// The names and types of the lists that the copies are of.
    of: BTreeSet<String>,
}

impl Repo<'_> {
    /// A declaration and the code that calls it, so many calls up. A component further up starts many things that have
    /// nothing to do with each other.
    fn callers(&self, node: u32, steps: usize) -> HashSet<u32> {
        let (mut out, mut at) = (HashSet::from_iter([node]), vec![node]);
        for step in 1..=steps {
            let draws = |n: u32| {
                let name = &self.rep.built.graph.node_name[n as usize];
                name == "default" || name.starts_with(|c: char| c.is_uppercase())
            };
            // What uses a store does not call it.
            let up = at.iter().filter(|&&n| !makes_store(self.rep, n) && !draws(n)).flat_map(|&n| &self.users[n as usize]).copied();
            at = up.filter(|&u| (step == 1 || !draws(u)) && out.insert(u)).collect();
        }
        out
    }

    fn merges(&self) -> Vec<Found<'_>> {
        let all = self.files.iter().enumerate().flat_map(|(file, (_, x))| x.merges.iter().map(move |m| (file, m)));
        let found = all.filter_map(|(file, merge)| {
            // A list goes by the name of what is made from both when their parts are merged in the same way.
            let of = merge.items.iter().flat_map(|&v| self.of(file, v)).filter(|l| !merge.combines.contains(l)).collect();
            Some(Found { file, merge, by: self.by(file, merge)?, of })
        });
        found.collect()
    }

    fn mixed(&self, results: &mut Results, i: usize, node: u32, c: &Change, merges: &[Found]) -> Vec<Mixed> {
        let lists = self.of(i, c.item);
        let gone = self.files[i].1.without.get(&c.item);
        let mut out = Vec::new();
        for f in merges {
            let (m, by) = (f.merge, f.by);
            let keeps = by != c.field && !c.with.contains(by) && !gone.is_some_and(|g| g.contains(by));
            // What says itself what it is about can be put together.
            let combines: Vec<String> = m.combines.iter().filter(|f| f.as_str() != by && !c.inside.contains(*f)).cloned().collect();
            let shared: Vec<&String> = lists.intersection(&f.of).collect();
            if !keeps || combines.is_empty() || shared.is_empty() || !takes(&self.files[f.file].1, m, c) {
                continue;
            }
            let Some(merge) = self.node(f.file, m.line) else { continue };
            // A list of the same name can be another one: it has to be of the same type, or in the same store.
            if shared.iter().any(|s| s.starts_with(':')) || self.same_store(results, node, merge, &shared) {
                out.push(Mixed { fields: vec![c.field.clone()], line: c.line, merge, merge_line: m.line, by: by.to_string(), combines });
            }
        }
        out
    }

    /// Whether the code around both writes to a store with such a list.
    fn same_store(&self, results: &mut Results, change: u32, merge: u32, lists: &[&String]) -> bool {
        let (rep, g) = (self.rep, &self.rep.built.graph);
        let from = self.callers(change, CHANGED_BY);
        let (own, code): (Vec<u32>, Vec<u32>) = from.into_iter().partition(|&n| makes_store(rep, n));
        results.read_stores_of(code.iter().copied(), &[]);
        let mut stores: BTreeSet<u32> = code.into_iter().flat_map(|n| results.stores_written(n, None)).map(|s| s.0).chain(own).collect();
        stores.retain(|&s| {
            let words = super::words(rep, rep.file(g.node_file[s as usize]), &super::ask(rep, s).ranges);
            lists.iter().any(|l| words.contains(l.as_str()))
        });
        let to = self.callers(merge, MERGED_BY);
        stores.into_iter().any(|s| to.contains(&s) || results.of_store(s).writes.iter().any(|w| to.contains(&w.node)))
    }
}

fn and(l: &[String]) -> String {
    match l {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        l => l.concat(),
    }
}

pub fn text(rep: &Report, list: &[Mixed], all: bool) {
    let few = if all { usize::MAX } else { FIRST };
    for m in list.iter().take(few) {
        let (fields, combines) = (and(&m.fields), and(&m.combines));
        println!("  {}  {}", rep.b(&format!("Changes {fields}, keeps {}", m.by)), rep.d(&format!(":{}", m.line)));
        println!("    {}:{}  matches by {}, takes {fields} from one copy and {combines} from both", rep.decl_id(m.merge), m.merge_line, m.by);
        println!("    {}", rep.d(&format!("test: change {fields} in one copy and {combines} in the other, then merge")));
    }
    if list.len() > few {
        println!("    {}", rep.d(&format!("+{} more merges (--all lists them)", list.len() - few)));
    }
}

pub fn json(rep: &Report, list: &[Mixed]) -> Value {
    let g = &rep.built.graph;
    let one = |m: &Mixed| json!({ "fields": m.fields, "line": m.line, "merge": rep.decl_id(m.merge), "file": rep.file(g.node_file[m.merge as usize]), "merge_line": m.merge_line, "by": m.by, "combines": m.combines });
    list.iter().map(one).collect()
}
