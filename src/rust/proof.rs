//! Which tests run a change: those that call it, and those that start a program whose command reaches it. Then the
//! shortest commands that run them, and what in the change no test runs.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::body::{Given, Sure};
use super::builds::Usual;
use super::entries;
use super::graph::{Graph, Reach};
use super::read::What;
use super::workspace::Kind;

#[derive(Debug, Clone)]
pub struct Test {
    pub node: u32,
    /// As `cargo test` names it. None: a macro writes the name.
    pub name: Option<String>,
    /// It starts the program and calls nothing that changed.
    pub program: bool,
    pub sure: Sure,
    pub ignored: bool,
}

/// One command, and the tests in it that run the change, nearest first.
#[derive(Debug)]
pub struct Run {
    pub command: String,
    pub tests: Vec<Test>,
}

#[derive(Debug, Default)]
pub struct Proof {
    /// Every test in the repo.
    pub total: usize,
    pub runs: Vec<Run>,
    /// When many tests only start the program: the ones whose name shares a word with the change.
    pub first: Option<Run>,
    /// Changed functions that no test found runs.
    pub untested: Vec<u32>,
}

/// Names in one command. With more, the modules they are in, or the whole target.
const NAMES: usize = 8;
/// Commands for tests that start the program. With more, one command for all integration tests of the package.
const TARGETS: usize = 6;
/// Changed functions looked up one by one for a program test.
const EACH: usize = 60;

/// Where a test is: the package, the part of the cargo command that picks its target, and the features it needs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Place {
    package: usize,
    target: String,
    features: Vec<String>,
}

/// One start of a program: the words written where the test starts it, and all those in the code on the way there.
struct Start<'g> {
    given: Vec<&'g str>,
    all: HashSet<&'g str>,
}

/// The tests that start a program, each with its starts.
struct Starts<'g> {
    g: &'g Graph,
    by: HashMap<&'g str, Vec<(u32, Vec<Start<'g>>)>>,
}

pub fn find(g: &Graph, changed: &[u32], r: &Reach, usual: &Usual) -> Proof {
    let all: Vec<u32> = (0..g.names.node_file.len() as u32).filter(|&n| is_test(g, n)).collect();
    let starts = Starts::read(g, &all);
    // A trait can lead to code that the test's package does not know, so cannot run.
    let of: BTreeSet<usize> = changed.iter().filter_map(|&n| g.package(n)).collect();
    let knows = |n: u32| g.package(n).is_some_and(|p| of.iter().any(|c| g.names.sees[p].contains(c)));
    let mut tests: BTreeMap<u32, Test> = BTreeMap::new();
    let test = |n: u32, program: bool, sure: Sure| Test { node: n, name: name(g, n), program, sure, ignored: g.names.decl(n).ignored };
    for &n in all.iter().filter(|&&n| r.steps.contains_key(&n) && knows(n)) {
        tests.insert(n, test(n, false, r.sure[&n]));
    }
    for n in starts.of(changed, r) {
        tests.entry(n).or_insert_with(|| test(n, true, Sure::Inferred));
    }
    let untested = untested(g, changed, &tests, &starts);
    let far = |t: &Test| r.far.get(&t.node).copied().unwrap_or(u32::MAX);
    let mut by: BTreeMap<Place, Vec<Test>> = BTreeMap::new();
    for t in tests.into_values() {
        if let Some(p) = place(g, t.node, usual) {
            by.entry(p).or_default().push(t);
        }
    }
    // One command with the features runs the tests that need none too.
    let bare: Vec<Place> = by.keys().filter(|p| p.features.is_empty()).cloned().collect();
    for p in bare {
        if let Some(rich) = by.keys().find(|o| (o.package, &o.target) == (p.package, &p.target) && !o.features.is_empty()).cloned() {
            let v = by.remove(&p).unwrap_or_default();
            by.entry(rich).or_default().extend(v);
        }
    }
    let mut size: HashMap<Place, usize> = HashMap::new();
    for &n in &all {
        if let Some(p) = place(g, n, usual) {
            *size.entry(p).or_default() += 1;
        }
    }
    let first = closest(g, changed, usual, &by);
    // Many files of tests that only start the program: one command for all of them.
    let mut many: BTreeMap<(usize, Vec<String>), Vec<Place>> = BTreeMap::new();
    for (p, _) in by.iter().filter(|(p, v)| p.target.starts_with(" --test ") && v.iter().all(|t| t.program)) {
        many.entry((p.package, p.features.clone())).or_default().push(p.clone());
    }
    for ((package, features), places) in many.into_iter().filter(|(_, v)| v.len() > TARGETS) {
        let v: Vec<Test> = places.iter().flat_map(|p| by.remove(p).unwrap_or_default()).collect();
        by.insert(Place { package, target: " --test '*'".into(), features }, v);
    }
    let mut runs: Vec<Run> = by.into_iter().map(|(p, mut v)| {
        v.sort_by_key(|t| (t.program, t.ignored, t.sure, far(t), t.node));
        Run { command: command(g, usual, &p, &v, size.get(&p).copied().unwrap_or(usize::MAX)), tests: v }
    }).collect();
    runs.sort_by_key(|r| (r.tests[0].program, r.tests[0].sure, far(&r.tests[0])));
    Proof { total: all.len(), runs, first, untested }
}

/// Names that say nothing of what the code is about.
const PLAIN: [&str; 22] = ["src", "lib", "main", "mod", "crates", "test", "tests", "run", "new", "get", "set", "read", "write", "find", "name", "from", "into", "default", "with", "and", "the", "for"];

/// The tests that start the program and share a word of their file or name with the changed files and functions:
/// `tests/cart.rs` for `src/cart.rs`. A guess at where to begin, so only made when there are many.
fn closest(g: &Graph, changed: &[u32], usual: &Usual, by: &BTreeMap<Place, Vec<Test>>) -> Option<Run> {
    if by.values().flatten().filter(|t| t.program).count() <= NAMES {
        return None;
    }
    let words = |s: &str| s.split(|c: char| !c.is_alphanumeric()).map(str::to_lowercase).filter(|w| w.len() > 2 && !PLAIN.contains(&w.as_str())).collect::<BTreeSet<_>>();
    let about: BTreeSet<String> = changed.iter().filter(|&&n| !is_test(g, n)).flat_map(|&n| words(&format!("{} {}", g.names.file(n).trim_end_matches(".rs"), g.names.decl(n).name))).collect();
    let near = |t: &Test| !words(&format!("{} {}", g.names.file(t.node).trim_end_matches(".rs"), t.name.as_deref().unwrap_or_default())).is_disjoint(&about);
    type Picked<'a> = (Vec<&'a str>, Vec<Test>);
    let mut picked: BTreeMap<(usize, &Vec<String>), Picked> = BTreeMap::new();
    for (p, v) in by.iter().filter(|(p, _)| p.target.starts_with(" --test ")) {
        let v: Vec<Test> = v.iter().filter(|t| t.program && near(t)).cloned().collect();
        if !v.is_empty() {
            let e = picked.entry((p.package, &p.features)).or_default();
            e.0.push(&p.target);
            e.1.extend(v);
        }
    }
    let ((package, features), (targets, tests)) = picked.into_iter().max_by_key(|(_, (_, v))| v.len())?;
    if targets.len() > TARGETS {
        return None;
    }
    let p = Place { package, target: targets.concat(), features: features.clone() };
    Some(Run { command: command(g, usual, &p, &tests, usize::MAX), tests })
}

/// A function that `cargo test` runs, also one that a macro of the repo writes: `rgtest!(name, ..)`.
fn is_test(g: &Graph, n: u32) -> bool {
    let d = g.names.decl(n);
    match d.what {
        Some(What::Fn) => d.test,
        Some(What::Made) => d.test || g.uses_of(n).iter().any(|u| g.names.decl(u.to).what == Some(What::Macro) && g.names.decl(u.to).test),
        _ => false,
    }
}

/// `money::tests::rounds`: the path inside its crate.
fn name(g: &Graph, n: u32) -> Option<String> {
    let d = g.names.decl(n);
    let full = g.full(n);
    let path = full.split_once("::").map(|(_, p)| p.to_string())?;
    match d.what {
        Some(What::Made) => {
            let made = d.makes.clone()?;
            Some(path.rsplit_once("::").map_or(made.clone(), |(m, _)| format!("{m}::{made}")))
        }
        _ => Some(path),
    }
}

fn place(g: &Graph, n: u32, usual: &Usual) -> Option<Place> {
    let names = &g.names;
    names.of_file[names.node_file[n as usize] as usize].iter().find_map(|&m| {
        let k = &names.crates[names.modules[m].krate];
        let t = &g.ws.packages[k.package].targets[k.target];
        let target = match t.kind {
            Kind::Lib => " --lib".to_string(),
            Kind::Bin => format!(" --bin {}", t.name),
            Kind::Test => format!(" --test {}", t.name),
            Kind::Example => format!(" --example {}", t.name),
            Kind::Bench => format!(" --bench {}", t.name),
            Kind::Build => return None,
        };
        // On another platform there is nothing to run here.
        Some(Place { package: k.package, target, features: usual.features(g, n)? })
    })
}

fn command(g: &Graph, usual: &Usual, p: &Place, tests: &[Test], size: usize) -> String {
    let pkg = &g.ws.packages[p.package];
    let mut c = "cargo test".to_string();
    let from = if usual.dir.is_empty() || pkg.workspace != usual.dir { &pkg.workspace } else { &usual.dir };
    if !from.is_empty() {
        c += &format!(" --manifest-path {from}/Cargo.toml");
    }
    if g.ws.packages.iter().filter(|o| o.workspace == pkg.workspace).count() > 1 {
        c += &format!(" -p {}", pkg.name);
    }
    if !p.features.is_empty() {
        c += &format!(" --features {}", p.features.join(","));
    }
    c += &p.target;
    let names: Option<Vec<&str>> = tests.iter().map(|t| t.name.as_deref()).collect();
    let Some(names) = names.filter(|v| v.len() < size && !p.target.ends_with("'*'")) else { return c };
    if names.len() <= NAMES {
        return format!("{c} -- --exact {}", names.join(" "));
    }
    let modules: BTreeSet<&str> = names.iter().map(|n| n.rsplit_once("::").map_or("", |(m, _)| m)).collect();
    if modules.contains("") || modules.len() > NAMES {
        return c;
    }
    format!("{c} -- {}", modules.iter().map(|m| format!("{m}::")).collect::<Vec<_>>().join(" "))
}

impl<'g> Starts<'g> {
    fn read(g: &'g Graph, tests: &[u32]) -> Starts<'g> {
        let mut by = HashMap::new();
        let mut from: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
        for (n, p) in &g.programs {
            from.entry(p).or_default().push(*n);
        }
        let mut words: HashMap<u32, Vec<&str>> = HashMap::new();
        for (n, w) in g.words.iter().filter(|_| !from.is_empty()) {
            words.entry(*n).or_default().push(w);
        }
        let mut calls: HashMap<u32, Vec<&Given>> = HashMap::new();
        for c in g.given.iter().filter(|c| !from.is_empty() && !c.words.is_empty()) {
            calls.entry(c.from).or_default().push(c);
        }
        for (program, nodes) in from {
            let above = g.reach(&nodes).steps;
            let said = |start: u32, own: bool| {
                let (mut seen, mut todo, mut said) = (HashSet::from([start]), vec![start], HashSet::new());
                while let Some(n) = todo.pop() {
                    if own || n != start {
                        said.extend(words.get(&n).into_iter().flatten().copied());
                    }
                    todo.extend(g.uses_of(n).iter().map(|u| u.to).filter(|n| above.contains_key(n) && seen.insert(*n)));
                }
                said
            };
            let found = tests.iter().filter(|t| above.contains_key(t)).map(|&t| {
                // Each call of a helper that starts the program is a command of its own.
                let of = calls.get(&t).into_iter().flatten().filter(|c| above.contains_key(&c.to));
                let around = said(t, false);
                let mut starts: Vec<Start> = of.map(|c| {
                    let given: Vec<&str> = c.words.iter().map(String::as_str).collect();
                    Start { all: around.iter().copied().chain(given.iter().copied()).collect(), given }
                }).collect();
                if starts.is_empty() {
                    let all = said(t, true);
                    starts.push(Start { given: all.iter().copied().collect(), all });
                }
                (t, starts)
            }).collect();
            by.insert(program, found);
        }
        Starts { g, by }
    }

    /// The tests that start a program with a command that runs the change.
    fn of(&self, changed: &[u32], r: &Reach) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        if self.by.is_empty() {
            return out;
        }
        for c in entries::commands(self.g, changed, r) {
            for (t, starts) in self.by.get(c.program.as_str()).into_iter().flatten() {
                if starts.iter().any(|s| gives(s, &c.under)) {
                    out.insert(*t);
                }
            }
        }
        out
    }
}

/// Whether these words hold a command: `report --dry-run`. A value alone (`<FILE>`) is one when no flag is given.
fn gives(s: &Start, command: &str) -> bool {
    let (values, words): (Vec<&str>, Vec<&str>) = command.split_whitespace().partition(|w| w.starts_with('<'));
    if words.is_empty() && !values.is_empty() {
        return !s.given.is_empty() && !s.given.iter().any(|w| w.starts_with("--"));
    }
    words.iter().all(|w| s.all.contains(w) || s.all.iter().any(|s| s.strip_prefix(w).is_some_and(|r| r.starts_with('='))))
}

fn untested(g: &Graph, changed: &[u32], tests: &BTreeMap<u32, Test>, starts: &Starts) -> Vec<u32> {
    // Down from the tests that call code: everything they can run.
    let mut run: HashSet<u32> = tests.values().filter(|t| !t.program).map(|t| t.node).collect();
    let mut todo: Vec<u32> = run.iter().copied().collect();
    while let Some(n) = todo.pop() {
        todo.extend(g.uses_of(n).iter().map(|u| u.to).filter(|&n| run.insert(n)));
    }
    let left: Vec<u32> = changed.iter().copied().filter(|&n| {
        let d = g.names.decl(n);
        d.what == Some(What::Fn) && (d.in_trait.is_none() || d.default) && !run.contains(&n) && !super::data::only_tests(g, n)
    }).collect();
    left.into_iter().enumerate().filter(|&(i, n)| i >= EACH || starts.of(&[n], &g.reach(&[n])).is_empty()).map(|(_, n)| n).collect()
}
