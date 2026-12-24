//! `--architecture --within <DIR>`: keeps the report to the files below one directory. What crosses the limit is
//! counted, not listed.

use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::graph::Built;

/// A limit and what crosses it.
#[derive(Default)]
pub struct Limit {
    /// Repo-relative, ending in `/`; empty for the whole repo.
    dir: String,
    /// File pairs with an import, by the side that imports.
    from_outside: HashSet<(u32, u32)>,
    to_outside: HashSet<(u32, u32)>,
    /// Of both, those the feature map does not allow, and those that go around an entry file.
    pub not_allowed: usize,
    pub entry_bypasses: usize,
}

/// The directory given on the command line, relative to the cwd or to the repo root, as the graph writes paths.
pub fn dir(root: &Path, built: &Built, raw: &str) -> Result<String> {
    let slashed = |p: &str| {
        let p = p.replace('\\', "/");
        let p = p.trim_start_matches("./").trim_matches('/');
        if p.is_empty() || p == "." { String::new() } else { format!("{p}/") }
    };
    let from_cwd = std::env::current_dir()?.join(raw).canonicalize().ok();
    let from_cwd = from_cwd.and_then(|p| p.strip_prefix(root).ok().map(|r| slashed(&r.to_string_lossy())));
    from_cwd
        .into_iter()
        .chain([slashed(raw)])
        .find(|d| built.graph.files.iter().any(|f| super::code(f) && f.starts_with(d.as_str())))
        .map_or_else(|| bail!("--within {raw}: no source file below that directory"), Ok)
}

impl Limit {
    pub fn new(dir: &str) -> Limit {
        Limit { dir: dir.to_string(), ..Limit::default() }
    }

    pub fn holds(&self, file: &str) -> bool {
        file.starts_with(&self.dir)
    }

    /// Whether both files are inside. An import that crosses the limit is counted, once per pair of files.
    pub fn keeps(&mut self, files: &[String], from: u32, to: u32) -> bool {
        let (a, b) = (&files[from as usize], &files[to as usize]);
        match (self.holds(a), self.holds(b)) {
            (true, true) => return true,
            (false, false) => return false,
            _ if !super::code(a) || !super::code(b) => {}
            (false, true) => _ = self.from_outside.insert((from, to)),
            (true, false) => _ = self.to_outside.insert((from, to)),
        }
        false
    }

    /// Whether an import crosses the limit.
    pub fn crossed(&self, from: &str, to: &str) -> bool {
        self.holds(from) != self.holds(to)
    }

    pub fn text(&self) {
        let dir = if self.dir.is_empty() { "./" } else { &self.dir };
        println!("Within {dir}  (imports from outside: {}, to outside: {})", self.from_outside.len(), self.to_outside.len());
        let mut wrong = Vec::new();
        if self.not_allowed > 0 {
            wrong.push(format!("{} the map does not allow", self.not_allowed));
        }
        if self.entry_bypasses > 0 {
            wrong.push(format!("{} around a feature's entry", self.entry_bypasses));
        }
        if !wrong.is_empty() {
            println!("  Of these: {}. Run it without --within to list them.", wrong.join(", "));
        }
        println!();
    }

    pub fn json(&self) -> Value {
        json!({
            "dir": self.dir, "from_outside": self.from_outside.len(), "to_outside": self.to_outside.len(),
            "not_allowed": self.not_allowed, "entry_bypasses": self.entry_bypasses,
        })
    }
}
