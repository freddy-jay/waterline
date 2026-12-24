//! The code of the app before and after a diff, read file by file when asked, and what a name stands for in each.

use std::cell::RefCell;
use std::collections::BTreeSet;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;
use std::rc::Rc;

use rayon::prelude::*;

use crate::config::Config;
use crate::diff::Touched;
use crate::parse::{Module, parse};
use crate::props::Hunk;
use crate::report::Report;
use crate::resolve::{CODE_EXT, Resolver};

/// The files of both versions, from the diff between them.
pub struct Files<'r> {
    cfg: &'r Config,
    now: HashSet<String>,
    was: HashSet<String>,
    /// New path to old path, and the other way round.
    pub renamed: HashMap<String, String>,
    now_at: HashMap<String, String>,
    /// The deleted files and their text.
    pub deleted: HashMap<String, String>,
    hunks: HashMap<String, Vec<Hunk>>,
    /// The files read that are the same on both sides.
    same: RefCell<HashMap<String, Option<Rc<Module>>>>,
}

impl<'r> Files<'r> {
    pub fn new(rep: &'r Report, diff: &str, touched: &Touched) -> Self {
        let (renamed, deleted) = gone(diff);
        let now: HashSet<String> = rep.built.graph.files.iter().cloned().collect();
        let was_there = |f: &&String| !renamed.contains_key(*f) && !matches!(touched.get(*f), Some(None));
        let was = now.iter().filter(was_there).chain(renamed.values()).chain(deleted.keys()).cloned().collect();
        let now_at = renamed.iter().map(|(new, old)| (old.clone(), new.clone())).collect();
        Files { cfg: rep.cfg, now, was, renamed, now_at, deleted, hunks: crate::props::hunks(diff), same: RefCell::default() }
    }

    fn disk(&self, file: &str) -> Option<String> {
        std::fs::read_to_string(self.cfg.root.join(file)).ok()
    }

    pub fn now(&self) -> Tree<'_> {
        Tree::new(self, &self.now, |f| self.disk(f))
    }

    pub fn was(&self) -> Tree<'_> {
        Tree::new(self, &self.was, |f| {
            if let Some(t) = self.deleted.get(f) {
                return Some(t.clone());
            }
            let new = self.now_path(f);
            let text = self.disk(new)?;
            self.hunks.get(new).map_or(Some(text.clone()), |h| crate::props::undo(&text, h))
        })
    }

    /// The diff leaves this file as it was.
    fn is_same(&self, file: &str) -> bool {
        !self.hunks.contains_key(file) && !self.renamed.contains_key(file) && !self.now_at.contains_key(file) && !self.deleted.contains_key(file)
    }

    /// The path a file of the current version had before.
    pub fn old_path<'f>(&'f self, file: &'f str) -> &'f str {
        self.renamed.get(file).map_or(file, String::as_str)
    }

    /// The path a file of the base version has now.
    pub fn now_path<'f>(&'f self, file: &'f str) -> &'f str {
        self.now_at.get(file).map_or(file, String::as_str)
    }
}

/// Where a name is declared: (file or package, name).
pub type Origins = BTreeSet<(String, String)>;

type Text<'t> = Box<dyn Fn(&str) -> Option<String> + 't>;

/// A version of the code: which files it has, and their text.
pub struct Tree<'t> {
    of: &'t Files<'t>,
    pub files: &'t HashSet<String>,
    pub resolver: Resolver<'t>,
    text: Text<'t>,
    read: RefCell<HashMap<String, Option<Rc<Module>>>>,
    starred: RefCell<HashMap<String, Option<Rc<Stars>>>>,
}

/// The files behind the `export *` lines of one file.
#[derive(Default)]
struct Stars {
    /// By the names they export.
    names: HashMap<String, Vec<String>>,
    /// Files with an `export *` of their own: any name may be in them.
    open: Vec<String>,
}

/// None when the file does not parse.
fn module_of(file: &str, text: &str) -> Option<Module> {
    Some(parse(Path::new(file), text, false)).filter(|m| m.parse_error.is_none())
}

impl<'t> Tree<'t> {
    fn new(of: &'t Files<'t>, files: &'t HashSet<String>, text: impl Fn(&str) -> Option<String> + 't) -> Self {
        Tree { of, files, resolver: Resolver::new(of.cfg, files), text: Box::new(text), read: RefCell::default(), starred: RefCell::default() }
    }

    pub fn text(&self, file: &str) -> Option<String> {
        (self.text)(file)
    }

    /// Reads these files at the same time, for `module` to answer from.
    pub fn read_ahead<'f>(&self, files: impl Iterator<Item = &'f str>) {
        let known = |f: &str| self.of.same.borrow().contains_key(f) || self.read.borrow().contains_key(f);
        let texts: Vec<(&str, Option<String>)> = files.filter(|f| !known(f)).map(|f| (f, self.text(f))).collect();
        let read: Vec<(&str, Option<Module>)> = texts.into_par_iter().map(|(f, t)| (f, t.and_then(|t| module_of(f, &t)))).collect();
        for (f, m) in read {
            self.kept(f).borrow_mut().insert(f.to_string(), m.map(Rc::new));
        }
    }

    /// Where the module of a file is kept: both versions share the files that are the same.
    fn kept(&self, file: &str) -> &RefCell<HashMap<String, Option<Rc<Module>>>> {
        if self.of.is_same(file) { &self.of.same } else { &self.read }
    }

    pub fn module(&self, file: &str) -> Option<Rc<Module>> {
        let known = self.kept(file);
        if let Some(m) = known.borrow().get(file) {
            return m.clone();
        }
        let m = self.text(file).and_then(|t| module_of(file, &t)).map(Rc::new);
        known.borrow_mut().insert(file.to_string(), m.clone());
        m
    }

    /// The declarations `name` of `file` stands for, through every re-export; empty when the file does not export it.
    /// None when that is not known.
    pub fn origins(&self, file: &str, name: &str, seen: &mut HashSet<(String, String)>) -> Option<Origins> {
        if !seen.insert((file.to_string(), name.to_string())) {
            return Some(Origins::new());
        }
        let is_code = Path::new(file).extension().and_then(|e| e.to_str()).is_some_and(|e| CODE_EXT.contains(&e));
        if name == "*" || !is_code {
            return Some(Origins::from([(file.to_string(), name.to_string())]));
        }
        let m = self.module(file)?;
        if let Some(local) = m.export_local(name) {
            return Some(Origins::from([(file.to_string(), local.to_string())]));
        }
        let mut out = Origins::new();
        let mut named = false;
        for r in m.reexports.iter().filter(|r| r.exported == name) {
            named = true;
            out.extend(self.behind(file, &r.spec, &r.imported, seen)?);
        }
        if !named && name != "default" {
            let stars = self.stars(file, &m)?;
            for t in stars.names.get(name).into_iter().chain([&stars.open]).flatten() {
                out.extend(self.origins(t, name, seen)?);
            }
        }
        Some(out)
    }

    /// For a file this version does not have: the origins of `name` in the file its imports found before. A new
    /// `field.ios.tsx` takes the place of `field.tsx`, and a new `money/index.ts` that of `money.ts`.
    pub fn replaced(&self, file: &str, name: &str) -> Option<Origins> {
        let (dir, base) = file.rsplit_once('/').unwrap_or(("", file));
        let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);
        let stem = [".ios", ".android", ".web", ".native"].iter().find_map(|p| stem.strip_suffix(p)).unwrap_or(stem);
        let mut found: BTreeSet<String> = self.resolver.resolve(file, &format!("./{stem}")).into_iter().collect();
        if stem == "index" && let Some(folder) = dir.rsplit('/').next().filter(|d| !d.is_empty()) {
            found.extend(self.resolver.resolve(dir, &format!("./{folder}")));
        }
        let mut out = Origins::new();
        for f in &found {
            out.extend(self.origins(f, name, &mut HashSet::default())?);
        }
        Some(out)
    }

    /// What the `export *` lines of a file lead to. None when one of them cannot be read: a package, a missing file.
    fn stars(&self, file: &str, m: &Module) -> Option<Rc<Stars>> {
        if let Some(s) = self.starred.borrow().get(file) {
            return s.clone();
        }
        let read = || {
            let mut out = Stars::default();
            for spec in &m.export_all {
                let to = self.resolver.resolve(file, spec);
                if to.is_empty() {
                    return None;
                }
                for t in to {
                    let of = self.module(&t)?;
                    if !of.export_all.is_empty() {
                        out.open.push(t);
                        continue;
                    }
                    for n in of.exported.iter().map(|e| &e.0).chain(of.reexports.iter().map(|r| &r.exported)) {
                        out.names.entry(n.clone()).or_default().push(t.clone());
                    }
                }
            }
            Some(Rc::new(out))
        };
        let s = read();
        self.starred.borrow_mut().insert(file.to_string(), s.clone());
        s
    }

    pub fn behind(&self, file: &str, spec: &str, name: &str, seen: &mut HashSet<(String, String)>) -> Option<Origins> {
        let to = self.resolver.resolve(file, spec);
        if to.is_empty() {
            return (!self.resolver.is_local(spec)).then(|| Origins::from([(spec.to_string(), name.to_string())]));
        }
        let mut out = Origins::new();
        for t in &to {
            out.extend(self.origins(t, name, seen)?);
        }
        Some(out)
    }
}

/// The files a diff renames (new path to old path) and deletes (with their text). Hunk sizes are counted, so a removed
/// line that itself starts with `--` is not read as a header.
fn gone(diff: &str) -> (HashMap<String, String>, HashMap<String, String>) {
    let (mut renamed, mut deleted) = (HashMap::default(), HashMap::default());
    let mut from = "";
    let mut is_deleted = false;
    let mut cur: Option<(&str, String)> = None;
    let mut left = 0usize;
    for ln in diff.split('\n') {
        if left > 0 {
            if let (Some(l), Some((_, text))) = (ln.strip_prefix('-'), &mut cur) {
                text.push_str(l);
                text.push('\n');
                left -= 1;
            }
        } else if ln.starts_with("diff --git ") {
            is_deleted = false;
            deleted.extend(cur.take().map(|(f, t)| (f.to_string(), t)));
        } else if ln.starts_with("deleted file mode ") {
            is_deleted = true;
        } else if let Some(f) = ln.strip_prefix("rename from ") {
            from = f;
        } else if let Some(to) = ln.strip_prefix("rename to ") {
            renamed.insert(to.to_string(), from.to_string());
        } else if let Some(f) = ln.strip_prefix("--- a/").filter(|_| is_deleted) {
            cur = Some((f, String::new()));
        } else if let Some(h) = ln.strip_prefix("@@ -").filter(|_| is_deleted) {
            let n = h.split(' ').next().unwrap_or("").split_once(',').map_or("1", |(_, n)| n);
            left = n.parse().unwrap_or(0);
        }
    }
    deleted.extend(cur.map(|(f, t)| (f.to_string(), t)));
    (renamed, deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_renames_and_the_text_of_deleted_files() {
        let d = "diff --git a/a.sql b/a.sql\ndeleted file mode 100644\n--- a/a.sql\n+++ /dev/null\n@@ -1,2 +0,0 @@\n--- a/note\n-x\n\
                 diff --git a/o.ts b/n.ts\nsimilarity index 90%\nrename from o.ts\nrename to n.ts\n--- a/o.ts\n+++ b/n.ts\n@@ -1 +1 @@\n-x\n+y";
        let (renamed, deleted) = gone(d);
        assert_eq!(renamed, HashMap::from_iter([("n.ts".to_string(), "o.ts".to_string())]));
        assert_eq!(deleted, HashMap::from_iter([("a.sql".to_string(), "-- a/note\nx\n".to_string())]));
    }
}
