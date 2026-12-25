//! The declarations of every Rust file and what each uses. Each file is parsed once: one thread keeps its syntax while
//! all share the declarations, which the walk of the bodies needs from every other file.

use std::collections::{BTreeMap, VecDeque};
use rustc_hash::FxHashMap as HashMap;
use std::sync::{Arc, mpsc};

use anyhow::{Result, anyhow, bail};

use super::ask::{Asked, Asks};
use super::body::{self, Arm, Given, Io, Out, Sure, Text, Unsure, Use};
use super::cfg::Cfg;
use super::names::Names;
use super::read::{self, What};
use super::workspace::Workspace;
use crate::config::Config;

pub struct Graph {
    pub ws: Workspace,
    pub names: Names,
    /// Sorted by the declaration that uses, one per pair and condition.
    pub uses: Vec<Use>,
    /// By declaration: the uses of it, as indexes.
    users: Vec<Vec<u32>>,
    pub unsure: Vec<Unsure>,
    /// The files and tables that code saves and reads, and what each call gives, for `data`.
    pub io: Vec<Io>,
    pub given: Vec<Given>,
    /// The uses of each function that runs one command or another.
    pub arms: Vec<Arm>,
    /// What must be typed for the uses of a function to run, for `proof`.
    pub asked: Vec<Asked>,
    pub asks: Asks,
    /// Texts of one word in each declaration, and the programs of the repo it starts.
    pub words: Vec<(u32, String)>,
    pub programs: Vec<(u32, String)>,
    /// The text that a function gives back.
    pub texts: HashMap<u32, Text>,
    /// Files that did not parse: (file, why).
    pub errors: Vec<(String, String)>,
    pub ms: u128,
}

/// One step up: who uses a declaration, and how.
#[derive(Clone, Copy)]
pub struct Step {
    pub from: u32,
    pub by: u32,
}

/// What was reached, nearest first, each with the way there.
pub struct Reach {
    /// By declaration reached: the use that led to it. None for the start.
    pub steps: BTreeMap<u32, Option<Step>>,
    /// In the order found.
    pub order: Vec<u32>,
    pub far: BTreeMap<u32, u32>,
    pub sure: BTreeMap<u32, Sure>,
}

/// None when the repo has no Cargo package.
pub fn build(cfg: &Config) -> Result<Option<Graph>> {
    let t0 = std::time::Instant::now();
    let Some(ws) = Workspace::read(cfg)? else { return Ok(None) };
    let texts: Vec<String> = {
        use rayon::prelude::*;
        ws.files.par_iter().map(|f| std::fs::read(cfg.root.join(f)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()).collect()
    };
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16).min(ws.files.len().max(1));
    // The largest files first, each to the thread with the least so far.
    let mut by_size: Vec<usize> = (0..texts.len()).collect();
    by_size.sort_by_key(|&i| std::cmp::Reverse(texts[i].len()));
    let (mut parts, mut load) = (vec![Vec::new(); threads], vec![0usize; threads]);
    for i in by_size {
        let t = (0..threads).min_by_key(|&t| load[t]).unwrap();
        load[t] += texts[i].len();
        parts[t].push(i);
    }
    let gone = || anyhow!("reading the Rust files stopped early");
    let (names, outs, errors) = std::thread::scope(|s| -> Result<_> {
        let (tx, rx) = mpsc::channel();
        let mut names_to = Vec::new();
        let mut joins = Vec::new();
        for part in &parts {
            let (tx, texts) = (tx.clone(), &texts);
            let (ntx, nrx) = mpsc::channel::<Arc<Names>>();
            names_to.push(ntx);
            // Deeply nested code needs a deep stack: generated files nest far more than a person writes.
            let t = std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, move || {
                let mut kept = Vec::new();
                for &i in part {
                    match read::read(&texts[i], false) {
                        Ok((src, bodies)) => {
                            kept.push((i, bodies));
                            let _ = tx.send((i, Ok(src)));
                        }
                        Err(e) => {
                            let _ = tx.send((i, Err(e)));
                        }
                    }
                }
                drop(tx);
                let mut out = Out::default();
                let Ok(n) = nrx.recv() else { return out };
                for (f, bodies) in kept {
                    let mut bodies = bodies.into_iter().peekable();
                    let mut of: Vec<Option<read::Body>> = Vec::new();
                    for i in 0..n.sources[f].decls.len() {
                        of.push(bodies.next_if(|(d, _)| *d == i).map(|(_, b)| b));
                    }
                    for &m in n.of_file[f].iter().filter(|&&m| n.modules[m].within.is_empty()) {
                        for (i, b) in of.iter().enumerate() {
                            let m = n.inner(m, &n.sources[f].decls[i].within);
                            body::walk(&n, &mut out, n.start[f] + i as u32, m, b.as_ref());
                        }
                    }
                }
                out
            })?;
            joins.push(t);
        }
        drop(tx);
        let mut sources = vec![read::Source::default(); texts.len()];
        let mut errors = Vec::new();
        for (i, r) in rx {
            match r {
                Ok(s) => sources[i] = s,
                Err(e) => errors.push((ws.files[i].clone(), e)),
            }
        }
        errors.sort();
        let names = Arc::new(Names::new(&ws, ws.files.clone(), sources));
        for t in &names_to {
            t.send(names.clone()).map_err(|_| gone())?;
        }
        let outs = joins.into_iter().map(|j| j.join().map_err(|_| gone())).collect::<Result<Vec<Out>>>()?;
        Ok((Arc::into_inner(names).ok_or_else(gone)?, outs, errors))
    })?;
    let mut uses = Vec::new();
    let mut unsure = Vec::new();
    let (mut io, mut given, mut arms, mut words, mut programs, mut texts) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), HashMap::default());
    let (mut asked, mut gives) = (Vec::new(), HashMap::default());
    for o in outs {
        asked.extend(o.asked);
        gives.extend(o.gives);
        io.extend(o.io);
        given.extend(o.given);
        arms.extend(o.arms);
        texts.extend(o.texts);
        words.extend(o.words);
        programs.extend(o.programs);
        uses.extend(o.uses);
        unsure.extend(o.unsure);
    }
    let mut hop = |from: u32, to: u32| uses.push(Use { from, to, line: names.decl(to).first, sure: Sure::Inferred, cfg: Cfg::Always });
    // A call of a trait's function can run any of its implementations.
    for (&t, v) in &names.implementers {
        v.iter().for_each(|&i| hop(t, i));
    }
    // `Display::fmt`, `Drop::drop`: outside code calls them for whoever uses the type.
    for (&t, v) in &names.hidden {
        v.iter().for_each(|&i| hop(t, i));
    }
    // One use per pair and condition: the surest, then the first line.
    uses.sort_by(|a, b| (a.from, a.to, &a.cfg, a.sure, a.line).cmp(&(b.from, b.to, &b.cfg, b.sure, b.line)));
    uses.dedup_by(|b, a| (a.from, a.to) == (b.from, b.to) && a.cfg == b.cfg);
    unsure.sort();
    unsure.dedup();
    let mut users = vec![Vec::new(); names.node_file.len()];
    for (i, u) in uses.iter().enumerate() {
        users[u.to as usize].push(i as u32);
    }
    Ok(Some(Graph { ws, names, uses, users, unsure, io, given, arms, asked, asks: Asks { gives }, words, programs, texts, errors, ms: t0.elapsed().as_millis() }))
}

impl Graph {
    pub fn users(&self, nd: u32) -> impl Iterator<Item = &Use> {
        self.users[nd as usize].iter().map(|&i| &self.uses[i as usize])
    }

    /// What a declaration uses.
    pub fn uses_of(&self, nd: u32) -> &[Use] {
        let from = self.uses.partition_point(|u| u.from < nd);
        let to = self.uses.partition_point(|u| u.from <= nd);
        &self.uses[from..to]
    }

    /// The package a declaration is in: the first that loads its file. None: no crate loads it.
    pub fn package(&self, nd: u32) -> Option<usize> {
        let n = &self.names;
        n.of_file[n.node_file[nd as usize] as usize].first().map(|&m| n.crates[n.modules[m].krate].package)
    }

    /// Everything that uses `starts`, directly or through others. Confirmed ways come first: a declaration is inferred only
    /// when no confirmed way leads to it.
    pub fn reach(&self, starts: &[u32]) -> Reach {
        self.reach_too(starts, &[])
    }

    /// The same, also from `maybe`: inferred, as is all that only they lead to.
    pub fn reach_too(&self, starts: &[u32], maybe: &[u32]) -> Reach {
        let mut r = Reach { steps: BTreeMap::new(), order: Vec::new(), far: BTreeMap::new(), sure: BTreeMap::new() };
        for &s in starts {
            r.steps.insert(s, None);
            r.far.insert(s, 0);
            r.sure.insert(s, Sure::Confirmed);
        }
        let mut now: VecDeque<u32> = starts.iter().copied().collect();
        for level in [Sure::Confirmed, Sure::Inferred] {
            while let Some(nd) = now.pop_front() {
                r.order.push(nd);
                for u in self.users(nd).filter(|u| u.sure <= level) {
                    if let std::collections::btree_map::Entry::Vacant(e) = r.steps.entry(u.from) {
                        e.insert(Some(Step { from: nd, by: self.index(u) }));
                        r.far.insert(u.from, r.far[&nd] + 1);
                        r.sure.insert(u.from, level);
                        now.push_back(u.from);
                    }
                }
            }
            if level == Sure::Confirmed {
                now = std::mem::take(&mut r.order).into();
                for &s in maybe {
                    if let std::collections::btree_map::Entry::Vacant(e) = r.steps.entry(s) {
                        e.insert(None);
                        r.far.insert(s, 0);
                        r.sure.insert(s, Sure::Inferred);
                        now.push_back(s);
                    }
                }
            }
        }
        r
    }

    fn index(&self, u: &Use) -> u32 {
        // The uses are one list: the place in it is the id.
        ((u as *const Use as usize - self.uses.as_ptr() as usize) / std::mem::size_of::<Use>()) as u32
    }

    /// The declarations that `targets` name, sorted. An error when one names nothing.
    pub fn targets(&self, targets: &[String]) -> Result<Vec<u32>> {
        let mut out = Vec::new();
        for t in targets {
            let found = self.find(t);
            if found.is_empty() {
                let file = t.find(".rs").map_or(t.as_str(), |i| &t[..i + 3]);
                if let Some((_, why)) = self.errors.iter().find(|(f, _)| f == file) {
                    bail!("{file} did not parse: {why}");
                }
                bail!("{t}: no such Rust declaration. Write path/file.rs, path/file.rs:name, path/file.rs:Type::name or crate::module::name");
            }
            out.extend(found);
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// The declarations a target names: `path/file.rs`, `path/file.rs:name`, `path/file.rs:Type::name` or
    /// `crate::module::name`.
    pub fn find(&self, target: &str) -> Vec<u32> {
        let all = 0..self.names.node_file.len() as u32;
        if let Some(at) = target.find(".rs").filter(|&i| target[i + 3..].is_empty() || target[i + 3..].starts_with(':')) {
            let (file, name) = (&target[..at + 3], target[at + 3..].strip_prefix(':'));
            return all.filter(|&n| self.names.file(n) == file && name.is_none_or(|x| self.named(n, x))).collect();
        }
        let Some((_, last)) = target.rsplit_once("::") else { return Vec::new() };
        let last = last.to_string();
        all.filter(|&n| self.names.decl(n).name == last && self.full(n) == target).collect()
    }

    /// `Cart::show` also names `<Cart as Show>::show`, and `rounds` names `tests::rounds` when nothing else has it.
    fn named(&self, nd: u32, name: &str) -> bool {
        let d = self.names.decl(nd);
        d.path == name || plain(&d.path) == name
    }

    /// `crate::module::name`, as code in another crate would write it.
    pub fn full(&self, nd: u32) -> String {
        let n = &self.names;
        let Some(&m) = n.of_file[n.node_file[nd as usize] as usize].first() else { return n.decl(nd).path.clone() };
        let k = &n.crates[n.modules[m].krate];
        let root = &self.ws.packages[k.package].targets[k.target].name;
        let mut mods = Vec::new();
        let mut at = Some(m);
        while let Some(m) = at {
            let md = &n.modules[m];
            if let Some(p) = md.parent {
                mods.push(n.child_name(p, m));
            }
            at = md.parent;
        }
        mods.push(root.replace('-', "_"));
        mods.reverse();
        mods.push(plain(&n.decl(nd).path));
        mods.join("::")
    }

    pub fn what(&self, nd: u32) -> &'static str {
        self.names.decl(nd).what.map_or("", What::word)
    }
}

/// `<Cart as Show>::show` as `Cart::show`.
pub fn plain(path: &str) -> String {
    match (path.find('<'), path.find(" as "), path.find(">::")) {
        (Some(a), Some(b), Some(_)) if a < b => format!("{}{}{}", &path[..a], &path[a + 1..b], &path[path.rfind(">::").unwrap() + 1..]),
        _ => path.to_string(),
    }
}
