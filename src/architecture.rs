//! `--architecture`: the graph seen through the feature map in `[features]`. Report only: dependencies between
//! features (value and type-only apart), the ones the map does not allow, imports that go around a feature's entry
//! files (`entries`), files no feature owns, and runtime import
//! cycles between files.

mod within;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use anyhow::{Context, Result, bail};
use waterline_core::TYPE_ONLY;
use serde_json::{Value, json};

use crate::compare::plural;
use crate::diff;
use crate::entries::{self, Bypass};
use crate::report::{self, Report};

pub use within::dir as within_dir;
use within::Limit;

/// The layer every feature may use, and that may use no feature.
pub const SHARED: &str = "shared";

/// One file-to-file dependency between two features: the first declaration pair that makes it.
struct Edge {
    from: u32,
    to: u32,
    /// Only type-only references.
    types: bool,
    /// The two files, which name the edge across graphs.
    files: (String, String),
    /// Not in the base (with --diff).
    new: bool,
}

struct Pair {
    from: usize,
    to: usize,
    allowed: bool,
    edges: Vec<Edge>,
}

pub struct Arch {
    features: Vec<(String, usize)>,
    files: usize,
    unowned: Vec<String>,
    pairs: Vec<Pair>,
    /// Imports between features that go around the entry files of the one they enter.
    bypasses: Vec<Bypass>,
    /// With --within: the directory everything here is below.
    limit: Option<Limit>,
    /// Each a set of files that import each other at runtime, with one shortest cycle through them.
    cycles: Vec<Cycle>,
    /// With --diff: the base and its merge base.
    base: Option<(String, String)>,
    /// Per source file: (file, feature, files it imports at runtime, files that import it at runtime).
    fan: Vec<(String, Option<usize>, usize, usize)>,
    unused: Unused,
}

/// Code nothing reaches from the app's entry points (every file under the routes directory, and the screens and
/// layouts). Candidates for review, never for automatic deletion.
struct Unused {
    entries: usize,
    /// (file, feature, why).
    files: Vec<(String, Option<usize>, Why)>,
    /// Declarations in used files that nothing references, not even their own file: (node, is a re-export, named
    /// in a test).
    decls: Vec<(u32, bool, bool)>,
    unresolved: usize,
    tests: usize,
}

#[derive(Clone, Copy)]
enum Why {
    /// No other file references it.
    NoIncoming,
    /// Only unused code references it (unused files, or unreached code in used files).
    Unreachable,
    /// A test file names it (tests are left out of the graph, so it may be used only by tests).
    TestOnly,
    /// In the app package but outside the source root of the routes: config, build plugins, scripts.
    Tooling,
    /// In a workspace package, not the app: code outside the graph (another app, a server) may use it.
    Package,
}

impl Why {
    fn key(self) -> &'static str {
        match self {
            Why::NoIncoming => "no_incoming",
            Why::Unreachable => "unreachable",
            Why::TestOnly => "test_only",
            Why::Tooling => "tooling",
            Why::Package => "package",
        }
    }
    fn text(self) -> &'static str {
        match self {
            Why::NoIncoming => "no file references it",
            Why::Unreachable => "only unused code references it",
            Why::TestOnly => "a test imports it",
            Why::Tooling => "tooling: config, plugin or script outside the app source",
            Why::Package => "in a shared package: code outside the graph may use it",
        }
    }
}

/// The module name a test would import a file by: its name without extensions, or its directory for an index.
fn module(f: &str) -> &str {
    let mut parts = f.rsplit('/');
    let stem = parts.next().unwrap_or(f).split('.').next().unwrap_or("");
    if stem == "index" { parts.next().unwrap_or(stem) } else { stem }
}

/// What the test files under the sources import: for each module an import path ends in (`../lib/format` gives
/// `format`), every word of the test files that import it; and how many test files. Test files are those the `ignore` globs that mention tests or specs
/// leave out of the graph (stories are not tests).
fn test_words(rep: &Report) -> (HashMap<String, HashSet<String>>, usize) {
    let cfg = rep.cfg;
    let none = || (HashMap::default(), 0);
    let mut ob = ignore::overrides::OverrideBuilder::new(&cfg.root);
    for g in cfg.ignore.iter().filter(|g| g.contains("test") || g.contains("spec")) {
        if ob.add(g).is_err() {
            return none();
        }
    }
    let Ok(tests) = ob.build() else { return none() };
    let (mut by_module, mut n): (HashMap<String, HashSet<String>>, usize) = (HashMap::default(), 0);
    for src in &cfg.sources {
        let walker = ignore::WalkBuilder::new(cfg.root.join(src))
            .filter_entry(|e| e.file_name() != "node_modules")
            .require_git(false)
            .build();
        for e in walker.flatten() {
            let p = e.path();
            if !e.file_type().is_some_and(|t| t.is_file())
                || !code(&p.to_string_lossy())
                || !tests.matched(p, false).is_whitelist()
            {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(p) else { continue };
            n += 1;
            let words: HashSet<&str> =
                text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).filter(|w| !w.is_empty()).collect();
            for q in text.split(['\'', '"', '`']).filter(|q| q.starts_with('.') || q.starts_with('@') || q.contains('/')) {
                if let Some(m) = q.rsplit('/').next().and_then(|m| m.split('.').next()).filter(|m| !m.is_empty()) {
                    by_module.entry(m.to_string()).or_default().extend(words.iter().map(|w| w.to_string()));
                }
            }
        }
    }
    (by_module, n)
}

fn unused(rep: &Report, own: &[Option<usize>]) -> Unused {
    let g = &rep.built.graph;
    let routes = if std::path::Path::new(&rep.cfg.routes).extension().is_some() {
        rep.cfg.routes.rsplit_once('/').map_or("", |(d, _)| d).to_string()
    } else {
        rep.cfg.routes.trim_end_matches('/').to_string()
    };
    let mut entry_file = vec![false; g.files.len()];
    for (i, f) in g.files.iter().enumerate() {
        entry_file[i] = !routes.is_empty() && f.starts_with(&format!("{routes}/")) && code(f);
    }
    for s in &g.screens {
        s.files.iter().for_each(|&f| entry_file[f as usize] = true);
    }
    for l in &g.layouts {
        entry_file[l.file as usize] = true;
    }
    let n = g.node_name.len();
    let mut seen = vec![false; n];
    let mut incoming = vec![0u32; n];
    let mut from_other_file = vec![false; g.files.len()];
    let mut q: Vec<u32> = (0..n as u32).filter(|&nd| entry_file[g.node_file[nd as usize] as usize]).collect();
    q.iter().for_each(|&nd| seen[nd as usize] = true);
    for nd in 0..n as u32 {
        for (to, _) in rep.engine.deps(nd) {
            incoming[to as usize] += 1;
            let (ff, tf) = (g.node_file[nd as usize], g.node_file[to as usize]);
            if ff != tf {
                from_other_file[tf as usize] = true;
            }
        }
    }
    let entries = entry_file.iter().filter(|e| **e).count();
    let mut used_file = vec![false; g.files.len()];
    // A side-effect import of a file with no top-level code loads the whole file: its declarations count as used, as
    // an entry file's do. Repeat until no used file loads a new one.
    let loads: Vec<(usize, usize)> =
        rep.built.loads.iter().map(|(a, b)| (rep.built.file_index[a] as usize, rep.built.file_index[b] as usize)).collect();
    loop {
        while let Some(nd) = q.pop() {
            for (to, _) in rep.engine.deps(nd) {
                if !seen[to as usize] {
                    seen[to as usize] = true;
                    q.push(to);
                }
            }
        }
        for nd in 0..n {
            if seen[nd] {
                used_file[g.node_file[nd] as usize] = true;
            }
        }
        let fresh: Vec<usize> = loads.iter().filter(|(a, b)| used_file[*a] && !entry_file[*b]).map(|(_, b)| *b).collect();
        if fresh.is_empty() {
            break;
        }
        for f in fresh {
            entry_file[f] = true;
            used_file[f] = true;
            for nd in 0..n as u32 {
                if g.node_file[nd as usize] as usize == f && !seen[nd as usize] {
                    seen[nd as usize] = true;
                    q.push(nd);
                }
            }
        }
    }
    let (tested, tests) = test_words(rep);
    // The source root: the directory that holds the routes (`src` in `src/app`).
    let src_root = routes.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
    let app = if rep.cfg.app.is_empty() { String::new() } else { format!("{}/", rep.cfg.app) };
    let files = (0..g.files.len())
        .filter(|&i| code(&g.files[i]) && !used_file[i])
        .map(|i| {
            let f = &g.files[i];
            let stem = module(f);
            let why = if !src_root.is_empty() && f.starts_with(&app) && !f.starts_with(&src_root) {
                Why::Tooling
            } else if !app.is_empty() && !f.starts_with(&app) {
                Why::Package
            } else if tested.contains_key(stem) {
                Why::TestOnly
            } else if from_other_file[i] {
                Why::Unreachable
            } else {
                Why::NoIncoming
            };
            (f.clone(), own[i], why)
        })
        .collect();
    let decls = (0..n as u32)
        .filter(|&nd| {
            let f = g.node_file[nd as usize] as usize;
            let name = g.node_name[nd as usize].as_str();
            // `declare global { ... }` augments types other files use without importing: never unused.
            used_file[f]
                && !entry_file[f]
                && incoming[nd as usize] == 0
                && name != waterline_core::INIT
                && name != waterline_core::WHOLE
                && name != "global"
        })
        // Named in a test that imports its file: a test of the same name elsewhere does not count.
        .map(|nd| {
            let file = &g.files[g.node_file[nd as usize] as usize];
            let named = tested.get(module(file)).is_some_and(|w| w.contains(&g.node_name[nd as usize]));
            (nd, rep.built.reexports.contains(&nd), named)
        })
        .collect();
    Unused { entries, files, decls, unresolved: rep.built.unresolved.len(), tests }
}

struct Cycle {
    files: BTreeSet<String>,
    path: Vec<String>,
    /// It closes only through a dynamic `import()`: no file in it waits for another to load.
    lazy: bool,
    /// No cycle in the base holds all its files (with --diff).
    new: bool,
}

/// A source file, not an asset (image, JSON) the graph also holds.
fn code(f: &str) -> bool {
    f.rsplit_once('.').is_some_and(|(_, x)| crate::resolve::CODE_EXT.contains(&x))
}

/// A SQL migration or test, in the graph with `[system]`.
fn sql(f: &str) -> bool {
    f.ends_with(".sql")
}

/// The feature that owns each file: a rule ending in `/` owns the directory, any other rule the one file.
fn owners(rep: &Report, strict: bool) -> Result<Vec<Option<usize>>> {
    let g = &rep.built.graph;
    let feats = &rep.cfg.features;
    if feats.is_empty() {
        bail!("--architecture needs a feature map: [features] in waterline.toml (see README)");
    }
    let mut own: Vec<Option<usize>> = vec![None; g.files.len()];
    let mut overlaps = Vec::new();
    let mut unused = Vec::new();
    for (fi, (_, rules)) in feats.iter().enumerate() {
        for r in rules {
            let mut hit = false;
            for (i, f) in g.files.iter().enumerate() {
                let m = if r.ends_with('/') { f.starts_with(r.as_str()) } else { f == r };
                if !m {
                    continue;
                }
                hit |= code(f);
                match own[i] {
                    Some(o) if o != fi => overlaps.push(format!("{f} ({} and {})", feats[o].0, feats[fi].0)),
                    _ => own[i] = Some(fi),
                }
            }
            if !hit {
                unused.push(format!("{} ({r})", feats[fi].0));
            }
        }
    }
    if strict && !overlaps.is_empty() {
        bail!("[features]: files owned by two features: {}", overlaps.join(", "));
    }
    if strict && !unused.is_empty() {
        bail!("[features]: rules that match no source file: {}", unused.join(", "));
    }
    Ok(own)
}

/// The report for one graph. `strict`: a rule that matches no file is an error (not for a base, which can predate
/// the files a rule names). `within`: only what is below that directory (from `within_dir`).
pub fn run(rep: &Report, strict: bool, within: Option<&str>) -> Result<Arch> {
    let g = &rep.built.graph;
    let own = owners(rep, strict)?;
    let feats = &rep.cfg.features;
    let shared = feats.iter().position(|(n, _)| n == SHARED);
    let allowed = |a: usize, b: usize| {
        Some(b) == shared
            || rep.cfg.allow.iter().any(|(f, to)| *f == feats[a].0 && to.contains(&feats[b].0))
    };
    // File edges: (from file, to file) -> first declaration pair, and whether every reference is type-only.
    let mut file_edges: BTreeMap<(u32, u32), Edge> = BTreeMap::new();
    for nd in 0..g.node_name.len() as u32 {
        let ff = g.node_file[nd as usize];
        for (to, fl) in rep.engine.deps(nd) {
            let tf = g.node_file[to as usize];
            if ff == tf {
                continue;
            }
            let types = fl & TYPE_ONLY != 0;
            let files = (g.files[ff as usize].clone(), g.files[tf as usize].clone());
            file_edges
                .entry((ff, tf))
                .and_modify(|e| {
                    if e.types && !types {
                        e.from = nd;
                        e.to = to;
                        e.types = false;
                    }
                })
                .or_insert(Edge { from: nd, to, types, files, new: false });
        }
    }
    // File pairs with a runtime import, and those where it is not a dynamic import(): the target loads with the
    // importer. With [system] the graph also holds SQL files and calls to endpoints. A migration that names another's
    // function, code that calls one and a request to an edge function are not imports: they stay out of the cycles
    // and fan counts, and in the feature pairs.
    let lazy: HashSet<(u32, u32)> = g.lazy.iter().copied().collect();
    let request = |e: &(u32, u32)| rep.built.system.as_ref().is_some_and(|s| s.requests.contains(e));
    let (mut runtime_pairs, mut eager_pairs) = (HashSet::default(), HashSet::default());
    for nd in 0..g.node_name.len() as u32 {
        let ff = g.node_file[nd as usize];
        if sql(&g.files[ff as usize]) {
            continue;
        }
        for (to, fl) in rep.engine.deps(nd) {
            let tf = g.node_file[to as usize];
            if ff == tf || fl & TYPE_ONLY != 0 || sql(&g.files[tf as usize]) || request(&(nd, to)) {
                continue;
            }
            runtime_pairs.insert((ff, tf));
            if !lazy.contains(&(nd, to)) {
                eager_pairs.insert((ff, tf));
            }
        }
    }
    let mut limit = within.map(Limit::new);
    let mut pairs: BTreeMap<(usize, usize), Vec<Edge>> = BTreeMap::new();
    let mut runtime: HashMap<u32, Vec<u32>> = HashMap::default();
    let mut eager: HashMap<u32, Vec<u32>> = HashMap::default();
    for ((ff, tf), e) in file_edges {
        if let Some(l) = &mut limit
            && !l.keeps(&g.files, ff, tf)
        {
            if l.crossed(&e.files.0, &e.files.1)
                && let (Some(a), Some(b)) = (own[ff as usize], own[tf as usize])
                && a != b
                && !allowed(a, b)
            {
                l.not_allowed += 1;
            }
            continue;
        }
        if runtime_pairs.contains(&(ff, tf)) {
            runtime.entry(ff).or_default().push(tf);
        }
        if eager_pairs.contains(&(ff, tf)) {
            eager.entry(ff).or_default().push(tf);
        }
        if let (Some(a), Some(b)) = (own[ff as usize], own[tf as usize]) {
            if a != b {
                pairs.entry((a, b)).or_default().push(e);
            }
        }
    }
    // A side-effect import of a file with no top-level code still loads it.
    for (from, to) in &rep.built.loads {
        let (ff, tf) = (rep.built.file_index[from], rep.built.file_index[to]);
        if limit.as_mut().is_some_and(|l| !l.keeps(&g.files, ff, tf)) {
            continue;
        }
        for map in [&mut runtime, &mut eager] {
            let tos = map.entry(ff).or_default();
            if !tos.contains(&tf) {
                tos.push(tf);
            }
        }
    }
    let pairs = pairs
        .into_iter()
        .map(|((from, to), edges)| Pair { from, to, allowed: allowed(from, to), edges })
        .collect();
    let mut count = vec![0; feats.len()];
    let mut unowned = Vec::new();
    let mut files = 0;
    for (i, o) in own.iter().enumerate() {
        if !code(&g.files[i]) || !holds(&limit, &g.files[i]) {
            continue;
        }
        files += 1;
        match o {
            Some(f) => count[*f] += 1,
            None => unowned.push(g.files[i].clone()),
        }
    }
    // Between source files only: an image import is not coupling.
    let (mut fan_in, mut fan_out) = (vec![0; g.files.len()], vec![0; g.files.len()]);
    for (from, tos) in &runtime {
        for to in tos.iter().filter(|t| code(&g.files[**t as usize])) {
            fan_out[*from as usize] += 1;
            fan_in[*to as usize] += 1;
        }
    }
    let fan = (0..g.files.len())
        .filter(|&i| code(&g.files[i]) && holds(&limit, &g.files[i]))
        .map(|i| (g.files[i].clone(), own[i], fan_out[i], fan_in[i]))
        .collect();
    let name = |f: &u32| g.files[*f as usize].clone();
    // Load-time cycles first, then the larger ones a dynamic import() closes (a lazy loop, often on purpose).
    let cycle = |set: Vec<u32>, path: Vec<u32>, lazy: bool| Cycle {
        files: set.iter().map(name).collect(),
        path: path.iter().map(name).collect(),
        lazy,
        new: false,
    };
    let mut list: Vec<Cycle> = cycles(g.files.len(), &eager).into_iter().map(|(s, p)| cycle(s, p, false)).collect();
    let more: Vec<Cycle> = cycles(g.files.len(), &runtime)
        .into_iter()
        .map(|(s, p)| cycle(s, p, true))
        .filter(|c| !list.iter().any(|e| e.files == c.files))
        .collect();
    list.extend(more);
    let mut bypasses = entries::bypasses(rep, &own, strict)?;
    let mut unused = unused(rep, &own);
    if let Some(l) = &mut limit {
        l.entry_bypasses = bypasses.iter().filter(|b| l.crossed(&b.files.0, &b.files.1)).count();
        bypasses.retain(|b| l.holds(&b.files.0) && l.holds(&b.files.1));
        // Whether code is used is still asked of the whole app; only the lists are cut.
        unused.files.retain(|(f, _, _)| l.holds(f));
        unused.decls.retain(|(nd, _, _)| l.holds(&g.files[g.node_file[*nd as usize] as usize]));
        unused.unresolved = rep.built.unresolved.iter().filter(|u| l.holds(u)).count();
    }
    Ok(Arch {
        features: feats.iter().zip(count).map(|((n, _), c)| (n.clone(), c)).collect(),
        files,
        unowned,
        pairs,
        bypasses,
        limit,
        cycles: list,
        base: None,
        fan,
        unused,
    })
}

fn holds(limit: &Option<Limit>, file: &str) -> bool {
    limit.as_ref().is_none_or(|l| l.holds(file))
}

/// Strongly connected sets of more than one file (Tarjan, iterative), biggest first, each with its size and one
/// shortest cycle through its first file.
fn cycles(n: usize, out: &HashMap<u32, Vec<u32>>) -> Vec<(Vec<u32>, Vec<u32>)> {
    let none = Vec::new();
    let next = |v: u32| out.get(&v).unwrap_or(&none);
    let (mut index, mut low, mut on) = (vec![u32::MAX; n], vec![0u32; n], vec![false; n]);
    let (mut stack, mut sccs, mut counter) = (Vec::new(), Vec::new(), 0u32);
    for s in 0..n as u32 {
        if index[s as usize] != u32::MAX {
            continue;
        }
        let mut call: Vec<(u32, usize)> = vec![(s, 0)];
        index[s as usize] = counter;
        low[s as usize] = counter;
        counter += 1;
        stack.push(s);
        on[s as usize] = true;
        while let Some(&mut (v, ref mut i)) = call.last_mut() {
            if let Some(&w) = next(v).get(*i) {
                *i += 1;
                if index[w as usize] == u32::MAX {
                    index[w as usize] = counter;
                    low[w as usize] = counter;
                    counter += 1;
                    stack.push(w);
                    on[w as usize] = true;
                    call.push((w, 0));
                } else if on[w as usize] {
                    low[v as usize] = low[v as usize].min(index[w as usize]);
                }
                continue;
            }
            call.pop();
            if let Some(&(p, _)) = call.last() {
                low[p as usize] = low[p as usize].min(low[v as usize]);
            }
            if low[v as usize] == index[v as usize] {
                let mut scc = Vec::new();
                while let Some(w) = stack.pop() {
                    on[w as usize] = false;
                    scc.push(w);
                    if w == v {
                        break;
                    }
                }
                if scc.len() > 1 {
                    sccs.push(scc);
                }
            }
        }
    }
    sccs.sort_by_key(|s| std::cmp::Reverse(s.len()));
    sccs.into_iter()
        .map(|scc| {
            let inside: BTreeSet<u32> = scc.iter().copied().collect();
            let start = *inside.iter().next().unwrap();
            // Shortest path from start back to start, inside the set.
            let mut parent: HashMap<u32, u32> = HashMap::default();
            let mut q = VecDeque::from([start]);
            let mut back = None;
            'bfs: while let Some(v) = q.pop_front() {
                for &w in next(v) {
                    if !inside.contains(&w) {
                        continue;
                    }
                    if w == start {
                        back = Some(v);
                        break 'bfs;
                    }
                    if let std::collections::hash_map::Entry::Vacant(e) = parent.entry(w) {
                        e.insert(v);
                        q.push_back(w);
                    }
                }
            }
            let mut path = vec![start];
            let mut cur = back.unwrap_or(start);
            while cur != start {
                path.push(cur);
                cur = parent[&cur];
            }
            path[1..].reverse();
            path.push(start);
            (scc, path)
        })
        .collect()
}

/// Directories of the unowned files, most files first.
fn dirs(files: &[String]) -> Vec<(String, usize)> {
    let mut by: BTreeMap<String, usize> = BTreeMap::new();
    for f in files {
        let d = f.rsplit_once('/').map_or(".", |(d, _)| d);
        *by.entry(format!("{d}/")).or_default() += 1;
    }
    let mut v: Vec<(String, usize)> = by.into_iter().collect();
    v.sort_by_key(|(d, n)| (std::cmp::Reverse(*n), d.clone()));
    v
}

/// A feature's entry files, for a line of text.
fn entry_files(rep: &Report, feature: &str) -> String {
    rep.cfg.entry.iter().find(|(n, _)| n == feature).map_or(String::new(), |(_, f)| f.join(", "))
}

impl Arch {
    /// Marks what is not in the base: edges by their two files, cycles whose files no base cycle holds.
    pub fn against(&mut self, base: &Arch, rev: String, merge_base: String) {
        let edges: HashSet<&(String, String)> = base.pairs.iter().flat_map(|p| p.edges.iter().map(|e| &e.files)).collect();
        for p in &mut self.pairs {
            for e in &mut p.edges {
                e.new = !edges.contains(&e.files);
            }
        }
        let around: HashSet<&(String, String)> = base.bypasses.iter().map(|b| &b.files).collect();
        for b in &mut self.bypasses {
            b.new = !around.contains(&b.files);
        }
        for c in &mut self.cycles {
            c.new = !base.cycles.iter().any(|b| b.lazy == c.lazy && c.files.is_subset(&b.files));
        }
        self.base = Some((rev, merge_base));
    }

    fn counts(p: &Pair) -> (usize, usize) {
        let types = p.edges.iter().filter(|e| e.types).count();
        (p.edges.len() - types, types)
    }

    /// Source files by fan-in (or fan-out), most first.
    fn top(&self, by_in: bool) -> Vec<&(String, Option<usize>, usize, usize)> {
        let mut v: Vec<_> = self.fan.iter().collect();
        v.sort_by_key(|(f, _, out, inn)| (std::cmp::Reverse(if by_in { *inn } else { *out }), f.clone()));
        v
    }

    /// The first declaration pair behind an import, else the two files (a side-effect import, `export *`).
    fn ends(&self, rep: &Report, b: &Bypass) -> (String, String) {
        let edge = self.pairs.iter().filter(|p| (p.from, p.to) == (b.from, b.to)).flat_map(|p| &p.edges).find(|e| e.files == b.files);
        edge.map_or_else(|| b.files.clone(), |e| (rep.decl_id(e.from), rep.decl_id(e.to)))
    }

    /// The features the report is about: all, or with --within those that own files there.
    fn shown(&self) -> impl Iterator<Item = &(String, usize)> {
        self.features.iter().filter(|(_, n)| self.limit.is_none() || *n > 0)
    }

    /// For the commit hook: new dependencies the map does not allow, new imports around an entry file and new load-time
    /// cycles, at most three lines.
    pub fn hook_text(&self, rep: &Report) -> Option<String> {
        let name = |i: usize| &self.features[i].0;
        let mut lines: Vec<String> = Vec::new();
        for p in self.pairs.iter().filter(|p| !p.allowed) {
            for e in p.edges.iter().filter(|e| e.new) {
                lines.push(format!("{} -> {}: {} uses {}", name(p.from), name(p.to), rep.decl_id(e.from), rep.decl_id(e.to)));
            }
        }
        // One line per import: where the map does not allow the pair at all, that is the line.
        let allowed = |b: &Bypass| !self.pairs.iter().any(|p| (p.from, p.to) == (b.from, b.to) && !p.allowed);
        for b in self.bypasses.iter().filter(|b| b.new && allowed(b)) {
            let (from, to) = self.ends(rep, b);
            let entry = entry_files(rep, name(b.to));
            lines.push(format!("{} -> {}: {from} uses {to}, not the entry {entry}", name(b.from), name(b.to)));
        }
        for c in self.cycles.iter().filter(|c| c.new && !c.lazy) {
            lines.push(format!("new import cycle: {}", c.path.join(" > ")));
        }
        if lines.is_empty() {
            return None;
        }
        let more = lines.len().saturating_sub(3);
        lines.truncate(3);
        if more > 0 {
            lines.push(format!("(+{more} more; `waterline --architecture --diff` lists them)"));
        }
        Some(format!("Waterline: this change adds what the feature map does not allow.\n  {}", lines.join("\n  ")))
    }

    /// With --diff and without --all, only what is new is listed.
    fn listed(&self, all: bool, new: bool) -> bool {
        all || self.base.is_none() || new
    }

    pub fn text(&self, rep: &Report, all: bool) {
        let owned = self.files - self.unowned.len();
        if let Some(l) = &self.limit {
            l.text();
        }
        let features = self.shown().count();
        println!(
            "{} {} {owned} of {}; {} unowned",
            plural(features, "feature"),
            if features == 1 { "owns" } else { "own" },
            plural(self.files, "source file"),
            self.unowned.len()
        );
        for (n, c) in self.shown() {
            println!("  {n:12} {}", plural(*c, "file"));
        }
        let name = |i: usize| &self.features[i].0;
        let bad: Vec<&Pair> = self.pairs.iter().filter(|p| !p.allowed).collect();
        let bad_edges: usize = bad.iter().map(|p| p.edges.len()).sum();
        if let Some((rev, _)) = &self.base {
            let new_edges = bad.iter().flat_map(|p| &p.edges).filter(|e| e.new).count();
            let new_cycles = self.cycles.iter().filter(|c| c.new).count();
            println!(
                "\nNew against {rev}: {new_edges} {} the map does not allow, {} \
                 (in all: {bad_edges} and {}; --all lists them)",
                if new_edges == 1 { "dependency" } else { "dependencies" },
                plural(new_cycles, "import cycle"),
                self.cycles.len()
            );
        }
        println!(
            "\nDependencies the map does not allow: {}, {} (per pair: value / types only)",
            plural(bad.len(), "feature pair"),
            plural(bad_edges, "file edge")
        );
        for p in &bad {
            let shown: Vec<&Edge> = p.edges.iter().filter(|e| self.listed(all, e.new)).collect();
            if shown.is_empty() {
                continue;
            }
            let (v, t) = Self::counts(p);
            println!("  {} -> {}   {v} / {t}", name(p.from), name(p.to));
            let cap = if all || self.base.is_some() { shown.len() } else { 2 };
            for e in shown.iter().take(cap) {
                let mark = if self.base.is_some() && e.new { "new  " } else { "" };
                println!("      {mark}{} > {}", rep.decl_id(e.from), rep.decl_id(e.to));
            }
            if shown.len() > cap {
                println!("      (+{} more; --all lists them)", shown.len() - cap);
            }
        }
        let ok: Vec<&Pair> = self.pairs.iter().filter(|p| p.allowed && self.features[p.to].0 != SHARED).collect();
        if !ok.is_empty() {
            println!("\nAllowed by the map:");
            for p in ok {
                let (v, t) = Self::counts(p);
                println!("  {} -> {}   {v} / {t}", name(p.from), name(p.to));
            }
        }
        if !rep.cfg.entry.is_empty() {
            let shown: Vec<&Bypass> = self.bypasses.iter().filter(|b| self.listed(all, b.new)).collect();
            let new = self.base.as_ref().map_or(String::new(), |_| format!(" ({} new)", self.bypasses.iter().filter(|b| b.new).count()));
            println!("\nImports that bypass a feature's entry: {}{new}", self.bypasses.len());
            let cap = if all || self.base.is_some() { shown.len() } else { 20 };
            for b in shown.iter().take(cap) {
                let (from, to) = self.ends(rep, b);
                let mark = if self.base.is_some() && b.new { "new  " } else { "" };
                println!("  {mark}{} -> {}   {from} > {to}   (entry: {})", name(b.from), name(b.to), entry_files(rep, name(b.to)));
            }
            if shown.len() > cap {
                println!("  (+{} more; --all lists them)", shown.len() - cap);
            }
        }
        let lazy = self.cycles.iter().filter(|c| c.lazy).count();
        println!(
            "\nRuntime import cycles between files: {} at load time, {lazy} more closed only by a dynamic import()",
            self.cycles.len() - lazy
        );
        let shown: Vec<&Cycle> = self.cycles.iter().filter(|c| self.listed(all, c.new)).collect();
        for c in shown.iter().take(if all { usize::MAX } else { 10 }) {
            let mark = if self.base.is_some() && c.new { "new: " } else { "" };
            let how = if c.lazy { " (through import())" } else { "" };
            println!("  {mark}{} files{how}, for example: {}", c.files.len(), c.path.join(" > "));
        }
        let n = if all { usize::MAX } else { 10 };
        for (label, by_in) in [("most imported", true), ("importing the most", false)] {
            println!("\nFiles {label} at runtime (in / out):");
            for (f, o, out, inn) in self.top(by_in).into_iter().take(n) {
                let o = o.map_or("unowned", |o| self.features[o].0.as_str());
                println!("  {inn:4} / {out:<4} {f}  ({o})");
            }
        }
        let u = &self.unused;
        let feat = |o: &Option<usize>| o.map_or("unowned", |o| self.features[o].0.as_str()).to_string();
        println!(
            "\nUnused (nothing reaches it from {}; candidates to review, not to delete): {}, {}, {}",
            plural(u.entries, "entry file"),
            plural(u.files.len(), "file"),
            plural(u.decls.iter().filter(|d| !d.1).count(), "declaration"),
            plural(u.decls.iter().filter(|d| d.1).count(), "re-export")
        );
        for (f, o, why) in u.files.iter().take(if all { usize::MAX } else { 20 }) {
            println!("  {f}  ({}; {})", feat(o), why.text());
        }
        if !all && u.files.len() > 20 {
            println!("  (+{}; --all lists them)", plural(u.files.len() - 20, "more file"));
        }
        // Declarations first, then re-exports (a barrel line nobody imports), which are many and cheap to drop.
        for reexports in [false, true] {
            let list: Vec<_> = u.decls.iter().filter(|d| d.1 == reexports).collect();
            for (nd, _, test) in list.iter().take(if all { usize::MAX } else { 20 }) {
                let note = if *test { "  (a test imports and names it)" } else { "" };
                println!("  {}{}{note}", rep.decl_id(*nd), if reexports { "  (re-export)" } else { "" });
            }
            if !all && list.len() > 20 {
                let what = if reexports { "more re-export" } else { "more declaration" };
                println!("  (+{}; --all lists them)", plural(list.len() - 20, what));
            }
        }
        println!(
            "  Not seen: imports built from strings at runtime; {}. Tests are only searched for names \
             ({}).",
            plural(u.unresolved, "unresolved import"),
            plural(u.tests, "test file")
        );
        println!("\nUnowned files by directory:");
        let d = dirs(&self.unowned);
        for (dir, n) in d.iter().take(if all { usize::MAX } else { 10 }) {
            println!("  {n:5}  {dir}");
        }
        if !all && d.len() > 10 {
            println!("  (+{} more {}; --all lists them)", d.len() - 10, if d.len() == 11 { "directory" } else { "directories" });
        }
    }

    /// The 25 files with the most runtime imports in (or out), or every file with --all.
    fn fan_json(&self, by_in: bool, all: bool) -> Vec<Value> {
        let n = if all { usize::MAX } else { 25 };
        self.top(by_in)
            .into_iter()
            .take(n)
            .map(|(f, o, out, inn)| json!({ "file": f, "feature": o.map(|o| self.features[o].0.clone()), "in": inn, "out": out }))
            .collect()
    }

    pub fn json(&self, rep: &Report, all: bool) {
        let name = |i: usize| self.features[i].0.clone();
        let pairs: Vec<Value> = self
            .pairs
            .iter()
            .map(|p| {
                let (v, t) = Self::counts(p);
                let edges: Vec<Value> = p
                    .edges
                    .iter()
                    .filter(|e| all || (!p.allowed && self.listed(false, e.new)))
                    .map(|e| json!({ "from": rep.decl_id(e.from), "to": rep.decl_id(e.to), "types_only": e.types, "new": self.base.as_ref().map(|_| e.new) }))
                    .collect();
                let new = self.base.as_ref().map(|_| p.edges.iter().filter(|e| e.new).count());
                json!({ "from": name(p.from), "to": name(p.to), "allowed": p.allowed, "value": v, "types_only": t, "new": new, "edges": edges })
            })
            .collect();
        let cycles: Vec<Value> = self
            .cycles
            .iter()
            .filter(|c| self.listed(all, c.new))
            .map(|c| json!({ "files": c.files.len(), "path": c.path, "lazy": c.lazy, "new": self.base.as_ref().map(|_| c.new) }))
            .collect();
        let bypasses: Vec<Value> = self
            .bypasses
            .iter()
            .filter(|b| self.listed(all, b.new))
            .map(|b| {
                let ends = self.ends(rep, b);
                json!({ "from": name(b.from), "to": name(b.to), "edge": { "from": ends.0, "to": ends.1 }, "new": self.base.as_ref().map(|_| b.new) })
            })
            .collect();
        let v = json!({
            "schema": report::SCHEMA, "waterline": report::VERSION, "build": report::BUILD,
            "base": self.base.as_ref().map(|b| b.0.clone()),
            "merge_base": self.base.as_ref().map(|b| b.1.clone()),
            "within": self.limit.as_ref().map(Limit::json),
            "files": self.files,
            "features": self.shown().map(|(n, c)| json!({ "name": n, "files": c })).collect::<Vec<_>>(),
            "unowned": {
                "count": self.unowned.len(),
                "dirs": dirs(&self.unowned).into_iter().map(|(d, n)| json!({ "dir": d, "files": n })).collect::<Vec<_>>(),
                "files": if all { json!(self.unowned) } else { Value::Null },
            },
            "pairs": pairs,
            "entry_bypass_count": self.bypasses.len(),
            "entry_bypasses": bypasses,
            "unused": {
                "entries": self.unused.entries,
                // With --diff, unused code is not compared to the base: counts only, lists with --all.
                "file_count": self.unused.files.len(),
                "declaration_count": self.unused.decls.len(),
                "files": (all || self.base.is_none()).then(|| self.unused.files.iter().map(|(f, o, why)| json!({
                    "file": f, "feature": o.map(|o| self.features[o].0.clone()), "reason": why.key(),
                })).collect::<Vec<_>>()),
                "declarations": (all || self.base.is_none()).then(|| self.unused.decls.iter().map(|(nd, re, test)| json!({
                    "id": rep.decl_id(*nd), "line": rep.line_of(*nd), "reexport": re, "named_in_test": test,
                })).collect::<Vec<_>>()),
                "unresolved": self.unused.unresolved,
                "test_files": self.unused.tests,
            },
            "fan_in": self.fan_json(true, all),
            "fan_out": self.fan_json(false, all),
            "cycle_count": self.cycles.len(),
            "cycles": cycles,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    }
}

/// The files under `root` a graph needs at `rev` (source, SQL, JSON, YAML and TOML files; no images), written under a
/// new temporary directory through one `git cat-file --batch`. The directory is removed when the value drops. It is not
/// a git worktree, so other tools listing worktrees never see it.
pub struct Snapshot(pub std::path::PathBuf);

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn snapshot(root: &std::path::Path, rev: &str) -> Result<Snapshot> {
    use std::io::{BufRead, Read, Write};
    let dir = std::env::temp_dir().join(format!("waterline-base-{}-{}", std::process::id(), rev.get(..12).unwrap_or(rev)));
    let _ = std::fs::remove_dir_all(&dir);
    // `create_dir`, not `create_dir_all`: it fails if someone made the path in between (in a shared /tmp), so files
    // are never written through a directory or link another user placed there.
    // Owner-only (0700): the snapshot holds the repo's source.
    let mut make = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let snap = Snapshot(dir.clone());
    let list = diff::git(root, &["ls-tree", "-r", "-z", rev])?;
    let keep = |p: &str| {
        let file = p.rsplit('/').next().unwrap_or(p);
        let ext = file.rsplit_once('.').map_or("", |(_, x)| x);
        crate::resolve::CODE_EXT.contains(&ext)
            || ["json", "yaml", "toml", "sql"].contains(&ext)
    };
    let mut want: Vec<(String, String)> = Vec::new();
    for entry in list.split('\0').filter(|e| !e.is_empty()) {
        let Some((meta, path)) = entry.split_once('\t') else { continue };
        let mut m = meta.split(' ');
        let (_, kind, sha) = (m.next(), m.next(), m.next());
        if kind == Some("blob") && keep(path) {
            want.push((sha.unwrap_or_default().to_string(), path.to_string()));
        }
    }
    let mut child = std::process::Command::new("git")
        .args(["cat-file", "--batch"])
        .current_dir(root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let input: String = want.iter().map(|(sha, _)| format!("{sha}\n")).collect();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let mut r = std::io::BufReader::new(child.stdout.take().unwrap());
    for (_, path) in &want {
        let mut head = String::new();
        r.read_line(&mut head)?;
        let Some(size) = head.trim_end().rsplit(' ').next().and_then(|n| n.parse::<usize>().ok()) else {
            bail!("git cat-file: {}", head.trim());
        };
        let mut buf = vec![0; size + 1];
        r.read_exact(&mut buf)?;
        buf.pop();
        let to = dir.join(path);
        std::fs::create_dir_all(to.parent().unwrap())?;
        std::fs::write(to, buf)?;
    }
    writer.join().unwrap()?;
    child.wait()?;
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_are_found_with_a_shortest_path() {
        // 0 > 1 > 2 > 0 and 2 > 3 > 2; 4 > 0 is outside any cycle.
        let out: HashMap<u32, Vec<u32>> = HashMap::from_iter([(0, vec![1]), (1, vec![2]), (2, vec![0, 3]), (3, vec![2]), (4, vec![0])]);
        let c = cycles(5, &out);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].0.len(), 4);
        assert_eq!(c[0].1, [0, 1, 2, 0]);
    }
}
