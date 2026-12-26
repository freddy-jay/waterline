//! Which command of the repo writes a saved file, and which to run before the tests, so that the files they compare with
//! are written by the changed code.

use std::collections::{BTreeMap, BTreeSet};
use rayon::prelude::*;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use super::builds::Usual;
use super::body::join;
use super::data::{Saved, Way};
use super::entries::Programs;
use super::graph::Graph;
use super::inputs;
use super::workspace::Kind;

/// A command that writes a file: `shop cart`, and how to run it here: `cargo run -- cart`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Writer {
    pub name: String,
    pub run: String,
    /// The words after the program: `cart`.
    words: String,
    main: u32,
}

/// A command to run before the tests, and the files of the repo that it writes again.
#[derive(Debug, PartialEq, Eq)]
pub struct Again {
    pub run: String,
    pub files: Vec<String>,
}

#[derive(Default)]
pub struct Writers {
    /// By saved file, in the order given.
    pub of: Vec<Vec<Writer>>,
    pub again: Vec<Again>,
}

pub fn find(g: &Graph, root: &Path, usual: &Usual, saved: &[Saved]) -> Writers {
    let files = || saved.iter().filter(|s| s.what == "file");
    let tops: BTreeSet<u32> = files().flat_map(|s| s.ways.iter().chain(&s.readers)).map(|w| w.top).collect();
    if tops.is_empty() {
        return Writers { of: vec![Vec::new(); saved.len()], again: Vec::new() };
    }
    let programs = Programs::new(g);
    let commands: HashMap<u32, _> = tops.into_par_iter().map(|t| (t, programs.commands(&[t], &g.reach(&[t])))).collect();
    let writers = |w: &Way| -> Vec<Writer> {
        let mut out = Vec::new();
        for c in commands.get(&w.top).into_iter().flatten() {
            let had: Vec<String> = Some(c.words.clone()).filter(|w| !w.is_empty()).into_iter().collect();
            let words = join(&had, w.under.clone());
            let t = &g.ws.packages[c.package].targets[c.target];
            let mut features: BTreeSet<String> = t.required.iter().cloned().collect();
            // Only another platform has it.
            let Some(more) = usual.features(g, w.top) else { continue };
            let from = g.package(w.top).filter(|p| *p != c.package).map_or(String::new(), |p| format!("{}/", g.ws.packages[p].name));
            features.extend(more.iter().map(|f| format!("{from}{f}")));
            let start = start(g, usual, c.package, c.target, &features);
            let program = c.name(g);
            let program = program.strip_suffix(&c.words).unwrap_or(&program).trim_end();
            for words in if words.is_empty() { vec![String::new()] } else { words } {
                let (gap, dashes) = if words.is_empty() { ("", "") } else { (" ", " -- ") };
                out.push(Writer { name: format!("{program}{gap}{words}"), run: format!("{start}{dashes}{words}"), words, main: c.node });
            }
        }
        out
    };
    let ways: Vec<Vec<(&Way, Vec<Writer>)>> = saved.iter().map(|s| s.ways.iter().map(|w| (w, if s.what == "file" { writers(w) } else { Vec::new() })).collect()).collect();
    let of = ways.iter().map(|v| v.iter().flat_map(|(_, w)| w).cloned().collect::<BTreeSet<_>>().into_iter().collect()).collect();
    let again = if ways.iter().flatten().any(|(_, w)| !w.is_empty()) { again(g, root, ways.iter().flatten()) } else { Vec::new() };
    if again.len() < 2 {
        return Writers { of, again };
    }
    // Who writes a file, and who reads it.
    let runs = |v: &[Way]| v.iter().flat_map(&writers).map(|w| w.run).collect::<BTreeSet<String>>();
    let links: Vec<(BTreeSet<String>, BTreeSet<String>)> = files().filter(|s| !s.readers.is_empty()).map(|s| (runs(&s.ways), runs(&s.readers))).collect();
    let again = in_order(again, |a, b| links.iter().any(|(write, read)| write.contains(&a.run) && read.contains(&b.run)));
    Writers { of, again }
}

/// Each command after those that write what it reads: `before(a, b)`. Two that read from each other stay as they came.
fn in_order(mut left: Vec<Again>, before: impl Fn(&Again, &Again) -> bool) -> Vec<Again> {
    let mut out = Vec::new();
    while !left.is_empty() {
        let next = (0..left.len()).find(|&i| !(0..left.len()).any(|j| j != i && before(&left[j], &left[i]))).unwrap_or(0);
        out.push(left.remove(next));
    }
    out
}

/// What writes each file of the repo again. A file that many commands write is left to the one that runs the least code.
fn again<'a>(g: &Graph, root: &Path, ways: impl Iterator<Item = &'a (&'a Way, Vec<Writer>)>) -> Vec<Again> {
    let mut paths: BTreeMap<(&str, &str), BTreeSet<&Writer>> = BTreeMap::new();
    for (way, writers) in ways.filter(|(way, w)| !w.is_empty() && inputs::is_anchored(&way.path)) {
        let dir = g.package(way.top).map_or("", |p| g.ws.packages[p].dir.as_str());
        paths.entry((&way.path, dir)).or_default().extend(writers);
    }
    if paths.is_empty() {
        return Vec::new();
    }
    let tracked = crate::diff::git(root, &["-c", "core.quotePath=false", "ls-files"]).unwrap_or_default();
    let mut by: BTreeMap<&str, BTreeSet<&Writer>> = BTreeMap::new();
    for ((path, dir), writers) in paths {
        for file in tracked.lines().filter(|f| inputs::is_file(path, dir, f)) {
            by.entry(file).or_default().extend(&writers);
        }
    }
    // Only a choice needs the sizes.
    let size: BTreeMap<&str, usize> = by.values().filter(|v| v.len() > 1).flatten().map(|w| (w.run.as_str(), w)).collect::<BTreeMap<_, _>>().into_iter().map(|(run, w)| (run, size(g, w))).collect();
    pick(&by.into_iter().map(|(f, v)| (f, v.into_iter().map(|w| w.run.as_str()).collect())).collect(), &size)
}

/// How many declarations a command uses, on the way down from where its words are asked for.
fn size(g: &Graph, w: &Writer) -> usize {
    let of = g.arms.iter().filter(|a| g.package(a.from) == g.package(w.main) && !a.under.is_empty() && (w.words == a.under || w.words.ends_with(&format!(" {}", a.under)))).map(|a| a.to);
    let mut todo: Vec<u32> = of.collect();
    if todo.is_empty() {
        todo.push(w.main);
    }
    let mut seen: HashSet<u32> = todo.iter().copied().collect();
    while let Some(n) = todo.pop() {
        todo.extend(g.uses_of(n).iter().map(|u| u.to).filter(|&n| seen.insert(n)));
    }
    seen.len()
}

fn pick(by: &BTreeMap<&str, BTreeSet<&str>>, size: &BTreeMap<&str, usize>) -> Vec<Again> {
    let mut out: Vec<Again> = Vec::new();
    // Files that only one command writes first: that command may write others too.
    let mut files: Vec<_> = by.iter().collect();
    files.sort_by_key(|(_, runs)| runs.len());
    for (file, runs) in files {
        if let Some(a) = out.iter_mut().find(|a| runs.contains(a.run.as_str())) {
            a.files.push(file.to_string());
        } else if let Some(run) = runs.iter().min_by_key(|r| (size.get(*r), r.len(), **r)) {
            out.push(Again { run: run.to_string(), files: vec![file.to_string()] });
        }
    }
    out.iter_mut().for_each(|a| a.files.sort_unstable());
    out.sort_by(|a, b| a.files.cmp(&b.files));
    out
}

/// `cargo run`, with what it takes to pick this program.
fn start(g: &Graph, usual: &Usual, package: usize, target: usize, features: &BTreeSet<String>) -> String {
    let (p, ws) = (&g.ws.packages[package], &g.ws.packages);
    let t = &p.targets[target];
    let mut c = format!("cargo run{}", usual.profile);
    if !p.workspace.is_empty() && p.workspace != usual.dir {
        c += &format!(" --manifest-path {}/Cargo.toml", p.workspace);
    }
    if ws.iter().filter(|o| o.workspace == p.workspace).count() > 1 {
        c += &format!(" -p {}", p.name);
    }
    if !features.is_empty() {
        c += &format!(" --features {}", features.iter().map(String::as_str).collect::<Vec<_>>().join(","));
    }
    match t.kind {
        Kind::Example => c += &format!(" --example {}", t.name),
        _ if p.targets.iter().filter(|t| t.kind == Kind::Bin).count() > 1 => c += &format!(" --bin {}", t.name),
        _ => {}
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_left_to_the_command_that_runs_the_least_code() {
        let by = BTreeMap::from([("cart.txt", BTreeSet::from(["all", "cart"])), ("orders.txt", BTreeSet::from(["all", "orders"])), ("stock.txt", BTreeSet::from(["orders"]))]);
        let runs: Vec<(String, Vec<String>)> = pick(&by, &BTreeMap::from([("all", 9), ("cart", 3), ("orders", 3)])).into_iter().map(|a| (a.run, a.files)).collect();
        assert_eq!(runs, [("cart".to_string(), vec!["cart.txt".to_string()]), ("orders".to_string(), vec!["orders.txt".to_string(), "stock.txt".to_string()])]);
    }

    #[test]
    fn a_command_comes_after_those_that_write_what_it_reads() {
        let order = |links: &[(&str, &str)]| {
            let v = ["bill", "cart", "orders", "stock"].map(|r| Again { run: r.into(), files: Vec::new() }).into();
            in_order(v, |a, b| links.contains(&(&a.run, &b.run))).into_iter().map(|a| a.run).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(order(&[]), "bill cart orders stock");
        assert_eq!(order(&[("orders", "bill"), ("stock", "orders")]), "cart stock orders bill");
        // No order is right for these two.
        assert_eq!(order(&[("orders", "bill"), ("bill", "orders")]), "cart stock bill orders");
    }
}
