//! `--tests`: the test files that run a change. A test file is a starting point, as a screen is: it runs what its
//! code imports, through every runtime edge (types do not run). A test that would reach the change only through a
//! module it mocks (`vi.mock`, `jest.mock`) replaces it, so it cannot check it.

use std::collections::{BTreeMap, VecDeque};
use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use rayon::prelude::*;
use rustc_hash::FxHashSet;
use serde_json::{Value, json};
use waterline_core::TYPE_ONLY;

use crate::branches::{Branches, Edges, Parents};
use crate::report::Report;
use crate::scenarios::Need;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// The test file's own code uses the change (through barrels at most), or the change is in the test file.
    Direct,
    /// Through other code: a component, a hook, a helper.
    Integration,
    /// Every way to the change passes through a module the test mocks.
    Mocked,
}

pub struct Hit {
    pub file: u32,
    pub kind: Kind,
    /// Test node first, changed node last. For `Mocked`: the way the test would take without its mocks.
    pub chain: Vec<u32>,
    /// For `Mocked`: the first mocked node on `chain`.
    pub mock: Option<u32>,
    /// What must hold on `chain` for the test to run the change, when no way is free of it.
    pub needs: Vec<Need>,
}

pub struct Tests {
    pub hits: Vec<Hit>,
    /// Tests that read a changed file as text: no import edge, kept apart from `hits`.
    pub reads: Vec<crate::reads_source::Read>,
    /// Playwright specs that visit what the change reaches: suggestions, in no count.
    pub playwright: crate::playwright::Suggestions,
    /// Tests that `[[guard]]` rules require for this change.
    pub guards: crate::guards::Guards,
    pub total: usize,
    /// The change is to types alone: nothing runs differently, and a type check covers it.
    pub types_only: bool,
}

/// Where a walk may go: only through `useful` nodes, never into `blocked`, never over `cut`, and over a dynamic
/// `import()` edge only when `lazy` is None.
struct Rules<'a> {
    useful: &'a (dyn Fn(u32) -> bool + Sync),
    blocked: &'a HashSet<u32>,
    lazy: Option<&'a Edges>,
    cut: &'a Edges,
}

/// A breadth-first walk forward from `from`, over runtime edges, as `rules` allow: the shortest chain to a node in
/// `goal`.
fn walk(rep: &Report, from: &[u32], goal: &HashSet<u32>, rules: &Rules) -> Option<Vec<u32>> {
    let Rules { useful, blocked, lazy, cut } = *rules;
    let mut parent = Parents::new(rep.built.graph.node_file.len());
    from.iter().for_each(|&n| parent.start(n));
    let mut queue: VecDeque<u32> = from.iter().copied().filter(|n| !blocked.contains(n)).collect();
    while let Some(cur) = queue.pop_front() {
        if goal.contains(&cur) {
            return Some(parent.chain(cur));
        }
        for (to, flags) in rep.engine.deps(cur) {
            if flags & TYPE_ONLY != 0
                || parent.has(to)
                || !useful(to)
                || blocked.contains(&to)
                || lazy.is_some_and(|l| l.contains(&(cur, to)))
                || cut.contains(&(cur, to))
            {
                continue;
            }
            parent.set(to, cur);
            queue.push_back(to);
        }
    }
    None
}

/// Per node, what uses it at runtime.
pub fn users(rep: &Report) -> Vec<Vec<u32>> {
    let n = rep.built.graph.node_file.len();
    let mut rev: Vec<Vec<u32>> = vec![Vec::new(); n];
    for from in 0..n as u32 {
        for (to, flags) in rep.engine.deps(from) {
            if flags & TYPE_ONLY == 0 {
                rev[to as usize].push(from);
            }
        }
    }
    rev
}

/// Every node with a runtime way to `goal`, and `goal`: the forward walks stay inside it. `rev` is `users`.
pub fn leading(goal: &HashSet<u32>, rev: &[Vec<u32>]) -> FxHashSet<u32> {
    let mut useful: FxHashSet<u32> = goal.iter().copied().collect();
    let mut queue: Vec<u32> = goal.iter().copied().collect();
    while let Some(n) = queue.pop() {
        for &from in &rev[n as usize] {
            if useful.insert(from) {
                queue.push(from);
            }
        }
    }
    useful
}

/// The modules that a test mocks.
fn mocked(rep: &Report, test: u32) -> HashSet<u32> {
    rep.built.mocks.get(&test).map(|m| m.iter().copied().collect()).unwrap_or_default()
}

/// The files among `tests` that run `start`: the ones `hits` has that are not `Mocked`. It asks only whether there is
/// a way, not for the shortest one or what must hold on it.
pub fn running(rep: &Report, start: u32, rev: &[Vec<u32>], tests: &[u32]) -> Vec<u32> {
    let goal = HashSet::from_iter([start]);
    let useful = leading(&goal, rev);
    let runs = |t: u32| {
        let own = &rep.engine.file_nodes[t as usize];
        if !own.iter().any(|n| useful.contains(n)) {
            return false;
        }
        let blocked = mocked(rep, t);
        let rules = Rules { useful: &|n| useful.contains(&n), blocked: &blocked, lazy: None, cut: &Edges::default() };
        !blocked.iter().any(|n| useful.contains(n)) || walk(rep, own, &goal, &rules).is_some()
    };
    tests.par_iter().copied().filter(|&t| runs(t)).collect()
}

/// The files among `tests` with a way to `starts`, sorted by kind and distance. `rev` is `users`.
pub fn hits(rep: &Report, starts: &[u32], rev: &[Vec<u32>], tests: &[u32]) -> Vec<Hit> {
    let g = &rep.built.graph;
    let goal: HashSet<u32> = starts.iter().copied().collect();
    let useful = leading(&goal, rev);
    let none = HashSet::default();
    let lazy: Edges = g.lazy.iter().copied().collect();
    let branches = Branches::new(rep, &useful, &goal);
    let hit = |&t: &u32| -> Option<Hit> {
        let own = &rep.engine.file_nodes[t as usize];
        if !own.iter().any(|n| useful.contains(n)) {
            return None;
        }
        let blocked = mocked(rep, t);
        // Direct: the test's own code imports it (a static import, through barrel entries at most). An `import()`,
        // as a mock factory's `...await import('./Button')` is, only loads it for other code to use.
        let useful = |n: u32| useful.contains(&n);
        let near = |n: u32| (g.node_file[n as usize] == t || rep.built.reexports.contains(&n) || goal.contains(&n)) && useful(n);
        let ways = |useful: &(dyn Fn(u32) -> bool + Sync), blocked: &HashSet<u32>, lazy: Option<&Edges>| branches.way(|cut| walk(rep, own, &goal, &Rules { useful, blocked, lazy, cut }));
        if let Some(w) = ways(&near, &blocked, Some(&lazy)) {
            Some(Hit { file: t, kind: Kind::Direct, chain: w.chain, mock: None, needs: w.needs })
        } else if let Some(w) = ways(&useful, &blocked, Some(&lazy)).or_else(|| ways(&useful, &blocked, None)) {
            Some(Hit { file: t, kind: Kind::Integration, chain: w.chain, mock: None, needs: w.needs })
        } else {
            let chain = walk(rep, own, &goal, &Rules { useful: &useful, blocked: &none, lazy: None, cut: &Edges::default() })?;
            let mock = chain.iter().copied().find(|n| blocked.contains(n));
            Some(Hit { file: t, kind: Kind::Mocked, chain, mock, needs: Vec::new() })
        }
    };
    let mut hits: Vec<Hit> = tests.par_iter().filter_map(hit).collect();
    hits.sort_by(|a, b| (a.kind, a.chain.len(), rep.file(a.file)).cmp(&(b.kind, b.chain.len(), rep.file(b.file))));
    hits
}

pub fn find(rep: &Report, starts: &[u32], guards: crate::guards::Guards) -> Tests {
    let g = &rep.built.graph;
    let hits = hits(rep, starts, &users(rep), &rep.built.tests);
    let changed: HashSet<String> = starts
        .iter()
        .map(|&n| rep.file(g.node_file[n as usize]).to_string())
        .filter(|f| !crate::config::is_test_file(f))
        .collect();
    let reads = crate::reads_source::find(rep, &changed);
    // A changed test file is itself in `starts`: only app code reaches a screen.
    let app: Vec<u32> = starts.iter().copied().filter(|&n| !crate::config::is_test_file(rep.file(g.node_file[n as usize]))).collect();
    let confirmed = hits.iter().filter(|h| h.kind != Kind::Mocked).map(|h| rep.file(h.file).to_string()).chain(guards.tests(rep)).collect();
    let playwright = crate::playwright::find(rep, &app, &confirmed);
    let types_only = !starts.is_empty() && starts.iter().all(|n| rep.built.types.contains(n));
    Tests { hits, reads, playwright, guards, total: rep.built.tests.len(), types_only }
}

/// The test runner of the package that holds `file`: the nearest package.json up to the repo root that depends on
/// vitest or jest. (package directory, command).
fn runner(root: &Path, file: &str) -> Option<(String, &'static str)> {
    // A guard may name a script (`checks/flags.sh`): neither runner takes it.
    if !Path::new(file).extension().and_then(|e| e.to_str()).is_some_and(|e| crate::resolve::CODE_EXT.contains(&e)) {
        return None;
    }
    let mut dir = Path::new(file).parent();
    while let Some(d) = dir {
        if let Ok(text) = std::fs::read_to_string(root.join(d).join("package.json"))
            && let Ok(p) = serde_json::from_str::<Value>(&text)
        {
            let has = |name: &str| ["dependencies", "devDependencies"].iter().any(|k| p[k].get(name).is_some());
            let cmd = if has("vitest") {
                Some("npx vitest run")
            } else if has("jest") {
                Some("npx jest")
            } else {
                None
            };
            if let Some(cmd) = cmd {
                return Some((d.to_string_lossy().replace('\\', "/"), cmd));
            }
        }
        if d.as_os_str().is_empty() {
            break;
        }
        dir = d.parent();
    }
    None
}

/// One command to run some of the tests.
pub struct Run {
    /// The package it runs in: empty for the repo root, where a `[system.run]` command runs.
    pub dir: String,
    /// The `[system.run]` command as written, else the runner found. None when there is neither.
    pub runner: Option<String>,
    pub command: String,
    /// Relative to `dir`.
    pub files: Vec<String>,
}

impl Tests {
    fn of(&self, k: Kind) -> impl Iterator<Item = &Hit> {
        self.hits.iter().filter(move |h| h.kind == k)
    }

    /// The tests that run the change (not the mocked ones), that read it and that a guard requires: one command per
    /// `[system.run]` command that matches, then one per package for the rest, by its runner. Files under no package
    /// with a known runner are listed with `runner: null`. Playwright's specs never go to another runner.
    pub fn commands(&self, rep: &Report) -> Vec<Run> {
        let runs = self.hits.iter().filter(|h| h.kind != Kind::Mocked).map(|h| h.file);
        let mut seen = HashSet::default();
        let mut files: Vec<String> =
            runs.chain(self.reads.iter().map(|r| r.file)).filter(|&t| seen.insert(t)).map(|t| rep.file(t).to_string()).collect();
        files.extend(self.guards.tests(rep));
        files.sort();
        files.dedup();
        let (specs, files) = crate::playwright::split(rep.cfg, files);
        let (declared, rest) = crate::system::run::commands(rep.cfg, &files);
        let mut out: Vec<Run> = declared
            .into_iter()
            .map(|c| Run { dir: String::new(), runner: Some(c.written), command: c.line, files: c.files })
            .collect();
        let mut by: BTreeMap<(String, Option<&'static str>), Vec<String>> = BTreeMap::new();
        for f in rest {
            let (dir, cmd) = runner(&rep.cfg.root, &f).map_or((String::new(), None), |(d, c)| (d, Some(c)));
            let rel = if dir.is_empty() { f } else { f.strip_prefix(&format!("{dir}/")).unwrap_or(&f).to_string() };
            by.entry((dir, cmd)).or_default().push(rel);
        }
        out.extend(by.into_iter().map(|((dir, cmd), files)| Run {
            command: Self::command_line(&dir, cmd, &files),
            runner: cmd.map(str::to_string),
            dir,
            files,
        }));
        out.extend(crate::playwright::commands(rep.cfg, &specs));
        out
    }

    fn command_line(dir: &str, cmd: Option<&str>, files: &[String]) -> String {
        let quote = |f: &String| if f.contains(char::is_whitespace) { format!("'{f}'") } else { f.clone() };
        let list = files.iter().map(quote).collect::<Vec<_>>().join(" ");
        match (dir, cmd) {
            (_, None) => list,
            ("", Some(c)) => format!("{c} {list}"),
            (d, Some(c)) => format!("cd {d} && {c} {list}"),
        }
    }

    pub fn text(&self, rep: &Report, all: bool) {
        let n = |k| self.of(k).count();
        let runs = n(Kind::Direct) + n(Kind::Integration);
        let only = self.hits.iter().filter(|h| !h.needs.is_empty()).count();
        let only = if only > 0 { format!(" ({only} only under a condition)") } else { String::new() };
        println!("\n{}", rep.b(&format!("Tests that run this change: {runs} of {} test files{only}", self.total)));
        if self.types_only {
            println!("  {}", rep.b("Only types changed, and types do not run: run the type check."));
        }
        let limit = if all { usize::MAX } else { 20 };
        let more = |shown: usize, count: usize| {
            if count > shown {
                println!("    {}", rep.d(&format!("+{} more (--all lists them)", count - shown)));
            }
        };
        for (k, head) in [
            (Kind::Direct, "Direct: the test uses it itself"),
            (Kind::Integration, "Integration: through other code, nearest first"),
            (Kind::Mocked, "Mocked: the test replaces it, so it cannot check it"),
        ] {
            let count = n(k);
            if count == 0 {
                continue;
            }
            println!("  {} {count}", rep.b(&format!("{head}:")));
            for h in self.of(k).take(limit) {
                let f = rep.file(h.file);
                let tail = match k {
                    Kind::Direct => String::new(),
                    Kind::Integration => match h.chain[..h.chain.len() - 1].iter().find(|&&nd| rep.built.graph.node_file[nd as usize] != h.file) {
                        Some(&v) => rep.d(&format!("  via {}", rep.decl_id(v))),
                        None => rep.d("  loads it with import()"),
                    },
                    Kind::Mocked => h.mock.map_or(String::new(), |m| rep.d(&format!("  mocks {}", rep.decl_id(m)))),
                };
                let only = h.needs.iter().map(Need::text).collect::<Vec<_>>().join(", ");
                let only = if only.is_empty() { only } else { rep.d(&format!("  only {only}")) };
                println!("    {f}{tail}{only}");
            }
            more(count.min(limit), count);
        }
        if !self.reads.is_empty() {
            println!("  {} {}", rep.b("Reads source: the test reads the file as text, with no import:"), self.reads.len());
            for r in self.reads.iter().take(limit) {
                let guess = if r.certain { "" } else { "possible guard, " };
                println!("    {}{}", rep.file(r.file), rep.d(&format!("  {guess}reads {} at line {}", r.reads, r.line)));
            }
            more(self.reads.len().min(limit), self.reads.len());
        }
        self.guards.text(rep, all);
        if runs > 0 || !self.reads.is_empty() || !self.guards.tests(rep).is_empty() {
            println!("  {}", rep.b("Run them:"));
            for run in self.commands(rep) {
                if run.runner.is_none() {
                    println!("    {}", rep.d("(no vitest or jest found in a package.json: the files)"));
                }
                println!("    {}", run.command);
            }
        }
        self.playwright.text(rep, all, "  ", limit);
        println!(
            "  {}",
            rep.d("Not seen: other tests that reach the app without importing it (end-to-end), setup-file mocks, imports built at runtime, source reads of paths built at runtime. Declare a test that such code needs as a [[guard]] in waterline.toml.")
        );
    }

    /// For `--json`. `compact`: files only, no chains.
    pub fn json(&self, rep: &Report, compact: bool) -> Value {
        let row = |h: &Hit| {
            let mut v = if compact { json!({ "file": rep.file(h.file) }) } else { json!({ "file": rep.file(h.file), "chain": rep.hops_json(&h.chain) }) };
            if h.kind == Kind::Integration {
                v["distance"] = json!(h.chain.len() - 1);
            }
            if !h.needs.is_empty() {
                v["needs"] = json!(h.needs.iter().map(Need::json).collect::<Vec<_>>());
            }
            if let Some(m) = h.mock {
                v["mock"] = json!(rep.decl_id(m));
            }
            v
        };
        let list = |k| self.of(k).map(row).collect::<Vec<_>>();
        json!({
            "test_files": self.total,
            "types_only": self.types_only,
            "direct": list(Kind::Direct),
            "integration": list(Kind::Integration),
            "mocked": list(Kind::Mocked),
            "reads_source": self.reads.iter().map(|r| json!({
                "file": rep.file(r.file),
                "reads": r.reads,
                "line": r.line,
                "path": r.path,
                "certain": r.certain,
            })).collect::<Vec<_>>(),
            "guards": self.guards.json(rep),
            "playwright": self.playwright.json(rep),
            "run": self.commands(rep).into_iter().map(|r| json!({
                "dir": r.dir,
                "runner": r.runner,
                "command": r.command,
                "files": r.files,
            })).collect::<Vec<_>>(),
        })
    }
}
