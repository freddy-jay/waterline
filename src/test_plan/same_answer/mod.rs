//! One answer for two reasons: `ensureAgreed` gives `false` when the person said no, and also when the answer could not
//! be read. A caller that deletes something on that `false` then does so for a failed request. Types and tests accept it.
//!
//! It is said for a function that the change touches, or that a touched function calls, and only with a caller that
//! acts on the answer. Callers that delete, clear or sign out come first; those that save, send or ask get a softer line.
//! Calls are followed through imports and within a file, never by the name of a method.

mod acts;
mod answers;
mod callers;
mod empty;
mod gained;
mod past;
mod value;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use serde_json::{Value, json};
use waterline_core::{INIT, TYPE_ONLY};

use super::paths::{Form, Lines};
use super::{Item, ask, in_tests, is_function, named, saves_itself};
use crate::diff::Touched;
use crate::report::Report;
use crate::resolve::Resolver;
use acts::{Act, Does};
use answers::{Answer, No};
use callers::{Ask, Use};
pub use gained::{Gained, find as find_gained, json as gained_json, text as gained_text};

/// How many functions may stand between the function and the caller that acts: `const allowed = () => ensureAgreed()`.
const THROUGH: usize = 2;
/// Functions shown without `--all`, and callers of each.
const FIRST: usize = 3;
/// Reasons of each kind shown without `--all`: failures, and others.
const REASONS: usize = 2;

impl Answer {
    /// Its reasons in the order of the source, of each kind only the first `few`.
    fn said(&self, few: usize) -> Vec<String> {
        let (mut counts, mut more) = ([0, 0], 0);
        let mut out = Vec::new();
        for r in &self.reasons {
            let n = &mut counts[usize::from(r.failed)];
            *n += 1;
            if *n <= few { out.push(format!("{} (:{})", r.when, r.line)) } else { more += 1 }
        }
        if more > 0 {
            out.push(format!("for {more} more reason{}", if more == 1 { "" } else { "s" }));
        }
        out
    }
}

/// A caller that acts on the answer.
pub struct Caller {
    node: u32,
    acts: Vec<Act>,
    /// The functions that hand the answer on to it, the nearest to it last.
    through: Vec<u32>,
    /// What it gets: a function on the way may give its own "no".
    gets: No,
}

pub struct Same {
    node: u32,
    answer: Answer,
    callers: Vec<Caller>,
}

impl Caller {
    /// It loses something, and did not ask for `false` by name.
    fn is_strong(&self) -> bool {
        self.acts.iter().any(Act::is_strong)
    }
}

impl Act {
    fn is_strong(&self) -> bool {
        matches!(self.does, Does::Removes | Does::Empties) && !self.named
    }
}

/// A function or a hook: what a component gives is drawn.
fn asked(rep: &Report, n: u32) -> bool {
    let name = &rep.built.graph.node_name[n as usize];
    name != INIT && name.starts_with(|c: char| c.is_lowercase() || c == '_') && !rep.built.types.contains(&n) && !rep.built.reexports.contains(&n) && !rep.built.system.as_ref().is_some_and(|s| s.info.contains_key(&n))
}

/// The code that uses a function, and the files and names that other code imports it by.
type Around = (BTreeSet<u32>, HashSet<(String, String)>);

/// A function whose callers are asked for, and the "no" that it gives.
struct Of {
    node: u32,
    no: No,
    /// The callers that count.
    only: Option<BTreeSet<u32>>,
    /// The values that it gave before, when `no` is new.
    olds: Vec<No>,
}

struct Finder<'r> {
    rep: &'r Report<'r>,
    users: &'r [Vec<u32>],
    resolver: Resolver<'r>,
    texts: HashMap<u32, Arc<str>>,
    exported: HashMap<u32, Vec<String>>,
}

impl<'r> Finder<'r> {
    fn new(rep: &'r Report<'r>, users: &'r [Vec<u32>]) -> Self {
        Finder { rep, users, resolver: Resolver::over(rep.cfg, &rep.built.graph.files), texts: HashMap::default(), exported: HashMap::default() }
    }

    fn file(&self, n: u32) -> u32 {
        self.rep.built.graph.node_file[n as usize]
    }

    fn name(&self, n: u32) -> &'r str {
        &self.rep.built.graph.node_name[n as usize]
    }

    fn load(&mut self, files: impl Iterator<Item = u32>) {
        let new: BTreeSet<u32> = files.filter(|f| !self.texts.contains_key(f)).collect();
        let rep = self.rep;
        let read = |f: u32| (f, std::fs::read_to_string(rep.cfg.root.join(rep.file(f))).unwrap_or_default().into());
        self.texts.extend(new.into_par_iter().map(read).collect::<Vec<(u32, Arc<str>)>>());
    }

    /// The answers that each of `nodes` gives for a failure and for something else.
    fn answers(&mut self, nodes: BTreeSet<u32>) -> BTreeMap<u32, Vec<Answer>> {
        self.load(nodes.iter().map(|&n| self.rep.built.graph.node_file[n as usize]));
        let mut by_file: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for n in nodes {
            let own: String = lines_of(&self.texts[&self.file(n)], &ask(self.rep, n).ranges);
            if answers::may(&own) {
                by_file.entry(self.file(n)).or_default().push(n);
            }
        }
        let read = |(f, nodes): (u32, Vec<u32>)| {
            let names: Vec<&str> = nodes.iter().map(|&n| self.name(n)).collect();
            let found = answers::read(self.rep.file(f), &self.texts[&f], &names);
            nodes.into_iter().zip(found).filter(|(_, r)| !r.same.is_empty()).collect::<Vec<_>>()
        };
        let found: Vec<(u32, answers::Read)> = by_file.into_iter().collect::<Vec<_>>().into_par_iter().flat_map_iter(read).collect();
        let mut out = BTreeMap::new();
        for (n, r) in found {
            self.exported.insert(n, r.exported);
            out.insert(n, r.same);
        }
        out
    }

    /// The code that uses a function, not its tests, through re-exports. And the names that stand for it in other files.
    fn callers(&self, n: u32) -> Around {
        let (mut out, mut names) = (BTreeSet::new(), HashSet::default());
        let own = self.rep.file(self.file(n)).to_string();
        names.extend(self.exported.get(&n).into_iter().flatten().map(|e| (own.clone(), e.clone())));
        let (mut stack, mut seen) = (vec![n], HashSet::from_iter([n]));
        while let Some(x) = stack.pop() {
            for &u in self.users[x as usize].iter().filter(|&&u| seen.insert(u)) {
                if self.rep.built.reexports.contains(&u) {
                    names.insert((self.rep.file(self.file(u)).to_string(), self.name(u).to_string()));
                    stack.push(u);
                } else if !in_tests(self.rep.file(self.file(u))) {
                    out.insert(u);
                }
            }
        }
        (out, names)
    }

    /// What the callers of each function do with its answers.
    fn uses(&mut self, of: &[Of]) -> Vec<Vec<(u32, Use)>> {
        let around: Vec<Around> = of.iter().map(|o| self.callers(o.node)).collect();
        let mut by_file: BTreeMap<u32, BTreeSet<usize>> = BTreeMap::new();
        for (i, o) in of.iter().enumerate() {
            for &u in around[i].0.iter().filter(|u| o.only.as_ref().is_none_or(|o| o.contains(u))) {
                by_file.entry(self.file(u)).or_default().insert(i);
            }
        }
        self.load(by_file.keys().copied().collect::<Vec<_>>().into_iter());
        let this = &*self;
        let read = |(f, which): (u32, BTreeSet<usize>)| {
            let file = this.rep.file(f);
            let imports: Vec<_> = which
                .iter()
                .map(|&i| {
                    let names = &around[i].1;
                    move |spec: &str, imported: &str| crate::actions::read::imported_as(names, imported, || this.resolver.resolve(file, spec))
                })
                .collect();
            let nodes = &this.rep.engine.file_nodes[f as usize];
            let at = |name: &str| nodes.iter().copied().find(|&n| this.name(n) == name);
            let empty = |decl: &str, name: &str| at(decl).is_some_and(|n| this.is_empty(n, name));
            let asks: Vec<Ask> = which.iter().zip(&imports).map(|(&i, import)| Ask { own: (this.file(of[i].node) == f).then(|| this.name(of[i].node)), import, no: of[i].no, olds: &of[i].olds, empty: &empty }).collect();
            let found = callers::read(file, &this.texts[&f], &asks);
            which.into_iter().zip(found).flat_map(|(i, l)| l.into_iter().filter_map(|u| Some((i, at(&u.decl)?, u))).collect::<Vec<_>>()).collect::<Vec<_>>()
        };
        let found: Vec<(usize, u32, Use)> = by_file.into_iter().collect::<Vec<_>>().into_par_iter().flat_map_iter(read).collect();
        let mut out: Vec<Vec<(u32, Use)>> = of.iter().map(|_| Vec::new()).collect();
        for (i, n, u) in found {
            if of[i].only.as_ref().is_none_or(|o| o.contains(&n)) {
                out[i].push((n, u));
            }
        }
        out
    }

    /// Whether a constant that `n` uses by this name, from another file, is empty.
    fn is_empty(&self, n: u32, name: &str) -> bool {
        let to = self.rep.engine.deps(n).filter(|(_, f)| f & TYPE_ONLY == 0).map(|(to, _)| named(self.rep, to)).find(|&t| self.name(t) == name);
        to.is_some_and(|t| {
            let file = self.rep.file(self.file(t));
            std::fs::read_to_string(self.rep.cfg.root.join(file)).is_ok_and(|text| empty::is_constant(file, &text, name))
        })
    }

    /// Whether a function that `n` calls by this name saves something itself.
    fn saves(&self, n: u32, name: &str, known: &mut HashMap<u32, bool>) -> bool {
        let rep = self.rep;
        let to = rep.engine.deps(n).filter(|(_, f)| f & TYPE_ONLY == 0).map(|(to, _)| named(rep, to)).find(|&t| self.name(t) == name);
        to.filter(|&t| is_function(self.name(t))).is_some_and(|t| *known.entry(t).or_insert_with(|| saves_itself(rep, t)))
    }
}

fn lines_of(text: &str, ranges: &[Lines]) -> String {
    text.lines().zip(1u32..).filter(|(_, n)| ranges.iter().any(|(a, b)| a <= n && n <= b)).flat_map(|(l, _)| [l, "\n"]).collect()
}

pub(super) fn find(rep: &Report, items: &[Item], users: &[Vec<u32>], touched: Option<&Touched>) -> Vec<Same> {
    let code = |it: &&Item| matches!(it.form, Some(Form::Code | Form::Hook | Form::Component));
    let changed: BTreeSet<u32> = items.iter().filter(code).map(|it| it.node).filter(|&n| !in_tests(rep.file(rep.built.graph.node_file[n as usize]))).collect();
    if changed.is_empty() {
        return Vec::new();
    }
    let mut fd = Finder::new(rep, users);
    let called = changed.iter().flat_map(|&n| rep.engine.deps(n)).filter(|(_, f)| f & TYPE_ONLY == 0).map(|(to, _)| named(rep, to));
    let nodes: BTreeSet<u32> = changed.iter().copied().chain(called).filter(|&n| asked(rep, n)).collect();
    let found: Vec<(u32, Vec<Answer>)> = fd.answers(nodes).into_iter().collect();
    // Per answer: the function, and which answer of it.
    let mut out: Vec<Same> = found.into_iter().flat_map(|(node, l)| l.into_iter().map(move |answer| Same { node, answer, callers: Vec::new() })).collect();
    if out.is_empty() {
        return out;
    }
    let mut known = HashMap::default();
    // (index in `out`, the function whose callers are next, what it gives, what is between)
    let mut round: Vec<(usize, u32, No, Vec<u32>)> = out.iter().enumerate().map(|(i, s)| (i, s.node, s.answer.no, Vec::new())).collect();
    let mut seen: HashSet<(usize, u32)> = HashSet::default();
    for _ in 0..=THROUGH {
        round.retain(|r| seen.insert((r.0, r.1)));
        let only = |i: usize, way: &[u32]| (!way.iter().chain([&out[i].node]).any(|w| changed.contains(w))).then(|| changed.clone());
        let of: Vec<Of> = round.iter().map(|(i, n, no, way)| Of { node: *n, no: *no, only: only(*i, way), olds: Vec::new() }).collect();
        let mut next = Vec::new();
        for ((i, n, no, way), uses) in round.into_iter().zip(fd.uses(&of)) {
            let touches = way.iter().chain([&out[i].node]).any(|w| changed.contains(w));
            for (by, u) in uses.into_iter().filter(|(by, _)| *by != n) {
                // Of a caller alone, only the function that a changed line is in.
                let lines = touched.and_then(|t| t.get(rep.file(fd.file(by)))).and_then(|l| l.as_ref());
                if !touches && lines.is_some_and(|l| !l.iter().any(|l| (u.lines.0..=u.lines.1).contains(l))) {
                    continue;
                }
                if let Some(no) = u.hands_on.filter(|_| asked(rep, by)) {
                    next.push((i, by, no, way.iter().copied().chain([by]).collect()));
                }
                let mut acts = u.acts;
                // What may be right is not said again for each change in a long function: only at the call, or where it acts.
                let near = |l: u32| touches || lines.is_none_or(|all| all.contains(&l));
                acts.retain(|a| a.is_strong() || near(u.line) || near(a.line));
                acts.retain(|a| a.check.as_ref().is_none_or(|name| fd.saves(by, name, &mut known)));
                if acts.is_empty() {
                    continue;
                }
                acts.sort_by_key(|a| (!a.is_strong(), a.does, a.line));
                match out[i].callers.iter_mut().find(|c| c.node == by) {
                    Some(c) => {
                        acts.retain(|a| !c.acts.iter().any(|b| b.what == a.what));
                        c.acts.extend(acts);
                    }
                    None => out[i].callers.push(Caller { node: by, acts, through: way.clone(), gets: no }),
                }
            }
        }
        round = next;
        if round.is_empty() {
            break;
        }
        let of: Vec<u32> = round.iter().map(|r| r.1).collect();
        fd.name_exports(&of);
    }
    out.retain(|s| !s.callers.is_empty());
    out.iter_mut().for_each(|s| s.callers.sort_by_key(|c| (!c.is_strong(), c.through.len(), rep.decl_id(c.node))));
    out.sort_by_key(|s| (!s.callers[0].is_strong(), !changed.contains(&s.node), rep.decl_id(s.node)));
    out
}

impl Finder<'_> {
    /// The names other files import these by.
    fn name_exports(&mut self, nodes: &[u32]) {
        self.load(nodes.iter().map(|&n| self.rep.built.graph.node_file[n as usize]));
        for &n in nodes {
            if !self.exported.contains_key(&n) {
                let names = answers::exports(self.rep.file(self.file(n)), &self.texts[&self.file(n)], self.name(n));
                self.exported.insert(n, names);
            }
        }
    }
}

fn join(list: &[String], and: &str) -> String {
    match list {
        [rest @ .., a, b] => rest.iter().map(|r| format!("{r}, ")).collect::<String>() + &format!("{a} {and} {b}"),
        l => l.concat(),
    }
}

pub fn text(rep: &Report, list: &[Same], all: bool) {
    if list.is_empty() {
        return;
    }
    let few = if all { usize::MAX } else { FIRST };
    let name = |n: u32| rep.built.graph.node_name[n as usize].as_str();
    let file = |n: u32| rep.file(rep.built.graph.node_file[n as usize]);
    println!("\n{}", rep.b("Same answer for different reasons"));
    for s in list.iter().take(few) {
        let no = s.answer.no.word();
        let reasons = s.answer.said(if all { usize::MAX } else { REASONS });
        println!("  {} answers {no} {}  {}", name(s.node), join(&reasons, "and"), rep.d(file(s.node)));
        for c in s.callers.iter().take(few) {
            let strong = c.is_strong();
            let through = if c.through.is_empty() { String::new() } else { format!(" through {}", c.through.iter().map(|&t| name(t)).collect::<Vec<_>>().join(", ")) };
            let acts: Vec<&Act> = c.acts.iter().filter(|a| a.is_strong() == strong).collect();
            let what: Vec<String> = acts.iter().take(few).map(|a| a.said()).collect();
            let more = if acts.len() > few { format!(", +{} more", acts.len() - few) } else { String::new() };
            let at = rep.d(&format!("{}:{}", file(c.node), acts[0].line));
            let head = if strong { "acts on that" } else { "goes on with" };
            let gets = if strong { format!(" {}: ", c.gets.word()) } else { ": ".into() };
            println!("    {}{through} {head}{gets}{}{more}  {at}", name(c.node), what.join(", "));
        }
        if s.callers.len() > few {
            println!("    {}", rep.d(&format!("+{} more callers (--all lists them)", s.callers.len() - few)));
        }
        let failure = s.answer.reasons.iter().find(|r| r.failed).map_or("it", |r| r.when.trim_start_matches("when ").trim_end_matches(" failed"));
        let check = if s.callers[0].is_strong() { format!("test: let it fail ({failure}), then check that nothing is deleted, cleared or signed out") } else { format!("is that right when it only failed ({failure})?") };
        println!("    {check}");
    }
    if list.len() > few {
        println!("  {}", rep.d(&format!("+{} more (--all lists them)", list.len() - few)));
    }
}

impl Act {
    fn said(&self) -> String {
        match self.does {
            Does::Asks => format!("asks {}", self.what),
            _ if self.offered => format!("offers {}", self.what),
            Does::Empties => format!("empties {}", self.what),
            _ => self.what.clone(),
        }
    }
}

pub fn json(rep: &Report, list: &[Same]) -> Value {
    let caller = |c: &Caller| {
        json!({
            "id": rep.decl_id(c.node),
            "file": rep.file(rep.built.graph.node_file[c.node as usize]),
            "gets": c.gets.word(),
            "through": c.through.iter().map(|&t| rep.decl_id(t)).collect::<Vec<_>>(),
            "loses": c.is_strong(),
            "acts": c.acts.iter().map(|a| json!({ "does": a.does.word(), "what": a.what, "line": a.line, "offered": a.offered, "compared_by_name": a.named })).collect::<Vec<_>>(),
        })
    };
    list.iter()
        .map(|s| {
            json!({
                "id": rep.decl_id(s.node),
                "file": rep.file(rep.built.graph.node_file[s.node as usize]),
                "answer": s.answer.no.word(),
                "reasons": s.answer.reasons.iter().map(|r| json!({ "when": r.when, "line": r.line, "failed": r.failed })).collect::<Vec<_>>(),
                "callers": s.callers.iter().map(caller).collect::<Vec<_>>(),
            })
        })
        .collect()
}
