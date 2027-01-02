//! Changed store actions, and who calls them. A store reaches every screen that reads any part of it, so a screen
//! that draws the store says nothing about one action in it: `/background` reads `color` and never runs `add`.
//! When a change is inside an action of a Zustand store, the review picks a screen that calls that action, and says
//! so when it finds none.
//!
//! What a pick proves is only that the screen can run the action. Which screens show what the action wrote is another
//! question: `results` answers it. The reach of the store itself is reported as before.
//!
//! Source files are read again only for a change to a store, so other runs pay nothing.

pub mod carry;
mod drawn;
mod excerpt;
mod late;
mod promise;
pub(crate) mod read;
pub mod results;
pub mod state;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Result, bail};
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use serde_json::{Value, json};
use waterline_core::{Engine, INIT, LayoutHit, TYPE_ONLY, Tier, Timing};

use crate::diff::Touched;
use crate::report::{Changed, Report};
use crate::resolve::Resolver;
use read::{Ask, Def, How, Keys, Source};
use state::StateKeys;

/// A screen that calls a changed action.
pub struct Hit {
    pub screen: u32,
    pub platform: Option<String>,
    pub timing: Timing,
    /// Screen first, then the caller, then the store.
    pub chain: Vec<u32>,
    /// Its place in `Action::callers`.
    pub caller: usize,
}

/// A declaration that calls the action.
pub struct Caller {
    pub node: u32,
    line: u32,
    how: How,
    /// The actions and functions it goes through, the changed action's side first: `useBag.addTwice`.
    through: Vec<(u32, String)>,
}

/// A place that may run the action, and why that is not known.
struct Lost {
    node: u32,
    line: u32,
    why: String,
}

pub struct Action {
    /// The declaration that changed: the store, or a slice of it.
    pub node: u32,
    /// `add`, or `actions.add`.
    pub name: String,
    pub line: u32,
    /// Where it is written: first and last line of each place.
    pub lines: Vec<(u32, u32)>,
    pub callers: Vec<Caller>,
    pub hits: Vec<Hit>,
    lost: Vec<Lost>,
    /// The shared layouts that call it, when no screen does.
    pub layouts: Vec<LayoutHit>,
    /// Why no screen is suggested, when none is.
    none: Option<String>,
}

/// A store whose changed lines could not be matched to an action.
struct Unread {
    node: u32,
    why: &'static str,
}

#[derive(Default)]
pub struct Actions {
    pub list: Vec<Action>,
    unread: Vec<Unread>,
    /// Stores and slices changed in an action and nowhere else: a screen that only draws them covers nothing.
    only: HashSet<u32>,
}

impl Actions {
    /// The change to this declaration is only inside its actions (or could not be read): drawing it checks nothing.
    pub fn replaces(&self, node: u32) -> bool {
        self.only.contains(&node)
    }

    /// Some action of this declaration changed: its row stays its own.
    pub fn concerns(&self, node: u32) -> bool {
        self.only.contains(&node) || self.list.iter().any(|a| a.node == node)
    }

    /// Some change here has no screen that is known to run it.
    pub fn has_gaps(&self) -> bool {
        !self.unread.is_empty() || self.list.iter().any(|a| a.hits.is_empty())
    }

    /// When every change is an action: the URLs of screens that call one, the closest first.
    pub fn screens(&self, rep: &Report, starts: &[u32]) -> Option<Vec<String>> {
        if starts.is_empty() || !starts.iter().all(|&n| self.replaces(n)) {
            return None;
        }
        let mut out: Vec<String> = Vec::new();
        for h in self.list.iter().flat_map(|a| &a.hits) {
            let u = &rep.built.graph.screens[h.screen as usize].url;
            if !out.contains(u) {
                out.push(u.clone());
            }
        }
        Some(out)
    }

    fn is_empty(&self) -> bool {
        self.list.is_empty() && self.unread.is_empty()
    }

    /// The ids of the changes no screen is suggested for.
    pub fn gaps(&self, rep: &Report) -> Vec<String> {
        let actions = self.list.iter().filter(|a| a.hits.is_empty()).map(|a| a.id(rep));
        actions.chain(self.unread.iter().map(|u| rep.decl_id(u.node))).collect()
    }
}

/// A search: an action of a store, or a function whose result holds the action.
type Key = (u32, Source, Keys);

/// What a search found at one place.
enum Step {
    Call { node: u32, line: u32, how: How },
    /// The place is itself an action or a returned value: its callers are the next search.
    Next { key: Key },
    Lost(Lost),
}

fn dotted(k: &Keys) -> String {
    k.join(".")
}

struct Finder<'r> {
    rep: &'r Report<'r>,
    /// Per node, the declarations that use it at runtime.
    users: Vec<Vec<u32>>,
    /// Every node that makes a Zustand store.
    stores: Vec<u32>,
    resolver: Resolver<'r>,
    /// By declaration: the stores that use it.
    used_by: OnceLock<HashMap<u32, Vec<u32>>>,
    /// By action, with the store or slice that holds it: what `action_keys` read.
    writes: Mutex<HashMap<(u32, Keys), Option<Arc<(StateKeys, Vec<Keys>)>>>>,
}

/// What was read of each declaration that makes a store or a part of one. Kept with the graph: a report asks from several
/// places at the same time.
pub type Defs = Mutex<HashMap<u32, Option<Arc<Def>>>>;

/// Zustand's own functions that make a store. A default import goes by its local name.
pub(crate) fn makes_store(rep: &Report, n: u32) -> bool {
    rep.built.packages.get(&n).into_iter().flatten().any(|(spec, name)| {
        (spec == "zustand" || spec.starts_with("zustand/")) && matches!(name.as_str(), "create" | "createStore" | "createWithEqualityFn")
    })
}

impl<'r> Finder<'r> {
    fn new(rep: &'r Report<'r>, stores: Vec<u32>) -> Finder<'r> {
        let n = rep.built.graph.node_file.len();
        let mut users = vec![Vec::new(); n];
        for from in 0..n as u32 {
            for (to, flags) in rep.engine.deps(from) {
                if flags & TYPE_ONLY == 0 {
                    users[to as usize].push(from);
                }
            }
        }
        Finder { rep, users, stores, resolver: Resolver::over(rep.cfg, &rep.built.graph.files), used_by: OnceLock::new(), writes: Mutex::default() }
    }

    fn file(&self, n: u32) -> &'r str {
        self.rep.file(self.rep.built.graph.node_file[n as usize])
    }

    fn name(&self, n: u32) -> &'r str {
        &self.rep.built.graph.node_name[n as usize]
    }

    fn text(&self, file: &str) -> Option<String> {
        std::fs::read_to_string(self.rep.cfg.root.join(file)).ok()
    }

    fn def(&self, n: u32) -> Option<Arc<Def>> {
        if let Some(known) = self.rep.built.store_defs.lock().unwrap().get(&n) {
            return known.clone();
        }
        let d = self.text(self.file(n)).and_then(|t| read::def(self.file(n), &t, self.name(n))).map(Arc::new);
        self.rep.built.store_defs.lock().unwrap().insert(n, d.clone());
        d
    }

    /// What a node uses, with re-exports followed to the declarations behind them.
    fn uses(&self, n: u32) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        let mut stack: Vec<u32> = vec![n];
        let mut seen = FxHashSet::from_iter([n]);
        while let Some(x) = stack.pop() {
            for (t, flags) in self.rep.engine.deps(x) {
                if flags & TYPE_ONLY != 0 || !seen.insert(t) {
                    continue;
                }
                if self.rep.built.reexports.contains(&t) {
                    stack.push(t);
                } else {
                    out.insert(t);
                }
            }
        }
        out
    }

    /// What `n` uses by this name, which is the one its import has.
    fn called(&self, n: u32, name: &str) -> BTreeSet<u32> {
        let named = self.rep.engine.deps(n).into_iter().filter(|&(t, flags)| flags & TYPE_ONLY == 0 && self.name(t) == name);
        named.flat_map(|(t, _)| if self.rep.built.reexports.contains(&t) { self.uses(t) } else { BTreeSet::from([t]) }).collect()
    }

    /// The slices of a store: functions it uses that return a part of it.
    fn parts(&self, store: u32) -> Vec<u32> {
        if self.def(store).is_none_or(|d| d.parts.is_empty()) {
            return Vec::new();
        }
        let used = self.uses(store);
        used.into_iter().filter(|&n| !self.stores.contains(&n) && self.def(n).is_some_and(|d| d.function && d.actions().next().is_some())).collect()
    }

    /// The stores a declaration is, or is a slice of.
    fn stores_of(&self, n: u32) -> Vec<u32> {
        if self.stores.contains(&n) {
            return vec![n];
        }
        let used_by = self.used_by.get_or_init(|| {
            let mut by: HashMap<u32, Vec<u32>> = HashMap::default();
            for &s in &self.stores {
                self.uses(s).into_iter().for_each(|t| by.entry(t).or_default().push(s));
            }
            by
        });
        used_by.get(&n).into_iter().flatten().copied().filter(|&s| self.parts(s).contains(&n)).collect()
    }

    /// The nodes that stand for a declaration: itself and its re-exports.
    fn stand(&self, n: u32) -> Vec<u32> {
        let mut stand = vec![n];
        let mut i = 0;
        while i < stand.len() {
            for &u in &self.users[stand[i] as usize] {
                if self.rep.built.reexports.contains(&u) && !stand.contains(&u) {
                    stand.push(u);
                }
            }
            i += 1;
        }
        stand
    }

    /// The names other files import a declaration by, and the nodes that stand for it.
    fn names(&self, n: u32) -> (HashSet<(String, String)>, Vec<u32>) {
        let stand = self.stand(n);
        let f = self.file(n);
        let mut names: HashSet<(String, String)> = stand[1..].iter().map(|&t| (self.file(t).to_string(), self.name(t).to_string())).collect();
        if let Some(t) = self.text(f) {
            let m = crate::parse::parse(std::path::Path::new(f), &t, false);
            names.extend(m.exported.into_iter().filter(|(_, local)| local == self.name(n)).map(|(e, _)| (f.to_string(), e)));
        }
        (names, stand)
    }

    /// Search the files that use `node` for each of `paths`.
    fn search(&mut self, node: u32, source: &Source, paths: &[Keys]) -> Vec<Vec<Step>> {
        let mut out: Vec<Vec<Step>> = paths.iter().map(|_| Vec::new()).collect();
        let (names, stand) = self.names(node);
        let parts: Vec<u32> = if *source == Source::Store { std::iter::once(node).chain(self.parts(node)).collect() } else { Vec::new() };
        if *source == Source::Store && self.def(node).is_none_or(|d| d.function) {
            let why = "the store is made inside a function, so its callers cannot be told";
            for o in &mut out {
                o.push(Step::Lost(Lost { node, line: self.rep.line_of(node).unwrap_or(1), why: why.into() }));
            }
        }
        // Per file, the declarations the graph says use it.
        let mut by_file: BTreeMap<&str, BTreeSet<u32>> = BTreeMap::new();
        for &u in stand.iter().flat_map(|&t| &self.users[t as usize]) {
            if !self.rep.built.reexports.contains(&u) && !crate::config::is_test_file(self.file(u)) {
                by_file.entry(self.file(u)).or_default().insert(u);
            }
        }
        for &p in &parts {
            by_file.entry(self.file(p)).or_default();
        }
        let (rep, this, resolver) = (self.rep, &*self, &self.resolver);
        let read: Vec<(&str, BTreeSet<u32>, Option<read::Found>)> = by_file
            .into_iter()
            .collect::<Vec<_>>()
            .into_par_iter()
            .map(|(file, users)| {
                let import = |spec: &str, imported: &str| -> Vec<String> {
                    read::imported_as(&names, imported, || resolver.resolve(file, spec))
                };
                let here: Vec<String> = parts
                    .iter()
                    .filter(|&&p| rep.file(rep.built.graph.node_file[p as usize]) == file)
                    .map(|&p| rep.built.graph.node_name[p as usize].clone())
                    .collect();
                let own = (rep.file(rep.built.graph.node_file[node as usize]) == file).then(|| rep.built.graph.node_name[node as usize].as_str());
                let ask = Ask { source: source.clone(), paths, own, import: &import, parts: &here };
                let found = std::fs::read_to_string(rep.cfg.root.join(file)).ok().and_then(|t| read::uses(file, &t, &ask));
                (file, users, found)
            })
            .collect();
        // (path, declaration, position, line, what)
        type Raw = (usize, u32, u32, u32, Result<How, String>);
        let mut raw: Vec<Raw> = Vec::new();
        for (file, users, found) in read {
            let fi = rep.built.file_index[file];
            let nodes = &rep.engine.file_nodes[fi as usize];
            let named = |name: &str| nodes.iter().copied().find(|&n| this.name(n) == name).or_else(|| nodes.iter().copied().find(|&n| this.name(n) == INIT));
            let found = found.unwrap_or_default();
            for u in users {
                if !found.seen.contains(this.name(u)) {
                    let line = rep.line_of(u).unwrap_or(1);
                    raw.extend((0..paths.len()).map(|i| (i, u, 0, line, Err("uses it in a way that cannot be read".to_string()))));
                }
            }
            for (i, p) in found.uses {
                raw.push((i, named(&p.decl).unwrap_or(node), p.pos, p.line, Ok(p.what)));
            }
            for (i, p) in found.lost {
                raw.push((i, named(&p.decl).unwrap_or(node), p.pos, p.line, Err(p.what)));
            }
        }
        for (i, at, pos, line, what) in raw {
            let how = match what {
                Err(why) => {
                    out[i].push(Step::Lost(Lost { node: at, line, why }));
                    continue;
                }
                Ok(How::Returned(keys)) => {
                    out[i].push(Step::Next { key: (at, Source::Result, keys) });
                    continue;
                }
                Ok(how) => how,
            };
            // A call inside another action runs when that action does.
            let stores = self.stores_of(at);
            if stores.is_empty() {
                out[i].push(Step::Call { node: at, line, how });
                continue;
            }
            match self.def(at).and_then(|d| d.at(pos).map(|m| m.path.clone())) {
                Some(path) => out[i].extend(stores.into_iter().map(|s| Step::Next { key: (s, Source::Store, path.clone()) })),
                None => out[i].push(Step::Lost(Lost { node: at, line, why: "a store runs it outside its actions".into() })),
            }
        }
        out
    }

    /// Every search the changed actions lead to.
    fn search_all(&mut self, roots: Vec<Key>) -> HashMap<Key, Vec<Step>> {
        let mut done: HashMap<Key, Vec<Step>> = HashMap::default();
        let mut round = roots;
        while !round.is_empty() {
            // One read of each file for all the actions of a store.
            let mut by: Vec<((u32, Source), Vec<Keys>)> = Vec::new();
            for (node, source, keys) in round.drain(..) {
                if done.contains_key(&(node, source.clone(), keys.clone())) {
                    continue;
                }
                match by.iter_mut().find(|(k, _)| k.0 == node && k.1 == source) {
                    Some((_, v)) if v.contains(&keys) => {}
                    Some((_, v)) => v.push(keys),
                    None => by.push(((node, source), vec![keys])),
                }
            }
            for ((node, source), paths) in by {
                let found = self.search(node, &source, &paths);
                for (keys, steps) in paths.into_iter().zip(found) {
                    round.extend(steps.iter().filter_map(|s| match s {
                        Step::Next { key } => Some(key.clone()),
                        _ => None,
                    }));
                    done.insert((node, source.clone(), keys), steps);
                }
            }
        }
        done
    }
}

/// The changed actions of `changed`: the ones named as targets (`store.ts:useBag.add`), and the ones the touched lines
/// are in.
pub fn find(rep: &Report, changed: &[Changed], touched: &Touched) -> Result<Actions> {
    let g = &rep.built.graph;
    // (declaration, the actions named, whether the declaration is a target too)
    let mut asked: Vec<(u32, Vec<&str>, bool)> = Vec::new();
    // (declaration, its touched lines)
    let mut edited: Vec<(u32, Vec<u32>)> = Vec::new();
    for c in changed {
        let (Some(names), Some(&fi)) = (&c.names, rep.built.file_index.get(&c.file)) else { continue };
        let lines = touched.get(&c.file).and_then(|l| l.as_ref());
        for &n in &rep.engine.file_nodes[fi as usize] {
            let name = &g.node_name[n as usize];
            let of: Vec<&str> = names.iter().filter_map(|x| x.strip_prefix(name.as_str())?.strip_prefix('.')).collect();
            if !of.is_empty() {
                asked.push((n, of, names.contains(name)));
            } else if let Some(lines) = lines.filter(|_| names.contains(name))
                && let Some((_, a, b)) = rep.built.ranges.get(&c.file).into_iter().flatten().find(|r| r.0 == *name)
            {
                edited.push((n, lines.iter().copied().filter(|l| l >= a && l <= b).collect()));
            }
        }
    }
    let stores: Vec<u32> = (0..g.node_name.len() as u32).filter(|&n| makes_store(rep, n)).collect();
    if asked.is_empty() && (stores.is_empty() || edited.is_empty()) {
        return Ok(Actions::default());
    }
    let mut out = Actions::default();
    let mut fd = Finder::new(rep, stores);
    // (declaration, the action's keys, its line, where it is written, its stores)
    let mut found: Vec<(u32, Keys, u32, Vec<(u32, u32)>, Vec<u32>)> = Vec::new();
    for (n, names, whole) in asked {
        let id = rep.decl_id(n);
        let stores = fd.stores_of(n);
        let Some(def) = fd.def(n).filter(|_| !stores.is_empty()) else {
            bail!("{id}.{}: {id} is not a Zustand store whose actions waterline can read; check {id} instead", names[0]);
        };
        for name in names {
            let Some(m) = def.actions().find(|m| dotted(&m.path) == name) else {
                let all: Vec<String> = def.actions().map(|m| dotted(&m.path)).collect();
                bail!("{id} has no action {name}{}", if all.is_empty() { String::new() } else { format!(" (it has {})", all.join(", ")) });
            };
            found.push((n, m.path.clone(), m.line, def.lines(m), stores.clone()));
        }
        if !whole {
            out.only.insert(n);
        }
    }
    for (n, lines) in edited {
        let stores = fd.stores_of(n);
        if stores.is_empty() {
            continue;
        }
        let Some(def) = fd.def(n) else {
            out.unread.push(Unread { node: n, why: "waterline cannot read what this store holds, so it cannot tell which action changed" });
            out.only.insert(n);
            continue;
        };
        let text = fd.text(fd.file(n)).unwrap_or_default();
        let text: Vec<&str> = text.lines().collect();
        let mut state = false;
        let mut hit: BTreeMap<Keys, (u32, Vec<(u32, u32)>)> = BTreeMap::new();
        for l in lines {
            let mut any = false;
            for m in def.on_line(l) {
                any = true;
                if m.action {
                    hit.entry(m.path.clone()).or_insert_with(|| (m.line, def.lines(m)));
                } else {
                    state = true;
                }
            }
            // Outside every member: the store as a whole, unless the line says nothing.
            let t = text.get(l as usize - 1).map_or("", |t| t.trim());
            state |= !any && !t.is_empty() && !t.starts_with("//");
        }
        if !state && !hit.is_empty() {
            out.only.insert(n);
        }
        found.extend(hit.into_iter().map(|(path, (line, lines))| (n, path, line, lines, stores.clone())));
    }
    if found.is_empty() {
        return Ok(out);
    }

    let keys = |path: &Keys, stores: &[u32]| -> Vec<Key> { stores.iter().map(|&s| (s, Source::Store, path.clone())).collect() };
    let steps = fd.search_all(found.iter().flat_map(|(_, path, _, _, stores)| keys(path, stores)).collect());
    // The screens of a caller, not through a store: using one part of a store does not run another.
    let mut graph = g.clone();
    graph.hub_files.extend(fd.stores.iter().map(|&s| g.node_file[s as usize]));
    let engine = Engine::new(&graph);
    for (node, path, line, lines, stores) in found {
        let mut a = Action { node, name: dotted(&path), line, lines, callers: Vec::new(), hits: Vec::new(), lost: Vec::new(), layouts: Vec::new(), none: None };
        let mut queue: VecDeque<(Key, Vec<(u32, String)>)> = keys(&path, &stores).into_iter().map(|k| (k, Vec::new())).collect();
        let mut seen: HashSet<Key> = queue.iter().map(|(k, _)| k.clone()).collect();
        while let Some((key, through)) = queue.pop_front() {
            for s in &steps[&key] {
                match s {
                    Step::Call { node, line, how } => {
                        if !a.callers.iter().any(|c| c.node == *node) {
                            a.callers.push(Caller { node: *node, line: *line, how: how.clone(), through: through.clone() });
                        }
                    }
                    Step::Next { key } => {
                        if seen.insert(key.clone()) {
                            let label = match key.1 {
                                Source::Store => format!("{}.{}", fd.name(key.0), dotted(&key.2)),
                                Source::Result => fd.name(key.0).to_string(),
                            };
                            queue.push_back((key.clone(), through.iter().cloned().chain([(key.0, label)]).collect()));
                        }
                    }
                    Step::Lost(l) => {
                        if !a.lost.iter().any(|x| x.node == l.node && x.why == l.why) {
                            a.lost.push(Lost { node: l.node, line: l.line, why: l.why.clone() });
                        }
                    }
                }
            }
        }
        let starts: Vec<u32> = a.callers.iter().map(|c| c.node).collect();
        let impact = if starts.is_empty() { waterline_core::Impact::default() } else { engine.impact(&starts) };
        for h in impact.draws {
            let Some(caller) = h.chain.last().and_then(|n| a.callers.iter().position(|c| c.node == *n)) else { continue };
            let mut chain = h.chain;
            let root = stores.first().copied().unwrap_or(node);
            for n in a.callers[caller].through.iter().rev().map(|t| t.0).chain([root, node]) {
                if chain.last() != Some(&n) {
                    chain.push(n);
                }
            }
            a.hits.push(Hit { screen: h.screen, platform: h.platform, timing: h.timing, chain, caller });
        }
        a.hits.sort_by_key(|h| (h.chain.len(), h.screen));
        // The places that hold the action itself are better leads than the ones that hold the whole store.
        a.lost.sort_by_key(|l| l.why != read::ACTION_ON);
        if a.hits.is_empty() {
            a.layouts = impact.layouts.into_iter().filter(|l| l.tier == Tier::Draws).collect();
            a.none = Some(match a.layouts.first() {
                Some(l) => {
                    let l = &g.layouts[l.layout as usize];
                    format!("only the shared layout {} calls it: open a screen under it ({} are)", rep.short(rep.file(l.file)), l.wraps.len())
                }
                None if !a.callers.is_empty() => "no screen is known to reach its callers".into(),
                None if !a.lost.is_empty() => "no call to it could be confirmed".into(),
                None => "no call to it was found".into(),
            });
        }
        out.list.push(a);
    }
    Ok(out)
}

impl Action {
    /// `src/store.ts:useBag.add`, a target waterline takes.
    pub fn id(&self, rep: &Report) -> String {
        format!("{}.{}", rep.decl_id(self.node), self.name)
    }

    /// `useBag.add`.
    pub fn label(&self, rep: &Report) -> String {
        format!("{}.{}", rep.built.graph.node_name[self.node as usize], self.name)
    }

    fn at(rep: &Report, node: u32, line: u32) -> String {
        format!("{}:{line}", rep.short(rep.file(rep.built.graph.node_file[node as usize])))
    }

    fn caller_text(&self, rep: &Report, c: &Caller) -> String {
        let name = decl_name(rep, c.node);
        let how = match &c.how {
            How::Handler(h) => format!(" as {h}"),
            _ => String::new(),
        };
        let through = if c.through.is_empty() {
            String::new()
        } else {
            format!(" through {}", c.through.iter().rev().map(|t| t.1.as_str()).collect::<Vec<_>>().join(", "))
        };
        format!("{name} ({}){how}{through}", Self::at(rep, c.node, c.line))
    }

    /// `runs useBag.add: Edit (app/update.tsx:1)`, for a pick.
    pub fn pick_text(&self, rep: &Report, screen: u32) -> String {
        let by = self.hits.iter().find(|h| h.screen == screen).map(|h| self.caller_text(rep, &self.callers[h.caller]));
        format!("{}, called by {}", self.label(rep), by.unwrap_or_default())
    }
}

fn decl_name<'r>(rep: &'r Report, n: u32) -> &'r str {
    match rep.built.graph.node_name[n as usize].as_str() {
        INIT => "(top-level code)",
        n => n,
    }
}

impl Actions {
    /// What a visit to the suggested screens proves, in every answer.
    const CHECKS: &str = "a visit checks that the action runs, not what it changes on other screens";

    pub fn json(&self, rep: &Report, compact: bool) -> Option<Value> {
        if self.is_empty() {
            return None;
        }
        let lost = |l: &Lost| json!({ "id": rep.decl_id(l.node), "line": l.line, "why": l.why });
        let action = |a: &Action| {
            let hits = a.hits.iter().take(if compact { 10 } else { usize::MAX });
            let mut v = json!({
                "id": a.id(rep),
                "declaration": rep.decl_id(a.node),
                "action": a.name,
                "line": a.line,
                "status": if a.hits.is_empty() { "unresolved" } else { "called" },
                "why": a.none,
                "callers": a.callers.iter().map(|c| json!({
                    "id": rep.decl_id(c.node),
                    "line": c.line,
                    "handler": match &c.how { How::Handler(h) => Some(h), _ => None },
                    "through": c.through.iter().rev().map(|t| &t.1).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "screens": hits.map(|h| {
                    let caller = rep.decl_id(a.callers[h.caller].node);
                    if compact {
                        json!({ "url": rep.built.graph.screens[h.screen as usize].url, "caller": caller })
                    } else {
                        json!({ "screen": rep.screen_json(h.screen), "platform": h.platform, "timing": h.timing, "caller": caller, "chain": rep.hops_json(&h.chain) })
                    }
                }).collect::<Vec<_>>(),
                "not_followed": a.lost.iter().map(lost).collect::<Vec<_>>(),
            });
            if compact {
                v["screens_more"] = json!(a.hits.len().saturating_sub(10));
            }
            v
        };
        let unread = |u: &Unread| {
            json!({
                "id": rep.decl_id(u.node), "declaration": rep.decl_id(u.node), "action": null, "line": rep.line_of(u.node),
                "status": "unresolved", "why": u.why, "callers": [], "screens": [], "not_followed": [],
            })
        };
        Some(json!({
            "checks": "invocation",
            "list": self.list.iter().map(action).chain(self.unread.iter().map(unread)).collect::<Vec<_>>(),
        }))
    }

    pub fn text(&self, rep: &Report, all: bool) {
        if self.is_empty() {
            return;
        }
        println!("\n{}", rep.b(&format!("Changed store actions: {}", Self::CHECKS)));
        let limit = if all { usize::MAX } else { 3 };
        let more = |n: usize| if n > limit { format!(" +{} more (--all lists them)", n - limit) } else { String::new() };
        for a in &self.list {
            println!("  {}  {}", a.label(rep), rep.d(&Action::at(rep, a.node, a.line)));
            if let Some(why) = &a.none {
                println!("    {}{why}", if a.layouts.is_empty() { "no screen to check it on: " } else { "" });
            } else {
                let mut urls: Vec<String> = Vec::new();
                for h in &a.hits {
                    let u = rep.screen_label(h.screen);
                    if !urls.contains(&u) {
                        urls.push(u);
                    }
                }
                println!("    run on {}{}", urls.iter().take(limit).cloned().collect::<Vec<_>>().join(", "), more(urls.len()));
            }
            if !a.callers.is_empty() {
                let by: Vec<String> = a.callers.iter().take(limit).map(|c| a.caller_text(rep, c)).collect();
                println!("    {}", rep.d(&format!("called by {}{}", by.join(", "), more(a.callers.len()))));
            }
            if !a.lost.is_empty() {
                println!("    {}{}", rep.d("may also run here, not followed:"), rep.d(&more(a.lost.len())));
                for l in a.lost.iter().take(limit) {
                    println!("      {}", rep.d(&format!("{} ({}) {}", decl_name(rep, l.node), Action::at(rep, l.node, l.line), l.why)));
                }
            }
        }
        for u in &self.unread {
            println!("  {}  {}", rep.built.graph.node_name[u.node as usize], rep.d(&Action::at(rep, u.node, rep.line_of(u.node).unwrap_or(1))));
            println!("    no screen to check it on: {}", u.why);
        }
    }
}
