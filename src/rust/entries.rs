//! Where a change comes out: the commands of a program, the routes of a server and the public functions of a library.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::body::Sure;
use super::data::only_tests;
use super::graph::{Graph, Reach};
use super::read::{VERBS, What};
use super::workspace::Kind;

/// A program, or one of its commands, that runs the change. `node`: its `main`.
#[derive(Debug)]
pub struct Command {
    /// What is typed after the program: empty for the program itself.
    pub words: String,
    pub node: u32,
    pub sure: Sure,
    pub package: usize,
    pub target: usize,
}

impl Command {
    /// `shop import`
    pub fn name(&self, g: &Graph) -> String {
        let t = &g.ws.packages[self.package].targets[self.target];
        format!("{}{} {}", if t.kind == Kind::Example { "example " } else { "" }, t.name, self.words).trim_end().to_string()
    }
}

/// A route, and the function that answers it.
#[derive(Debug)]
pub struct Endpoint {
    pub route: String,
    pub node: u32,
    pub sure: Sure,
}

/// Commands listed for one program. Above that, it is the program that is reached.
const COMMANDS: usize = 200;

type Arms<'g> = HashMap<u32, BTreeSet<(u32, &'g str)>>;

fn is_route(s: &str) -> bool {
    s.split_once(' ').is_some_and(|(v, p)| p.starts_with('/') && (v == "ANY" || VERBS.contains(&v.to_lowercase().as_str())))
}

/// The choices between commands in the programs of the repo.
pub struct Programs<'g> {
    g: &'g Graph,
    arms: Arms<'g>,
    /// The code on the way from a `main` to such a choice.
    above: BTreeMap<u32, Option<super::graph::Step>>,
}

impl<'g> Programs<'g> {
    pub fn new(g: &'g Graph) -> Self {
        let mut arms: Arms = HashMap::default();
        for a in g.arms.iter().filter(|a| !is_route(&a.under)) {
            arms.entry(a.from).or_default().insert((a.to, &a.under));
        }
        arms.retain(|_, v| v.iter().any(|(_, u)| !u.is_empty()));
        let picks: Vec<u32> = arms.keys().copied().collect();
        Programs { g, arms, above: g.reach(&picks).steps }
    }

    /// The commands that run one of `to`, which `r` was made from.
    pub fn commands(&self, to: &[u32], r: &Reach) -> Vec<Command> {
        let n = &self.g.names;
        let mut out = Vec::new();
        for k in &n.crates {
            let t = &self.g.ws.packages[k.package].targets[k.target];
            if !matches!(t.kind, Kind::Bin | Kind::Example) {
                continue;
            }
            let Some(&main) = n.modules[k.root].decls.get("main").and_then(|v| v.iter().find(|m| r.steps.contains_key(m))) else { continue };
            let mut names = BTreeSet::new();
            let mut walk = Walk { g: self.g, changed: to, r, arms: &self.arms, above: &self.above, seen: HashSet::default(), out: &mut names };
            walk.from(main, "");
            out.extend(names.into_iter().map(|words| Command { words, node: main, sure: r.sure[&main], package: k.package, target: k.target }));
        }
        out
    }
}

struct Walk<'a> {
    g: &'a Graph,
    changed: &'a [u32],
    r: &'a Reach,
    arms: &'a Arms<'a>,
    above: &'a BTreeMap<u32, Option<super::graph::Step>>,
    seen: HashSet<(u32, String)>,
    out: &'a mut BTreeSet<String>,
}

impl Walk<'_> {
    /// Down from `main` through the code that reaches the change, adding the command of each arm it takes.
    fn from(&mut self, nd: u32, command: &str) {
        if self.out.len() >= COMMANDS || !self.seen.insert((nd, command.to_string())) {
            return;
        }
        if self.changed.contains(&nd) || !self.above.contains_key(&nd) {
            self.out.insert(command.to_string());
            return;
        }
        let fns = |to: &u32| self.r.steps.contains_key(to) && *to != nd;
        let next: Vec<(u32, String)> = match self.arms.get(&nd) {
            Some(v) => v.iter().filter(|(to, _)| fns(to)).map(|(to, u)| (*to, format!("{command} {u}").trim().to_string())).collect(),
            None => self.g.uses_of(nd).iter().filter(|u| fns(&u.to)).map(|u| (u.to, command.to_string())).collect(),
        };
        for (to, c) in next {
            self.from(to, &c);
        }
    }
}

pub fn endpoints(g: &Graph, r: &Reach) -> Vec<Endpoint> {
    let mut out: BTreeMap<(String, u32), Sure> = BTreeMap::new();
    for a in g.arms.iter().filter(|a| is_route(&a.under)) {
        if let Some(&s) = r.sure.get(&a.to)
            && !only_tests(g, a.from)
        {
            out.insert((a.under.clone(), a.to), s);
        }
    }
    for (&nd, &s) in &r.sure {
        if let Some(route) = &g.names.decl(nd).route {
            out.insert((route.clone(), nd), s);
        }
    }
    out.into_iter().map(|((route, node), sure)| Endpoint { route, node, sure }).collect()
}

/// The public functions of libraries that run the change, and what is public in the change itself. Nearest first.
pub fn public(g: &Graph, r: &Reach) -> Vec<u32> {
    let n = &g.names;
    let open: HashSet<u32> = (0..n.crates.len()).filter(|&k| g.ws.packages[n.crates[k].package].targets[n.crates[k].target].kind == Kind::Lib).flat_map(|k| n.exported_by(k)).collect();
    r.order.iter().copied().filter(|nd| open.contains(nd) && (n.decl(*nd).what == Some(What::Fn) || r.far[nd] == 0)).collect()
}
