//! Changed lines that only re-export (`export { x } from './x'`, `export * from './x'`). A name that a file did not
//! export before, or that still stands for the same declaration, changes nothing for whoever draws it: moving files
//! into folders with an `index.ts` each is no change to any screen. When the declaration itself changed, it is reported
//! at its own file, and its reach goes through every re-export anyway.
//!
//! A name that now stands for another, unchanged declaration is still a change: every importer gets something else. So
//! is one in a new file that takes the place of another for the same import.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use serde_json::{Value, json};

use crate::config::Config;
use crate::diff::{self, Touched};
use crate::parse::{Module, parse};
use crate::report::Report;
use crate::resolve::{CODE_EXT, Resolver};

/// The note of a changed file where nothing else changed.
pub const NOTE: &str = "re-exports only";

struct Row {
    file: String,
    line: Option<u32>,
    name: String,
    /// The files of the declarations behind it, or the package.
    from: Vec<String>,
}

/// The changed re-exports that are no change of their own.
#[derive(Default)]
pub struct Passed {
    nodes: HashSet<u32>,
    rows: Vec<Row>,
}

/// Where a name is declared: (file or package, name).
type Origins = BTreeSet<(String, String)>;

type Text<'t> = Box<dyn Fn(&str) -> Option<String> + 't>;

/// A version of the code: which files it has, and their text.
struct Tree<'t> {
    files: &'t HashSet<String>,
    resolver: Resolver<'t>,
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

impl<'t> Tree<'t> {
    fn new(cfg: &'t Config, files: &'t HashSet<String>, text: impl Fn(&str) -> Option<String> + 't) -> Self {
        Tree { files, resolver: Resolver::new(cfg, files), text: Box::new(text), read: RefCell::default(), starred: RefCell::default() }
    }

    fn module(&self, file: &str) -> Option<Rc<Module>> {
        if let Some(m) = self.read.borrow().get(file) {
            return m.clone();
        }
        let m = (self.text)(file).map(|t| parse(Path::new(file), &t, false)).filter(|m| m.parse_error.is_none()).map(Rc::new);
        self.read.borrow_mut().insert(file.to_string(), m.clone());
        m
    }

    /// The declarations `name` of `file` stands for, through every re-export; empty when the file does not export it.
    /// None when that is not known.
    fn origins(&self, file: &str, name: &str, seen: &mut HashSet<(String, String)>) -> Option<Origins> {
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
    fn replaced(&self, file: &str, name: &str) -> Option<Origins> {
        let (dir, base) = file.rsplit_once('/').unwrap_or(("", file));
        let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);
        let stem = [".ios", ".android", ".web", ".native"].iter().find_map(|p| stem.strip_suffix(p)).unwrap_or(stem);
        let mut found: BTreeSet<String> = self.resolver.resolve(file, &format!("./{stem}")).into_iter().collect();
        if stem == "index" && let Some(folder) = dir.rsplit('/').next().filter(|d| !d.is_empty()) {
            found.extend(self.resolver.resolve(dir, &format!("./{folder}")));
        }
        let mut out = Origins::new();
        for f in &found {
            out.extend(self.origins(f, name, &mut HashSet::new())?);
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

    fn behind(&self, file: &str, spec: &str, name: &str, seen: &mut HashSet<(String, String)>) -> Option<Origins> {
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

/// The files a diff renames (new path to old path) and deletes. Lines of the files' own text start with `+`, `-` or a
/// space, and come after these headers.
fn moved(text: &str) -> (BTreeMap<String, String>, HashSet<String>) {
    let (mut renamed, mut deleted) = (BTreeMap::new(), HashSet::new());
    let mut from = "";
    let mut gone = false;
    for ln in text.lines() {
        if ln.starts_with("diff --git ") {
            gone = false;
        } else if ln.starts_with("deleted file mode ") {
            gone = true;
        } else if let Some(f) = ln.strip_prefix("rename from ") {
            from = f;
        } else if let Some(to) = ln.strip_prefix("rename to ") {
            renamed.insert(to.to_string(), from.to_string());
        } else if let Some(f) = ln.strip_prefix("--- a/").filter(|_| gone) {
            deleted.insert(f.to_string());
            gone = false;
        }
    }
    (renamed, deleted)
}

/// Finds them among the lines of a diff. `base`: the commit it is against; `text`: the diff; `starts`: the declarations
/// it changes.
pub fn find(rep: &Report, base: &str, text: &str, touched: &Touched, starts: &[u32]) -> Passed {
    let g = &rep.built.graph;
    let tests: HashSet<u32> = rep.built.tests.iter().copied().collect();
    let candidates: Vec<u32> =
        starts.iter().copied().filter(|n| rep.built.reexports.contains(n) && !tests.contains(&g.node_file[*n as usize])).collect();
    let mut out = Passed::default();
    if candidates.is_empty() {
        return out;
    }
    let root = &rep.cfg.root;
    let hunks = crate::props::hunks(text);
    let (renamed, deleted) = moved(text);
    let now_at: HashMap<&str, &str> = renamed.iter().map(|(new, old)| (old.as_str(), new.as_str())).collect();
    let files: HashSet<String> = g.files.iter().cloned().collect();
    let was_there = |f: &&String| !renamed.contains_key(*f) && !matches!(touched.get(*f), Some(None));
    let old_files: HashSet<String> = files.iter().filter(was_there).chain(renamed.values()).chain(&deleted).cloned().collect();
    let disk = |f: &str| std::fs::read_to_string(root.join(f)).ok();
    let now = Tree::new(rep.cfg, &files, disk);
    let was = Tree::new(rep.cfg, &old_files, |f| {
        if deleted.contains(f) {
            return diff::blobs(root, base, &[f]).ok()?.pop()?;
        }
        let new = now_at.get(f).copied().unwrap_or(f);
        let text = disk(new)?;
        hunks.get(new).map_or(Some(text.clone()), |h| crate::props::undo(&text, h))
    });
    let started: HashSet<(&str, &str)> =
        starts.iter().filter(|n| !rep.built.reexports.contains(n)).map(|&n| (rep.file(g.node_file[n as usize]), g.node_name[n as usize].as_str())).collect();
    for n in candidates {
        let (file, name) = (rep.file(g.node_file[n as usize]), g.node_name[n as usize].as_str());
        let Some(to) = now.origins(file, name, &mut HashSet::new()).filter(|o| !o.is_empty()) else { continue };
        let old = renamed.get(file).map_or(file, String::as_str);
        let same = || {
            let before = if was.files.contains(old) {
                was.origins(old, name, &mut HashSet::new())
            } else {
                was.replaced(old, name)
            };
            before.is_some_and(|b| b.is_empty() || b.into_iter().map(|(f, n)| (now_at.get(f.as_str()).map_or(f.clone(), |x| x.to_string()), n)).eq(to.iter().cloned()))
        };
        // A changed declaration is reported at its own file.
        if to.iter().all(|(f, n)| started.contains(&(f, n))) || same() {
            out.nodes.insert(n);
            let from: BTreeSet<String> = to.into_iter().map(|o| o.0).collect();
            out.rows.push(Row { file: file.to_string(), line: rep.line_of(n), name: name.to_string(), from: from.into_iter().collect() });
        }
    }
    out.rows.sort_by(|a, b| (&a.file, a.line, &a.name).cmp(&(&b.file, b.line, &b.name)));
    out
}

impl Passed {
    pub fn has(&self, node: u32) -> bool {
        self.nodes.contains(&node)
    }

    pub fn json(&self) -> Option<Value> {
        let row = |r: &Row| json!({ "file": r.file, "line": r.line, "name": r.name, "from": r.from });
        (!self.rows.is_empty()).then(|| Value::Array(self.rows.iter().map(row).collect()))
    }

    /// One line per file and what it re-exports from.
    pub fn text(&self, rep: &Report, all: bool) {
        if self.rows.is_empty() {
            return;
        }
        let mut groups: BTreeMap<(&str, &[String]), Vec<&Row>> = BTreeMap::new();
        for r in &self.rows {
            groups.entry((&r.file, &r.from)).or_default().push(r);
        }
        let most = if all { usize::MAX } else { 12 };
        println!("\n{}", rep.b("Re-exports only (no change of their own)"));
        for ((file, from), rows) in groups.iter().take(most) {
            let names = if all { rows.len() } else { 6 };
            let mut shown: Vec<&str> = rows.iter().take(names).map(|r| r.name.as_str()).collect();
            let more = format!("+{} more", rows.len().saturating_sub(names));
            if rows.len() > names {
                shown.push(&more);
            }
            let line = rows[0].line.map_or(String::new(), |l| format!(":{l}"));
            let from: Vec<&str> = from.iter().map(|f| rep.short(f)).collect();
            println!("  {}{line}  {}  {}", rep.short(file), shown.join(", "), rep.d(&format!("from {}", from.join(", "))));
        }
        if groups.len() > most {
            println!("  {}", rep.d(&format!("+{} more lines (--all prints each)", groups.len() - most)));
        }
    }
}
