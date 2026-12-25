//! Builds the declaration graph: walk the source roots, parse in parallel, resolve imports, follow barrels.
//!
//! A node is one top-level declaration in one file, so the graph knows that `HomeCard` uses `formatWeight` from
//! `lib/format.ts` and not the other 40 things that file exports.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::fs;

use anyhow::Result;
use ignore::{DirEntry, WalkBuilder, WalkState};
use ignore::overrides::OverrideBuilder;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use waterline_core::{ALL, Graph, LATER, LAZY, Layout, MAYBE_LATER, PLATFORM_BITS, SIDE_EFFECT, Screen, TYPE_ONLY, file_platforms, mask_flag, platform_flag, platform_of};

use crate::config::Config;
use crate::system::Sql;
use crate::parse::{self, Decl, INIT, Module, WHOLE, When};
use crate::resolve::{CODE_EXT, Resolver};
use crate::routes::Adapter;
use crate::surfaces::triggers::{Edge, Move, Target};

/// `import { createDb as make } from '@acme/db'`, used by a declaration.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackageUse {
    pub spec: String,
    /// The export, or `default`, or `*` for the whole module.
    pub imported: String,
    pub local: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageMock {
    pub spec: String,
    /// The names replaced; None for every name.
    pub names: Option<Vec<String>>,
    /// Not by the test itself, but in a setup file or the test config.
    pub setup: bool,
}

/// The graph plus what the CLI needs beside the engine.
pub struct Built {
    pub graph: Graph,
    pub store_defs: crate::actions::Defs,
    /// file -> (declaration, first line, last line), for diff mode.
    pub ranges: HashMap<String, Vec<(String, u32, u32)>>,
    /// file -> the lines of each statement of its top-level code, which `ranges` leaves out. Only files that have some.
    pub top: HashMap<String, Vec<(u32, u32)>>,
    /// `file -> specifier` for local imports that found no file.
    pub unresolved: Vec<String>,
    /// Files the parser could not read fully.
    pub parse_errors: Vec<(String, String)>,
    pub file_index: FxHashMap<String, u32>,
    /// Files that import a state library (zustand, redux, jotai, ...): hub candidates for `--doctor`.
    pub state_files: Vec<String>,
    /// Nodes that are re-exports (`export { a } from`, or a name met through `export *`), not declarations.
    pub reexports: HashSet<u32>,
    /// Edges out of a `hubs` file that whoever uses their start always takes: what a function there uses on every call
    /// (`whole`), and what a re-export names. `--impact` follows them through the hub.
    pub whole: HashSet<(u32, u32)>,
    /// Declarations initialised by `createContext(...)`.
    pub context: HashSet<u32>,
    /// Declarations that are only types (`type Props`, `interface Props`) and re-exports of nothing else: nothing of
    /// them runs or draws.
    pub types: HashSet<u32>,
    /// Side-effect imports (`import './x'`) of a file with no top-level code: (importing file, imported file). The
    /// file is loaded, but nothing in it runs, so no edge stands for it in the graph; `--architecture` counts it.
    pub loads: Vec<(String, String)>,
    /// With `[features.entry]`: every import statement in use, as the importing file and the files it resolves to (a
    /// file and its platform twins).
    pub imports: Vec<(String, Vec<String>)>,
    /// With `--tests`: the test files, and per test file the nodes its `vi.mock`/`jest.mock` calls replace.
    pub tests: Vec<u32>,
    pub mocks: HashMap<u32, Vec<u32>>,
    /// For the surface layer (`surfaces`): per node, the package imports it uses at runtime as (spec, imported name), with
    /// the local name for a default or namespace import,
    /// the calls that may open a popup, and the object literals it holds in a `const` (name, keys, the components each
    /// value draws).
    pub packages: HashMap<u32, Vec<(String, String)>>,
    /// With `--tests`: per node, the package names it uses at runtime, and per test file, the packages mocked in it.
    pub package_uses: HashMap<u32, Vec<PackageUse>>,
    pub package_mocks: HashMap<u32, Vec<PackageMock>>,
    /// With `--tests`: per test file, the nodes that a setup file or the test config replaces (`test_setup`). Only the
    /// test plan counts them: to pick the tests to run, one too many is safer.
    pub setup_mocks: HashMap<u32, Vec<u32>>,
    pub calls: HashMap<u32, Vec<(String, Option<String>)>>,
    pub objects: HashMap<u32, Vec<(String, crate::surfaces::scan::Keys)>>,
    /// Per node, the capitalised elements it draws: (name, how many elements it is inside, `title`).
    pub elements: HashMap<u32, Vec<(String, u32, Option<String>)>>,
    /// Per transparent wrapper, the name of the one component it always draws.
    pub wraps: HashMap<u32, String>,
    /// Per node, the moves it makes (navigations and popups opened), with the control that makes each.
    pub moves: HashMap<u32, Vec<Edge>>,
    /// With `[system]`: the entry points beside the screens and, once linked (`link_system`), the database and how sure
    /// each crossing is.
    pub system: Option<crate::system::SystemBuilt>,
    /// Changed dictionaries that nothing imports (`add_loose`).
    pub loose: HashSet<u32>,
    /// With `[system]`, until `link_system`: the edges so far and what the code hands the linker.
    unlinked: Option<(Deps, crate::system::Unlinked)>,
}

impl Built {
    /// Whether a node does not run in a test file: it mocks the node, or its setup does.
    pub fn replaces(&self, test: u32, node: u32) -> bool {
        [&self.mocks, &self.setup_mocks].into_iter().filter_map(|m| m.get(&test)).any(|l| l.contains(&node))
    }

    /// All nodes that do not run in a test file.
    pub fn replaced_in(&self, test: u32) -> HashSet<u32> {
        [&self.mocks, &self.setup_mocks].into_iter().filter_map(|m| m.get(&test)).flatten().copied().collect()
    }

    /// `[system]` is configured and its SQL is not read yet: the graph holds the app and the entry points' code only.
    pub fn is_unlinked(&self) -> bool {
        self.unlinked.is_some()
    }

    /// Not linked yet, and the links would add edges out of this declaration.
    pub fn crosses(&self, nd: u32) -> bool {
        self.unlinked.as_ref().is_some_and(|(deps, u)| u.types.contains(&nd) || crate::system::names::crosses(nd, deps, &u.crossings))
    }

    /// Not linked yet, and this declaration saves to a table or calls a database function that may: one whose name
    /// does not say that it reads.
    pub fn may_save(&self, nd: u32) -> bool {
        use crate::system::calls::Target;
        let saves = |c: &crate::system::calls::Call| c.target == Target::Rpc && !c.name.as_deref().is_some_and(crate::test_plan::reads) || c.target == Target::Table && c.ops & crate::system::sql::op::SAVE != 0;
        self.unlinked.as_ref().is_some_and(|(_, u)| u.crossings.iter().any(|c| c.node == nd && c.calls.iter().any(saves)))
    }

    /// Add a file nothing imports, as one node with no edges, so a review can hold it.
    pub fn add_loose(&mut self, file: &str) {
        let g = &mut self.graph;
        let fi = g.files.len() as u32;
        g.files.push(file.to_string());
        g.node_file.push(fi);
        g.node_name.push(WHOLE.to_string());
        g.edge_start.push(g.edges.len() as u32);
        self.file_index.insert(file.to_string(), fi);
        self.loose.insert(fi);
    }

    /// Read the SQL of `[system]` and add its nodes and links, once. Nodes made before keep their numbers.
    /// `sql`: the SQL when it is read already.
    pub fn link_system(&mut self, cfg: &Config, sql: Option<std::thread::JoinHandle<Sql>>) {
        let (Some(sys), Some((mut deps, mut code))) = (&cfg.system, self.unlinked.take()) else { return };
        let t0 = std::time::Instant::now();
        let g = &mut self.graph;
        let code_files = g.files.len();
        crate::system::names::follow(cfg, g, &self.ranges, &self.reexports, &deps, &mut code.crossings);
        let mut ids: HashMap<(u32, String), u32> = HashMap::default();
        let mut node = |f: &str, name: &str| {
            let fi = *self.file_index.entry(f.to_string()).or_insert_with(|| {
                g.files.push(f.to_string());
                g.files.len() as u32 - 1
            });
            *ids.entry((fi, name.to_string())).or_insert_with(|| {
                g.node_file.push(fi);
                g.node_name.push(name.to_string());
                g.node_file.len() as u32 - 1
            })
        };
        let mut edge = |from: u32, to: u32, flags: u32| add_edge(&mut deps, from, to, flags);
        let entries = self.system.take().map(|s| s.entries).unwrap_or_default();
        self.system = Some(crate::system::link(
            sql.map_or_else(|| Sql::read(&cfg.root, sys), |s| s.join().unwrap_or_else(|e| std::panic::resume_unwind(e))),
            entries,
            &code,
            crate::system::Linker { node: &mut node, edge: &mut edge, ranges: &mut self.ranges },
        ));
        g.hub_files.extend((code_files..g.files.len()).filter(|&i| cfg.is_hub(&g.files[i])).map(|i| i as u32));
        let e = Edges::new(&mut deps, g.node_file.len());
        (g.edge_start, g.edges, g.maybe, g.lazy) = (e.start, e.edges, e.maybe, e.lazy);
        crate::cache::count(&crate::cache::LINKS);
        crate::cache::since(&crate::cache::LINK_US, t0);
    }
}

/// Per node, the nodes it uses and the flags of each edge.
pub type Deps = Vec<FxHashMap<u32, u32>>;

/// Flags: TYPE_ONLY, SIDE_EFFECT, LAZY. Two edges between the same nodes keep only the flags both have.
/// Returns whether the edge is new.
fn add_edge(deps: &mut Deps, from: u32, to: u32, flags: u32) -> bool {
    if from == to {
        return false;
    }
    if deps.len() <= from as usize {
        deps.resize_with(from as usize + 1, Default::default);
    }
    let new = !deps[from as usize].contains_key(&to);
    let e = deps[from as usize].entry(to).or_insert(flags);
    // Low flags hold only when both edges have them; the platforms are those of either edge, and an edge with no
    // limit runs on all. The edge is as early as its earliest reference (render, then maybe, then later).
    let (a, b) = (*e & PLATFORM_BITS, flags & PLATFORM_BITS);
    let plat = if a == 0 || b == 0 || a | b == PLATFORM_BITS { 0 } else { a | b };
    let rank = |f: u32| if f & LATER != 0 { 0 } else if f & MAYBE_LATER != 0 { 1 } else { 2 };
    let timing = match rank(*e).max(rank(flags)) {
        0 => LATER,
        1 => MAYBE_LATER,
        _ => 0,
    };
    *e = (*e & flags & !PLATFORM_BITS & !(LATER | MAYBE_LATER)) | plat | timing;
    new
}

/// The edges as the engine takes them (CSR), sorted by target so the same code gives the same graph.
struct Edges {
    start: Vec<u32>,
    edges: Vec<u32>,
    maybe: Vec<(u32, u32)>,
    lazy: Vec<(u32, u32)>,
}

impl Edges {
    fn new(deps: &mut Deps, nodes: usize) -> Edges {
        deps.resize_with(nodes, Default::default);
        let mut out = Edges { start: Vec::with_capacity(nodes + 1), edges: Vec::new(), maybe: Vec::new(), lazy: Vec::new() };
        for (from, d) in deps.iter().enumerate() {
            out.start.push(out.edges.len() as u32);
            let mut list: Vec<(u32, u32)> = d.iter().map(|(&t, &f)| (t, f)).collect();
            list.sort_unstable();
            for &(t, f) in &list {
                if f & MAYBE_LATER != 0 {
                    out.maybe.push((from as u32, t));
                }
                if f & LAZY != 0 {
                    out.lazy.push((from as u32, t));
                }
            }
            out.edges.extend(list.into_iter().map(|(t, f)| t << waterline_core::SHIFT | (f & !(MAYBE_LATER | LAZY))));
        }
        out.start.push(out.edges.len() as u32);
        out
    }
}

const STATE_LIBS: [&str; 7] = [
    "zustand",
    "jotai",
    "valtio",
    "mobx",
    "redux",
    "@reduxjs/toolkit",
    "recoil",
];

pub fn source_files(cfg: &Config) -> Result<Vec<String>> {
    let mut ob = OverrideBuilder::new(&cfg.root);
    for g in &cfg.ignore {
        ob.add(&format!("!{g}"))?;
    }
    let overrides = ob.build()?;
    let mut dirs = cfg.sources.iter().map(|src| cfg.root.join(src)).filter(|dir| dir.exists());
    let Some(first) = dirs.next() else { return Ok(Vec::new()) };
    let mut walk = WalkBuilder::new(first);
    for dir in dirs {
        walk.add(dir);
    }
    walk.overrides(overrides).filter_entry(|e| e.file_name() != "node_modules").require_git(false);
    let (send, found) = std::sync::mpsc::channel();
    walk.build_parallel().run(|| {
        let send = send.clone();
        Box::new(move |e| {
            if let Some(file) = e.ok().and_then(|e| source_file(cfg, &e)) {
                let _ = send.send(file);
            }
            WalkState::Continue
        })
    });
    drop(send);
    let mut v: Vec<String> = found.into_iter().collect();
    v.sort();
    v.dedup();
    Ok(v)
}

/// The path from the root of an entry that is a file of code.
fn source_file(cfg: &Config, e: &DirEntry) -> Option<String> {
    if !e.file_type().is_some_and(|t| t.is_file()) {
        return None;
    }
    let name = e.file_name().to_string_lossy();
    let (_, ext) = name.rsplit_once('.')?;
    if name.ends_with(".d.ts") || !CODE_EXT.contains(&ext) {
        return None;
    }
    Some(e.path().strip_prefix(&cfg.root).ok()?.to_string_lossy().replace('\\', "/"))
}

/// A file that an `export * from` passes on: how it is written, the file, and the names that file exports when known.
type Star = (String, String, Option<std::rc::Rc<HashSet<String>>>);

struct Builder<'a> {
    /// Per file, what its `export *` statements pass on.
    stars: FxHashMap<String, std::rc::Rc<Vec<Star>>>,
    /// Per file, what each specifier in it resolves to.
    res_cache: FxHashMap<String, FxHashMap<String, Vec<String>>>,
    exp_cache: FxHashMap<String, std::rc::Rc<HashSet<String>>>,
    files: &'a [String],
    mods: &'a FxHashMap<&'a str, &'a Module>,
    resolver: &'a Resolver<'a>,
    file_ids: FxHashMap<String, u32>,
    file_names: Vec<String>,
    /// Per file, its nodes by name.
    node_ids: Vec<FxHashMap<String, u32>>,
    node_file: Vec<u32>,
    node_name: Vec<String>,
    def_cache: FxHashMap<String, FxHashMap<String, Vec<u32>>>,
    mod_cache: FxHashMap<String, Vec<(u32, u8)>>,
    /// The platforms each file runs on (see `file_platforms`).
    fmask: FxHashMap<String, u8>,
    /// Plain files whose platform twins cover every platform (`x.ts` next to `x.native.tsx` and `x.web.ts`): an
    /// import without a suffix never loads them at runtime; they only give types.
    shadowed: FxHashSet<String>,
    /// Edges found while resolving names through `export *`: (from, to, flags).
    extra: Vec<(u32, u32, u32)>,
    /// Names passed on by `export *`: (file, name) to the lines of the statement, for chains.
    star_lines: HashMap<(String, String), (u32, u32)>,
    /// Nodes that stand for a re-export.
    rex: HashSet<u32>,
}

impl<'a> Builder<'a> {
    fn file(&mut self, f: &str) -> u32 {
        if let Some(&i) = self.file_ids.get(f) {
            return i;
        }
        let i = self.file_names.len() as u32;
        self.file_names.push(f.to_string());
        self.file_ids.insert(f.to_string(), i);
        i
    }

    fn node(&mut self, file: &str, name: &str) -> u32 {
        let f = self.file(file);
        if let Some(id) = self.id(f, name) {
            return id;
        }
        let id = self.node_file.len() as u32;
        self.node_file.push(f);
        self.node_name.push(name.to_string());
        if self.node_ids.len() <= f as usize {
            self.node_ids.resize_with(f as usize + 1, Default::default);
        }
        self.node_ids[f as usize].insert(name.to_string(), id);
        id
    }

    /// The node of a name in a file, when there is one.
    fn id(&self, file: u32, name: &str) -> Option<u32> {
        self.node_ids.get(file as usize)?.get(name).copied()
    }

    /// The node of a declaration, or of a route file's top-level code: made before the edges are.
    fn made(&self, file: &str, name: &str) -> u32 {
        self.id(self.file_ids[file], name).expect("every declaration has a node")
    }

    fn resolve(&mut self, from: &str, spec: &str) -> Vec<String> {
        if let Some(v) = self.res_cache.get(from).and_then(|m| m.get(spec)) {
            return v.clone();
        }
        let v = self.resolver.resolve(from, spec);
        self.res_cache.entry(from.to_string()).or_default().insert(spec.to_string(), v.clone());
        v
    }

    /// The platforms an import of `spec` that resolved to `target` runs the target on: a platform file named without
    /// its suffix (`./x` to `x.web.tsx`) is for that platform, a plain file with twins is for what they leave. A spec
    /// that names the platform file (`./x.web`) or the exact file (`./x.tsx` to `x.tsx`) is no limit: the importer runs
    /// it wherever the importer runs. 0: no platform (a plain file its twins shadow: types only).
    fn res_mask(&self, spec: &str, target: &str) -> u8 {
        let tail = spec.rsplit('/').next().unwrap_or(spec);
        if target.rsplit('/').next() == Some(tail) {
            return ALL;
        }
        if self.shadowed.contains(target) {
            return 0;
        }
        if let Some(p) = platform_of(target) {
            let tail = CODE_EXT.iter().find_map(|e| tail.strip_suffix(e)?.strip_suffix('.')).unwrap_or(tail);
            if tail.strip_suffix(p).is_some_and(|s| s.ends_with('.')) {
                return ALL;
            }
        }
        self.fmask.get(target).copied().unwrap_or(ALL)
    }

    fn rex_node(&mut self, file: &str, name: &str) -> u32 {
        let id = self.node(file, name);
        self.rex.insert(id);
        id
    }

    /// The declarations an exported name of `file` stands for. A re-export is a node of its own in the re-exporting
    /// file (`export { a } from`), and so is a name found through `export *` (made here, with an edge to what it
    /// stands for), so the importer depends on the public entry point.
    fn stars(&mut self, file: &str, m: &Module) -> std::rc::Rc<Vec<Star>> {
        if let Some(v) = self.stars.get(file) {
            return v.clone();
        }
        let mut out = Vec::new();
        for spec in &m.export_all {
            for t in self.resolve(file, spec) {
                let names = self.mods.contains_key(t.as_str()).then(|| self.exports(&t));
                out.push((spec.clone(), t, names));
            }
        }
        let out = std::rc::Rc::new(out);
        self.stars.insert(file.to_string(), out.clone());
        out
    }
    fn definers(
        &mut self,
        file: &str,
        name: &str,
        seen: &mut HashSet<(String, String)>,
    ) -> Vec<u32> {
        if let Some(v) = self.def_cache.get(file).and_then(|m| m.get(name)) {
            return v.clone();
        }
        if !seen.insert((file.to_string(), name.to_string())) {
            return Vec::new();
        }
        let mut out = Vec::new();
        match self.mods.get(file).copied() {
            None => out.push(self.node(file, WHOLE)),
            Some(m) => {
                if let Some(local) = m.export_local(name).filter(|l| m.has(l)) {
                    out.push(self.node(file, local));
                } else if m.reexports.iter().any(|r| r.exported == name) {
                    out.push(self.rex_node(file, name));
                } else if name != "default" {
                    for (spec, t, names) in self.stars(file, m).iter() {
                        if names.as_ref().is_some_and(|names| !names.contains(name)) {
                            continue;
                        }
                        let inner = self.definers(t, name, seen);
                        if inner.is_empty() {
                            continue;
                        }
                        let id = self.rex_node(file, name);
                        if let Some(&l) = m.export_all_lines.get(spec) {
                            self.star_lines.entry((file.to_string(), name.to_string())).or_insert(l);
                        }
                        let flag = with_platform(0, self.res_mask(spec, t));
                        for n in inner {
                            self.extra.push((id, n, flag));
                        }
                        out.push(id);
                    }
                }
            }
        }
        dedup(&mut out);
        self.def_cache.entry(file.to_string()).or_default().insert(name.to_string(), out.clone());
        out
    }

    /// As `definers`, but a name the file does not export falls back to its top-level code.
    fn resolve_name(&mut self, file: &str, name: &str) -> Vec<u32> {
        let out = self.definers(file, name, &mut HashSet::default());
        if !out.is_empty() {
            return out;
        }
        match self.mods.get(file) {
            Some(m) if m.has(INIT) => vec![self.node(file, INIT)],
            _ => Vec::new(),
        }
    }

    /// The declarations a name exported by `file` stands for, followed through re-exports. None when any is unknown
    /// (a file that was not parsed, a namespace re-export, a name that is not there).
    fn component_decls(&mut self, file: &str, name: &str, depth: u8) -> Option<Vec<&'a Decl>> {
        let m: &'a Module = self.mods.get(file).copied()?;
        if depth > 8 {
            return None;
        }
        if let Some(local) = m.export_local(name).filter(|l| m.has(l)) {
            return Some(vec![&m.decls[m.decl_index[local]]]);
        }
        let mut out = Vec::new();
        if let Some(r) = m.reexports.iter().find(|r| r.exported == name) {
            if r.imported == "*" {
                return None;
            }
            for t in self.resolve(file, &r.spec) {
                out.extend(self.component_decls(&t, &r.imported, depth + 1)?);
            }
        } else if name != "default" {
            for spec in &m.export_all {
                for t in self.resolve(file, spec) {
                    if self.mods.contains_key(t.as_str()) && !self.exports(&t).contains(name) {
                        continue;
                    }
                    out.extend(self.component_decls(&t, name, depth + 1)?);
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// When a `Maybe` reference of `d` runs, over every site where its function escapes into a prop: the earliest
    /// proof wins. One site a child calls while drawing gives `Render`; any site that stays unknown gives `Maybe`;
    /// `Later` only when every child uses its prop only in handlers.
    fn maybe_when(&mut self, file: &str, m: &'a Module, d: &Decl, name: &str) -> When {
        let mut when = None;
        for (_, site) in d.sites.iter().filter(|s| s.0 == name) {
            let w = match site {
                Some((child, prop)) => self.prop_when(file, m, child, prop),
                None => When::Maybe,
            };
            when = Some(when.map_or(w, |x: When| x.max(w)));
        }
        when.unwrap_or(When::Maybe)
    }

    fn prop_when(&mut self, file: &str, m: &'a Module, child: &str, prop: &str) -> When {
        let decls: Option<Vec<&Decl>> = match m.bindings.get(child) {
            Some(bd) if bd.imported != "*" => {
                let mut v = Vec::new();
                for t in self.resolve(file, &bd.spec) {
                    match self.component_decls(&t, &bd.imported, 0) {
                        Some(d) => v.extend(d),
                        None => return When::Maybe,
                    }
                }
                Some(v)
            }
            Some(_) => None,
            None => m.decl_index.get(child).map(|&i| vec![&m.decls[i]]),
        };
        let Some(decls) = decls.filter(|d| !d.is_empty()) else { return When::Maybe };
        let has = |l: &Vec<String>| l.iter().any(|p| p == prop);
        if decls.iter().all(|d| has(&d.deferred_props)) {
            When::Later
        } else if decls.iter().all(|d| has(&d.drawn_props)) {
            When::Render
        } else {
            When::Maybe
        }
    }

    /// Everything a namespace, side-effect or dynamic import of `file` can reach, each with the platforms the way to it
    /// runs on (`ALL` when `file` itself holds it).
    fn module_nodes(&mut self, file: &str, seen: &mut HashSet<String>) -> Vec<(u32, u8)> {
        if let Some(v) = self.mod_cache.get(file) {
            return v.clone();
        }
        if !seen.insert(file.to_string()) {
            return Vec::new();
        }
        let mut out: Vec<(u32, u8)> = Vec::new();
        match self.mods.get(file).copied() {
            None => out.push((self.node(file, WHOLE), ALL)),
            Some(m) => {
                for d in &m.decls {
                    out.push((self.node(file, &d.name), ALL));
                }
                for r in &m.reexports {
                    out.push((self.rex_node(file, &r.exported), ALL));
                }
                for spec in &m.export_all {
                    for t in self.resolve(file, spec) {
                        let hop = self.res_mask(spec, &t);
                        for (n, mk) in self.module_nodes(&t, seen) {
                            out.push((n, narrow(hop, mk)));
                        }
                    }
                }
            }
        }
        let mut merged: Vec<(u32, u8)> = Vec::new();
        let mut at: HashMap<u32, usize> = HashMap::default();
        for (n, m) in out {
            match at.get(&n) {
                Some(&i) => merged[i].1 |= m,
                None => {
                    at.insert(n, merged.len());
                    merged.push((n, m));
                }
            }
        }
        self.mod_cache.insert(file.to_string(), merged.clone());
        merged
    }

    /// Every name a file exports, through `export *` too (cached: a big barrel is asked once per name).
    fn exports(&mut self, file: &str) -> std::rc::Rc<HashSet<String>> {
        if let Some(v) = self.exp_cache.get(file) {
            return v.clone();
        }
        let mut names = Vec::new();
        self.exported_names(file, &mut HashSet::default(), &mut names);
        let v = std::rc::Rc::new(names.into_iter().collect::<HashSet<_>>());
        self.exp_cache.insert(file.to_string(), v.clone());
        v
    }

    /// The names a file exports, through `export *` too, except `default`.
    fn exported_names(&mut self, file: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
        let Some(m) = self.mods.get(file).copied() else { return };
        if !seen.insert(file.to_string()) {
            return;
        }
        out.extend(m.exported.iter().map(|(e, _)| e.clone()).chain(m.reexports.iter().map(|r| r.exported.clone())));
        for spec in &m.export_all {
            for t in self.resolve(file, spec) {
                self.exported_names(&t, seen, out);
            }
        }
    }
}

/// Plain files whose platform twins together cover web, ios and android.
fn shadowed(files: &[String]) -> FxHashSet<String> {
    let base = |f: &str| f.rsplit_once('.').map_or(f, |(s, _)| s).to_string();
    let mut taken: HashMap<String, u8> = HashMap::default();
    for f in files {
        if let Some(p) = platform_of(f) {
            let stem = base(f);
            *taken.entry(stem[..stem.len() - p.len() - 1].to_string()).or_default() |= waterline_core::mask_of_name(p);
        }
    }
    files.iter().filter(|f| platform_of(f).is_none() && taken.get(&base(f)).is_some_and(|m| m & ALL == ALL)).cloned().collect()
}

/// The platforms of a way through two hops: both must run (when no platform does, the first hop's).
fn narrow(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        0 // a hop no platform runs: the whole way gives types only
    } else if a & b == 0 {
        a
    } else {
        a & b
    }
}

/// `flags` with its platform limit narrowed to `m`. `m` 0 (no platform runs it): the edge gives types only.
fn with_platform(flags: u32, m: u8) -> u32 {
    if m == 0 {
        return flags | TYPE_ONLY;
    }
    let g = match (flags & PLATFORM_BITS) >> 3 {
        0 => ALL,
        g => g as u8,
    };
    (flags & !PLATFORM_BITS) | mask_flag(narrow(g, m))
}

fn ty_flag(type_only: bool) -> u32 {
    if type_only { TYPE_ONLY } else { 0 }
}

fn dedup(v: &mut Vec<u32>) {
    let mut seen = HashSet::default();
    v.retain(|x| seen.insert(*x));
}

/// The whole graph: the app and, with `[system]`, the database linked in.
pub fn build(cfg: &Config, adapter: &dyn Adapter) -> Result<Built> {
    let sql = cfg.system.as_ref().map(|sys| Sql::start(&cfg.root, sys));
    let mut built = build_app(cfg, adapter)?;
    built.link_system(cfg, sql);
    Ok(built)
}

/// The graph of the code alone. With `[system]`, `Built::link_system` adds the rest when a query needs it
/// (`system::need`).
pub fn build_app(cfg: &Config, adapter: &dyn Adapter) -> Result<Built> {
    let files = source_files(cfg)?;
    let parsed: Vec<Module> = files
        .par_iter()
        .map(|f| match fs::read_to_string(cfg.root.join(f)) {
            Ok(text) => parse::parse(std::path::Path::new(f), &text, cfg.is_hub(f)),
            Err(e) => Module {
                parse_error: Some(e.to_string()),
                ..Default::default()
            },
        })
        .collect();
    let mods: FxHashMap<&str, &Module> = files
        .iter()
        .map(String::as_str)
        .zip(parsed.iter())
        .collect();
    let file_set: HashSet<String> = files.iter().cloned().collect();
    let resolver = Resolver::new(cfg, &file_set);
    // A test file is never a route, even under the routes directory.
    let routes = if cfg.tests {
        adapter.routes(&files.iter().filter(|f| !crate::config::is_test_file(f)).cloned().collect::<Vec<_>>())
    } else {
        adapter.routes(&files)
    };
    let route_files: HashSet<&str> = routes
        .screens
        .iter()
        .flat_map(|s| s.files.iter())
        .chain(routes.layouts.iter().map(|l| &l.file))
        .map(String::as_str)
        .collect();

    // What the imports of each file resolve to, found at the same time: the edges are then made one after the other.
    // `imports` (for `[entry]`) lists only what was asked for, so there nothing is found before.
    let imports_of = |(f, m): (&String, &Module)| {
        let named = m.bindings.values().map(|b| &b.spec).chain(m.reexports.iter().map(|r| &r.spec));
        let whole = m.side_imports.iter().chain(&m.export_all).chain(m.decls.iter().flat_map(|d| &d.dynamic).map(|d| &d.0));
        let mut found: FxHashMap<String, Vec<String>> = FxHashMap::default();
        for spec in named.chain(whole) {
            if !found.contains_key(spec) {
                found.insert(spec.clone(), resolver.resolve(f, spec));
            }
        }
        (f.clone(), found)
    };
    let res_cache = if cfg.entry.is_empty() { files.par_iter().zip(&parsed).map(imports_of).collect() } else { Default::default() };

    let mut b = Builder {
        res_cache,
        stars: Default::default(),
        exp_cache: Default::default(),
        files: &files,
        mods: &mods,
        resolver: &resolver,
        file_ids: Default::default(),
        file_names: Vec::new(),
        node_ids: Vec::new(),
        node_file: Vec::new(),
        node_name: Vec::new(),
        def_cache: Default::default(),
        mod_cache: Default::default(),
        fmask: files.iter().cloned().zip(file_platforms(&files)).collect(),
        shadowed: shadowed(&files),
        extra: Vec::new(),
        star_lines: HashMap::default(),
        rex: HashSet::default(),
    };
    for f in b.files {
        b.file(f);
    }
    for (f, m) in files.iter().zip(&parsed) {
        for d in &m.decls {
            b.node(f, &d.name);
        }
    }

    let mut deps: Deps = Vec::new();
    let mut links: Vec<(u32, Vec<String>)> = Vec::new();
    let mut packages: HashMap<u32, Vec<(String, String)>> = HashMap::default();
    let mut package_uses: HashMap<u32, Vec<PackageUse>> = HashMap::default();
    let mut calls: HashMap<u32, Vec<(String, Option<String>)>> = HashMap::default();
    let mut objects: HashMap<u32, Vec<(String, crate::surfaces::scan::Keys)>> = HashMap::default();
    let mut elements: HashMap<u32, Vec<(String, u32, Option<String>)>> = HashMap::default();
    let mut wraps: HashMap<u32, String> = HashMap::default();
    let mut moves: Vec<(u32, Vec<(u32, Move)>)> = Vec::new();
    let mut far: Vec<(u32, &[(String, Target)], &[crate::surfaces::far::Shown])> = Vec::new();
    let mut returns: HashMap<u32, Vec<String>> = HashMap::default();
    let mut navigates: HashMap<u32, Vec<(&'static str, Target)>> = HashMap::default();
    let mut field_paths: HashMap<u32, HashMap<String, Vec<String>>> = HashMap::default();
    // What a name a declaration uses stands for in another file: the declarations, and the field of them it reads.
    let mut called: HashMap<(u32, String), (Vec<u32>, Option<String>)> = HashMap::default();
    let mut unresolved: Vec<String> = Vec::new();
    let mut loads: Vec<(String, String)> = Vec::new();
    let mut whole: HashSet<(u32, u32)> = HashSet::default();
    let targets_for = |b: &mut Builder, file: &str, spec: &str, unresolved: &mut Vec<String>| {
        let t = b.resolve(file, spec);
        if t.is_empty() && resolver.is_local(spec) {
            unresolved.push(format!("{file} -> {spec}"));
        }
        t
    };

    for (file, m) in files.iter().zip(&parsed) {
        let is_route = route_files.contains(file.as_str());
        let hub = cfg.is_hub(file);
        let init = if m.has(INIT) || is_route {
            Some(b.node(file, INIT))
        } else {
            None
        };
        let mut side: Vec<(u32, u8)> = Vec::new();
        for spec in &m.side_imports {
            for t in targets_for(&mut b, file, spec, &mut unresolved) {
                let hop = b.res_mask(spec, &t);
                // A side-effect import runs the target's top-level code, and only that.
                match mods.get(t.as_str()) {
                    Some(tm) if tm.has(INIT) => side.push((b.node(&t, INIT), hop)),
                    Some(_) => loads.push((file.clone(), t.clone())),
                    None => {
                        let more = b.module_nodes(&t, &mut HashSet::default());
                        side.extend(more.into_iter().map(|(n, mk)| (n, narrow(hop, mk))));
                    }
                }
            }
        }
        for d in &m.decls {
            let id = b.node(file, &d.name);
            if !d.links.is_empty() {
                links.push((id, d.links.clone()));
            }
            if !d.calls.is_empty() {
                calls.insert(id, d.calls.clone());
            }
            if !d.objects.is_empty() {
                objects.insert(id, d.objects.clone());
            }
            if !d.elements.is_empty() {
                elements.insert(id, d.elements.clone());
            }
            if let Some(inner) = &d.wraps {
                wraps.insert(id, inner.clone());
            }
            if !d.returns.is_empty() {
                returns.insert(id, d.returns.clone());
            }
            if !d.field_paths.is_empty() {
                field_paths.insert(id, d.field_paths.iter().cloned().collect());
            }
            if !d.moves.is_empty() {
                moves.push((id, d.moves.clone()));
            }
            if !d.does.is_empty() || !d.shown.is_empty() {
                far.push((id, &d.does, &d.shown));
            }
            if !d.navigates.is_empty() {
                navigates.insert(id, d.navigates.clone());
            }
            // `router.push(playlistHref(id))`, `router.push(BASKET)`, `resumeOrder()`: the declaration that name is,
            // through this file's import.
            for to in d.moves.iter().map(|(_, mv)| &mv.to).chain(d.navigates.iter().map(|(_, to)| to)) {
                let (Target::Returned(name) | Target::Made(name, _)) = to else { continue };
                let (head, member) = name.split_once('.').map_or((name.as_str(), None), |(h, m)| (h, Some(m)));
                let Some(bd) = m.bindings.get(head) else { continue };
                let (wanted, field) = match member {
                    Some(m) if bd.imported == "*" => m.split_once('.').map_or((m, None), |(m, f)| (m, Some(f))),
                    m => (bd.imported.as_str(), m),
                };
                // `orders.resume()` on an imported object: its functions are not read.
                if field.is_some() && matches!(to, Target::Made(..)) {
                    continue;
                }
                if called.contains_key(&(id, name.clone())) {
                    continue;
                }
                let fns = b.resolve(file, &bd.spec).iter().flat_map(|t| b.resolve_name(t, wanted)).collect();
                called.insert((id, name.clone()), (fns, field.map(String::from)));
            }
            if m.has(INIT) && d.name != INIT {
                add_edge(&mut deps, id, init.unwrap(), 0); // importing anything from the file runs its top level
            }
            for (r, r_ty, later, plat, run) in &d.refs {
                let later = if *later == When::Maybe { b.maybe_when(file, m, d, r) } else { *later };
                let later = match later {
                    When::Later => LATER,
                    When::Maybe => MAYBE_LATER,
                    When::Render => 0,
                } | if *run { SIDE_EFFECT } else { 0 } | platform_flag(plat.as_deref());
                let always = d.whole.contains(r);
                if r != &d.name && m.has(r) {
                    let to = b.node(file, r);
                    add_edge(&mut deps, id, to, ty_flag(*r_ty) | later);
                    if always {
                        whole.insert((id, to));
                    }
                }
                let Some(bd) = m.bindings.get(r) else {
                    continue;
                };
                if !bd.type_only && !*r_ty && !resolver.is_local(&bd.spec) {
                    // `import BottomSheet from ...` and `import * as Menu from ...` go by their local name.
                    let name = if bd.imported == "default" || bd.imported == "*" { r.clone() } else { bd.imported.clone() };
                    packages.entry(id).or_default().push((bd.spec.clone(), name));
                    // A workspace package is code of the repo.
                    if cfg.tests && b.resolve(file, &bd.spec).is_empty() {
                        let used = PackageUse { spec: bd.spec.clone(), imported: bd.imported.clone(), local: r.clone() };
                        package_uses.entry(id).or_default().push(used);
                    }
                }
                for t in targets_for(&mut b, file, &bd.spec, &mut unresolved) {
                    let hop = b.res_mask(&bd.spec, &t);
                    let targets: Vec<(u32, u8)> = if bd.imported == "*" {
                        b.module_nodes(&t, &mut HashSet::default())
                    } else {
                        b.resolve_name(&t, &bd.imported).into_iter().map(|n| (n, ALL)).collect()
                    };
                    for (n, mk) in targets {
                        add_edge(&mut deps, id, n, with_platform(ty_flag(bd.type_only || *r_ty) | later, narrow(hop, mk)));
                        if always && bd.imported != "*" {
                            whole.insert((id, n));
                        }
                    }
                }
            }
            for (spec, ty, used) in &d.dynamic {
                for t in targets_for(&mut b, file, spec, &mut unresolved) {
                    let hop = b.res_mask(spec, &t);
                    let targets: Vec<(u32, u8)> = match used {
                        // Only the names the code takes; none at all: the module only runs.
                        Some(names) if names.is_empty() => {
                            b.resolve_name(&t, INIT).into_iter().map(|n| (n, ALL)).collect()
                        }
                        Some(names) => names
                            .iter()
                            .flat_map(|n| b.resolve_name(&t, n))
                            .map(|n| (n, ALL))
                            .collect(),
                        None => b.module_nodes(&t, &mut HashSet::default()),
                    };
                    for (n, mk) in targets {
                        add_edge(&mut deps, id, n, with_platform(ty_flag(*ty) | LAZY, narrow(hop, mk)));
                    }
                }
            }
        }
        // A re-export is a node of its own: it depends on what it names.
        for r in &m.reexports {
            let id = b.rex_node(file, &r.exported);
            if m.has(INIT) {
                add_edge(&mut deps, id, init.unwrap(), 0);
            }
            for t in targets_for(&mut b, file, &r.spec, &mut unresolved) {
                let hop = b.res_mask(&r.spec, &t);
                let targets: Vec<(u32, u8)> = if r.imported == "*" {
                    b.module_nodes(&t, &mut HashSet::default())
                } else {
                    b.resolve_name(&t, &r.imported).into_iter().map(|n| (n, ALL)).collect()
                };
                for (n, mk) in targets {
                    add_edge(&mut deps, id, n, with_platform(ty_flag(r.type_only), narrow(hop, mk)));
                    if hub && r.imported != "*" {
                        whole.insert((id, n));
                    }
                }
            }
        }
        if let Some(init) = init {
            for (n, mk) in side {
                add_edge(&mut deps, init, n, with_platform(SIDE_EFFECT, mk));
            }
            // A route file is loaded by the router, which uses what the file exports. An export that the file's own
            // code also uses is reached through that use (an exported helper called from a click handler is not drawn).
            if is_route {
                let exported: HashSet<&str> = m.exported.iter().map(|(_, local)| local.as_str()).collect();
                let used_here: HashSet<&str> = m
                    .decls
                    .iter()
                    .flat_map(|d| d.refs.iter().filter(move |r| r.0 != d.name).map(|r| r.0.as_str()))
                    .collect();
                for d in &m.decls {
                    if d.name != INIT && exported.contains(d.name.as_str()) && !used_here.contains(d.name.as_str()) {
                        let to = b.node(file, &d.name);
                        add_edge(&mut deps, init, to, 0);
                    }
                }
                for r in &m.reexports {
                    let to = b.rex_node(file, &r.exported);
                    add_edge(&mut deps, init, to, ty_flag(r.type_only));
                }
                for spec in &m.export_all {
                    for t in targets_for(&mut b, file, spec, &mut unresolved) {
                        let hop = b.res_mask(spec, &t);
                        for (n, mk) in b.module_nodes(&t, &mut HashSet::default()) {
                            add_edge(&mut deps, init, n, with_platform(0, narrow(hop, mk)));
                        }
                    }
                }
            }
        }
        // A barrel with `export *`: each name it passes on is a node of its own.
        if !m.export_all.is_empty() {
            let mut names: Vec<String> = b.exports(file).iter().cloned().collect();
            names.sort_unstable();
            for name in names.into_iter().filter(|n| n != "default") {
                b.definers(file, &name, &mut HashSet::default());
            }
        }
    }
    // What each test file mocks: the names it replaces in the module it names (a barrel's own entry, not the file
    // behind it, as the test runner swaps that module only), or every node of the module.
    let tests: Vec<u32> = if cfg.tests {
        files.iter().filter(|f| crate::config::is_test_file(f)).map(|f| b.file_ids[f]).collect()
    } else {
        Vec::new()
    };
    let mut mocks: HashMap<u32, Vec<u32>> = HashMap::default();
    let mut package_mocks: HashMap<u32, Vec<PackageMock>> = HashMap::default();
    let mut setup_mocks: HashMap<u32, Vec<u32>> = HashMap::default();
    let mut whole_mocks: Vec<(u32, u32, bool)> = Vec::new();
    let mut setups = crate::test_setup::Setups::new(&cfg.root);
    for &t in &tests {
        let file = b.file_names[t as usize].clone();
        let own = &mods[file.as_str()].mocks;
        // The test's own mock of a module wins over the one in a setup file.
        let mine: HashSet<String> = own.iter().flat_map(|(s, _)| b.resolve(&file, s).into_iter().chain([s.clone()])).collect();
        let own = own.iter().map(|(s, n)| (file.clone(), s, n, false));
        let shared = setups.of(&file).iter().map(|r| (r.from.clone(), &r.spec, &r.names, true));
        for (from, spec, names, setup) in own.chain(shared) {
            let targets = b.resolve(&from, spec);
            if setup && (mine.contains(spec) || targets.iter().any(|t| mine.contains(t))) {
                continue;
            }
            if targets.is_empty() && !resolver.is_local(spec) {
                package_mocks.entry(t).or_default().push(PackageMock { spec: spec.clone(), names: names.clone(), setup });
            }
            let mocks = if setup { &mut setup_mocks } else { &mut mocks };
            for target in targets {
                match names {
                    Some(names) => {
                        for n in names {
                            let nodes = b.definers(&target, n, &mut HashSet::default());
                            mocks.entry(t).or_default().extend(nodes);
                        }
                    }
                    None => whole_mocks.push((t, b.file(&target), setup)),
                }
            }
        }
    }
    for (from, to, flags) in std::mem::take(&mut b.extra) {
        add_edge(&mut deps, from, to, flags);
    }
    // A function called through a barrel is the one behind it.
    for (fns, _) in called.values_mut() {
        let mut seen: HashSet<u32> = fns.iter().copied().collect();
        let mut i = 0;
        while i < fns.len() {
            if b.rex.contains(&fns[i])
                && let Some(next) = deps.get(fns[i] as usize)
            {
                let mut next: Vec<u32> = next.keys().copied().filter(|&n| seen.insert(n)).collect();
                next.sort_unstable();
                fns.extend(next);
            }
            i += 1;
        }
    }
    let mut unlinked = None;
    let system = cfg.system.as_ref().map(|sys| {
        let entries = crate::system::entries(sys, &files, |f| b.node(f, INIT));
        // Runtime declarations only: an entry point does not run a type.
        let decls = |b: &Builder, node: u32| -> Vec<u32> {
            let f = b.node_file[node as usize];
            let m = b.mods[b.file_names[f as usize].as_str()];
            m.decls.iter().filter(|d| !d.ty).map(|d| b.made(&b.file_names[f as usize], &d.name)).collect()
        };
        // The entry runs its file: every top-level declaration of it.
        for e in &entries {
            for n in decls(&b, e.node) {
                add_edge(&mut deps, e.node, n, 0);
            }
        }
        let each = || files.iter().zip(&parsed).flat_map(|(f, m)| m.decls.iter().map(move |d| (f, d)));
        let id = |f: &String, d: &Decl| b.made(f, &d.name);
        unlinked = Some(crate::system::Unlinked {
            crossings: each()
                .filter(|(_, d)| !d.boundary.is_empty())
                .map(|(f, d)| crate::system::Crossing { node: id(f, d), calls: d.boundary.clone(), strings: d.strings.clone() })
                .collect(),
            types: each().filter(|(f, d)| !d.ty && sys.types.contains(f)).map(|(f, d)| id(f, d)).collect(),
        });
        crate::system::SystemBuilt { entries, ..Default::default() }
    });
    unresolved.sort();
    unresolved.dedup();

    let mut types: HashSet<u32> = files
        .iter()
        .zip(&parsed)
        .flat_map(|(f, m)| m.decls.iter().filter(|d| d.ty).map(move |d| (f, &d.name)))
        .map(|(f, n)| b.made(f, n))
        .collect();
    let inits: HashSet<u32> = (0..b.node_name.len() as u32).filter(|&n| b.node_name[n as usize] == INIT).collect();
    crate::erased::mark(&mut deps, &b.rex, &inits, &b.node_file, &mut types);
    let Edges { start: edge_start, edges, maybe, lazy } = Edges::new(&mut deps, b.node_file.len());

    let screens: Vec<Screen> = routes
        .screens
        .iter()
        .map(|s| Screen {
            id: s.id.clone(),
            url: s.url.clone(),
            section: s.section.clone(),
            tabs: s.tabs.clone(),
            files: s.files.iter().map(|f| b.file_ids[f]).collect(),
            nodes: s
                .files
                .iter()
                .map(|f| b.made(f, INIT))
                .collect(),
        })
        .collect();
    let layouts: Vec<Layout> = routes
        .layouts
        .iter()
        .map(|l| Layout {
            file: b.file_ids[&l.file],
            node: b.made(&l.file, INIT),
            wraps: routes.wraps(l).into_iter().map(|i| i as u32).collect(),
        })
        .collect();
    // The screens a link opens: the router's pick among the routes it matches (see `routes::most_specific`).
    // The same few links are written all over an app.
    let known: std::cell::RefCell<HashMap<String, Vec<u32>>> = Default::default();
    let opened = |l: &str| -> Vec<u32> {
        if let Some(found) = known.borrow().get(l) {
            return found.clone();
        }
        let all: Vec<u32> = (0..screens.len()).filter(|&si| adapter.opens(l, &screens[si].url)).map(|si| si as u32).collect();
        let found = crate::routes::most_specific(l, all, |si| screens[si as usize].url.as_str());
        known.borrow_mut().insert(l.to_string(), found.clone());
        found
    };
    // The screens a target opens, when `nd` names it.
    let screens_of = |nd: u32, to: &Target| -> Vec<u32> {
        let links: Vec<&String> = match to {
            Target::Link(l) => vec![l],
            Target::Returned(name) => {
                let (fns, field) = called.get(&(nd, name.clone())).map_or((&[][..], None), |(f, field)| (f.as_slice(), field.as_ref()));
                let paths = |f: &u32| match field {
                    Some(field) => field_paths.get(f).and_then(|m| m.get(field)),
                    None => returns.get(f),
                };
                fns.iter().filter_map(paths).flatten().collect()
            }
            _ => Vec::new(),
        };
        let mut screens: Vec<u32> = links.into_iter().flat_map(|l| opened(l)).collect();
        screens.sort_unstable();
        screens.dedup();
        screens
    };
    // The declarations that a name in the code of `nd` is, in its own file or imported.
    let mut meant: HashMap<u32, HashMap<String, Vec<u32>>> = HashMap::default();
    let mut resolve = |nd: u32, name: &str| -> Vec<u32> {
        if let Some(found) = meant.get(&nd).and_then(|m| m.get(name)) {
            return found.clone();
        }
        let file = b.file_names[b.node_file[nd as usize] as usize].clone();
        let m = &mods[file.as_str()];
        let (head, member) = name.split_once('.').map_or((name, None), |(h, m)| (h, Some(m)));
        let found: Vec<u32> = match (m.bindings.get(head), member) {
            // `orders.resume()` on an imported object: its functions are not read.
            (Some(bd), Some(_)) if bd.imported != "*" => vec![],
            (Some(bd), member) => b.resolve(&file, &bd.spec).iter().flat_map(|t| b.resolve_name(t, member.unwrap_or(&bd.imported))).collect(),
            (None, None) if m.has(name) => vec![b.node(&file, name)],
            _ => vec![],
        };
        meant.entry(nd).or_default().insert(name.to_string(), found.clone());
        found
    };
    let mut follow = crate::surfaces::far::Follow::default();
    for (id, does, shown) in far {
        follow.add(id, does, shown, &mut resolve);
    }
    let move_edges: HashMap<u32, Vec<Edge>> = moves
        .into_iter()
        .map(|(nd, ms)| {
            let mut list: Vec<Edge> = Vec::new();
            for (line, mv) in ms {
                for (at, (name, title)) in follow.popups(nd, &mv.to, &mut resolve) {
                    let to = Target::Component(name, title);
                    let mv = Move { via: "opens", to, trigger: mv.trigger.clone(), inside: mv.inside.clone() };
                    list.push(Edge { line, shown_in: Some(at), mv, screens: vec![] });
                }
                let name = match &mv.to {
                    Target::Made(name, _) => name,
                    Target::Field(..) | Target::Set(..) => continue,
                    to => {
                        let screens = screens_of(nd, to);
                        list.push(Edge { line, shown_in: None, mv, screens });
                        continue;
                    }
                };
                // The handler calls an imported function: its navigations, with this control.
                let from = list.len();
                for &f in called.get(&(nd, name.clone())).into_iter().flat_map(|(fns, _)| fns) {
                    for (via, to) in navigates.get(&f).into_iter().flatten() {
                        let mv = Move { via, to: to.clone(), trigger: mv.trigger.clone(), inside: vec![] };
                        // Platform files of one function often go to the same place.
                        if !list[from..].iter().any(|e| e.mv == mv) {
                            list.push(Edge { line, shown_in: None, screens: screens_of(f, to), mv });
                        }
                    }
                }
            }
            (nd, list)
        })
        .collect();
    let mut opens: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for (nd, ls) in links {
        opens.entry(nd).or_default().extend(ls.iter().flat_map(|l| opened(l)));
    }
    // A `"/"` is a link only where something goes there, so the home screen's links come from the moves too.
    let home: HashSet<u32> = opened("/").into_iter().collect();
    for (&nd, list) in &move_edges {
        opens.entry(nd).or_default().extend(list.iter().flat_map(|e| &e.screens).filter(|s| home.contains(s)));
    }
    let node_links: Vec<(u32, Vec<u32>)> =
        opens.into_iter().filter(|(_, to)| !to.is_empty()).map(|(nd, to)| (nd, to.into_iter().collect())).collect();
    let hub_files = b
        .file_names
        .iter()
        .enumerate()
        .filter(|(_, f)| cfg.is_hub(f))
        .map(|(i, _)| i as u32)
        .collect();

    let mut ranges = HashMap::default();
    let mut parse_errors = Vec::new();
    for (f, m) in files.iter().zip(&parsed) {
        ranges.insert(
            f.clone(),
            m.decls
                .iter()
                .filter(|d| d.name != INIT)
                .map(|d| (d.name.clone(), d.start_line, d.end_line))
                .chain(m.reexports.iter().map(|r| (r.exported.clone(), r.lines.0, r.lines.1)))
                .collect::<Vec<_>>(),
        );
    }
    for ((f, name), (a, z)) in std::mem::take(&mut b.star_lines) {
        if let Some(list) = ranges.get_mut(&f)
            && !list.iter().any(|(n, _, _): &(String, u32, u32)| *n == name)
        {
            list.push((name, a, z));
        }
    }
    for (f, m) in files.iter().zip(&parsed) {
        if let Some(e) = &m.parse_error {
            parse_errors.push((f.clone(), e.clone()));
        }
    }
    let top = files.iter().zip(&parsed).filter(|(_, m)| !m.top.is_empty()).map(|(f, m)| (f.clone(), m.top.clone())).collect();
    let state_files = files
        .iter()
        .zip(&parsed)
        .filter(|(_, m)| {
            m.bindings.values().any(|b| {
                STATE_LIBS
                    .iter()
                    .any(|l| b.spec.strip_prefix(l).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
            })
        })
        .map(|(f, _)| f.clone())
        .collect();
    let mut of_file: Vec<Vec<u32>> = vec![Vec::new(); b.file_names.len()];
    for (n, &f) in b.node_file.iter().enumerate() {
        of_file[f as usize].push(n as u32);
    }
    for (t, f, setup) in whole_mocks {
        let mocks = if setup { &mut setup_mocks } else { &mut mocks };
        mocks.entry(t).or_default().extend(&of_file[f as usize]);
    }
    let context = files
        .iter()
        .zip(&parsed)
        .flat_map(|(f, m)| m.decls.iter().filter(|d| d.context).map(move |d| (f, &d.name)))
        .map(|(f, n)| b.made(f, n))
        .collect();
    let graph = Graph {
        files: b.file_names,
        node_file: b.node_file,
        node_name: b.node_name,
        edge_start,
        edges,
        screens,
        layouts,
        layouts_mount: routes.layouts_mount,
        links: node_links,
        hub_files,
        maybe,
        lazy,
    };
    let imports = if cfg.entry.is_empty() {
        Vec::new()
    } else {
        b.res_cache.iter().flat_map(|(from, m)| m.values().map(move |to| (from, to))).filter(|(_, to)| !to.is_empty()).map(|(from, to)| (from.clone(), to.clone())).collect()
    };
    let built = Built {
        store_defs: Default::default(),
        graph,
        ranges,
        top,
        unresolved,
        parse_errors,
        file_index: b.file_ids,
        state_files,
        reexports: b.rex,
        whole,
        context,
        types,
        loads,
        imports,
        tests,
        mocks,
        packages,
        package_uses,
        package_mocks,
        setup_mocks,
        calls,
        objects,
        elements,
        wraps,
        moves: move_edges,
        system,
        loose: HashSet::default(),
        unlinked: unlinked.map(|u| (deps, u)),
    };
    // Freeing what was parsed takes time that nothing needs to wait for.
    std::thread::spawn(move || drop(parsed));
    Ok(built)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn dynamic_import_edges_are_listed_as_lazy() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/expo");
        let cfg = Config::load(&root, None).unwrap();
        let built = build(&cfg, crate::routes::adapter(&cfg).unwrap().as_ref()).unwrap();
        let g = &built.graph;
        let node = |file: &str, name: &str| {
            (0..g.node_name.len() as u32)
                .find(|&n| g.node_name[n as usize] == name && g.files[g.node_file[n as usize] as usize] == file)
                .unwrap_or_else(|| panic!("{file}:{name}"))
        };
        let names = |pairs: &[(u32, u32)]| -> Vec<String> {
            pairs.iter().map(|&(a, b)| format!("{}>{}", g.node_name[a as usize], g.node_name[b as usize])).collect()
        };
        let lazy = names(&g.lazy);
        // About.tsx: `onShare = () => void import('@/lib/actions').then((m) => m.share())`.
        let share = node("src/lib/actions.ts", "share");
        assert!(g.lazy.iter().any(|&(_, t)| t == share), "{lazy:?}");
        // Only code with a dynamic import makes lazy edges; static imports stay eager.
        for &(from, _) in &g.lazy {
            let f = &g.files[g.node_file[from as usize] as usize];
            assert!(std::fs::read_to_string(root.join(f)).unwrap().contains("import("), "{f}: {lazy:?}");
        }
        assert!(g.lazy.len() < g.edges.len() / 10, "{lazy:?}");
    }
}
