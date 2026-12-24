//! What a path means: modules, imports, re-exports, crates of the repo, and the methods of a type. Built once from every
//! file's declarations, then read by all threads.

use std::cell::RefCell;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use rustc_hash::{FxHashMap, FxHashSet};

use super::cfg::Cfg;
use super::read::{Decl, Impl, Source, What};
use super::types::Written;
use super::workspace::{Kind, Workspace};

/// One module of one crate. A file that two crates load (`tests/common/mod.rs`) is a module in each.
pub struct Module {
    pub parent: Option<usize>,
    pub krate: usize,
    pub within: Vec<String>,
    pub cfg: Cfg,
    pub decls: HashMap<String, Vec<u32>>,
    children: HashMap<String, usize>,
    /// Name to path, for `use a::b as name`.
    named: HashMap<String, Vec<Vec<String>>>,
    globs: Vec<Vec<String>>,
    public: bool,
    /// `pub use`: the path, and the name it gives (None: everything in it).
    open: Vec<(Vec<String>, Option<String>)>,
}

pub struct Crate {
    pub lib: bool,
    pub package: usize,
    /// Index in the package's targets.
    pub target: usize,
    pub root: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Found {
    Decl(u32),
    Module(usize),
    /// A variant of an enum.
    Variant(u32, String),
    /// `Type::name` for a type of the repo.
    Member(u32, String),
    /// Outside the repo: the path as far as it is known.
    Outside(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Ty {
    #[default]
    Unknown,
    /// Known to be no type of the repo: a type parameter with outside bounds, a number.
    Other,
    Decl(u32, Vec<Ty>),
    Outside(String, Vec<Ty>),
    Tuple(Vec<Ty>),
    /// Some type with these traits of the repo.
    Traits(Vec<u32>),
    /// A closure or function, with its result.
    Function(Box<Ty>),
}

/// Type parameters in scope, `Self` among them.
pub type Params = HashMap<String, Ty>;

#[derive(Default)]
pub struct Names {
    id: usize,
    pub files: Vec<String>,
    pub sources: Vec<Source>,
    /// First node of each file: node = start + index in `Source::decls`.
    pub start: Vec<u32>,
    pub node_file: Vec<u32>,
    pub modules: Vec<Module>,
    pub crates: Vec<Crate>,
    /// The modules each file is.
    pub of_file: Vec<Vec<usize>>,
    /// By package: what its crates call the other packages.
    outside: Vec<HashMap<String, usize>>,
    lib_of: Vec<Option<usize>>,
    /// By (type, name): functions and constants of its own `impl` blocks, and of the traits it has.
    own: FxHashMap<(u32, String), Vec<u32>>,
    by_trait: FxHashMap<(u32, String), Vec<u32>>,
    /// By type: the traits of the repo it has.
    traits_of: FxHashMap<u32, Vec<u32>>,
    /// By name: methods that traits of the repo add to outside types, with the type's name (None: any type).
    pub added: HashMap<String, Vec<(Option<String>, u32)>>,
    /// By trait: its functions and constants, and per function the ones that implement it.
    members: FxHashMap<u32, Vec<u32>>,
    pub implementers: FxHashMap<u32, Vec<u32>>,
    /// By type: functions of outside traits (`Display::fmt`, `Drop::drop`), which outside code calls.
    pub hidden: FxHashMap<u32, Vec<u32>>,
    deref: FxHashMap<u32, (usize, Written)>,
    /// Every method by name, for a call on a value whose type is not known.
    pub methods: HashMap<String, Vec<u32>>,
    /// By package: itself and the packages it uses, through others too.
    pub sees: Vec<HashSet<usize>>,
    pub derives: HashMap<String, u32>,
    /// `macro_rules!` by name, each with its crate.
    macros: HashMap<String, Vec<(usize, u32)>>,
    /// `(package, trait of an impl)` per impl, by (file, impl).
    pub trait_of: FxHashMap<(usize, usize), u32>,
    pub self_of: FxHashMap<(usize, usize), Ty>,
}

thread_local! {
    /// What a name means in a module, for the `Names` with this id: each thread keeps its own.
    static CACHE: RefCell<(usize, HashMap<(usize, String), Vec<Found>>)> = RefCell::new((0, HashMap::default()));
}

static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// Outside types that stand for what they hold when a method is called on them.
const SEE_THROUGH: [&str; 14] = ["Box", "Rc", "Arc", "Cow", "Ref", "RefMut", "MutexGuard", "RwLockReadGuard", "RwLockWriteGuard", "LazyLock", "Lazy", "ManuallyDrop", "Pin", "Reverse"];

/// Traits whose functions code calls by name or by an operator on the type, so no hidden call is assumed.
const CALLED: [&str; 14] = ["Default", "Add", "Sub", "Mul", "Div", "Rem", "Neg", "Not", "AddAssign", "SubAssign", "MulAssign", "DivAssign", "Index", "IndexMut"];

impl Names {
    pub fn new(ws: &Workspace, files: Vec<String>, sources: Vec<Source>) -> Names {
        let mut n = Names { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), files, sources, ..Names::default() };
        for (f, s) in n.sources.iter().enumerate() {
            n.start.push(n.node_file.len() as u32);
            n.node_file.extend(s.decls.iter().map(|_| f as u32));
        }
        n.of_file = vec![Vec::new(); n.files.len()];
        n.load(ws);
        for m in &n.modules {
            for (name, v) in &m.decls {
                if let Some(&d) = v.iter().find(|&&d| n.decl(d).what == Some(What::Macro)) {
                    n.macros.entry(name.clone()).or_default().push((m.krate, d));
                }
            }
        }
        n.link();
        n
    }

    pub fn decl(&self, nd: u32) -> &Decl {
        let f = self.node_file[nd as usize] as usize;
        &self.sources[f].decls[(nd - self.start[f]) as usize]
    }

    pub fn file(&self, nd: u32) -> &str {
        &self.files[self.node_file[nd as usize] as usize]
    }

    /// `file:path`, which waterline also takes as a target.
    pub fn id(&self, nd: u32) -> String {
        format!("{}:{}", self.file(nd), self.decl(nd).path)
    }

    fn an_impl(&self, nd: u32) -> Option<(usize, usize, &Impl)> {
        let f = self.node_file[nd as usize] as usize;
        self.decl(nd).in_impl.map(|i| (f, i, &self.sources[f].impls[i]))
    }

    /// The modules of every crate: from each target's root file through its `mod` declarations.
    fn load(&mut self, ws: &Workspace) {
        let index: HashMap<String, usize> = self.files.iter().enumerate().map(|(i, f)| (f.clone(), i)).collect();
        self.lib_of = vec![None; ws.packages.len()];
        for (pi, p) in ws.packages.iter().enumerate() {
            for (ti, t) in p.targets.iter().enumerate() {
                let Some(&file) = index.get(&t.root) else { continue };
                let krate = self.crates.len();
                let cfg = t.required.iter().fold(Cfg::Always, |c, f| c.and(Cfg::Feature(f.clone())));
                self.crates.push(Crate { package: pi, target: ti, lib: t.kind == Kind::Lib, root: self.modules.len() });
                if t.kind == Kind::Lib {
                    self.lib_of[pi] = Some(krate);
                }
                self.module(&index, None, krate, file, Vec::new(), cfg, true, &mut HashSet::default());
            }
            let mut names: HashMap<String, usize> = p.deps.iter().map(|d| (self.dep_name(ws, d), d.package)).collect();
            if let Some(t) = p.targets.iter().find(|t| t.kind == Kind::Lib) {
                names.entry(t.name.clone()).or_insert(pi);
            }
            self.outside.push(names);
        }
        self.sees = (0..ws.packages.len()).map(|p| {
            let mut seen = HashSet::from_iter([p]);
            let mut todo = vec![p];
            while let Some(p) = todo.pop() {
                todo.extend(ws.packages[p].deps.iter().map(|d| d.package).filter(|&d| seen.insert(d)));
            }
            seen
        }).collect();
    }

    /// A dependency under its own name is called by the library's name, which the package can set apart.
    fn dep_name(&self, ws: &Workspace, d: &super::workspace::Dep) -> String {
        let p = &ws.packages[d.package];
        let lib = p.targets.iter().find(|t| t.kind == Kind::Lib).map(|t| t.name.clone());
        lib.filter(|_| d.name == p.name.replace('-', "_")).unwrap_or_else(|| d.name.clone())
    }

    /// `owns`: the file is a crate root or a `mod.rs`, so its modules are next to it, not in a directory of its name.
    #[allow(clippy::too_many_arguments)]
    fn module(&mut self, index: &HashMap<String, usize>, parent: Option<usize>, krate: usize, file: usize, within: Vec<String>, cfg: Cfg, owns: bool, open: &mut HashSet<usize>) -> usize {
        let me = self.modules.len();
        let src = &self.sources[file];
        let cfg = if within.is_empty() { cfg.and(src.cfg.clone()) } else { cfg };
        let mut decls: HashMap<String, Vec<u32>> = HashMap::default();
        for (i, d) in src.decls.iter().enumerate().filter(|(_, d)| d.within == within && d.in_impl.is_none() && d.in_trait.is_none()) {
            decls.entry(d.name.clone()).or_default().push(self.start[file] + i as u32);
        }
        let (mut named, mut globs) = (HashMap::<String, Vec<Vec<String>>>::default(), Vec::new());
        for i in src.imports.iter().filter(|i| i.within == within) {
            match &i.name {
                Some(n) => named.entry(n.clone()).or_default().push(i.path.clone()),
                None => globs.push(i.path.clone()),
            }
        }
        let open_uses = src.imports.iter().filter(|i| i.within == within && i.public).map(|i| (i.path.clone(), i.name.clone())).collect();
        let mods: Vec<_> = src.modules.iter().filter(|m| m.within == within).cloned().collect();
        self.modules.push(Module { parent, krate, within: within.clone(), cfg: cfg.clone(), decls, children: HashMap::default(), named, globs, public: false, open: open_uses });
        self.of_file[file].push(me);
        // A file that loads itself would never end.
        if within.is_empty() && !open.insert(file) {
            return me;
        }
        let path = self.files[file].clone();
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
        let mut base = dir.to_string();
        if !owns {
            base = format!("{dir}/{}", name.trim_end_matches(".rs"));
        }
        for w in &within {
            base = format!("{base}/{w}");
        }
        for m in mods {
            let cfg = cfg.clone().and(m.cfg.clone());
            let child = if m.inline {
                let mut w = within.clone();
                w.push(m.name.clone());
                Some(self.module(index, Some(me), krate, file, w, cfg, owns, open))
            } else {
                let tries = match &m.path {
                    Some(p) if within.is_empty() => vec![(format!("{dir}/{p}"), true)],
                    Some(p) => vec![(format!("{base}/{p}"), true)],
                    None => vec![(format!("{base}/{}.rs", m.name), false), (format!("{base}/{}/mod.rs", m.name), true)],
                };
                let clean = |p: &str| crate::config::normalize(std::path::Path::new(p.trim_start_matches('/'))).to_string_lossy().replace('\\', "/");
                tries.iter().find_map(|(p, owns)| Some((*index.get(&clean(p))?, *owns))).map(|(f, owns)| self.module(index, Some(me), krate, f, Vec::new(), cfg, owns, open))
            };
            if let Some(c) = child {
                self.modules[c].public = m.public;
                self.modules[me].children.insert(m.name, c);
            }
        }
        if within.is_empty() {
            open.remove(&file);
        }
        me
    }

    /// Which type and trait each `impl` is for.
    fn link(&mut self) {
        for f in 0..self.files.len() {
            let Some(&first) = self.of_file[f].first() else { continue };
            for nd in 0..self.sources[f].decls.len() {
                let nd = self.start[f] + nd as u32;
                let (in_trait, derives) = (self.decl(nd).in_trait, self.decl(nd).derives.clone());
                if let Some(t) = in_trait {
                    self.members.entry(self.start[f] + t as u32).or_default().push(nd);
                }
                if let Some(name) = derives {
                    self.derives.insert(name, nd);
                }
            }
            for i in 0..self.sources[f].impls.len() {
                let im = self.sources[f].impls[i].clone();
                let m = self.inner(first, &im.within);
                let params = self.params(m, &im.generics, &Params::default());
                let ty = self.ty(m, &im.of, &params);
                let traits: Vec<Found> = im.for_trait.as_ref().map(|t| self.path(m, t)).unwrap_or_default();
                let of_repo = traits.iter().find_map(|t| match t {
                    Found::Decl(t) if self.decl(*t).what == Some(What::Trait) => Some(*t),
                    _ => None,
                });
                // `impl<T: Show> Loud for T`: any type.
                let blanket = matches!(&im.of, Written::Path(p, _) if p.len() == 1 && im.generics.iter().any(|(g, _)| *g == p[0]));
                if let Some(t) = of_repo {
                    self.trait_of.insert((f, i), t);
                    if let Ty::Decl(n, _) = &ty {
                        self.traits_of.entry(*n).or_default().push(t);
                    }
                }
                let trait_name = im.for_trait.as_ref().and_then(|t| t.last().cloned()).unwrap_or_default();
                if trait_name == "Deref"
                    && let (Ty::Decl(n, _), Some((_, to))) = (&ty, im.types.iter().find(|(n, _)| n == "Target"))
                {
                    self.deref.insert(*n, (m, to.clone()));
                }
                for k in 0..self.sources[f].decls.len() {
                    let nd = self.start[f] + k as u32;
                    if self.sources[f].decls[k].in_impl != Some(i) {
                        continue;
                    }
                    let name = self.sources[f].decls[k].name.clone();
                    let type_name = match &ty {
                        Ty::Decl(n, _) => {
                            let map = if im.for_trait.is_some() { &mut self.by_trait } else { &mut self.own };
                            map.entry((*n, name.clone())).or_default().push(nd);
                            if im.for_trait.is_some() && of_repo.is_none() && !CALLED.contains(&trait_name.as_str()) {
                                self.hidden.entry(*n).or_default().push(nd);
                            }
                            None
                        }
                        Ty::Outside(t, _) => Some(Some(t.clone())),
                        _ if blanket => Some(None),
                        Ty::Tuple(_) => Some(Some("()".into())),
                        _ => Some(None),
                    };
                    if let Some(t) = type_name {
                        self.added.entry(name.clone()).or_default().push((t, nd));
                    }
                    if self.sources[f].decls[k].has_self {
                        self.methods.entry(name.clone()).or_default().push(nd);
                    }
                }
                self.self_of.insert((f, i), ty);
            }
        }
        // Traits next: an impl may come before its trait in the files.
        let pairs: Vec<((usize, usize), u32)> = self.trait_of.iter().map(|(k, v)| (*k, *v)).collect();
        for ((f, i), t) in pairs {
            for (k, d) in self.sources[f].decls.iter().enumerate().filter(|(_, d)| d.in_impl == Some(i)) {
                if let Some(of) = self.member_of(t, &d.name) {
                    self.implementers.entry(of).or_default().push(self.start[f] + k as u32);
                }
            }
        }
        for v in self.implementers.values_mut() {
            v.sort_unstable();
        }
        let methods: Vec<(String, u32)> = self.members.values().flatten().filter(|&&n| self.decl(n).has_self).map(|&n| (self.decl(n).name.clone(), n)).collect();
        for (name, n) in methods {
            self.methods.entry(name).or_default().push(n);
        }
    }

    /// The trait of the repo that a function or constant belongs to: it is in the trait itself, or in an `impl` of it.
    pub fn trait_with(&self, nd: u32) -> Option<u32> {
        let (d, f) = (self.decl(nd), self.node_file[nd as usize] as usize);
        d.in_trait.map(|t| self.start[f] + t as u32).or_else(|| self.trait_of.get(&(f, d.in_impl?)).copied())
    }

    /// The trait's own function or constant with this name.
    pub fn member_of(&self, t: u32, name: &str) -> Option<u32> {
        self.members.get(&t)?.iter().copied().find(|&n| self.decl(n).name == name)
    }

    /// The module of `within` in the file of `m`.
    pub fn inner(&self, m: usize, within: &[String]) -> usize {
        within.iter().fold(m, |m, w| self.modules[m].children.get(w).copied().unwrap_or(m))
    }

    /// What a path means in a module. Several for a name with a type and a function, or one `cfg` switches between.
    pub fn path(&self, m: usize, path: &[String]) -> Vec<Found> {
        self.path_seen(m, path, &mut FxHashSet::default())
    }

    fn path_seen(&self, m: usize, path: &[String], seen: &mut FxHashSet<(usize, String)>) -> Vec<Found> {
        let Some(first) = path.first() else { return Vec::new() };
        let krate = &self.crates[self.modules[m].krate];
        let mut rest = &path[1..];
        let mut at: Vec<Found> = match first.as_str() {
            "crate" | "$crate" => vec![Found::Module(krate.root)],
            "self" => vec![Found::Module(m)],
            "super" => self.modules[m].parent.map(Found::Module).into_iter().collect(),
            "" => {
                let Some(name) = rest.first() else { return Vec::new() };
                rest = &rest[1..];
                self.outer(krate.package, name).unwrap_or_else(|| vec![Found::Outside(vec![name.clone()])])
            }
            name => {
                let here = self.lookup(m, name, seen);
                if !here.is_empty() { here } else { self.outer(krate.package, name).unwrap_or_else(|| vec![Found::Outside(vec![name.to_string()])]) }
            }
        };
        for name in rest {
            let mut next = Vec::new();
            for f in at {
                match f {
                    Found::Module(m) if name == "super" => next.extend(self.modules[m].parent.map(Found::Module)),
                    Found::Module(m) if name == "self" => next.push(Found::Module(m)),
                    Found::Module(m) => next.extend(self.lookup(m, name, seen)),
                    Found::Decl(n) => {
                        let d = self.decl(n);
                        match d.what {
                            Some(What::Enum) if d.variants.contains(name) => next.push(Found::Variant(n, name.clone())),
                            Some(What::Struct | What::Enum | What::Trait | What::Alias) => next.push(Found::Member(n, name.clone())),
                            _ => {}
                        }
                    }
                    Found::Outside(mut p) => {
                        p.push(name.clone());
                        next.push(Found::Outside(p));
                    }
                    Found::Variant(..) | Found::Member(..) => {}
                }
            }
            at = next;
        }
        at.dedup();
        at
    }

    fn outer(&self, package: usize, name: &str) -> Option<Vec<Found>> {
        let p = *self.outside[package].get(name)?;
        Some(self.lib_of[p].map(|c| Found::Module(self.crates[c].root)).into_iter().collect())
    }

    fn lookup(&self, m: usize, name: &str, seen: &mut FxHashSet<(usize, String)>) -> Vec<Found> {
        let key = (m, name.to_string());
        let kept = CACHE.with(|c| {
            let mut c = c.borrow_mut();
            if c.0 != self.id {
                *c = (self.id, HashMap::default());
            }
            c.1.get(&key).cloned()
        });
        if let Some(v) = kept {
            return v;
        }
        let md = &self.modules[m];
        let mut out: Vec<Found> = md.decls.get(name).into_iter().flatten().map(|&n| Found::Decl(n)).collect();
        out.extend(md.children.get(name).map(|&c| Found::Module(c)));
        // `pub use review::review`: the first name is the module, not the import that is being read.
        if !seen.insert(key.clone()) {
            return out;
        }
        for p in md.named.get(name).into_iter().flatten() {
            // `use serde::Serialize` inside a module that has its own `serde` child still means the crate when nothing
            // else is found, which `path_seen` handles; a path that starts with its own name must not find itself.
            out.extend(self.path_seen(m, p, seen));
        }
        if out.is_empty() {
            for g in &md.globs {
                for f in self.path_seen(m, g, seen) {
                    match f {
                        Found::Module(g) => out.extend(self.lookup(g, name, seen)),
                        Found::Decl(n) if self.decl(n).variants.iter().any(|v| v == name) => out.push(Found::Variant(n, name.to_string())),
                        _ => {}
                    }
                }
            }
        }
        // `#[macro_export]` puts a macro at the root of its crate.
        if out.is_empty() && md.parent.is_none() && md.within.is_empty() {
            out.extend(self.exported(m, name));
        }
        let mut uniq = FxHashSet::default();
        out.retain(|f| uniq.insert(f.clone()));
        seen.remove(&key);
        // Inside a cycle the answer can be short: keep only one found with nothing open.
        if seen.is_empty() {
            CACHE.with(|c| c.borrow_mut().1.insert(key, out.clone()));
        }
        out
    }

    fn exported(&self, root: usize, name: &str) -> Option<Found> {
        self.macros(self.modules[root].krate, name).filter(|&n| self.decl(n).public).map(Found::Decl)
    }

    pub fn child_name(&self, parent: usize, child: usize) -> String {
        self.modules[parent].children.iter().find(|(_, c)| **c == child).map(|(n, _)| n.clone()).unwrap_or_default()
    }

    /// `macro_rules! name` anywhere in a crate: they are in scope by the order of the text, not by a path.
    pub fn macros(&self, krate: usize, name: &str) -> Option<u32> {
        self.macros.get(name)?.iter().find(|(k, _)| *k == krate).map(|&(_, n)| n)
    }

    /// What code outside a crate can name: its public declarations in public modules, and what it re-exports.
    pub fn exported_by(&self, krate: usize) -> FxHashSet<u32> {
        let (mut out, mut seen) = (FxHashSet::default(), FxHashSet::default());
        let mut todo = vec![self.crates[krate].root];
        while let Some(m) = todo.pop() {
            if !seen.insert(m) {
                continue;
            }
            let md = &self.modules[m];
            out.extend(md.decls.values().flatten().filter(|&&n| self.decl(n).public));
            todo.extend(md.children.values().filter(|&&c| self.modules[c].public));
            for (path, _) in &md.open {
                for f in self.path(m, path) {
                    match f {
                        Found::Decl(n) => {
                            out.insert(n);
                        }
                        Found::Module(m) => todo.push(m),
                        _ => {}
                    }
                }
            }
        }
        // The public functions of a type that can be named.
        for ((t, _), v) in &self.own {
            if out.contains(t) {
                out.extend(v.iter().filter(|&&n| self.decl(n).public));
            }
        }
        for (t, v) in &self.members {
            if out.contains(t) {
                out.extend(v);
            }
        }
        out
    }

    /// The type parameters of a declaration, over those around it.
    pub fn params(&self, m: usize, generics: &[(String, Vec<Written>)], around: &Params) -> Params {
        let mut out = around.clone();
        for (name, _) in generics {
            out.insert(name.clone(), Ty::Other);
        }
        for (name, bounds) in generics {
            let ty = self.bound(m, bounds, &out);
            out.insert(name.clone(), ty);
        }
        out
    }

    fn bound(&self, m: usize, bounds: &[Written], params: &Params) -> Ty {
        let mut traits = Vec::new();
        for b in bounds {
            let Written::Path(p, args) = b else { continue };
            match self.path(m, p).first() {
                Some(Found::Decl(t)) => traits.push(*t),
                Some(Found::Outside(p)) => match p.last().map(String::as_str) {
                    Some("Fn" | "FnMut" | "FnOnce") => return Ty::Function(Box::new(args.first().map(|a| self.ty(m, a, params)).unwrap_or_default())),
                    Some("Deref" | "AsRef" | "Borrow" | "Into") if args.len() == 1 => return self.ty(m, &args[0], params),
                    Some("Iterator" | "IntoIterator" | "DoubleEndedIterator" | "ExactSizeIterator" | "ParallelIterator") => return Ty::Outside("Iterator".into(), args.iter().map(|a| self.ty(m, a, params)).collect()),
                    Some("Future") => return args.first().map(|a| self.ty(m, a, params)).unwrap_or_default(),
                    _ => {}
                },
                _ => {}
            }
        }
        if traits.is_empty() { Ty::Other } else { Ty::Traits(traits) }
    }

    pub fn ty(&self, m: usize, w: &Written, params: &Params) -> Ty {
        self.ty_at(m, w, params, 0)
    }

    fn ty_at(&self, m: usize, w: &Written, params: &Params, depth: u32) -> Ty {
        // An alias of itself is an error to the compiler, and no reason to hang here.
        if depth > 12 {
            return Ty::Unknown;
        }
        let all = |v: &[Written]| v.iter().map(|a| self.ty_at(m, a, params, depth + 1)).collect::<Vec<_>>();
        match w {
            Written::Unknown | Written::Qualified(..) => Ty::Unknown,
            Written::Tuple(v) => Ty::Tuple(all(v)),
            Written::List(t, _) => Ty::Outside("Vec".into(), all(std::slice::from_ref(t))),
            Written::Function(t, _) => Ty::Function(Box::new(self.ty_at(m, t, params, depth + 1))),
            Written::Traits(b) => self.bound(m, b, params),
            Written::Path(p, args) => {
                if let [one] = &p[..]
                    && let Some(t) = params.get(one)
                {
                    return t.clone();
                }
                // `Self::Item`, `T::Out`: not followed.
                if p.len() == 2 && params.contains_key(&p[0]) {
                    return Ty::Unknown;
                }
                let found = self.path(m, p);
                for f in &found {
                    match f {
                        Found::Decl(n) => {
                            let d = self.decl(*n);
                            match d.what {
                                Some(What::Alias) => {
                                    let args = all(args);
                                    let inner: Params = d.generics.iter().enumerate().map(|(i, (g, _))| (g.clone(), args.get(i).cloned().unwrap_or(Ty::Other))).collect();
                                    return self.ty_at(self.home(*n), &d.ty, &inner, depth + 1);
                                }
                                Some(What::Struct | What::Enum) => return Ty::Decl(*n, all(args)),
                                Some(What::Trait) => return Ty::Traits(vec![*n]),
                                _ => {}
                            }
                        }
                        Found::Outside(p) => {
                            let name = p.last().cloned().unwrap_or_default();
                            let args = all(args);
                            // `io::Result<T>` and `anyhow::Result<T>` name only the good case.
                            return Ty::Outside(name, args);
                        }
                        _ => {}
                    }
                }
                Ty::Unknown
            }
        }
    }

    /// A module that holds a declaration: the first crate that loads its file.
    pub fn home(&self, nd: u32) -> usize {
        let f = self.node_file[nd as usize] as usize;
        self.of_file[f].first().map_or(0, |&m| self.inner(m, &self.decl(nd).within))
    }

    /// The type parameters in scope in a declaration: its own, those of its `impl` or trait, and `Self`.
    pub fn scope(&self, nd: u32, m: usize) -> Params {
        let d = self.decl(nd);
        let mut p = Params::default();
        if let Some((f, i, im)) = self.an_impl(nd) {
            p = self.params(m, &im.generics, &p);
            p.insert("Self".into(), self.self_of.get(&(f, i)).cloned().unwrap_or_default());
        } else if let Some(t) = d.in_trait {
            let t = self.start[self.node_file[nd as usize] as usize] + t as u32;
            p.insert("Self".into(), Ty::Traits(vec![t]));
        }
        self.params(m, &d.generics, &p)
    }

    /// The type of a field, or of the fields of a variant (`Variant.0`).
    pub fn field(&self, of: &Ty, name: &str) -> Option<(u32, Ty)> {
        match of {
            Ty::Decl(n, args) => {
                let d = self.decl(*n);
                match d.fields.iter().find(|(f, _)| f == name) {
                    Some((_, w)) => Some((*n, self.ty(self.home(*n), w, &filled(d, args)))),
                    None => self.derefed(*n).and_then(|t| self.field(&t, name)),
                }
            }
            Ty::Outside(t, args) if SEE_THROUGH.contains(&t.as_str()) => self.field(args.first()?, name),
            _ => None,
        }
    }

    fn derefed(&self, n: u32) -> Option<Ty> {
        let (m, w) = self.deref.get(&n)?;
        Some(self.ty(*m, w, &Params::default()))
    }

    /// `ty.name(...)` or `Type::name`: what it runs, each with whether that is certain. `Err`: the type is not known, or
    /// nothing in the repo has that name on it.
    pub fn method(&self, of: &Ty, name: &str) -> Result<Vec<(u32, bool)>, Miss> {
        let sure = |v: &Vec<u32>| v.iter().map(|&n| (n, true)).collect::<Vec<_>>();
        match of {
            Ty::Unknown => Err(Miss::Unknown),
            Ty::Decl(n, _) => {
                let key = (*n, name.to_string());
                if let Some(v) = self.own.get(&key).or_else(|| self.by_trait.get(&key)) {
                    return Ok(sure(v));
                }
                if let Some(v) = self.traits_of.get(n).into_iter().flatten().find_map(|&t| self.in_trait(t, name)) {
                    return Ok(vec![(v, true)]);
                }
                if let Some(t) = self.derefed(*n) {
                    return self.method(&t, name);
                }
                self.any_type(name)
            }
            Ty::Traits(ts) => match ts.iter().find_map(|&t| self.in_trait(t, name)) {
                Some(n) => Ok(vec![(n, true)]),
                None => self.any_type(name),
            },
            Ty::Outside(t, args) => {
                if SEE_THROUGH.contains(&t.as_str())
                    && let Some(Ok(v)) = args.first().map(|a| self.method(a, name))
                {
                    return Ok(v);
                }
                let v: Vec<(u32, bool)> = self.added.get(name).into_iter().flatten().filter(|(on, _)| on.as_ref().is_none_or(|o| o == t)).map(|&(_, n)| (n, true)).collect();
                if v.is_empty() { Err(Miss::Outside) } else { Ok(v) }
            }
            Ty::Other | Ty::Tuple(_) | Ty::Function(_) => self.any_type(name),
        }
    }

    fn any_type(&self, name: &str) -> Result<Vec<(u32, bool)>, Miss> {
        let v: Vec<(u32, bool)> = self.added.get(name).into_iter().flatten().filter(|(on, _)| on.is_none()).map(|&(_, n)| (n, false)).collect();
        if v.is_empty() { Err(Miss::Outside) } else { Ok(v) }
    }

    fn in_trait(&self, t: u32, name: &str) -> Option<u32> {
        let mut seen = FxHashSet::default();
        let mut todo = vec![t];
        while let Some(t) = todo.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some(n) = self.member_of(t, name) {
                return Some(n);
            }
            for s in &self.decl(t).supers {
                if let Written::Path(p, _) = s {
                    todo.extend(self.path(self.home(t), p).into_iter().filter_map(|f| if let Found::Decl(n) = f { Some(n) } else { None }));
                }
            }
        }
        None
    }

    /// What a function gives back when called on `on`.
    pub fn returns(&self, nd: u32, on: &Ty) -> Ty {
        let m = self.home(nd);
        let mut p = self.scope(nd, m);
        match (on, self.an_impl(nd)) {
            (Ty::Decl(_, args), Some((_, _, im))) => {
                // `impl<T> Bag<T>` called on a `Bag<Coin>`: `T` is `Coin`.
                if let Written::Path(_, written) = &im.of {
                    for (w, a) in written.iter().zip(args) {
                        if let Written::Path(w, _) = w
                            && let [w] = &w[..]
                            && im.generics.iter().any(|(g, _)| g == w)
                        {
                            p.insert(w.clone(), a.clone());
                        }
                    }
                }
                p.insert("Self".into(), on.clone());
            }
            (Ty::Unknown, _) => {}
            (_, _) if self.decl(nd).in_trait.is_some() => {
                p.insert("Self".into(), on.clone());
            }
            _ => {}
        }
        self.ty(m, &self.decl(nd).ty, &p)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Miss {
    Unknown,
    Outside,
}

fn filled(d: &Decl, args: &[Ty]) -> Params {
    d.generics.iter().enumerate().map(|(i, (g, _))| (g.clone(), args.get(i).cloned().unwrap_or(Ty::Other))).collect()
}
