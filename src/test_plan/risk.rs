//! The risk of a change, low, medium or high, with the reasons it is read from. A rule, not a forecast:
//!
//! - **It saves, sends or deletes data**: medium.
//! - **It reaches far**: a store, the database, an endpoint, a shared layout, or many screens. Medium.
//! - **Test gap**: no test runs it, or every test that does mocks what it saves through, a store, context or endpoint it uses,
//!   or a package it uses itself. Medium alone, and high together with one of the others.
//!
//! Each changed declaration is judged alone, and the change is as risky as the worst one.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::Arc;

use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::{INIT, TYPE_ONLY, Tier};

use super::paths::{Form, Lines};
use super::returns::{self, Return};
use super::saves::{self, Facts, How};
use super::{Item, Seam, packages};
use crate::diff::Touched;
use crate::report::Report;
use crate::system::Role;
use crate::system::sql;
use crate::test_reach::{self, Kind};

/// More screens than this is far.
const SCREENS: usize = 10;
/// How many functions may stand between the change and the call that saves.
const DEPTH: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Low,
    Medium,
    High,
}

impl Level {
    pub fn word(self) -> &'static str {
        match self {
            Level::Low => "low",
            Level::Medium => "medium",
            Level::High => "high",
        }
    }
}

pub struct Data {
    pub what: String,
    /// The declaration that makes the call, and its line.
    pub at: u32,
    pub line: Option<u32>,
    /// The declarations from the change to that call, without the change.
    through: Vec<u32>,
    /// What the call starts from.
    root: String,
    /// False when the source does not say whether the call writes.
    pub sure: bool,
}

pub enum Gap {
    NoTest,
    /// How many tests run it, and what all of them mock.
    Mocked(usize, Vec<String>),
}

pub struct Reason {
    /// Index in the plan's items.
    pub item: usize,
    pub level: Level,
    pub data: Option<Data>,
    pub reach: Vec<String>,
    pub gap: Option<Gap>,
}

pub struct Risk {
    pub level: Level,
    /// The declarations above low, worst first.
    pub reasons: Vec<Reason>,
}

/// A name that says a function reads: `get_orders`, `isMember`.
pub fn reads(name: &str) -> bool {
    let n = name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase();
    ["get", "list", "read", "fetch", "search", "find", "is_", "has_", "can_", "count", "load", "check", "lookup", "my_"].iter().any(|p| n.starts_with(p))
}

/// Whether a declaration saves, sends or deletes data itself, as far as its calls tell.
pub fn saves_itself(rep: &Report, node: u32) -> bool {
    facts(rep, node).is_some_and(|f| saves_so(rep, &f, node, |_| true))
}

/// The same, over the network and not on the device, for each of `nodes`. A file with several of them is read once.
pub fn send_themselves(rep: &Report, nodes: &[u32]) -> Vec<(u32, bool)> {
    let mut files: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    nodes.iter().for_each(|&n| files.entry(rep.built.graph.node_file[n as usize]).or_default().push(n));
    let of = |nodes: Vec<u32>| {
        let facts = facts(rep, nodes[0]);
        nodes.into_iter().map(|n| (n, facts.as_ref().is_some_and(|f| saves_so(rep, f, n, |h| *h != How::Device)))).collect::<Vec<_>>()
    };
    files.into_values().collect::<Vec<_>>().into_par_iter().flat_map_iter(of).collect()
}

/// Whether a line is in a declaration.
pub fn has_line(rep: &Report, node: u32, line: u32) -> bool {
    super::ask(rep, node).ranges.iter().any(|&(a, b)| (a..=b).contains(&line))
}

/// What the file of a declaration saves.
fn facts(rep: &Report, node: u32) -> Option<Facts> {
    let path = rep.file(rep.built.graph.node_file[node as usize]);
    std::fs::read_to_string(rep.cfg.root.join(path)).ok().and_then(|t| saves::read(path, &t))
}

fn saves_so(rep: &Report, facts: &Facts, node: u32, counts: impl Fn(&How) -> bool) -> bool {
    let lines = super::ask(rep, node).ranges.into_iter().flat_map(|(a, b)| a..=b).collect();
    facts.saves(&lines).any(|s| counts(&s.how) && match &s.how {
        How::Rpc(n) | How::Invoke(n) => !reads(n),
        _ => true,
    })
}

/// What reading the source again for this needs.
pub(super) struct Source<'r> {
    rep: &'r Report<'r>,
    files: HashMap<u32, Option<Facts>>,
    /// Database functions by name, with whether they write: in their body, or in a function that it calls.
    functions: HashMap<String, bool>,
    /// The definitions of each one: several for overloads.
    defined: HashMap<String, Vec<u32>>,
    returns: RefCell<HashMap<String, Arc<[Return]>>>,
}

impl<'r> Source<'r> {
    /// The database functions by name, with whether they write.
    pub fn functions(self) -> HashMap<String, bool> {
        self.functions
    }

    pub fn new(rep: &'r Report<'r>) -> Self {
        let g = &rep.built.graph;
        let mut names: HashMap<u32, String> = HashMap::default();
        let mut writes: HashSet<u32> = HashSet::default();
        let mut texts: HashMap<u32, String> = HashMap::default();
        for (&n, i) in rep.built.system.iter().flat_map(|s| &s.info).filter(|(_, i)| i.kind == sql::Kind::Function && i.role == Role::Def) {
            let f = g.node_file[n as usize];
            let text = texts.entry(f).or_insert_with(|| std::fs::read_to_string(rep.cfg.root.join(rep.file(f))).unwrap_or_default());
            let ranges = rep.built.ranges.get(rep.file(f)).into_iter().flatten().filter(|r| r.0 == g.node_name[n as usize]);
            let ranges: Vec<Lines> = ranges.map(|r| (r.1, r.2)).collect();
            let body: Vec<&str> = text.lines().zip(1u32..).filter(|(_, l)| ranges.iter().any(|(a, b)| a <= l && l <= b)).map(|(t, _)| t.split("--").next().unwrap_or_default()).collect();
            names.insert(n, i.key.split('/').next().unwrap_or(&i.key).to_string());
            if sql_writes(&body.join(" ")) {
                writes.insert(n);
            }
        }
        // From each function that writes to the ones that call it.
        let mut callers: HashMap<u32, Vec<u32>> = HashMap::default();
        for &n in names.keys() {
            for (to, _) in rep.engine.deps(n).filter(|(to, _)| names.contains_key(to)) {
                callers.entry(to).or_default().push(n);
            }
        }
        let mut queue: Vec<u32> = writes.iter().copied().collect();
        while let Some(n) = queue.pop() {
            queue.extend(callers.get(&n).into_iter().flatten().copied().filter(|&c| writes.insert(c)));
        }
        let mut functions: HashMap<String, bool> = HashMap::default();
        let mut defined: HashMap<String, Vec<u32>> = HashMap::default();
        for (n, name) in names {
            defined.entry(name.clone()).or_default().push(n);
            *functions.entry(name).or_default() |= writes.contains(&n);
        }
        Source { rep, files: HashMap::default(), functions, defined, returns: RefCell::default() }
    }

    /// Where a database function returns without saving, also in a function whose answer it returns. Empty when it is
    /// not known: for overloads, a trigger function, another language.
    pub fn returns(&self, function: &str) -> Arc<[Return]> {
        if let Some(known) = self.returns.borrow().get(function) {
            return known.clone();
        }
        let mut out = Vec::new();
        self.returns_of(function, DEPTH, &mut out);
        let out: Arc<[Return]> = out.into();
        self.returns.borrow_mut().insert(function.to_string(), out.clone());
        out
    }

    fn returns_of(&self, function: &str, depth: u32, out: &mut Vec<Return>) {
        let Some(&[node]) = self.defined.get(function).map(Vec::as_slice) else { return };
        if self.writes(function) != Some(true) {
            return;
        }
        let g = &self.rep.built.graph;
        let file = g.node_file[node as usize];
        let text = std::fs::read_to_string(self.rep.cfg.root.join(self.rep.file(file))).unwrap_or_default();
        let ranges = super::ask(self.rep, node).ranges;
        let mut here: Vec<_> = sql::statements(&text).into_iter().filter(|(a, z, _)| ranges.iter().any(|(x, y)| x <= a && z <= y)).map(|s| s.2).collect();
        // Several functions on one line.
        if here.len() > 1 {
            here.retain(|t| (1..t.len()).any(|i| sql::word(t, i - 1) == "function" && sql::norm(sql::word(t, i)) == function));
        }
        let [t] = here.as_slice() else { return };
        // What a trigger function returns is the row, which is saved after it.
        if (1..t.len()).any(|i| sql::word(t, i - 1) == "returns" && sql::word(t, i) == "trigger") {
            return;
        }
        let Some((body, line)) = sql::quoted_body(t) else { return };
        let body = returns::read(&body, line, &|n| self.writes(&sql::norm(n)) == Some(true));
        for (when, line, why) in body.returns {
            let r = Return { when, why, file, line };
            if !out.contains(&r) {
                out.push(r);
            }
        }
        for f in body.hands_to.iter().filter(|_| depth > 0) {
            self.returns_of(&sql::norm(f), depth - 1, out);
        }
    }

    /// Whether a database function writes, itself or through another one. None when no migration defines it.
    pub fn writes(&self, function: &str) -> Option<bool> {
        self.functions.get(function).copied()
    }

    pub fn facts(&mut self, file: u32) -> Option<&Facts> {
        let rep = self.rep;
        let path = rep.file(file);
        let read = || std::fs::read_to_string(rep.cfg.root.join(path)).ok().and_then(|t| saves::read(path, &t));
        self.files.entry(file).or_insert_with(read).as_ref()
    }

    /// The first save in these lines of the file.
    fn save(&mut self, node: u32, lines: &BTreeSet<u32>) -> Option<Data> {
        let file = self.rep.built.graph.node_file[node as usize];
        self.facts(file)?;
        let found: Vec<saves::Save> = self.files[&file].as_ref()?.saves(lines).cloned().collect();
        let mut out: Vec<Data> = found
            .into_iter()
            .filter_map(|s| {
                let (what, sure) = match s.how {
                    How::Database => ("writes to the database".to_string(), true),
                    How::Send => ("sends data".into(), true),
                    How::Device => ("saves on the device".into(), true),
                    How::Rpc(name) => match self.functions.get(&sql::norm(&name)) {
                        Some(true) => (format!("calls {name}, which writes to the database"), true),
                        Some(false) => return None,
                        None if reads(&name) => return None,
                        None => (format!("calls {}, which may write to the database", if name.is_empty() { "a database function" } else { &name }), false),
                    },
                    How::Invoke(name) if reads(&name) => return None,
                    How::Invoke(name) => (format!("calls {}, which may save data", if name.is_empty() { "an endpoint" } else { &name }), false),
                };
                Some(Data { what, at: node, line: Some(s.line), through: Vec::new(), root: s.root, sure })
            })
            .collect();
        out.sort_by_key(|d| (!d.sure, d.line));
        out.into_iter().next()
    }

    fn whole(&mut self, node: u32) -> BTreeSet<u32> {
        super::ask(self.rep, node).ranges.into_iter().flat_map(|(a, b)| a..=b).collect()
    }
}

/// Whether the body of an SQL function changes rows.
fn sql_writes(body: &str) -> bool {
    let words: Vec<String> = body.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(str::to_ascii_lowercase).collect();
    words.iter().enumerate().any(|(i, w)| {
        let next = words.get(i + 1).map(String::as_str);
        let before = i.checked_sub(1).map(|j| words[j].as_str());
        match w.as_str() {
            "insert" => next == Some("into"),
            "delete" => next == Some("from"),
            // `for update`, `on conflict do update set` and `after update on` change no row of their own.
            "update" => !matches!(before, Some("for" | "do" | "or" | "after" | "before" | "key")) && !matches!(next, None | Some("set" | "on" | "of" | "or")),
            _ => false,
        }
    })
}

fn ranges_words(rep: &Report, file: u32, lines: &BTreeSet<u32>) -> HashSet<String> {
    let ranges: Vec<Lines> = lines.iter().map(|&l| (l, l)).collect();
    super::words(rep, rep.file(file), &ranges)
}

/// A function of the repo that the change can call and that is no component or hook: those run when they are drawn.
pub fn is_function(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_uppercase()) && !name.strip_prefix("use").is_some_and(|r| r.starts_with(|c: char| c.is_uppercase()))
}

fn data(src: &mut Source, it: &Item, lines: &BTreeSet<u32>, said: &HashSet<String>) -> Option<Data> {
    let rep = src.rep;
    let g = &rep.built.graph;
    if it.form == Some(Form::Sql) {
        let sys = rep.built.system.as_ref()?;
        // A later migration changes rows, or takes them away.
        let verb = |n: u32| g.node_name[n as usize].to_ascii_lowercase();
        for &p in it.parts.iter().chain([&it.node]) {
            let v = verb(p);
            if sys.info.get(&p).is_some_and(|i| i.role == Role::Change) && ["insert into", "update", "delete from", "truncate", "drop table", "drop column"].iter().any(|x| v.starts_with(x)) {
                return Some(Data { what: format!("changes stored rows ({v})"), at: p, line: None, through: Vec::new(), root: String::new(), sure: true });
            }
        }
        let i = sys.info.get(&it.node)?;
        let name = i.key.split('/').next().unwrap_or(&i.key);
        let writes = i.kind == sql::Kind::Function && !it.parts_only && src.functions.get(name) == Some(&true);
        return writes.then(|| Data { what: "writes to the database".into(), at: it.node, line: None, through: Vec::new(), root: String::new(), sure: true });
    }
    let own = src.save(it.node, lines);
    if own.as_ref().is_some_and(|d| d.sure) {
        return own;
    }
    let mut seen = HashSet::from_iter([it.node]);
    let mut at = vec![(it.node, Vec::new())];
    let mut maybe = own;
    for _ in 0..DEPTH {
        let mut next = Vec::new();
        for (n, way) in at {
            for (to, flags) in rep.engine.deps(n) {
                let to = super::named(rep, to);
                let name = &g.node_name[to as usize];
                if flags & TYPE_ONLY != 0 || name == INIT || !is_function(name) || (n == it.node && !said.contains(name)) || !seen.insert(to) {
                    continue;
                }
                if rep.built.system.as_ref().is_some_and(|s| s.info.contains_key(&to)) {
                    continue;
                }
                // Further on, only what is called: a client that is given its storage does not save by being made.
                if n != it.node {
                    let lines = src.whole(n);
                    if !src.facts(g.node_file[n as usize]).is_some_and(|f| f.calls(name, &lines)) {
                        continue;
                    }
                }
                let lines = src.whole(to);
                let through: Vec<u32> = way.iter().copied().chain([to]).collect();
                match src.save(to, &lines).map(|d| Data { through: through.clone(), ..d }) {
                    Some(d) if d.sure => return Some(d),
                    d => maybe = maybe.or(d),
                }
                next.push((to, through));
            }
        }
        at = next;
    }
    maybe
}

/// A store: a file of `hubs` that uses a state library. `hubs` may also name files that hold no state, such as texts.
fn is_store(rep: &Report, n: u32) -> bool {
    let file = rep.file(rep.built.graph.node_file[n as usize]);
    let known = &rep.built.state_files;
    rep.engine.is_hub(n) && (known.iter().any(|f| f == file) || !known.iter().any(|f| rep.built.file_index.get(f).is_some_and(|&i| rep.engine.file_nodes[i as usize].iter().any(|&n| rep.engine.is_hub(n)))))
}

fn reach(rep: &Report, it: &Item, says: &dyn Fn(u32) -> bool) -> Vec<String> {
    let g = &rep.built.graph;
    let mut out = Vec::new();
    let file = g.node_file[it.node as usize];
    // Most screens of an app use some store: only a change of the store itself reaches its other users.
    if is_store(rep, it.node) {
        out.push("shared state".to_string());
    }
    if it.form == Some(Form::Sql) || it.meets.iter().any(|m| matches!(m.seam, Seam::Database(_)) && says(m.node)) {
        out.push("the database".into());
    }
    let entry = rep.built.system.iter().flat_map(|s| &s.entries).any(|e| g.node_file[e.node as usize] == file);
    if entry || it.meets.iter().any(|m| m.seam == Seam::Endpoint) {
        out.push("an endpoint".into());
    }
    let hit = rep.engine.impact(&[it.node]);
    if hit.layouts.iter().any(|l| l.tier == Tier::Draws) {
        out.push("a shared layout".into());
    }
    let screens: HashSet<u32> = hit.draws.iter().map(|h| h.screen).collect();
    if screens.len() > SCREENS {
        out.push(format!("{} screens", screens.len()));
    }
    out
}

/// Whether a database test runs an object through others: a function it calls, a trigger of a table it uses.
fn sql_test_runs(rep: &Report, node: u32, users: &[Vec<u32>]) -> bool {
    let Some(sys) = &rep.built.system else { return false };
    let table = |n: u32| {
        let i = sys.info.get(&n).filter(|i| i.kind == sql::Kind::Trigger)?;
        let of = i.key.split_once('/')?.0;
        sys.info.iter().find(|(_, t)| t.kind == sql::Kind::Table && t.role == Role::Def && t.key == of).map(|(&n, _)| n)
    };
    let (mut seen, mut queue) = (HashSet::from_iter([node]), vec![node]);
    while let Some(n) = queue.pop() {
        for u in users[n as usize].iter().copied().chain(table(n)) {
            if sys.sql_tests.contains(&u) {
                return true;
            }
            if sys.info.contains_key(&u) && seen.insert(u) {
                queue.push(u);
            }
        }
    }
    false
}

/// A mock is a gap when it takes away what makes the change matter: the code it saves through, the store, context or
/// endpoint it uses, or a package it uses itself. A mocked child component, constant or event log is not.
fn gap(rep: &Report, it: &Item, users: &[Vec<u32>], said: &HashSet<String>, data: Option<&Data>) -> Option<Gap> {
    let g = &rep.built.graph;
    let ran = |t: &&super::Test| t.kind != Kind::Mocked;
    let near: Vec<u32> = it.tests.iter().filter(ran).map(|t| t.file).collect();
    // The nearest tests answer for most: the others are looked at only when they do not.
    let every: OnceCell<Vec<u32>> = OnceCell::new();
    let every = || {
        every.get_or_init(|| {
            if it.further == 0 {
                return near.clone();
            }
            let (direct, far) = super::reaching(rep, it.node, users);
            let all: Vec<u32> = direct.into_iter().chain(far).collect();
            let more = test_reach::running(rep, it.node, users, &all);
            near.iter().copied().chain(more).collect::<BTreeSet<_>>().into_iter().collect()
        })
    };
    if near.is_empty() && every().is_empty() && !(it.form == Some(Form::Sql) && sql_test_runs(rep, it.node, users)) {
        return Some(Gap::NoTest);
    }
    if every().is_empty() {
        return None;
    }
    let mut out = BTreeSet::new();
    let mut check = |name: String, mocked: &dyn Fn(u32) -> bool| {
        if near.iter().all(|&t| mocked(t)) && every().iter().all(|&t| mocked(t)) {
            out.insert(name);
        }
    };
    for u in rep.built.package_uses.get(&it.node).into_iter().flatten().filter(|u| said.contains(&u.local) && !packages::is_framework(&u.spec)) {
        // One that the setup replaces for every test says nothing about this change.
        check(u.spec.clone(), &|t| packages::mock_of(rep, t, u).is_some_and(|m| !m.setup));
    }
    // The way to the save, then what its call starts from: `getDb` of `getDb().insert()`.
    let from = data.map(|d| (d.through.last().copied().unwrap_or(it.node), d.root.as_str()));
    let mut matter: Vec<(u32, u32)> = data.iter().flat_map(|d| &d.through).map(|&n| (n, n)).collect();
    for (to, flags) in from.into_iter().flat_map(|(n, _)| rep.engine.deps(n)) {
        if flags & TYPE_ONLY == 0 && from.is_some_and(|(_, root)| g.node_name[super::named(rep, to) as usize] == root) {
            matter.push((to, super::named(rep, to)));
        }
    }
    for (to, flags) in rep.engine.deps(it.node) {
        let n = super::named(rep, to);
        let meets = it.meets.iter().any(|m| m.node == n && match m.seam {
            Seam::State => is_store(rep, n),
            Seam::Context | Seam::Endpoint => true,
            Seam::Database(_) | Seam::Code => false,
        });
        if flags & TYPE_ONLY == 0 && meets && said.contains(g.node_name[n as usize].as_str()) {
            matter.push((to, n));
        }
    }
    for (to, n) in matter {
        check(rep.decl_id(n), &|t| rep.built.replaces(t, to) || rep.built.replaces(t, n));
    }
    (!out.is_empty()).then(|| Gap::Mocked(every().len(), out.into_iter().collect()))
}

pub(super) fn find<'r>(rep: &'r Report<'r>, src: &mut Source<'r>, items: &[Item], users: &[Vec<u32>], touched: Option<&Touched>) -> Risk {
    let g = &rep.built.graph;
    let runs = |it: &Item| !matches!(it.form, None | Some(Form::Value | Form::Data));
    let mut found: Vec<(usize, Option<Data>, HashSet<String>)> = Vec::new();
    for (i, it) in items.iter().enumerate().filter(|(_, it)| runs(it)) {
        let file = g.node_file[it.node as usize];
        let changed = touched.and_then(|t| t.get(rep.file(file))).and_then(|l| l.as_deref());
        let sql = it.form == Some(Form::Sql);
        let lines = if sql { BTreeSet::new() } else { src.facts(file).map(|f| f.around(&it.ranges, changed)).unwrap_or_default() };
        // No line of its code changed.
        if !sql && changed.is_some() && lines.is_empty() {
            continue;
        }
        let said = ranges_words(rep, file, &lines);
        found.push((i, data(src, it, &lines, &said), said));
    }
    let mut reasons: Vec<Reason> = found
        .into_par_iter()
        .map(|(i, data, said)| {
            let it = &items[i];
            let sql = it.form == Some(Form::Sql);
            let says = |n: u32| {
                let name = g.node_name[n as usize].split('(').next().unwrap_or_default().rsplit(' ').next().unwrap_or_default();
                sql || said.contains(name)
            };
            let reach = reach(rep, it, &says);
            let gap = gap(rep, it, users, &said, data.as_ref());
            let level = match (data.is_some() || !reach.is_empty(), gap.is_some()) {
                (true, true) => Level::High,
                (false, false) => Level::Low,
                _ => Level::Medium,
            };
            Reason { item: i, level, data, reach, gap }
        })
        .collect();
    reasons.retain(|r| r.level > Level::Low);
    reasons.sort_by_key(|r| (std::cmp::Reverse(r.level), r.data.is_none(), r.item));
    Risk { level: reasons.first().map_or(Level::Low, |r| r.level), reasons }
}

impl Reason {
    fn text(&self, rep: &Report) -> String {
        let mut out = Vec::new();
        if let Some(d) = &self.data {
            let line = d.line.map_or(String::new(), |l| format!(":{l}"));
            out.push(format!("{} ({}{line})", d.what, rep.file(rep.built.graph.node_file[d.at as usize])));
        }
        if !self.reach.is_empty() {
            out.push(format!("reaches {}", self.reach.join(", ")));
        }
        match &self.gap {
            Some(Gap::NoTest) => out.push("no test found that runs it".into()),
            Some(Gap::Mocked(n, what)) => {
                let tests = if *n == 1 { "the 1 test that runs it mocks".to_string() } else { format!("all {n} tests that run it mock") };
                out.push(format!("{tests} {}", super::out::some(what, 2)));
            }
            None => {}
        }
        out.join("; ")
    }
}

impl Risk {
    pub fn text(&self, rep: &Report, items: &[Item], few: usize) {
        // Low is what is left when the rule finds nothing: not a sign that the change is safe.
        let none = if self.level == Level::Low { " (no save, wide reach or test gap found)" } else { "" };
        println!("  Risk: {}{}", rep.b(self.level.word()), rep.d(none));
        // The worst ones say why. The others are counted.
        let top: Vec<&Reason> = self.reasons.iter().filter(|r| r.level == self.level).collect();
        for r in top.iter().take(few) {
            println!("    {}  {}", items[r.item].id(rep), rep.d(&r.text(rep)));
        }
        if top.len() > few {
            println!("    {}", rep.d(&format!("+{} more (--all lists them)", top.len() - few)));
        }
        let rest = self.reasons.len() - top.len();
        if rest > 0 {
            println!("    {}", rep.d(&format!("{rest} more at medium")));
        }
    }

    pub fn json(&self, rep: &Report, items: &[Item]) -> Value {
        let g = &rep.built.graph;
        json!({
            "level": self.level.word(),
            "reasons": self.reasons.iter().map(|r| json!({
                "id": items[r.item].id(rep),
                "level": r.level.word(),
                "saves": r.data.as_ref().map(|d| json!({ "what": d.what, "file": rep.file(g.node_file[d.at as usize]), "line": d.line, "sure": d.sure })),
                "reaches": r.reach,
                "test_gap": r.gap.as_ref().map(|gap| match gap {
                    Gap::NoTest => json!({ "tests": 0, "all_mock": [] }),
                    Gap::Mocked(n, what) => json!({ "tests": n, "all_mock": what }),
                }),
            })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_that_changes_rows() {
        for t in ["begin insert into orders values (1); end", "DELETE FROM a", "update orders set a = 1", "update public.orders o set a = 1"] {
            assert!(sql_writes(t), "{t}");
        }
        for t in ["select * from orders for update", "select updated_at from a", "returns trigger as $$ begin return new; end $$"] {
            assert!(!sql_writes(t), "{t}");
        }
    }
}
