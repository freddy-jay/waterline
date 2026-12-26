//! Which tests run a change: those that call it, and those that start a program whose command reaches it. Then the
//! shortest commands that run them, and what in the change no test runs.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use rustc_hash::FxHashSet;

use super::ask::{self, Asked, Start, Within};
use super::body::{Given, Sure};
use super::builds::Usual;
use super::graph::{Graph, Reach};
use super::read::What;
use super::record::Known;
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
    /// It ran the change when `waterline record` ran it.
    pub ran: bool,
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
/// The same when a record picked them: a module would add those it left out.
const PICKED: usize = 40;
/// Commands for tests that start the program. With more, one command for all integration tests of the package.
const TARGETS: usize = 6;

/// Where a test is: the package, the part of the cargo command that picks its target, and the features it needs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Place {
    package: usize,
    target: String,
    features: Vec<String>,
}

/// The tests that start a program, each with the declarations its words can lead to.
struct Starts {
    /// By declaration: the starts that can run it, a bit each.
    by: Vec<Vec<u64>>,
    /// By start: the test.
    test: Vec<u32>,
}

pub fn find(g: &Graph, changed: &[u32], r: &Reach, usual: &Usual, known: Option<&Known>) -> Proof {
    let all: Vec<u32> = (0..g.names.node_file.len() as u32).filter(|&n| is_test(g, n)).collect();
    let starts = Starts::read(g, &all);
    // A trait can lead to code that the test's package does not know, so cannot run.
    let of: BTreeSet<usize> = changed.iter().filter_map(|&n| g.package(n)).collect();
    let knows = |n: u32| g.package(n).is_some_and(|p| of.iter().any(|c| g.names.sees[p].contains(c)));
    let mut tests: BTreeMap<u32, Test> = BTreeMap::new();
    let test = |n: u32, program: bool, sure: Sure| Test { node: n, name: name(g, n), program, sure, ignored: g.names.decl(n).ignored, ran: known.is_some_and(|k| k.ran(n)) };
    for &n in all.iter().filter(|&&n| r.steps.contains_key(&n) && knows(n)) {
        tests.insert(n, test(n, false, r.sure[&n]));
    }
    for n in starts.of(changed) {
        tests.entry(n).or_insert_with(|| test(n, true, Sure::Inferred));
    }
    let mut idle = BTreeSet::new();
    if let Some(k) = known {
        // What the record cannot speak about is asked of the source, as without one.
        let (calls, program) = if k.open.is_empty() { Default::default() } else { (g.reach(&k.open).steps, starts.of(&k.open)) };
        let open = |t: u32| calls.contains_key(&t) || program.contains(&t);
        tests.retain(|&n, _| !k.is_out(n, open));
        for &n in all.iter().filter(|&&n| k.ran(n)) {
            tests.entry(n).or_insert_with(|| test(n, starts.test.contains(&n), Sure::Inferred));
        }
        let rest: BTreeMap<u32, Test> = tests.iter().filter(|(n, _)| k.is_unsure(**n) || open(**n)).map(|(n, t)| (*n, t.clone())).collect();
        idle = untested(g, &k.idle.iter().copied().collect::<Vec<_>>(), &rest, |n| starts.of(&[n]).iter().any(|t| rest.contains_key(t))).into_iter().collect();
    }
    let untested: Vec<u32> = untested(g, changed, &tests, |n| !starts.of(&[n]).is_empty()).into_iter().filter(|n| known.is_none_or(|k| k.open.contains(n) || k.idle.contains(n))).chain(idle).collect::<BTreeSet<_>>().into_iter().collect();
    let mut size: HashMap<Place, usize> = HashMap::default();
    for &n in &all {
        if let Some(p) = place(g, n, usual) {
            *size.entry(p).or_default() += 1;
        }
    }
    let far = |t: &Test| r.far.get(&t.node).copied().unwrap_or(u32::MAX);
    // Those a record saw run it come first, in commands of their own.
    let (ran, can): (Vec<Test>, Vec<Test>) = tests.into_values().partition(|t| t.ran);
    let by = places(g, usual, can);
    // A record leaves no need to guess where to begin.
    let first = if known.is_some() { None } else { closest(g, changed, usual, &by) };
    let mut runs = commands(g, usual, together(places(g, usual, ran), &mut size), &size, PICKED, &far);
    runs.extend(commands(g, usual, by, &size, NAMES, &far));
    Proof { total: all.len(), runs, first, untested }
}

/// The tests by the command that runs them.
fn places(g: &Graph, usual: &Usual, tests: Vec<Test>) -> BTreeMap<Place, Vec<Test>> {
    let mut by: BTreeMap<Place, Vec<Test>> = BTreeMap::new();
    for t in tests {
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
    by
}

/// One command for the integration tests of a package that a record picked: it names every file.
fn together(by: BTreeMap<Place, Vec<Test>>, size: &mut HashMap<Place, usize>) -> BTreeMap<Place, Vec<Test>> {
    let mut out: BTreeMap<Place, Vec<Test>> = BTreeMap::new();
    // Their files, how many tests those have, and the picked ones.
    type Files = (String, usize, Vec<Test>);
    let mut files: BTreeMap<(usize, Vec<String>), Files> = BTreeMap::new();
    for (p, v) in by {
        if p.target.starts_with(" --test ") {
            let e = files.entry((p.package, p.features.clone())).or_default();
            e.0.push_str(&p.target);
            e.1 += size.get(&p).copied().unwrap_or(usize::MAX / 2);
            e.2.extend(v);
        } else {
            out.insert(p, v);
        }
    }
    for ((package, features), (target, n, v)) in files {
        let p = Place { package, target, features };
        size.insert(p.clone(), n);
        out.insert(p, v);
    }
    out
}

fn commands(g: &Graph, usual: &Usual, mut by: BTreeMap<Place, Vec<Test>>, size: &HashMap<Place, usize>, most: usize, far: &dyn Fn(&Test) -> u32) -> Vec<Run> {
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
        Run { command: command(g, usual, &p, &v, size.get(&p).copied().unwrap_or(usize::MAX), most), tests: v }
    }).collect();
    runs.sort_by_key(|r| (r.tests[0].program, r.tests[0].sure, far(&r.tests[0])));
    runs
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
    let ((package, features), (mut targets, mut tests)) = picked.into_iter().max_by_key(|(_, (_, v))| v.len())?;
    if targets.len() > TARGETS {
        // The files named after the change, then those with the most tests that are.
        let of = |t: &Test| place(g, t.node, usual).map(|p| p.target);
        let mut size: HashMap<String, usize> = HashMap::default();
        tests.iter().filter_map(of).for_each(|t| *size.entry(t).or_default() += 1);
        targets.sort_by_key(|t| (words(t).is_disjoint(&about), std::cmp::Reverse(size.get(*t).copied().unwrap_or(0))));
        targets.truncate(TARGETS);
        targets.sort_unstable();
        tests.retain(|t| of(t).is_some_and(|p| targets.contains(&p.as_str())));
    }
    let p = Place { package, target: targets.concat(), features: features.clone() };
    Some(Run { command: command(g, usual, &p, &tests, usize::MAX, NAMES), tests })
}

/// A function that `cargo test` runs, also one that a macro of the repo writes: `rgtest!(name, ..)`.
pub fn is_test(g: &Graph, n: u32) -> bool {
    let d = g.names.decl(n);
    match d.what {
        Some(What::Fn) => d.test,
        Some(What::Made) => d.test || g.uses_of(n).iter().any(|u| g.names.decl(u.to).what == Some(What::Macro) && g.names.decl(u.to).test),
        _ => false,
    }
}

/// `money::tests::rounds`: the path inside its crate.
pub fn name(g: &Graph, n: u32) -> Option<String> {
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

fn command(g: &Graph, usual: &Usual, p: &Place, tests: &[Test], size: usize, most: usize) -> String {
    let pkg = &g.ws.packages[p.package];
    let mut c = format!("cargo test{}", usual.profile);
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
    if names.len() <= most {
        return format!("{c} -- --exact {}", names.join(" "));
    }
    let modules: BTreeSet<&str> = names.iter().map(|n| n.rsplit_once("::").map_or("", |(m, _)| m)).collect();
    if modules.contains("") || modules.len() > NAMES {
        return c;
    }
    format!("{c} -- {}", modules.iter().map(|m| format!("{m}::")).collect::<Vec<_>>().join(" "))
}

impl Starts {
    fn read<'g>(g: &'g Graph, tests: &[u32]) -> Starts {
        let mut from: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
        for (n, p) in &g.programs {
            from.entry(p).or_default().push(*n);
        }
        let mut out = Starts { by: Vec::new(), test: Vec::new() };
        if from.is_empty() {
            return out;
        }
        let mut words: HashMap<u32, Vec<&str>> = HashMap::default();
        for (n, w) in &g.words {
            words.entry(*n).or_default().push(w);
        }
        let mut calls: HashMap<u32, Vec<&'g Given>> = HashMap::default();
        for c in &g.given {
            calls.entry(c.from).or_default().push(c);
        }
        // Tests that read their cases from a file.
        let reads: HashSet<u32> = g.io.iter().filter(|i| !i.save).map(|i| i.from).collect();
        let (switches, subcommands) = (ask::switches(&g.names), ask::subcommands(&g.names));
        let (mut starts, mut of) = (Vec::new(), Vec::new());
        for (program, nodes) in from {
            let Some(main) = main_of(g, program) else { continue };
            let above = g.reach(&nodes).steps;
            let gives_value = |c: &Given| ask::holds_value(&c.list, &switches, &subcommands);
            // What the helpers on the way write.
            let on_the_way = |t: u32| {
                let (mut seen, mut todo, mut said) = (HashSet::from_iter([t]), vec![t], FxHashSet::default());
                while let Some(n) = todo.pop() {
                    if n != t {
                        said.extend(words.get(&n).into_iter().flatten().copied());
                    }
                    todo.extend(g.uses_of(n).iter().map(|u| u.to).filter(|n| above.contains_key(n) && seen.insert(*n)));
                }
                said
            };
            // A helper that makes one call on the way always gives the words of that call.
            let always = |s: &mut Start<'g>, plain: bool, mut at: u32| {
                let mut seen = HashSet::default();
                while seen.insert(at) && !nodes.contains(&at) {
                    // A file that several test crates load is read once for each.
                    let mut on = calls.get(&at).into_iter().flatten().filter(|c| above.contains_key(&c.to));
                    let Some(c) = on.next() else { break };
                    if !on.all(|o| (o.to, &o.words, &o.list) == (c.to, &c.words, &c.list)) {
                        break;
                    }
                    s.add(c.words.iter().map(String::as_str).filter(|w| w.starts_with('-')), true);
                    // What the test gives it can be a flag, which is no value.
                    s.value |= plain && gives_value(c);
                    at = c.to;
                }
            };
            let first = starts.len();
            for &t in tests.iter().filter(|t| above.contains_key(t)) {
                // Each call of a helper that starts the program is a command of its own.
                let mut helpers = Start::default();
                helpers.add(on_the_way(t).into_iter(), false);
                let around = helpers.all;
                // Those the test writes elsewhere, in constants too, for words that are in a variable.
                let own = || std::iter::once(t).chain(g.uses_of(t).iter().map(|u| u.to).filter(|&n| matches!(g.names.decl(n).what, Some(What::Const | What::Static)))).filter_map(|n| words.get(&n)).flatten().copied();
                let before = starts.len();
                for c in calls.get(&t).into_iter().flatten().filter(|c| above.contains_key(&c.to)) {
                    let mut s = Start { all: around.clone(), more: (c.more || c.loose) && reads.contains(&t), value: gives_value(c), ..Start::default() };
                    s.add(c.words.iter().map(String::as_str), true);
                    always(&mut s, !c.loose && !c.words.iter().any(|w| w.starts_with('-')), c.to);
                    s.add(c.list.iter().map(String::as_str), false);
                    if c.more || c.loose {
                        s.add(own(), false);
                    }
                    starts.push(s);
                }
                // It can also start the program itself, or hand a helper on: `runs.map(shop)`.
                let handed = |n: u32| matches!(g.names.decl(n).what, Some(What::Fn | What::Macro)) && above.contains_key(&n) && !calls.get(&t).is_some_and(|v| v.iter().any(|c| c.to == n));
                if starts.len() == before || nodes.contains(&t) || g.uses_of(t).iter().any(|u| handed(u.to)) {
                    let mut s = Start { more: reads.contains(&t), all: around, ..Start::default() };
                    s.add(own(), false);
                    starts.push(s);
                }
                out.test.resize(starts.len(), t);
            }
            of.push((main, first..starts.len()));
        }
        out.by = run_by(g, &starts, &of);
        out
    }

    /// The tests that start a program with words that can run one of these.
    fn of(&self, changed: &[u32]) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        for v in changed.iter().filter_map(|&n| self.by.get(n as usize)) {
            for (i, bits) in v.iter().enumerate() {
                out.extend((0..64).filter(|b| bits >> b & 1 == 1).map(|b| self.test[i * 64 + b]));
            }
        }
        out
    }
}

fn main_of(g: &Graph, program: &str) -> Option<u32> {
    g.names.crates.iter().find_map(|k| {
        let t = &g.ws.packages[k.package].targets[k.target];
        (matches!(t.kind, Kind::Bin | Kind::Example) && t.name == program).then(|| g.names.modules[k.root].decls.get("main")?.first().copied()).flatten()
    })
}

/// The starts that can fulfil a condition: with a value typed, and without.
type Fulfil = [Vec<u64>; 2];

fn fulfil<'c>(g: &Graph, starts: &[Start], w: &Within, known: &'c mut HashMap<*const Within, Fulfil>) -> &'c Fulfil {
    let key = std::ptr::from_ref(w);
    if !known.contains_key(&key) {
        let around = w.around.as_ref().map(|a| fulfil(g, starts, a, known).clone());
        let mut v = [vec![0u64; starts.len().div_ceil(64)], vec![0u64; starts.len().div_ceil(64)]];
        for (i, s) in starts.iter().enumerate() {
            let (at, bit) = (i / 64, 1u64 << (i % 64));
            let open = |k: usize| around.as_ref().is_none_or(|a| a[k][at] & bit != 0);
            let open = [open(0), open(1)];
            if open == [false; 2] {
                continue;
            }
            for (k, can) in g.asks.can(&w.ask, s).into_iter().enumerate() {
                if can && open[k] {
                    v[k][at] |= bit;
                }
            }
        }
        known.insert(key, v);
    }
    &known[&key]
}

/// By declaration: the starts that can run it. Down from each `main`, past every condition that the words of a start
/// can fulfil.
fn run_by(g: &Graph, starts: &[Start], of: &[(u32, std::ops::Range<usize>)]) -> Vec<Vec<u64>> {
    let size = starts.len().div_ceil(64);
    let mut asked: HashMap<u32, Vec<&Asked>> = HashMap::default();
    for a in &g.asked {
        asked.entry(a.from).or_default().push(a);
    }
    // The uses of one part share one condition.
    let mut can: HashMap<*const Within, Fulfil> = HashMap::default();
    let mut by: Vec<Vec<u64>> = vec![Vec::new(); g.names.node_file.len()];
    for (main, range) in of {
        let mut all = vec![0u64; size];
        range.clone().for_each(|i| all[i / 64] |= 1 << (i % 64));
        let sees = g.package(*main).map(|p| &g.names.sees[p]);
        let mut todo = std::collections::VecDeque::from([*main]);
        let add = |to: u32, bits: &[u64], by: &mut Vec<Vec<u64>>| {
            let had = &mut by[to as usize];
            had.resize(size, 0);
            let mut new = false;
            for (h, b) in had.iter_mut().zip(bits) {
                new |= b & !*h != 0;
                *h |= b;
            }
            new
        };
        add(*main, &all, &mut by);
        while let Some(n) = todo.pop_front() {
            let here: Vec<u64> = by[n as usize].iter().zip(&all).map(|(a, b)| a & b).collect();
            let parts = asked.get(&n);
            // A use that no condition is noted for: through a trait, or in a function without any.
            let plain = g.uses_of(n).iter().filter(|u| parts.is_none_or(|v| !v.iter().any(|a| a.to == u.to))).map(|u| (u.to, None));
            for (to, when) in plain.chain(parts.into_iter().flatten().map(|a| (a.to, a.when.as_ref()))) {
                if sees.is_some_and(|s| g.package(to).is_some_and(|p| !s.contains(&p))) {
                    continue;
                }
                let new = match when {
                    None => add(to, &here, &mut by),
                    Some(w) => {
                        let [with, without] = fulfil(g, starts, w, &mut can);
                        let bits: Vec<u64> = here.iter().zip(with.iter().zip(without)).map(|(h, (a, b))| h & (a | b)).collect();
                        add(to, &bits, &mut by)
                    }
                };
                if new {
                    todo.push_back(to);
                }
            }
        }
    }
    by
}

/// `starts`: whether a test starts a program that can run it.
fn untested(g: &Graph, changed: &[u32], tests: &BTreeMap<u32, Test>, starts: impl Fn(u32) -> bool) -> Vec<u32> {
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
    left.into_iter().filter(|&n| !starts(n)).collect()
}
