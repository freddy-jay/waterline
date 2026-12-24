//! The query cache as a way data takes: a save refreshes a key, and every screen that reads a query under that key shows
//! the new data. No import links the two, so the graph alone cannot tell. React Query and SWR.
//!
//! The answer is worked out only when a report asks, and only as far as it needs: first what the change refreshes, and
//! only when it refreshes something, who reads it. Keys are followed through constants and key factories (`values`).
//!
//! Inferred, not proven: a query with the same key is refreshed when it is on screen or opened again, and a query can
//! be turned off.

mod key;
mod read;

use std::collections::{BTreeMap, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use rayon::prelude::*;
use serde_json::{Value as Json, json};
use waterline_core::{Hit, TYPE_ONLY, Timing};

pub use key::Key;
pub use read::{Group, Lib};
use read::{Named, Use};

use crate::report::Report;
use crate::values::{Expr, Value, Values};

/// How many calls away from the change a refresh is looked for.
const DEPTH: u32 = 3;
const FIRST: usize = 6;
const FIRST_COMPACT: usize = 10;

/// What a call refreshes: one key, everything, or something that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum What {
    Key(Key, bool),
    All,
    Unread,
}

/// A place that refreshes or writes a query.
#[derive(Debug, Clone)]
pub struct Write {
    pub node: u32,
    /// Its position in the file.
    pub at: u32,
    pub line: u32,
    pub lib: Lib,
    pub what: What,
}

/// A declaration that reads a query; None: its key could not be read.
struct Reader {
    node: u32,
    lib: Lib,
    key: Option<Key>,
}

pub struct QueryCache<'r> {
    rep: &'r Report<'r>,
    values: Values<'r>,
    writes: HashMap<u32, Vec<Write>>,
    /// Files searched for writes.
    done: HashSet<u32>,
    readers: Option<Vec<Reader>>,
}

/// Whether the app uses a query library at all.
pub fn used(rep: &Report) -> bool {
    rep.built.packages.values().flatten().any(|(p, _)| Lib::of(p).is_some())
}

impl<'r> QueryCache<'r> {
    pub fn new(rep: &'r Report<'r>, files: &'r HashSet<String>) -> QueryCache<'r> {
        QueryCache { rep, values: Values::new(rep.cfg, files), writes: HashMap::default(), done: HashSet::default(), readers: None }
    }

    /// The uses in some files, with the declarations they are in and their keys (None: not read).
    fn read(&self, files: &[u32], words: &[&str], reads: bool) -> Vec<(u32, Use, Vec<What>)> {
        let all: Vec<Vec<_>> = files
            .par_iter()
            .map(|&f| {
                let path = self.rep.file(f);
                let Ok(text) = std::fs::read_to_string(self.rep.cfg.root.join(path)) else { return Vec::new() };
                if !words.iter().any(|w| text.contains(w)) {
                    return Vec::new();
                }
                let nodes = &self.rep.engine.file_nodes[f as usize];
                let node = |name: &str| nodes.iter().copied().find(|&n| self.rep.built.graph.node_name[n as usize] == name);
                let found = read::uses(path, &text).into_iter().filter(|u| u.reads == reads);
                found.filter_map(|u| Some((node(&u.decl)?, self.what(path, &u), u))).map(|(n, w, u)| (n, u, w)).collect()
            })
            .collect();
        all.into_iter().flatten().collect()
    }

    fn what(&self, file: &str, u: &Use) -> Vec<What> {
        let mut out = Vec::new();
        let mut key = |v: &Value| {
            for k in Key::read(&self.values, v) {
                let w = k.map_or(What::Unread, |k| What::Key(k, u.exact));
                if !out.contains(&w) {
                    out.push(w);
                }
            }
        };
        // Older versions take the key in place of the options.
        let mut options = |v: &Value| {
            for h in self.values.follow(v) {
                match h.expr {
                    Expr::List(_) | Expr::Text(_) | Expr::Join(_) => key(&h),
                    _ => key(&h.member("queryKey")),
                }
            }
        };
        match &u.named {
            Named::All => return vec![What::All],
            Named::Key(e) => key(&Value::new(e.clone(), file)),
            Named::Options(e) => options(&Value::new(e.clone(), file)),
            Named::Several(e) => options(&Value::new(e.clone(), file).member("queries").any()),
        }
        out
    }

    /// The queries a declaration refreshes itself.
    pub fn writes(&mut self, node: u32) -> &[Write] {
        let file = self.rep.built.graph.node_file[node as usize];
        if self.done.insert(file) {
            self.keep_writes(&[file]);
        }
        self.writes.get(&node).map_or(&[], Vec::as_slice)
    }

    /// Reads what these declarations refresh, for `writes` to answer from: many files at once.
    pub fn read_ahead(&mut self, nodes: &[u32]) {
        let mut files: Vec<u32> = nodes.iter().map(|&n| self.rep.built.graph.node_file[n as usize]).collect();
        files.retain(|&f| self.done.insert(f));
        self.keep_writes(&files);
    }

    fn keep_writes(&mut self, files: &[u32]) {
        for (node, u, what) in self.read(files, &read::WRITES, false) {
            let of = self.writes.entry(node).or_default();
            of.extend(what.into_iter().map(|what| Write { node, at: u.at, line: u.line, lib: u.lib, what }));
        }
    }

    fn code_files(&self) -> Vec<u32> {
        (0..self.rep.built.graph.files.len() as u32).filter(|&f| !crate::config::is_test_file(self.rep.file(f))).collect()
    }

    /// Every refresh in the app, in the order of the graph.
    pub fn all_writes(&mut self) -> Vec<Write> {
        let files: Vec<u32> = self.code_files().into_iter().filter(|&f| self.done.insert(f)).collect();
        self.keep_writes(&files);
        let mut out: Vec<Write> = self.writes.values().flatten().cloned().collect();
        out.sort_by_key(|w| (w.node, w.at));
        out
    }

    /// Every query in the app: the declaration that reads it and its key, None when that could not be read.
    pub fn reads(&mut self) -> Vec<(u32, Lib, Option<Key>)> {
        self.readers().iter().map(|r| (r.node, r.lib, r.key.clone())).collect()
    }

    fn readers(&mut self) -> &[Reader] {
        if self.readers.is_none() {
            let files = self.code_files();
            let mut out = Vec::new();
            for (node, u, what) in self.read(&files, &read::READS, true) {
                out.extend(what.into_iter().map(|w| Reader { node, lib: u.lib, key: if let What::Key(k, _) = w { Some(k) } else { None } }));
            }
            self.readers = Some(out);
        }
        self.readers.as_ref().unwrap()
    }

    /// The declarations that read what `w` refreshes, and whether the source tells they do.
    pub fn readers_of(&mut self, w: &Write) -> BTreeMap<u32, bool> {
        let mut out: BTreeMap<u32, bool> = BTreeMap::new();
        for r in self.readers().iter().filter(|r| r.lib == w.lib) {
            let sure = match (&w.what, &r.key) {
                (What::All, _) => Some(true),
                (What::Key(k, exact), Some(q)) => k.reaches(q, *exact),
                _ => None,
            };
            if let Some(sure) = sure {
                *out.entry(r.node).or_default() |= sure;
            }
        }
        out
    }

    /// What a declaration does beside its uses of `name`: see `read::beside`.
    pub fn beside(&self, node: u32, name: &str) -> Vec<Group> {
        let g = &self.rep.built.graph;
        let path = self.rep.file(g.node_file[node as usize]);
        std::fs::read_to_string(self.rep.cfg.root.join(path)).map(|t| read::beside(path, &t, &g.node_name[node as usize], name)).unwrap_or_default()
    }

    /// The declarations with a query of this library whose key could not be read.
    pub fn unread(&mut self, lib: Lib) -> Vec<u32> {
        let mut out: Vec<u32> = self.readers().iter().filter(|r| r.lib == lib && r.key.is_none()).map(|r| r.node).collect();
        out.sort();
        out.dedup();
        out
    }

    /// What `starts` refresh, themselves or in functions they call; how many calls away.
    fn near(&mut self, starts: &[u32]) -> Vec<(u32, Write)> {
        let mut seen: HashSet<u32> = starts.iter().copied().collect();
        let mut todo: VecDeque<(u32, u32)> = starts.iter().map(|&n| (n, 0)).collect();
        let mut out = Vec::new();
        while let Some((n, depth)) = todo.pop_front() {
            out.extend(self.writes(n).iter().map(|w| (depth, w.clone())));
            if depth == DEPTH {
                continue;
            }
            for (to, flags) in self.rep.engine.deps(n) {
                // A component it draws, or a store, does not run its saves by being used.
                let name = &self.rep.built.graph.node_name[to as usize];
                let runs = self.rep.built.reexports.contains(&to) || name.starts_with(|c: char| c.is_lowercase()) && name != "default";
                if flags & TYPE_ONLY == 0 && runs && seen.insert(to) {
                    todo.push_back((to, depth + 1));
                }
            }
        }
        out
    }
}

/// One key a change refreshes, and the screens that read it.
struct Refreshed {
    what: What,
    calls: u32,
    /// Where it is refreshed.
    by: Vec<(u32, u32)>,
    /// Each screen with the declaration that reads the key on it, and whether the source tells it does.
    screens: Vec<(u32, u32, bool)>,
}

/// What a change refreshes in the query cache.
#[derive(Default)]
pub struct Refreshes {
    keys: Vec<Refreshed>,
    /// Queries whose key could not be read: they may be refreshed too.
    unread: Vec<u32>,
    /// Refreshes whose key could not be read.
    pub unknown: Vec<(u32, String)>,
}

pub fn find(rep: &Report, starts: &[u32]) -> Refreshes {
    let mut out = Refreshes::default();
    if starts.is_empty() || !used(rep) {
        return out;
    }
    let files: HashSet<String> = rep.built.graph.files.iter().cloned().collect();
    let mut cache = QueryCache::new(rep, &files);
    let mut by_key: BTreeMap<(Lib, What), (u32, Vec<Write>)> = BTreeMap::new();
    for (calls, w) in cache.near(starts) {
        if w.what == What::Unread {
            out.unknown.push((w.node, format!("line {} refreshes a query, but its key could not be read", w.line)));
            continue;
        }
        by_key.entry((w.lib, w.what.clone())).or_insert_with(|| (calls, Vec::new())).1.push(w);
    }
    for ((lib, what), (calls, by)) in by_key {
        let mut screens: BTreeMap<u32, (bool, usize, u32)> = BTreeMap::new();
        for (reader, sure) in cache.readers_of(&by[0]) {
            let hits: Vec<Hit> = rep.engine.impact(&[reader]).draws;
            for h in hits.iter().filter(|h| h.timing != Timing::Later) {
                let e = screens.entry(h.screen).or_insert((sure, h.chain.len(), reader));
                // The screen's own reader first: a known key, then the nearest.
                if (!sure, h.chain.len()) < (!e.0, e.1) {
                    *e = (sure, h.chain.len(), reader);
                }
            }
        }
        if what != What::All {
            out.unread.extend(cache.unread(lib));
        }
        let screens = screens.into_iter().map(|(s, (sure, _, r))| (s, r, sure)).collect();
        let by = by.into_iter().map(|w| (w.node, w.line)).collect();
        out.keys.push(Refreshed { what, calls, by, screens });
    }
    out.unread.sort();
    out.unread.dedup();
    out.keys.sort_by_key(|k| k.calls);
    out
}

impl What {
    pub fn name(&self) -> String {
        match self {
            What::Key(k, _) => k.to_string(),
            _ => "every query".into(),
        }
    }
}

impl Refreshes {
    pub fn json(&self, rep: &Report, compact: bool) -> Json {
        let first = if compact { FIRST_COMPACT } else { usize::MAX };
        let screen = |&(s, reader, sure): &(u32, u32, bool)| {
            let mut v = if compact { json!({ "url": rep.built.graph.screens[s as usize].url }) } else { json!({ "screen": rep.screen_json(s) }) };
            v["reader"] = json!(rep.decl_id(reader));
            v["key_known"] = json!(sure);
            v
        };
        let key = |k: &Refreshed| {
            json!({
                "key": if let What::Key(k, _) = &k.what { json!(k.to_string()) } else { Json::Null },
                "calls": k.calls,
                "by": k.by.iter().map(|&(n, line)| json!({ "id": rep.decl_id(n), "line": line })).collect::<Vec<_>>(),
                "screens": k.screens.iter().take(first).map(screen).collect::<Vec<_>>(),
                "screens_more": k.screens.len().saturating_sub(first),
            })
        };
        json!({
            "keys": self.keys.iter().map(key).collect::<Vec<_>>(),
            "unread": self.unread.iter().take(first).map(|&n| rep.decl_id(n)).collect::<Vec<_>>(),
            "unread_more": self.unread.len().saturating_sub(first),
        })
    }

    pub fn text(&self, rep: &Report, all: bool) {
        if self.keys.is_empty() {
            return;
        }
        let first = if all { usize::MAX } else { FIRST };
        println!("\n{}", rep.b("What it refreshes in the query cache (inferred)"));
        for k in self.keys.iter().take(first) {
            let by: Vec<String> = k.by.iter().map(|&(n, line)| format!("{}:{line}", rep.short(rep.file(rep.built.graph.node_file[n as usize])))).collect();
            println!("  {}  {}", k.what.name(), rep.d(&format!("in {}", by.join(", "))));
            if k.screens.is_empty() {
                println!("    {}", rep.d("no screen found that reads it"));
                continue;
            }
            let mut urls: Vec<String> = Vec::new();
            // The ones the source tells first.
            for sure in [true, false] {
                for s in k.screens.iter().filter(|s| s.2 == sure) {
                    let u = format!("{}{}", rep.screen_label(s.0), if sure { "" } else { " (if the key matches)" });
                    if !urls.contains(&u) {
                        urls.push(u);
                    }
                }
            }
            let more = if urls.len() > first { format!(" +{} more", urls.len() - first) } else { String::new() };
            println!("    shown on {}{more}", urls.into_iter().take(first).collect::<Vec<_>>().join(", "));
        }
        if self.keys.len() > first {
            println!("  {}", rep.d(&format!("+{} more (--all lists them)", self.keys.len() - first)));
        }
        if !self.unread.is_empty() {
            let n = self.unread.len();
            let one = n == 1;
            println!("  {}", rep.d(&format!("{n} {} a query whose key could not be read, so {} may show it too", if one { "declaration has" } else { "declarations have" }, if one { "it" } else { "they" })));
        }
    }
}
