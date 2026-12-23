//! The Cargo packages of a repo, read from their manifests without running cargo: targets, features, and which package
//! uses which. Only packages in the repo count.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};
use ignore::WalkBuilder;
use toml::{Table, Value};

use crate::config::{Config, normalize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Lib,
    Bin,
    Example,
    Test,
    Bench,
    Build,
}

#[derive(Debug, Clone)]
pub struct Target {
    pub kind: Kind,
    /// As code names it: `-` is `_` for a library.
    pub name: String,
    /// The root file, relative to the repo.
    pub root: String,
    pub required: Vec<String>,
    /// `test = false` leaves its unit tests out of `cargo test`, `harness = false` runs its `main`.
    pub test: bool,
    pub harness: bool,
}

#[derive(Debug, Clone)]
pub struct Dep {
    /// As code names it, after a rename.
    pub name: String,
    pub package: usize,
    pub features: Vec<String>,
    pub default_features: bool,
    pub optional: bool,
    pub dev: bool,
}

#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    /// Relative to the repo, empty for its root.
    pub dir: String,
    pub targets: Vec<Target>,
    pub features: BTreeMap<String, Vec<String>>,
    pub deps: Vec<Dep>,
    /// The directory of the workspace it is in: its own when it is in none.
    pub workspace: String,
    /// A plain `cargo test` in the workspace directory builds it.
    pub default_member: bool,
    pub proc_macro: bool,
}

#[derive(Debug, Default)]
pub struct Workspace {
    pub packages: Vec<Package>,
    /// Every `.rs` file git does not ignore.
    pub files: Vec<String>,
}

struct Manifest {
    dir: String,
    toml: Table,
}

fn table<'a>(t: &'a Table, k: &str) -> Option<&'a Table> {
    t.get(k)?.as_table()
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
}

/// `dir` and a path written in it, relative to the repo.
fn join(dir: &str, path: &str) -> String {
    normalize(&Path::new(dir).join(path)).to_string_lossy().replace('\\', "/")
}

fn matches(globs: &[String], dir: &str, at: &str) -> bool {
    globs.iter().any(|g| {
        let g = join(at, g.trim_end_matches('/'));
        g == dir || globset::GlobBuilder::new(&g).literal_separator(true).build().is_ok_and(|m| m.compile_matcher().is_match(dir))
    })
}

impl Workspace {
    /// None when the repo has no Cargo package.
    pub fn read(cfg: &Config) -> Result<Option<Workspace>> {
        let root = &cfg.root;
        let (mut files, mut manifests) = (Vec::new(), Vec::new());
        let walk = WalkBuilder::new(root).filter_entry(|e| !matches!(e.file_name().to_str(), Some("node_modules" | "target"))).require_git(false).build();
        for e in walk.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())) {
            let Ok(rel) = e.path().strip_prefix(root) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if rel.ends_with(".rs") {
                files.push(rel);
            } else if e.file_name() == "Cargo.toml" {
                let text = std::fs::read_to_string(e.path())?;
                // A manifest that is only a template (`name = "{{name}}"`) parses, one that is broken stops cargo too.
                let toml: Table = text.parse().with_context(|| format!("in {rel}"))?;
                manifests.push(Manifest { dir: rel.trim_end_matches("Cargo.toml").trim_end_matches('/').to_string(), toml });
            }
        }
        files.sort();
        manifests.sort_by(|a, b| a.dir.cmp(&b.dir));
        let packages = packages(&manifests, &files);
        Ok((!packages.is_empty()).then_some(Workspace { packages, files }))
    }

    /// The features each package has on in a plain build of the packages in `built`: its defaults, and what the others
    /// ask of it.
    pub fn features(&self, built: &BTreeSet<usize>) -> Vec<BTreeSet<String>> {
        let mut on: Vec<BTreeSet<String>> = vec![BTreeSet::new(); self.packages.len()];
        let mut todo: Vec<(usize, String)> = built.iter().map(|&p| (p, "default".to_string())).collect();
        let mut asked = BTreeSet::new();
        let default = "default".to_string();
        for &p in built {
            self.ask(p, &mut asked, &mut todo);
        }
        while let Some((p, f)) = todo.pop() {
            let pkg = &self.packages[p];
            // `dep:name`, or a feature with the name of an optional dependency, switches the dependency on.
            let name = f.strip_prefix("dep:").unwrap_or(&f).replace('-', "_");
            for d in pkg.deps.iter().filter(|d| d.optional && d.name == name && !on[p].contains(&f)) {
                todo.extend(d.features.iter().chain(d.default_features.then_some(&default)).map(|x| (d.package, x.clone())));
                self.ask(d.package, &mut asked, &mut todo);
            }
            // `dep/feature` turns a feature of a dependency on.
            if let Some((d, of)) = f.split_once('/') {
                todo.extend(pkg.deps.iter().filter(|x| x.name == d.trim_end_matches('?').replace('-', "_")).map(|x| (x.package, of.to_string())));
            } else if !f.starts_with("dep:") && on[p].insert(f.clone()) {
                todo.extend(pkg.features.get(&f).into_iter().flatten().map(|x| (p, x.clone())));
                self.ask(p, &mut asked, &mut todo);
            }
        }
        on
    }

    fn ask(&self, p: usize, asked: &mut BTreeSet<usize>, todo: &mut Vec<(usize, String)>) {
        if !asked.insert(p) {
            return;
        }
        for d in self.packages[p].deps.iter().filter(|d| !d.optional) {
            todo.extend(d.features.iter().map(|f| (d.package, f.clone())));
            if d.default_features {
                todo.push((d.package, "default".to_string()));
            }
            self.ask(d.package, asked, todo);
        }
    }
}

fn packages(manifests: &[Manifest], files: &[String]) -> Vec<Package> {
    let with_package: Vec<&Manifest> = manifests.iter().filter(|m| table(&m.toml, "package").is_some_and(|p| p.get("name").is_some())).collect();
    let index = |dir: &str| with_package.iter().position(|m| m.dir == dir);
    let workspaces: Vec<&Manifest> = manifests.iter().filter(|m| m.toml.contains_key("workspace")).collect();
    let above = |dir: &str, root: &str| root.is_empty() || dir == root || dir.starts_with(&format!("{root}/"));
    let mut out: Vec<Package> = Vec::new();
    for m in &with_package {
        let p = table(&m.toml, "package").unwrap();
        let name = p["name"].as_str().unwrap_or_default().to_string();
        // The nearest workspace above that does not leave it out. Membership itself needs the path dependencies.
        let ws = workspaces.iter().filter(|w| above(&m.dir, &w.dir)).max_by_key(|w| w.dir.len()).copied();
        let mut deps = Vec::new();
        let shared = ws.and_then(|w| table(table(&w.toml, "workspace")?, "dependencies"));
        read_deps(&m.toml, m, shared.zip(ws.map(|w| w.dir.as_str())), &index, &mut deps);
        for (_, t) in table(&m.toml, "target").into_iter().flatten() {
            if let Some(t) = t.as_table() {
                read_deps(t, m, shared.zip(ws.map(|w| w.dir.as_str())), &index, &mut deps);
            }
        }
        let mut features: BTreeMap<String, Vec<String>> = table(&m.toml, "features").into_iter().flatten().map(|(k, v)| (k.clone(), strings(Some(v)))).collect();
        // An optional dependency is a feature of its own, unless a feature names it with `dep:`.
        let named: BTreeSet<String> = features.values().flatten().filter_map(|f| f.strip_prefix("dep:").map(String::from)).collect();
        for (k, v) in table(&m.toml, "dependencies").into_iter().flatten() {
            if v.get("optional").and_then(Value::as_bool) == Some(true) && !named.contains(k) {
                features.entry(k.clone()).or_default();
            }
        }
        out.push(Package {
            targets: targets(m, &name, p, files),
            name,
            dir: m.dir.clone(),
            features,
            deps,
            workspace: m.dir.clone(),
            default_member: true,
            proc_macro: table(&m.toml, "lib").and_then(|l| l.get("proc-macro").or(l.get("proc_macro"))).and_then(Value::as_bool) == Some(true),
        });
    }
    for w in &workspaces {
        let t = table(&w.toml, "workspace").unwrap();
        let (members, exclude, default) = (strings(t.get("members")), strings(t.get("exclude")), strings(t.get("default-members")));
        // An excluded directory leaves out what is under it, unless `members` names it.
        let left_out = |d: &str| exclude.iter().any(|x| above(d, &join(&w.dir, x))) && !members.iter().any(|x| join(&w.dir, x) == d);
        let mut inside: BTreeSet<usize> = (0..out.len()).filter(|&i| out[i].dir == w.dir || (matches(&members, &out[i].dir, &w.dir) && !left_out(&out[i].dir))).collect();
        // A path dependency under the workspace directory is a member too.
        let mut todo: Vec<usize> = inside.iter().copied().collect();
        while let Some(i) = todo.pop() {
            for d in out[i].deps.iter().map(|d| d.package) {
                let own = workspaces.iter().any(|o| o.dir == out[d].dir && o.dir != w.dir);
                if above(&out[d].dir, &w.dir) && !own && !left_out(&out[d].dir) && inside.insert(d) {
                    todo.push(d);
                }
            }
        }
        // Without `default-members`, a root that is a package is built alone, and a virtual one builds every member.
        let root_only = default.is_empty() && index(&w.dir).is_some();
        for i in inside {
            let dir = out[i].dir.clone();
            out[i].workspace = w.dir.clone();
            out[i].default_member = if root_only { dir == w.dir } else { default.is_empty() || matches(&default, &dir, &w.dir) };
        }
    }
    out
}

fn read_deps(t: &Table, m: &Manifest, shared: Option<(&Table, &str)>, index: &dyn Fn(&str) -> Option<usize>, out: &mut Vec<Dep>) {
    for (key, dev) in [("dependencies", false), ("build-dependencies", false), ("dev-dependencies", true)] {
        for (name, v) in table(t, key).into_iter().flatten() {
            let mut at = m.dir.as_str();
            let mut from = v;
            if v.get("workspace").and_then(Value::as_bool) == Some(true) {
                let Some((s, dir)) = shared.and_then(|(s, dir)| Some((s.get(name)?, dir))) else { continue };
                (from, at) = (s, dir);
            }
            let Some(package) = from.get("path").and_then(Value::as_str).and_then(|p| index(&join(at, p))) else { continue };
            let mut features = strings(v.get("features"));
            features.extend(strings(from.get("features")));
            out.push(Dep {
                name: name.replace('-', "_"),
                package,
                features,
                default_features: from.get("default-features").and_then(Value::as_bool) != Some(false),
                optional: v.get("optional").and_then(Value::as_bool) == Some(true),
                dev,
            });
        }
    }
}

fn targets(m: &Manifest, package: &str, p: &Table, files: &[String]) -> Vec<Target> {
    let has = |f: &str| files.binary_search_by(|x| x.as_str().cmp(f)).is_ok();
    let mut out = Vec::new();
    let lib = table(&m.toml, "lib");
    let written = |t: Option<&Table>, k: &str| t.and_then(|t| t.get(k)).and_then(Value::as_str).map(String::from);
    let flag = |t: Option<&Table>, k: &str, or: bool| t.and_then(|t| t.get(k)).and_then(Value::as_bool).unwrap_or(or);
    let root = join(&m.dir, &written(lib, "path").unwrap_or("src/lib.rs".into()));
    if has(&root) {
        let name = written(lib, "name").unwrap_or(package.to_string()).replace('-', "_");
        out.push(Target { kind: Kind::Lib, name, root, required: Vec::new(), test: flag(lib, "test", true), harness: flag(lib, "harness", true) });
    }
    for (kind, key, auto, dir) in [(Kind::Bin, "bin", "autobins", "src/bin"), (Kind::Example, "example", "autoexamples", "examples"), (Kind::Test, "test", "autotests", "tests"), (Kind::Bench, "bench", "autobenches", "benches")] {
        let mut found: BTreeMap<String, String> = BTreeMap::new();
        if flag(Some(p), auto, true) {
            if kind == Kind::Bin && has(&join(&m.dir, "src/main.rs")) {
                found.insert(package.to_string(), join(&m.dir, "src/main.rs"));
            }
            let under = format!("{}/", join(&m.dir, dir));
            for f in files.iter().filter(|f| f.starts_with(&under)) {
                let rest = &f[under.len()..];
                match rest.split_once('/') {
                    None => found.insert(rest.trim_end_matches(".rs").to_string(), f.clone()),
                    Some((d, "main.rs")) => found.insert(d.to_string(), f.clone()),
                    _ => None,
                };
            }
        }
        for t in m.toml.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_table) {
            let Some(name) = written(Some(t), "name") else { continue };
            let guess = || {
                let own = found.remove(&name);
                own.or_else(|| [format!("{dir}/{name}.rs"), format!("{dir}/{name}/main.rs")].iter().map(|f| join(&m.dir, f)).find(|f| has(f)))
            };
            let Some(root) = written(Some(t), "path").map(|x| join(&m.dir, &x)).or_else(guess) else { continue };
            found.retain(|_, f| *f != root);
            let on = matches!(kind, Kind::Bin | Kind::Test);
            out.push(Target { kind, name, root, required: strings(t.get("required-features")), test: flag(Some(t), "test", on), harness: flag(Some(t), "harness", true) });
        }
        out.extend(found.into_iter().map(|(name, root)| Target { kind, name, root, required: Vec::new(), test: matches!(kind, Kind::Bin | Kind::Test), harness: true }));
    }
    let build = join(&m.dir, p.get("build").and_then(Value::as_str).unwrap_or("build.rs"));
    if has(&build) {
        out.push(Target { kind: Kind::Build, name: "build script".into(), root: build, required: Vec::new(), test: false, harness: true });
    }
    out
}
