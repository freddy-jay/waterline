//! Which code a plain `cargo test` never builds: behind a feature that is off, for another platform, in a benchmark, or in
//! a package outside the workspace. When such code uses a change, the usual checks pass and say nothing about it.

use std::collections::{BTreeMap, BTreeSet};

use super::cfg::{Build, Cfg, Need};
use super::graph::{Graph, Reach};
use super::workspace::Kind;

pub struct Usual {
    /// The directory `cargo test` runs in.
    pub dir: String,
    /// The packages it builds in full, with their tests, and those it builds only as a dependency.
    built: BTreeSet<usize>,
    used: BTreeSet<usize>,
    /// By package.
    features: Vec<BTreeSet<String>>,
    /// The profile that the tests were recorded with, as cargo takes it: ` --release`. Empty: cargo's own.
    pub profile: String,
}

/// One command that builds what the usual one skips.
#[derive(Debug)]
pub struct Skipped {
    pub command: String,
    pub package: String,
    /// What to install first, or why there is no command.
    pub note: Option<String>,
    /// The code it builds that uses the change, nearest first.
    pub nodes: Vec<u32>,
}

/// What makes a build another one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    package: usize,
    plain: bool,
    target: Option<String>,
    without: BTreeSet<String>,
}

/// Benchmarks and tests asked for by name.
#[derive(Default)]
struct Ask {
    features: BTreeSet<String>,
    kinds: BTreeSet<Kind>,
    test: bool,
    nodes: Vec<u32>,
}

impl Usual {
    /// The workspace at the root of the repo. Without one, that of the changed code.
    pub fn new(g: &Graph, changed: &[u32]) -> Usual {
        let ws = &g.ws;
        let root = ws.packages.iter().any(|p| p.workspace.is_empty()).then(String::new);
        let dir = root.or_else(|| changed.iter().find_map(|&n| Some(ws.packages[g.package(n)?].workspace.clone()))).unwrap_or_else(|| ws.packages[0].workspace.clone());
        let built: BTreeSet<usize> = (0..ws.packages.len()).filter(|&p| ws.packages[p].workspace == dir && ws.packages[p].default_member).collect();
        let features = ws.features(&built);
        let mut used = built.clone();
        let mut todo: Vec<(usize, bool)> = built.iter().map(|&p| (p, true)).collect();
        while let Some((p, tests)) = todo.pop() {
            for d in &ws.packages[p].deps {
                let on = !d.optional || features[p].iter().any(|f| *f == d.name || ws.packages[p].features.get(f).is_some_and(|v| v.iter().any(|x| x.strip_prefix("dep:").unwrap_or(x).replace('-', "_") == d.name)));
                if on && (tests || !d.dev) && used.insert(d.package) {
                    todo.push((d.package, false));
                }
            }
        }
        Usual { dir, built, used, features, profile: String::new() }
    }

    /// What must change for a build to hold `nd`, one entry per crate that has it. Empty: the usual build has it.
    fn needs(&self, g: &Graph, nd: u32, inside: &Cfg) -> Vec<(Key, Ask)> {
        let n = &g.names;
        let d = n.decl(nd);
        let mut out = Vec::new();
        for &m in n.of_file[n.node_file[nd as usize] as usize].iter().filter(|&&m| n.modules[m].within.is_empty()) {
            let krate = &n.crates[n.modules[m].krate];
            let p = krate.package;
            let t = &g.ws.packages[p].targets[krate.target];
            let cfg = n.modules[m].cfg.clone().and(d.cfg.clone()).and(inside.clone());
            let member = self.built.contains(&p);
            let kind = match t.kind {
                Kind::Lib | Kind::Build => self.used.contains(&p),
                // `cargo test` builds the examples too, not the benchmarks.
                Kind::Bin | Kind::Example | Kind::Test => member,
                Kind::Bench => false,
            };
            let plain = Build { features: self.features[p].clone(), test: false };
            let test = Build { test: true, ..plain.clone() };
            if kind && (cfg.holds(&plain) || member && t.test && cfg.holds(&test)) {
                return Vec::new();
            }
            let Some(need) = cfg.need(&plain, true) else { continue };
            let Need { mut features, without, flags, test } = need;
            // Without the default features, the others that the code asks for must be named.
            if !without.is_empty() {
                let bare = Build { features: BTreeSet::new(), test };
                features = cfg.need(&bare, true).map(|n| n.features).unwrap_or(features);
            }
            let target = (!flags.is_empty()).then(|| flags.into_iter().collect::<Vec<_>>().join(", "));
            out.push((Key { package: p, plain: member, target, without }, Ask { features, kinds: [t.kind].into(), test, nodes: vec![nd] }));
        }
        out
    }

    /// The features to add for a build of `nd` on this machine: none when the usual build has it. None: it needs another
    /// platform.
    pub fn features(&self, g: &Graph, nd: u32) -> Option<Vec<String>> {
        let v = self.needs(g, nd, &Cfg::Always);
        if v.is_empty() {
            return Some(Vec::new());
        }
        v.into_iter().find(|(k, _)| k.target.is_none()).map(|(_, a)| a.features.into_iter().collect())
    }

    /// The builds that hold a use of the change and that the usual one skips.
    pub fn skipped(&self, g: &Graph, r: &Reach) -> Vec<Skipped> {
        let mut by: BTreeMap<Key, Ask> = BTreeMap::new();
        for &nd in &r.order {
            // The declaration, and the uses inside it that have a condition of their own.
            let inside = g.uses_of(nd).iter().filter(|u| u.cfg != Cfg::Always && r.steps.contains_key(&u.to)).map(|u| &u.cfg);
            for cfg in [&Cfg::Always].into_iter().chain(inside) {
                for (k, a) in self.needs(g, nd, cfg) {
                    let e = by.entry(k).or_default();
                    e.features.extend(a.features);
                    e.kinds.extend(a.kinds);
                    e.test |= a.test;
                    if !e.nodes.contains(&nd) {
                        e.nodes.push(nd);
                    }
                }
            }
        }
        let mut out: Vec<Skipped> = by.into_iter().map(|(k, a)| self.command(g, k, a)).collect();
        out.sort_by_key(|s| (s.note.is_some(), r.far[&s.nodes[0]]));
        out
    }

    fn command(&self, g: &Graph, k: Key, a: Ask) -> Skipped {
        let p = &g.ws.packages[k.package];
        let mut c = "cargo check".to_string();
        let from = if self.dir.is_empty() || p.workspace != self.dir { &p.workspace } else { &self.dir };
        if !from.is_empty() {
            c += &format!(" --manifest-path {from}/Cargo.toml");
        }
        if g.ws.packages.iter().filter(|o| o.workspace == p.workspace).count() > 1 {
            c += &format!(" -p {}", p.name);
        }
        if !k.without.is_empty() {
            c += " --no-default-features";
        }
        let features: Vec<String> = a.features.into_iter().collect();
        if !features.is_empty() {
            c += &format!(" --features {}", features.join(","));
        }
        // `cargo check` alone builds the library and the programs.
        let extra: BTreeSet<Kind> = a.kinds.into_iter().filter(|k| !matches!(k, Kind::Lib | Kind::Bin | Kind::Build)).collect();
        c += match extra.iter().collect::<Vec<_>>()[..] {
            [] if !a.test => "",
            [Kind::Bench] if !a.test => " --benches",
            [Kind::Example] if !a.test => " --examples",
            [Kind::Test] | [] => " --tests",
            _ => " --all-targets",
        };
        let mut note = None;
        if let Some(t) = &k.target {
            match triple(t) {
                Some(x) => {
                    c += &format!(" --target {x}");
                    note = Some(format!("only for {t}; first: rustup target add {x}"));
                }
                None => note = Some(format!("only where {t}: build it there")),
            }
        }
        Skipped { command: c, package: p.name.clone(), note, nodes: a.nodes }
    }
}

/// A target whose code `cargo check` can read from any machine.
fn triple(flags: &str) -> Option<&'static str> {
    [
        ("not(", None),
        (", ", None),
        ("windows", Some("x86_64-pc-windows-msvc")),
        ("\"macos\"", Some("aarch64-apple-darwin")),
        ("\"ios\"", Some("aarch64-apple-ios")),
        ("\"android\"", Some("aarch64-linux-android")),
        ("\"linux\"", Some("x86_64-unknown-linux-gnu")),
        ("unix", Some("x86_64-unknown-linux-gnu")),
        ("\"wasm32\"", Some("wasm32-unknown-unknown")),
        ("\"aarch64\"", Some("aarch64-unknown-linux-gnu")),
        ("\"x86_64\"", Some("x86_64-unknown-linux-gnu")),
    ]
    .into_iter()
    .find(|(k, _)| flags.contains(k))
    .and_then(|(_, t)| t)
}
