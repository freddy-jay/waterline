//! Which files and tables a change reaches: the saves whose data comes from the change, followed through the functions
//! that carry it, and who reads the same file or table.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::body::{Given, Io, Piece, Sure, Text, Thing, param};
use super::cfg::Build;
use super::graph::{Graph, Reach};
use super::workspace::Kind;

/// A saved file or table, with the code that saves it and the code that reads it, each with its line.
#[derive(Debug)]
pub struct Saved {
    pub what: &'static str,
    pub name: String,
    pub by: Vec<(u32, u32)>,
    pub read: Vec<(u32, u32)>,
    pub sure: Sure,
}

impl Saved {
    /// Whether its name is written in the code, so that who reads it can be found.
    pub fn is_named(&self) -> bool {
        !last(&self.name).starts_with('{') || last(&self.name).split('}').next_back().is_some_and(|s| !s.is_empty())
    }
}

/// A save or read with what its callers give filled in. `through`: the function that saves, then those that called it.
#[derive(Debug, Clone)]
struct Full {
    io: Io,
    through: Vec<u32>,
}

/// Calls followed up from a function that saves what it is given.
const DEEP: usize = 6;
/// Ways to one save. A logger called everywhere would have thousands.
const WAYS: usize = 200;

/// Whether only a test build runs it.
pub fn only_tests(g: &Graph, nd: u32) -> bool {
    let (n, d) = (&g.names, g.names.decl(nd));
    d.test || n.of_file[n.node_file[nd as usize] as usize].iter().filter(|&&m| n.modules[m].within.is_empty()).all(|&m| {
        let k = &n.crates[n.modules[m].krate];
        let kind = g.ws.packages[k.package].targets[k.target].kind;
        let cfg = n.modules[m].cfg.clone().and(d.cfg.clone());
        matches!(kind, Kind::Test | Kind::Bench | Kind::Build) || cfg.need(&Build { features: BTreeSet::new(), test: false }, true).is_none_or(|n| n.test)
    })
}

/// Every save and read outside the tests, with what its callers give.
fn every(g: &Graph) -> Vec<Full> {
    let mut calls: BTreeMap<u32, Vec<&Given>> = BTreeMap::new();
    let mut tests: HashMap<u32, bool> = HashMap::default();
    let mut runs = |nd: u32| !*tests.entry(nd).or_insert_with(|| only_tests(g, nd));
    for c in g.given.iter().filter(|c| runs(c.from)) {
        calls.entry(c.to).or_default().push(c);
    }
    g.io.iter().filter(|io| runs(io.from)).flat_map(|io| full(io, &calls)).collect()
}

/// The code that reads a file or table and the code that saves it, in pairs: a change to one can matter to the other,
/// although neither calls the other.
pub fn met(g: &Graph) -> BTreeSet<(u32, u32)> {
    let all = every(g);
    let name = |f: &Full| match &f.io.thing {
        Thing::File(t) => (false, tidy(&whole(g, t, 0))),
        Thing::Table(t) => (true, t.clone()),
    };
    let saves: Vec<(u32, (bool, String))> = all.iter().filter(|f| f.io.save).map(|f| (f.io.from, name(f))).collect();
    let mut out = BTreeSet::new();
    for f in all.iter().filter(|f| !f.io.save) {
        let (table, n) = name(f);
        out.extend(saves.iter().filter(|(s, (t, m))| *s != f.io.from && *t == table && if table { *m == n } else { same_file(m, &n) }).map(|(s, _)| (f.io.from, *s)));
    }
    out
}

pub fn saved(g: &Graph, changed: &[u32], r: &Reach) -> Vec<Saved> {
    let all = every(g);
    let mut out: BTreeMap<(&'static str, String), Saved> = BTreeMap::new();
    for f in all.iter().filter(|f| f.io.save) {
        // A changed function also counts when it saves the file itself or calls what does.
        let from: Vec<u32> = f.io.of.iter().chain(f.through.iter().take(2).filter(|n| changed.contains(n))).copied().filter(|n| r.steps.contains_key(n)).collect();
        if from.is_empty() {
            continue;
        }
        let sure = from.iter().map(|n| r.sure[n]).min().unwrap_or(Sure::Inferred);
        let (what, name) = match &f.io.thing {
            Thing::File(t) => ("file", tidy(&whole(g, t, 0))),
            Thing::Table(t) => ("table", t.clone()),
        };
        let s = out.entry((what, name.clone())).or_insert_with(|| Saved { what, name, by: Vec::new(), read: Vec::new(), sure });
        s.sure = s.sure.min(sure);
        s.by.push((f.io.from, f.io.line));
    }
    for ((what, name), s) in &mut out {
        for f in all.iter().filter(|f| !f.io.save) {
            let same = match &f.io.thing {
                Thing::File(t) => *what == "file" && same_file(name, &tidy(&whole(g, t, 0))),
                Thing::Table(t) => *what == "table" && t == name,
            };
            if same {
                s.read.push((f.io.from, f.io.line));
            }
        }
        for v in [&mut s.by, &mut s.read] {
            v.sort_unstable();
            v.dedup();
        }
    }
    out.into_values().collect()
}

/// A save or read once per way its callers fill it in.
fn full(io: &Io, calls: &BTreeMap<u32, Vec<&Given>>) -> Vec<Full> {
    let mut out = Vec::new();
    let mut seen: HashSet<(Thing, Vec<u32>, u32)> = HashSet::default();
    let mut now = vec![(io.from, Full { io: io.clone(), through: vec![io.from] })];
    for deep in 0..=DEEP {
        let mut next = Vec::new();
        for (at, mut f) in now {
            f.io.of.sort_unstable();
            f.io.of.dedup();
            let unnamed = matches!(&f.io.thing, Thing::File(t) if open(t));
            let more = unnamed || f.io.of.iter().any(|&m| param(m).is_some());
            let by = calls.get(&at).filter(|_| more && deep < DEEP);
            for c in by.into_iter().flatten().filter(|c| !f.through.contains(&c.from)) {
                let mut g = f.clone();
                if let Thing::File(t) = &mut g.io.thing {
                    *t = given(t, |i| c.args.get(i).and_then(|a| a.0.clone()));
                }
                g.io.of = f.io.of.iter().flat_map(|&m| match param(m) {
                    Some(i) => c.args.get(i).map(|a| a.1.clone()).unwrap_or_default(),
                    None => vec![m],
                }).chain(c.when.iter().copied()).collect();
                g.through.push(c.from);
                g.io.of.sort_unstable();
                g.io.of.dedup();
                if seen.len() < WAYS && seen.insert((g.io.thing.clone(), g.io.of.clone(), c.from)) {
                    next.push((c.from, g));
                }
            }
            // Its callers say more, except about what it saves on its own.
            if by.is_none_or(|v| v.is_empty()) || !unnamed {
                out.push(f);
            }
        }
        if next.is_empty() {
            break;
        }
        now = next;
    }
    out
}

/// With what the functions in it give back.
fn whole(g: &Graph, t: &Text, deep: usize) -> Text {
    Text(t.0.iter().flat_map(|p| match p {
        Piece::Call(f, args, name) => match g.texts.get(f).filter(|_| deep < DEEP) {
            Some(t) => whole(g, &given(t, |i| args.get(i).cloned()), deep + 1).0,
            None => vec![Piece::Hole(name.clone())],
        },
        p => vec![p.clone()],
    }).collect())
}

/// The text with each parameter replaced by what a call gives for it.
fn given(t: &Text, arg: impl Fn(usize) -> Option<Text> + Copy) -> Text {
    Text(t.0.iter().flat_map(|p| match p {
        Piece::Param(i, _) => arg(*i).map_or_else(|| vec![Piece::Hole("path".into())], |t| t.0),
        Piece::Call(f, args, name) => vec![Piece::Call(*f, args.iter().map(|t| given(t, arg)).collect(), name.clone())],
        p => vec![p.clone()],
    }).collect())
}

/// Whether the caller says more.
fn open(t: &Text) -> bool {
    t.0.iter().any(|p| match p {
        Piece::Param(..) => true,
        Piece::Call(_, args, _) => args.iter().any(open),
        _ => false,
    })
}

/// A path as shown: without the parts before it that only a run knows, when enough is left.
fn tidy(t: &Text) -> String {
    let s = t.show().replace("//", "/");
    let mut rest = s.as_str();
    while let Some((first, r)) = rest.split_once('/')
        && !r.is_empty()
        && (matches!(first, "" | "." | "..") && !s.starts_with('/') || first.starts_with('{') && first.ends_with('}') && first.matches('{').count() == 1 && !last(r).starts_with('{'))
    {
        rest = r;
    }
    rest.to_string()
}

fn last(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// Two paths that can be the same file: the shorter one ends the longer one, and any `{name}` stands for any text.
fn same_file(a: &str, b: &str) -> bool {
    let plain = |s: &str| {
        let (mut out, mut deep) = (String::new(), 0);
        for c in s.chars() {
            match c {
                '{' => {
                    deep += 1;
                    out.push('*');
                }
                '}' => deep -= 1,
                c if deep == 0 => out.push(c),
                _ => {}
            }
        }
        out
    };
    let (a, b) = (plain(a), plain(b));
    let (a, b): (Vec<&str>, Vec<&str>) = (a.split('/').collect(), b.split('/').collect());
    // Nothing in the name is known.
    if a.last().is_none_or(|n| n.chars().all(|c| c == '*')) {
        return false;
    }
    a.iter().rev().zip(b.iter().rev()).all(|(a, b)| a == b)
}
