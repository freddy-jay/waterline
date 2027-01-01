//! Whether a value (`read::Ex`) has a field, and under which keys: followed through the functions that it goes through, and by
//! its type where nothing else is known.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::Field;
use super::has::{self, Has, Way};
use super::outs::Kind;
use super::asks::Mask;
use super::read::{self, Ex, Place, Read, Site, Ty};
use crate::report::Report;
use crate::resolve::Resolver;

/// A function or a call: its file, and its place there.
type At = (u32, usize);
type Callers = HashMap<At, Vec<usize>>;

/// How many functions a value is followed up.
const DEPTH: usize = 4;
/// More callers than that belong to a helper that says nothing of one field.
const CALLERS: usize = 200;

/// How many calls are followed up from one send. A helper that everything uses has more ways in than anyone reads.
const STEPS: usize = 5_000;
/// How many things may be open at once, so that a long chain does not run out of stack.
const OPEN: usize = 250;
/// How often functions that call each other are gone through. Most settle in two.
const ROUNDS: usize = 4;

/// The files that were read, and who calls whom.
pub struct World<'r> {
    rep: &'r Report<'r>,
    resolver: Resolver<'r>,
    wrappers: Vec<(Kind, &'r str)>,
    /// The check functions of every group.
    checks: Vec<&'r String>,
    /// What uses each declaration, types included.
    pub users: Vec<Vec<u32>>,
    reads: Mutex<HashMap<u32, Option<Arc<Read>>>>,
    callers: Mutex<HashMap<u32, Arc<Callers>>>,
    /// Where each declaration is used, for `ways_to`.
    uses: Mutex<HashMap<u32, Uses>>,
}

/// A file, a declaration in it, and the place there.
type Uses = Arc<Vec<(u32, String, Place)>>;

impl<'r> World<'r> {
    pub fn new(rep: &'r Report<'r>) -> World<'r> {
        let mut users = vec![Vec::new(); rep.built.graph.node_name.len()];
        for n in 0..users.len() as u32 {
            rep.engine.deps(n).for_each(|(to, _)| users[to as usize].push(n));
        }
        let wrappers = rep.cfg.wrappers.all().collect();
        let checks = rep.cfg.private.iter().flat_map(|g| &g.asked_by).collect();
        World { rep, checks, resolver: Resolver::over(rep.cfg, &rep.built.graph.files), wrappers, users, reads: Mutex::default(), callers: Mutex::default(), uses: Mutex::default() }
    }

    pub fn rep(&self) -> &'r Report<'r> {
        self.rep
    }

    /// The names of the types that a key of a type has: `Line` for `lines` of `interface Order { lines: Line[] }`.
    pub fn type_of_key(&self, file: u32, name: &str, key: &str) -> Vec<String> {
        fn names(t: &Ty, key: Option<&str>, out: &mut Vec<String>) {
            match (t, key) {
                (Ty::Any(l), _) => l.iter().for_each(|t| names(t, key, out)),
                (Ty::Object(l), Some(k)) => l.iter().filter(|x| x.0 == k).for_each(|x| names(&x.1, None, out)),
                (Ty::Name(n, _), None) => out.push(n.clone()),
                _ => {}
            }
        }
        let mut out = Vec::new();
        if let Some((file, name)) = self.find(file, name)
            && let Some(t) = self.read(file).and_then(|r| r.types.get(&name).cloned())
        {
            names(&t, Some(key), &mut out);
        }
        out
    }

    pub fn path(&self, file: u32) -> &'r str {
        &self.rep.built.graph.files[file as usize]
    }

    pub fn node(&self, file: u32, name: &str) -> Option<u32> {
        let named = |name: &str| self.rep.engine.file_nodes[file as usize].iter().copied().find(|&n| self.rep.built.graph.node_name[n as usize] == name);
        named(name).or_else(|| named(waterline_core::INIT))
    }

    /// A file, which is read once.
    pub fn read(&self, file: u32) -> Option<Arc<Read>> {
        if let Some(r) = self.reads.lock().unwrap().get(&file) {
            return r.clone();
        }
        let path = self.path(file);
        let is = |entry: &str, from: Option<&str>, name: &str, whole: &str| match entry.split_once(':') {
            // `lib/bridge.ts:bridge.post`: what is called on a name is the same wherever it is from.
            Some((file, e)) => {
                let called = whole.split_once('.').map_or(name.to_string(), |w| format!("{name}.{}", w.1));
                (e == called || e == name) && from.map_or(file == path, |from| self.resolver.resolve(path, from).iter().any(|r| r == file))
            }
            None => entry == whole || entry == name,
        };
        let wrapper = |from: Option<&str>, name: &str, whole: &str| self.wrappers.iter().find(|w| is(w.1, from, name, whole)).map(|w| w.0);
        let check = |from: Option<&str>, name: &str, whole: &str| self.checks.iter().enumerate().filter(|c| is(c.1, from, name, whole)).fold(0, |m, c| m | (1 as Mask) << c.0);
        let check = (!self.checks.is_empty()).then_some(&check as read::Check);
        let code = !path.ends_with(".sql") && !path.ends_with(".json");
        let read = std::fs::read_to_string(self.rep.cfg.root.join(path)).ok().filter(|_| code).and_then(|t| read::read(path, &t, &wrapper, check)).map(Arc::new);
        self.reads.lock().unwrap().entry(file).or_insert(read).clone()
    }

    /// Where a name of a file is written: the file and its name there.
    fn find(&self, file: u32, name: &str) -> Option<(u32, String)> {
        let read = self.read(file)?;
        match read.imports.get(name) {
            Some((from, imported)) => self.exported(file, from, imported, 0),
            None => Some((file, name.to_string())),
        }
    }

    fn exported(&self, from: u32, spec: &str, name: &str, depth: u8) -> Option<(u32, String)> {
        for path in self.resolver.resolve(self.path(from), spec) {
            let Some(&file) = self.rep.built.file_index.get(&path) else { continue };
            if name == "*" {
                return Some((file, "*".into()));
            }
            let Some(read) = self.read(file) else { continue };
            let found = match read.exports.get(name) {
                Some((Some(spec), n)) if depth < 5 => self.exported(file, spec, n, depth + 1),
                // `import { a } from './a'; export { a }`
                Some((None, n)) if depth < 5 => match read.imports.get(n) {
                    Some((spec, n)) => self.exported(file, spec, n, depth + 1),
                    None => Some((file, n.clone())),
                },
                _ if depth < 5 => read.all_of.iter().find_map(|spec| self.exported(file, spec, name, depth + 1)),
                _ => None,
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// The function that a value is.
    fn function(&self, file: u32, e: &Ex, depth: u8) -> Option<At> {
        if depth > 8 {
            return None;
        }
        let read = self.read(file)?;
        match e {
            Ex::Fn(i) => Some((file, *i)),
            Ex::Local(i) => self.function(file, &read.locals[*i].from, depth + 1),
            Ex::Typed(e, _) => self.function(file, e, depth + 1),
            Ex::Any(list) | Ex::Choice(list) => list.iter().find_map(|e| self.function(file, e, depth + 1)),
            Ex::Top(name) => {
                let (file, name) = self.find(file, name)?;
                let read = self.read(file)?;
                match read.tops.get(&name)? {
                    // `const send = debounce((order) => ...)`
                    Ex::Call(c) => read.sites[*c].args.first().filter(|a| matches!(a, Ex::Fn(_))).and_then(|a| self.function(file, a, depth + 1)),
                    Ex::Top(n) if *n == name => None,
                    e => self.function(file, e, depth + 1),
                }
            }
            Ex::Member(of, key) => {
                let (file, decl) = self.holder(file, of, depth + 1)?;
                if decl == "*" {
                    let (file, name) = self.exported_here(file, key)?;
                    return self.function(file, &Ex::Top(name), depth + 1);
                }
                self.read(file)?.members.get(&(decl, key.clone())).map(|&i| (file, i))
            }
            // `const send = useOrders((s) => s.send)`
            Ex::Call(c) => {
                let site = &read.sites[*c];
                let Ex::Fn(f) = site.args.first()? else { return None };
                let Ex::Top(_) = &site.callee else { return None };
                let Ex::Member(of, key) = &read.funs[*f].gives else { return None };
                matches!(**of, Ex::Local(_) | Ex::Param(..)).then_some(())?;
                let (file, decl) = self.holder(file, &site.callee, depth + 1)?;
                self.read(file)?.members.get(&(decl, key.clone())).map(|&i| (file, i))
            }
            _ => None,
        }
    }

    fn exported_here(&self, file: u32, name: &str) -> Option<(u32, String)> {
        let read = self.read(file)?;
        match read.exports.get(name) {
            Some((None, n)) => self.find(file, n),
            Some((Some(spec), n)) => self.exported(file, spec, n, 1),
            None => read.all_of.iter().find_map(|spec| self.exported(file, spec, name, 1)),
        }
    }

    /// The declaration whose functions are called on a value: `orders` in `orders.send`, `useOrders.getState()`, `useOrders()`.
    fn holder(&self, file: u32, e: &Ex, depth: u8) -> Option<(u32, String)> {
        if depth > 8 {
            return None;
        }
        let read = self.read(file)?;
        match e {
            Ex::Top(name) => self.find(file, name),
            Ex::Local(i) => self.holder(file, &read.locals[*i].from, depth + 1),
            Ex::Typed(e, _) => self.holder(file, e, depth + 1),
            Ex::Member(of, k) if matches!(k.as_str(), "getState" | "actions") => self.holder(file, of, depth + 1),
            Ex::Call(c) => self.holder(file, &read.sites[*c].callee, depth + 1).filter(|h| h.1 != "*"),
            Ex::Any(list) => list.iter().find_map(|e| self.holder(file, e, depth + 1)),
            _ => None,
        }
    }

    /// The calls of a file, by the function that each runs.
    fn calls(&self, file: u32) -> Arc<Callers> {
        if let Some(c) = self.callers.lock().unwrap().get(&file) {
            return c.clone();
        }
        let mut out = Callers::default();
        if let Some(read) = self.read(file) {
            for (i, s) in read.sites.iter().enumerate() {
                if let Some(f) = self.function(file, &s.callee, 0) {
                    out.entry(f).or_default().push(i);
                }
            }
        }
        self.callers.lock().unwrap().entry(file).or_insert(Arc::new(out)).clone()
    }

    /// Every call of a function, in code that `reads` lets through.
    fn callers(&self, (file, fun): At, reads: Option<&HashSet<u32>>) -> Vec<At> {
        let Some(read) = self.read(file) else { return Vec::new() };
        let files = self.using(file, self.node(file, &read.funs[fun].decl), reads);
        files.into_iter().flat_map(|f| self.calls(f).get(&(file, fun)).into_iter().flatten().map(|&i| (f, i)).collect::<Vec<_>>()).collect()
    }

    /// The files that use a declaration of `file`, and that file. No tests.
    fn using(&self, file: u32, node: Option<u32>, reads: Option<&HashSet<u32>>) -> Vec<u32> {
        let g = &self.rep.built.graph;
        let (mut seen, mut todo) = (HashSet::default(), node.into_iter().collect::<Vec<_>>());
        let mut files = BTreeSet::from([file]);
        while let Some(n) = todo.pop() {
            for &u in &self.users[n as usize] {
                if seen.insert(u) {
                    if self.rep.built.reexports.contains(&u) {
                        todo.push(u);
                    } else if reads.is_none_or(|r| r.contains(&u)) {
                        files.insert(g.node_file[u as usize]);
                    }
                }
            }
        }
        let tests = |f: &u32| !crate::test_plan::in_tests(self.path(*f));
        files.into_iter().filter(tests).collect()
    }

    /// The bits of these check functions.
    pub fn checks(&self, names: &[String]) -> Mask {
        self.checks.iter().enumerate().filter(|c| names.contains(c.1)).fold(0, |m, c| m | (1 as Mask) << c.0)
    }

    /// Where the ways to a place begin on which none of these checks is asked. None: one is always asked.
    pub fn unasked(&self, node: u32, at: &Place, checks: Mask) -> Vec<u32> {
        let mut out = BTreeSet::new();
        self.ways_to(node, at, checks, &mut HashSet::default(), &mut out, 0);
        out.into_iter().collect()
    }

    /// Every place that names a declaration.
    fn uses(&self, node: u32) -> Uses {
        if let Some(u) = self.uses.lock().unwrap().get(&node) {
            return u.clone();
        }
        let g = &self.rep.built.graph;
        let (file, name) = (g.node_file[node as usize], &g.node_name[node as usize]);
        let mut out = Vec::new();
        for f in self.using(file, Some(node), None) {
            let Some(read) = self.read(f) else { continue };
            for (n, refs) in &read.refs {
                if self.find(f, n).is_some_and(|(at, n)| at == file && n == *name) {
                    out.extend(refs.iter().filter(|r| f != file || r.decl != *name).map(|r| (f, r.decl.clone(), r.at.clone())));
                }
            }
        }
        self.uses.lock().unwrap().entry(node).or_insert(Arc::new(out)).clone()
    }

    fn ways_to(&self, node: u32, at: &Place, checks: Mask, seen: &mut HashSet<At>, out: &mut BTreeSet<u32>, depth: usize) {
        if at.asked & checks != 0 {
            return;
        }
        let g = &self.rep.built.graph;
        let file = g.node_file[node as usize];
        let Some(read) = self.read(file) else { return };
        if depth == DEPTH {
            out.insert(node);
            return;
        }
        // Who calls the function that it is in, else who uses its declaration.
        let mut from: Vec<(u32, String, Place)> = Vec::new();
        for &f in at.funs.iter().filter(|f| read.members.values().any(|m| m == *f)) {
            from = self.callers((file, f), None).into_iter().filter_map(|(at, i)| self.read(at).map(|r| (at, r.sites[i].decl.clone(), r.sites[i].at.clone()))).collect();
            // What it calls again itself is no way in.
            from.retain(|(at, _, p)| *at != file || !p.funs.contains(&f));
            if !from.is_empty() {
                // It is called in a way that was followed: once is enough.
                if !seen.insert((file, f)) {
                    return;
                }
                break;
            }
        }
        if from.is_empty() && !at.funs.is_empty() {
            if !seen.insert((file, usize::MAX - node as usize)) {
                return;
            }
            from = self.uses(node).to_vec();
        }
        if from.is_empty() || from.len() > CALLERS {
            out.insert(node);
        }
        for (file, decl, at) in from.iter().take(CALLERS) {
            match self.node(*file, decl) {
                Some(node) => self.ways_to(node, at, checks, seen, out, depth + 1),
                None if at.asked & checks == 0 => drop(out.insert(node)),
                None => {}
            }
        }
    }
}

/// What one call lets out of a field, or takes out before.
#[derive(Debug, Clone)]
pub struct Verdict {
    /// The declaration where the value is known, and its call that leads there.
    pub node: u32,
    pub line: u32,
    /// What it goes through after that, the last one sends.
    pub through: Vec<u32>,
    pub has: Has,
    /// Where that call stands, and what was asked from there on.
    pub at: Place,
    /// More calls lead here than were followed.
    pub more: bool,
}

/// Something that is followed once, by its file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Local(u32, usize),
    /// What a function gives back.
    Gives(u32, usize),
    /// What a call gives back.
    Site(u32, usize),
    Top(u32, String),
}

/// What is known of one field, for every file that is looked at.
#[derive(Default)]
pub struct Known {
    done: RwLock<HashMap<Key, Arc<Has>>>,
    /// The ways in a type, by how deep it stands.
    types: RwLock<HashMap<(u32, String, usize), Arc<BTreeSet<Way>>>>,
    callers: RwLock<HashMap<At, Arc<Vec<At>>>>,
}

pub struct Flow<'w, 'r> {
    pub w: &'w World<'r>,
    pub field: &'w Field,
    /// Functions of the config that take it out, as `file:name` or a name.
    pub removed_by: &'w [String],
    /// The declarations that may have to do with the field.
    pub near: &'w HashSet<u32>,
    known: &'w Known,
    /// What is being followed.
    open: HashSet<Key>,
    /// An answer here rests on one that is still open, as with functions that call each other. Those answers are kept for one
    /// round, and the next round starts from them, until nothing changes.
    cut: bool,
    round: HashMap<Key, Arc<Has>>,
    last: HashMap<Key, Arc<Has>>,
    /// Calls that were followed up from the send at hand.
    steps: usize,
    /// What was found for a function on the way up from that send, by what it has and how far up it stands.
    ups: HashMap<At, Vec<(usize, Verdict, Vec<Verdict>)>>,
}

impl<'w, 'r> Flow<'w, 'r> {
    pub fn new(w: &'w World<'r>, field: &'w Field, removed_by: &'w [String], near: &'w HashSet<u32>, known: &'w Known) -> Self {
        Flow { w, field, removed_by, near, known, open: HashSet::default(), cut: false, round: HashMap::default(), last: HashMap::default(), steps: 0, ups: HashMap::default() }
    }

    /// Follows one thing once, and keeps the answer.
    fn once(&mut self, key: Key, find: &dyn Fn(&mut Self) -> Has) -> Has {
        if let Some(h) = self.known.done.read().unwrap().get(&key) {
            return (**h).clone();
        }
        if let Some(h) = self.round.get(&key) {
            self.cut = true;
            return (**h).clone();
        }
        if self.open.len() >= OPEN {
            self.cut = true;
            return Has::unknown();
        }
        if self.open.contains(&key) {
            self.cut = true;
            return self.last.get(&key).map_or(Has::default(), |h| (**h).clone());
        }
        let outer = self.open.is_empty();
        for round in 1.. {
            let before = std::mem::take(&mut self.cut);
            self.open.insert(key.clone());
            let out = Arc::new(find(self));
            self.open.remove(&key);
            let cut = std::mem::replace(&mut self.cut, before);
            if !cut {
                self.known.done.write().unwrap().insert(key, out.clone());
                return (*out).clone();
            }
            self.round.insert(key.clone(), out.clone());
            if !outer {
                self.cut = true;
                return (*out).clone();
            }
            let now = std::mem::take(&mut self.round);
            if now == self.last || round == ROUNDS {
                self.known.done.write().unwrap().extend(now);
                self.last.clear();
                self.cut = false;
                return (*out).clone();
            }
            self.last = now;
        }
        unreachable!()
    }

    pub fn has(&mut self, file: u32, decl: u32, e: &Ex) -> Has {
        match e {
            Ex::No | Ex::Fn(_) => Has::default(),
            Ex::Unknown => Has::unknown(),
            Ex::Param(f, i) => Has::arg((file, *f), *i),
            Ex::Rows(t) => if self.field.table.as_ref() == Some(t) { Has::of([Vec::new()], true) } else { Has::unknown() },
            &Ex::Local(i) => {
                let Some(read) = self.w.read(file) else { return Has::unknown() };
                let found = self.once(Key::Local(file, i), &|me| me.has(file, decl, &read.locals[i].from));
                self.named(&read.locals[i].name, found)
            }
            Ex::Top(name) => {
                let Some((at, name)) = self.w.find(file, name) else { return Has::unknown() };
                let Some(read) = self.w.read(at) else { return Has::unknown() };
                match read.tops.get(&name) {
                    Some(e @ (Ex::Object(_) | Ex::Any(_) | Ex::Typed(..) | Ex::Text(_))) => {
                        let decl = self.w.node(at, &name).unwrap_or(decl);
                        self.once(Key::Top(at, name), &|me| me.has(at, decl, e))
                    }
                    _ => Has::unknown(),
                }
            }
            Ex::Typed(e, t) => {
                let mut out = self.has(file, decl, e);
                if std::mem::take(&mut out.unknown) {
                    out.join(self.by_type(file, t));
                }
                out
            }
            Ex::Member(of, k) => {
                // `user.birthday` says it, whatever `user` is.
                if self.field.is(k) {
                    return Has::itself();
                }
                self.has(file, decl, of).member(k)
            }
            Ex::Object(list) => {
                let mut out = Has::default();
                for (k, v) in list {
                    let v = self.has(file, decl, v);
                    match k {
                        None => out.join(v),
                        Some(k) => {
                            // What comes later takes its place.
                            let nothing = v.is_empty() && !v.unknown;
                            out = out.without(std::slice::from_ref(k), nothing.then_some(decl), self.field);
                            out.join(if self.field.is(k) { self.named(k, v).under(k) } else { v.under(k) });
                        }
                    }
                }
                out
            }
            Ex::Any(list) => {
                let mut out = Has::default();
                list.iter().for_each(|e| out.join(self.has(file, decl, e)));
                out
            }
            Ex::Choice(list) => {
                let list = list.iter().map(|e| self.has(file, decl, e)).collect();
                Has::choice(list, self.field)
            }
            Ex::Without(of, keys) => self.has(file, decl, of).without(keys, Some(decl), self.field),
            Ex::Only(of, keys) => self.has(file, decl, of).only(keys, decl, self.field),
            Ex::Text(of) => self.has(file, decl, of).text(),
            Ex::Call(i) => {
                let Some(read) = self.w.read(file) else { return Has::unknown() };
                let decl = self.w.node(file, &read.sites[*i].decl).unwrap_or(decl);
                self.once(Key::Site(file, *i), &|me| me.answer(file, decl, &read.sites[*i]))
            }
        }
    }

    /// A value that has the name of the field is the field, unless it is known to be something else: `{ email: true }`.
    fn named(&self, name: &str, found: Has) -> Has {
        if self.field.is(name) && (found.unknown || !found.ways.is_empty() || !found.args.is_empty()) { Has::itself() } else { found }
    }

    /// The function of the config that takes the field out, when it is called here.
    fn removes(&self, file: u32, s: &Site) -> Option<u32> {
        let w = self.w;
        if self.removed_by.is_empty() {
            return None;
        }
        let at = match &s.callee {
            Ex::Top(n) => w.find(file, n).and_then(|(f, n)| Some((w.path(f), w.node(f, &n)?, n))),
            _ => None,
        };
        let is = |entry: &String| match (entry.split_once(':'), &at) {
            (Some((f, n)), Some(at)) => at.0 == f && at.2 == n,
            (None, _) => *entry == s.name,
            _ => false,
        };
        self.removed_by.iter().any(is).then(|| at.as_ref().map(|a| a.1).or_else(|| w.node(file, &s.decl))).flatten()
    }

    /// What a call gives back.
    fn answer(&mut self, file: u32, decl: u32, s: &Site) -> Has {
        let all = |me: &mut Self| {
            let mut out = Has::default();
            s.args.iter().for_each(|a| out.join(me.has(file, decl, a)));
            out
        };
        if let Some(by) = self.removes(file, s) {
            return all(self).clean(by);
        }
        // `useOrders((s) => s.orders)`, `useOrders.getState()`.
        let store = match &s.callee {
            Ex::Member(of, k) if k == "getState" => self.w.holder(file, of, 0),
            e @ Ex::Top(_) => self.w.holder(file, e, 0),
            _ => None,
        };
        if let Some(state) = store.and_then(|(f, name)| self.state(f, &name)) {
            // `useOrders(useShallow((s) => s.orders))`
            let pick = match s.args.first() {
                Some(Ex::Call(c)) => self.w.read(file).and_then(|r| r.sites[*c].args.first().cloned()),
                a => a.cloned(),
            };
            return match &pick {
                Some(Ex::Fn(f)) => self.gives((file, *f)).given((file, *f), self.field, |i| if i == 0 { state.clone() } else { Has::unknown() }),
                _ => state,
            };
        }
        if let Some(f) = self.w.function(file, &s.callee, 0) {
            let gives = self.gives(f);
            return self.pass(file, decl, s, f, &gives);
        }
        // `useQuery({ queryFn: () => loadOrders() })`
        if s.name.ends_with("Query")
            && let Some(Ex::Object(keys)) = s.args.first()
            && let Some((_, f)) = keys.iter().find(|k| k.0.as_deref() == Some("queryFn"))
            && let Some(f) = self.w.function(file, f, 0)
        {
            return self.gives(f).under("data");
        }
        if let Some(t) = s.types.first().filter(|_| s.waited) {
            return self.by_type(file, t);
        }
        if s.waited {
            return Has::unknown();
        }
        // `short(user.birthday)`: most likely made of it. What it does with an object is not known here.
        let mut out = all(self).text();
        out.steps.clear();
        out.unknown = true;
        out
    }

    /// Whether what this function gives back has the field by its name.
    pub fn makes(&mut self, file: u32, name: &str) -> bool {
        let w = self.w;
        w.function(file, &Ex::Top(name.to_string()), 0).is_some_and(|f| self.gives(f).ways.values().any(|m| m.named))
    }

    /// What a function gives back, by what it is called with.
    fn gives(&mut self, (file, i): At) -> Has {
        let Some(read) = self.w.read(file) else { return Has::unknown() };
        let fun = &read.funs[i];
        let Some(decl) = self.w.node(file, &fun.decl) else { return Has::unknown() };
        self.once(Key::Gives(file, i), &|me| {
            let mut out = me.has(file, decl, &fun.gives);
            if let Some(t) = fun.gives_type.as_ref().filter(|_| out.unknown) {
                out.unknown = false;
                out.join(me.by_type(file, t));
            }
            out
        })
    }

    /// `what` depends on the arguments of `fun`: what it is where `s` calls it.
    fn pass(&mut self, file: u32, decl: u32, s: &Site, fun: At, what: &Has) -> Has {
        let field = self.field;
        let mut args: BTreeMap<usize, Has> = BTreeMap::new();
        what.given(fun, field, |i| {
            args.entry(i).or_insert_with(|| {
                let v = s.args.get(i).map_or(Has::default(), |a| self.has(file, decl, a));
                self.with_type(fun, i, v)
            }).clone()
        })
    }

    /// An argument, by the type of the parameter where the value is not known.
    fn with_type(&mut self, (file, fun): At, place: usize, mut v: Has) -> Has {
        let Some(read) = self.w.read(file) else { return v };
        let Some(Some(t)) = read.funs[fun].params.get(place) else { return v };
        if *t == Ty::Text {
            // An id is no object, whatever it was taken from.
            return v.text();
        }
        if v.unknown {
            v.join(self.by_type(file, t));
        }
        v
    }

    /// What a store holds: by its type, or by what it starts with.
    fn state(&mut self, file: u32, name: &str) -> Option<Has> {
        let read = self.w.read(file)?;
        let Ex::Call(c) = read.tops.get(name)? else { return None };
        let mut s = &read.sites[*c];
        if !crate::actions::makes_store(self.w.rep, self.w.node(file, name)?) {
            return None;
        }
        // `create<State>()(...)`
        if let (true, Ex::Call(inner)) = (s.types.is_empty(), &s.callee) {
            let first = &read.sites[*inner];
            if let Some(t) = first.types.first() {
                return Some(self.by_type(file, t));
            }
        }
        if let Some(t) = s.types.first() {
            return Some(self.by_type(file, t));
        }
        for _ in 0..4 {
            match s.args.first()? {
                Ex::Fn(f) => return Some(self.gives((file, *f))),
                Ex::Call(inner) => s = &read.sites[*inner],
                _ => return None,
            }
        }
        None
    }

    fn by_type(&mut self, file: u32, t: &Ty) -> Has {
        let ways = self.ways(file, t, 0);
        // A type that has no such field can still be given one that does: nothing is known then.
        Has { unknown: ways.is_empty() && !matches!(t, Ty::No), ..Has::of(ways, false) }
    }

    /// A type is looked at once for each depth, which ends by itself: one that holds itself has no end. Of many ways the shortest stay.
    fn type_once(&mut self, key: (u32, String, usize), find: &dyn Fn(&mut Self) -> BTreeSet<Way>) -> Arc<BTreeSet<Way>> {
        if let Some(w) = self.known.types.read().unwrap().get(&key) {
            return w.clone();
        }
        let found = Arc::new(has::shortest(find(self)));
        self.known.types.write().unwrap().entry(key).or_insert(found).clone()
    }

    /// The ways to the field in a type.
    fn ways(&mut self, file: u32, t: &Ty, depth: usize) -> BTreeSet<Way> {
        let none = BTreeSet::new();
        if depth > 5 {
            return none;
        }
        match t {
            Ty::No | Ty::Text | Ty::Plain => none,
            Ty::Any(list) => list.iter().flat_map(|t| self.ways(file, t, depth)).collect(),
            Ty::Object(keys) => {
                let mut out = none;
                for (k, t) in keys {
                    if self.field.is(k) {
                        out.extend((*t != Ty::No).then(|| vec![k.clone()]));
                    } else {
                        out.extend(self.ways(file, t, depth + 1).into_iter().map(|w| std::iter::once(k.clone()).chain(w).collect::<Way>()));
                    }
                }
                out
            }
            Ty::Without(of, keys) => self.ways(file, of, depth).into_iter().filter(|w| !w.first().is_some_and(|k| keys.contains(k))).collect(),
            Ty::Only(of, keys) => self.ways(file, of, depth).into_iter().filter(|w| w.first().is_none_or(|k| keys.contains(k))).collect(),
            Ty::At(of, key) => self.ways(file, of, depth).into_iter().filter(|w| w.first() == Some(key)).map(|w| w[1..].to_vec()).collect(),
            Ty::Name(name, args) => {
                // `Paged<Order>`: what it is made for.
                let mut out: BTreeSet<Way> = args.iter().flat_map(|t| self.ways(file, t, depth + 1)).collect();
                let Some((at, name)) = self.w.find(file, name) else { return out };
                let found = self.type_once((at, name.clone(), depth), &|me| {
                    let found = me.w.read(at).and_then(|r| r.types.get(&name).cloned()).map(|t| me.ways(at, &t, depth + 1)).unwrap_or_default();
                    found.into_iter().chain(me.field.under(&name)).collect()
                });
                out.extend(found.iter().cloned());
                out
            }
            Ty::Of(name) => {
                let Some((file, name)) = self.w.find(file, name) else { return none };
                let Some(read) = self.w.read(file) else { return none };
                let Some(e) = read.tops.get(&name) else { return none };
                // No type has this name.
                self.type_once((file, format!("typeof {name}"), depth), &|me| me.schema(file, e, depth + 1)).as_ref().clone()
            }
        }
    }

    /// The ways in a description of data: `z.object({ giftNote: z.string() })`, `pgTable('orders', { giftNote: text() })`.
    fn schema(&mut self, file: u32, e: &Ex, depth: usize) -> BTreeSet<Way> {
        let none = BTreeSet::new();
        if depth > 6 {
            return none;
        }
        let Some(read) = self.w.read(file) else { return none };
        match e {
            Ex::Object(list) => list.iter().flat_map(|(k, v)| match k {
                Some(k) if self.field.is(k) => BTreeSet::from([vec![k.clone()]]),
                Some(k) => self.schema(file, v, depth + 1).into_iter().map(|w| std::iter::once(k.clone()).chain(w).collect()).collect(),
                None => self.schema(file, v, depth + 1),
            }).collect(),
            Ex::Member(of, _) | Ex::Typed(of, _) => self.schema(file, of, depth + 1),
            Ex::Top(n) => self.w.find(file, n).filter(|(f, n2)| *f != file || n2 != n || depth < 3).map_or(none, |(f, n)| self.ways(f, &Ty::Of(n), depth + 1)),
            Ex::Call(c) => {
                let s = &read.sites[*c];
                let keys: Vec<&String> = s.args.iter().filter_map(|a| if let Ex::Object(l) = a { Some(l) } else { None }).flatten().filter_map(|k| k.0.as_ref()).collect();
                let of = self.schema(file, &s.callee, depth + 1);
                match s.name.as_str() {
                    "omit" => of.into_iter().filter(|w| !w.first().is_some_and(|k| keys.contains(&k))).collect(),
                    "pick" => of.into_iter().filter(|w| w.first().is_some_and(|k| keys.contains(&k))).collect(),
                    _ => of.into_iter().chain(s.args.iter().flat_map(|a| self.schema(file, a, depth + 1)).collect::<Vec<_>>()).collect(),
                }
            }
            _ => none,
        }
    }

    /// What a call lets out, by the code where that is known: the function with the call, or what calls it.
    pub fn verdicts(&mut self, file: u32, i: usize) -> Vec<Verdict> {
        let Some(read) = self.w.read(file) else { return Vec::new() };
        let s = &read.sites[i];
        let (Some(out), Some(node)) = (&s.out, self.w.node(file, &s.decl)) else { return Vec::new() };
        let mut has = Has::default();
        s.args.iter().skip(out.skip).for_each(|a| has.join(self.has(file, node, a)));
        self.steps = 0;
        self.ups.clear();
        self.up(Verdict { node, line: s.line, through: Vec::new(), has, at: s.at.clone(), more: false }, &mut HashSet::default(), 0)
    }

    fn up(&mut self, v: Verdict, seen: &mut HashSet<At>, depth: usize) -> Vec<Verdict> {
        if v.has.is_empty() {
            return Vec::new();
        }
        let Some(fun) = v.has.args.keys().map(|a| a.fun).next() else { return vec![v] };
        // The same function with the same value, reached another way: only what comes after it differs.
        let same = |u: &Verdict| (u.node, u.line, u.at.asked) == (v.node, v.line, v.at.asked) && u.at.funs == v.at.funs && u.has == v.has;
        if let Some((_, u, known)) = self.ups.get(&fun).and_then(|l| l.iter().find(|(d, u, _)| *d == depth && same(u))) {
            let after = |k: &Verdict| k.through[..k.through.len() - u.through.len()].iter().chain(&v.through).copied().collect();
            return known.iter().map(|k| Verdict { through: after(k), ..k.clone() }).collect();
        }
        let found = self.up_from(v.clone(), fun, seen, depth);
        self.ups.entry(fun).or_default().push((depth, v, found.clone()));
        found
    }

    fn up_from(&mut self, v: Verdict, fun: At, seen: &mut HashSet<At>, depth: usize) -> Vec<Verdict> {
        let field = self.field;
        // What it has by the types of its own parameters.
        let own = v.has.given(fun, field, |i| self.with_type(fun, i, Has::unknown()));
        let here = Verdict { has: own, ..v.clone() };
        let stop = self.steps > STEPS;
        let callers = if !stop && depth < DEPTH && seen.insert(fun) { self.callers(fun) } else { Arc::default() };
        let more = stop || callers.len() > CALLERS;
        let mut found = Vec::new();
        for &(file, i) in callers.iter().take(CALLERS) {
            self.steps += 1;
            let Some(read) = self.w.read(file) else { continue };
            let s = &read.sites[i];
            // What its own name says is told for that call.
            if s.out.is_some() {
                continue;
            }
            let Some(node) = self.w.node(file, &s.decl) else { continue };
            let has = self.pass(file, node, s, fun, &v.has);
            let at = Place { funs: s.at.funs.clone(), asked: s.at.asked | v.at.asked };
            let next = if node == v.node { Verdict { has, at, ..v.clone() } } else { Verdict { node, line: s.line, through: std::iter::once(v.node).chain(v.through.iter().copied()).collect(), has, at, more: false } };
            found.extend(self.up(next, seen, depth + 1));
        }
        seen.remove(&fun);
        let leaks = |v: &Verdict| v.has.ways.values().any(|m| !m.handled);
        // The function itself says enough when all that call it do the same.
        let same = if leaks(&here) { found.iter().all(leaks) } else { here.has.ways.is_empty() && found.iter().all(|v| v.has.ways.is_empty() && v.has.steps == here.has.steps) };
        if found.is_empty() || !v.has.ways.is_empty() || same {
            let mut out = self.up(here.clone(), seen, depth + 1);
            if more && out.is_empty() {
                out.push(here);
            }
            found = out;
        } else if more {
            found.push(here);
        }
        // What was found is right, but there may be more.
        if let Some(last) = found.last_mut() {
            last.more |= more;
        }
        found
    }

    fn callers(&self, fun: At) -> Arc<Vec<At>> {
        if let Some(c) = self.known.callers.read().unwrap().get(&fun) {
            return c.clone();
        }
        let found = Arc::new(self.w.callers(fun, Some(self.near)));
        self.known.callers.write().unwrap().entry(fun).or_insert(found).clone()
    }
}

/// One verdict for each declaration and place: a function that is called twice says the same twice.
pub fn told(list: Vec<Verdict>) -> Vec<Verdict> {
    let mut out: BTreeMap<(u32, u32, Vec<u32>), Verdict> = BTreeMap::new();
    for v in list {
        out.entry((v.node, v.line, v.through.clone())).and_modify(|o| {
            o.has.join(v.has.clone());
            // One way that asks nothing is enough.
            o.at.asked &= v.at.asked;
            o.more |= v.more;
        }).or_insert(v);
    }
    out.into_values().collect()
}
