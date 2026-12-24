//! Declarations that moved to another file word for word: new in one file, gone from another in the same diff, with the
//! same name and the same code (`same_code`), whichever of the two exports it. They change nothing on a screen, so they
//! are listed apart. One that was also edited stays a change, and says where it came from.
//!
//! The same words can still run differently in another file, so a moved declaration stays a change too when
//! - it reads a name that stands for something else there (another import, another declaration, another relative path),
//! - code that used another declaration of that name now gets this one,
//! - the two files differ in a directive such as `'use client'`, or its new file is a route or a layout.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::Visit;
use oxc_span::{GetSpan, SourceType};
use serde_json::{Value, json};

use crate::parse::{cooked, js};
use crate::report::Report;
use crate::resolve::{self, CODE_EXT};
use crate::same_code;
use crate::versions::{Files, Origins, Tree};
use waterline_core::{INIT, WHOLE};

/// The note of a changed file where nothing else changed.
pub const NOTE: &str = "moved code only";

/// Why a declaration that came from another file is still a change.
#[derive(Clone)]
enum Why {
    Edited,
    /// It names these, and they stand for something else in the new file.
    Reads(Vec<String>),
    /// This file used something else by that name before.
    Replaces(String),
    /// A directive such as `'use client'` is in one of the files only.
    Directive,
}

struct Row {
    file: String,
    line: Option<u32>,
    name: String,
    /// The files it was in.
    from: Vec<String>,
    why: Option<Why>,
}

/// The declarations of a diff that came from another file.
#[derive(Default)]
pub struct Moved {
    /// Those that are no change, and the whole-file nodes of files that hold nothing else.
    nodes: HashSet<u32>,
    /// Every one, by its node.
    rows: BTreeMap<u32, Row>,
    /// Where the unchanged ones were, by where they are.
    from: HashMap<(String, String), BTreeSet<String>>,
}

/// A new declaration, and the files of the base version that lost one of that name.
struct Candidate {
    node: u32,
    file: String,
    name: String,
    lost: Vec<String>,
}

/// The names on the removed lines of each file (by its old path) that may start a declaration: those that are not
/// indented. A cheap first look, so that a diff that moves nothing reads no file here.
fn removed_words(diff: &str) -> BTreeMap<&str, HashSet<&str>> {
    let mut out: BTreeMap<&str, HashSet<&str>> = BTreeMap::new();
    let mut file = "";
    let (mut old_left, mut new_left) = (0u32, 0u32);
    for ln in diff.split('\n') {
        if old_left > 0 && ln.starts_with('-') {
            old_left -= 1;
            let l = &ln[1..];
            if !l.starts_with([' ', '\t', '/', '*', '}', ')']) {
                let words = l.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).filter(|w| !w.is_empty());
                out.entry(file).or_default().extend(words);
            }
        } else if new_left > 0 && ln.starts_with('+') {
            new_left -= 1;
        } else if let Some(f) = ln.strip_prefix("--- a/") {
            file = f;
        } else if let Some(h) = ln.strip_prefix("@@ -") {
            let mut counts = h.split(' ').map(|p| p.split_once(',').map_or("1", |(_, n)| n).parse().unwrap_or(0));
            (old_left, new_left) = (counts.next().unwrap_or(0), counts.next().unwrap_or(0));
        }
    }
    out
}

/// Whether the diff may have moved one of `starts`: a new name in one file that is on a removed line of another.
pub struct Look<'d> {
    words: BTreeMap<&'d str, HashSet<&'d str>>,
    nodes: Vec<u32>,
}

/// A first look at a diff, without reading a file. `starts`: the declarations it changes.
pub fn look<'d>(rep: &Report, diff: &'d str, starts: &[u32]) -> Look<'d> {
    let g = &rep.built.graph;
    let words = removed_words(diff);
    let mut pages: HashSet<u32> = g.screens.iter().flat_map(|s| s.files.iter().copied()).collect();
    pages.extend(g.layouts.iter().map(|l| l.file));
    pages.extend(&rep.built.tests);
    let may_be = |n: &u32| {
        let (file, name) = (g.node_file[*n as usize], g.node_name[*n as usize].as_str());
        name != INIT
            && name != WHOLE
            && !rep.built.reexports.contains(n)
            && !pages.contains(&file)
            && is_code(rep.file(file))
            && words.iter().any(|(f, w)| *f != rep.file(file) && w.contains(name))
    };
    let nodes = starts.iter().copied().filter(may_be).collect();
    Look { words, nodes }
}

impl Look<'_> {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

fn is_code(file: &str) -> bool {
    Path::new(file).extension().and_then(|e| e.to_str()).is_some_and(|e| CODE_EXT.contains(&e))
}

/// Finds them. `touched`: the changed files; `starts`: the declarations the diff changes.
pub fn find(rep: &Report, files: &Files, now: &Tree, was: &Tree, look: &Look, touched: &[&str], starts: &[u32]) -> Moved {
    let mut out = Moved::default();
    let g = &rep.built.graph;
    let has = |t: &Tree, f: &str, name: &str| t.files.contains(f).then(|| t.module(f).map(|m| m.has(name)));
    let mut found: Vec<Candidate> = Vec::new();
    for &node in &look.nodes {
        let (file, name) = (rep.file(g.node_file[node as usize]), g.node_name[node as usize].as_str());
        // In a file that does not parse, nothing is known.
        if !matches!(has(was, files.old_path(file), name), None | Some(Some(false))) {
            continue;
        }
        let gone = |f: &&str| {
            is_code(f) && files.now_path(f) != file && has(was, f, name) == Some(Some(true)) && matches!(has(now, files.now_path(f), name), None | Some(Some(false)))
        };
        let lost: Vec<String> = look.words.iter().filter(|(_, w)| w.contains(name)).map(|(f, _)| *f).filter(gone).map(String::from).collect();
        if !lost.is_empty() {
            found.push(Candidate { node, file: file.to_string(), name: name.to_string(), lost });
        }
    }
    if found.is_empty() {
        return out;
    }

    // The code of both sides, each file read once.
    let alloc = Allocator::default();
    let mut old_trees: HashMap<&str, Option<Program>> = HashMap::default();
    let mut new_trees: HashMap<&str, Option<Program>> = HashMap::default();
    let read = |t: &Tree, f: &str| {
        let text = alloc.alloc_str(&t.text(f)?);
        same_code::read(&alloc, SourceType::from_path(Path::new(f)).unwrap_or_default(), text)
    };
    for c in &found {
        new_trees.entry(&c.file).or_insert_with(|| read(now, &c.file));
        for f in &c.lost {
            old_trees.entry(f).or_insert_with(|| read(was, f));
        }
    }
    let new_by: HashMap<&str, _> = new_trees.iter().filter_map(|(f, p)| Some((*f, same_code::by_name(p.as_ref()?)))).collect();
    let old_by: HashMap<&str, _> = old_trees.iter().filter_map(|(f, p)| Some((*f, same_code::by_name(p.as_ref()?)))).collect();
    let directives = |p: &Option<Program>| -> BTreeSet<String> {
        p.iter().flat_map(|p| &p.directives).map(|d| js(d.expression.value)).filter(|d| d != "use strict").collect()
    };

    // The ones with the same words, and what each names.
    let mut same: Vec<(&Candidate, Names)> = Vec::new();
    for c in &found {
        let Some(new) = new_by.get(c.file.as_str()).and_then(|b| b.get(&c.name)) else { continue };
        let equal = |f: &&String| {
            old_by.get(f.as_str()).and_then(|b| b.get(&c.name)).is_some_and(|old| old.len() == new.len() && old.iter().zip(new).all(|(a, b)| same_code::same_declaration(a, b)))
        };
        let from: BTreeSet<String> = c.lost.iter().filter(equal).cloned().collect();
        if from.is_empty() {
            let new_text = words_of(new, new_trees[c.file.as_str()].as_ref().map_or("", |p| p.source_text));
            let like = |f: &&String| {
                let old = old_by.get(f.as_str()).and_then(|b| b.get(&c.name));
                old.is_some_and(|old| alike(&words_of(old, old_trees[f.as_str()].as_ref().map_or("", |p| p.source_text)), &new_text))
            };
            let from: Vec<String> = c.lost.iter().filter(like).cloned().collect();
            if !from.is_empty() {
                out.add(rep, c, from, Some(Why::Edited));
            }
            continue;
        }
        let here = directives(&new_trees[c.file.as_str()]);
        if from.iter().any(|f| directives(&old_trees[f.as_str()]) != here) {
            out.add(rep, c, from.into_iter().collect(), Some(Why::Directive));
            continue;
        }
        let mut names = Names::default();
        for st in new {
            names.visit_statement(st);
        }
        out.from.insert((c.file.clone(), c.name.clone()), from);
        same.push((c, names));
    }

    // What each names must stand for the same as before, or for a declaration that is reported itself.
    let started: HashSet<(&str, &str)> = starts.iter().map(|&n| (rep.file(g.node_file[n as usize]), g.node_name[n as usize].as_str())).collect();
    let mut failed: BTreeMap<usize, Why> = BTreeMap::new();
    for (i, (c, names)) in same.iter().enumerate() {
        let reads: Vec<String> = out.from[&(c.file.clone(), c.name.clone())]
            .iter()
            .flat_map(|from| names.other(files, now, was, &out, &started, from, &c.file))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !reads.is_empty() {
            failed.insert(i, Why::Reads(reads));
        }
    }
    // Whoever imports one must have used one of those it was.
    let place: HashMap<(&str, &str), usize> = same.iter().enumerate().map(|(i, (c, _))| ((c.file.as_str(), c.name.as_str()), i)).collect();
    let edited: Vec<(&str, &str)> = touched.iter().map(|&f| (f, files.old_path(f))).filter(|(f, old)| is_code(f) && now.files.contains(*f) && was.files.contains(*old)).collect();
    now.read_ahead(edited.iter().map(|e| e.0));
    was.read_ahead(edited.iter().map(|e| e.1));
    for (f, old) in edited {
        let Some(m) = now.module(f) else { continue };
        for (local, b) in &m.bindings {
            let Some(to) = now.behind(f, &b.spec, &b.imported, &mut HashSet::default()) else { continue };
            let hit: Vec<usize> = if b.imported == "*" {
                let whole: HashSet<&str> = to.iter().map(|o| o.0.as_str()).collect();
                (0..same.len()).filter(|&i| whole.contains(same[i].0.file.as_str())).collect()
            } else {
                to.iter().filter_map(|(f, n)| place.get(&(f.as_str(), n.as_str())).copied()).collect()
            };
            if hit.is_empty() {
                continue;
            }
            let before = stands_for(was, old, local);
            for i in hit {
                let c = same[i].0;
                let fits = match &before {
                    // A new name in this file: what uses it is new too.
                    Stands::Nothing => true,
                    Stands::For(o) if b.imported == "*" => o.iter().all(|(f, n)| n == "*" && out.from[&(c.file.clone(), c.name.clone())].contains(f)),
                    Stands::For(o) => out.same(files, o, &to),
                    Stands::Unknown(_) => false,
                };
                if !fits {
                    failed.entry(i).or_insert_with(|| Why::Replaces(f.to_string()));
                }
            }
        }
    }
    // A new file can also take the place of another for imports that stay as they are.
    for (i, (c, _)) in same.iter().enumerate().filter(|(_, (c, _))| !was.files.contains(files.old_path(&c.file))) {
        let to = Origins::from([(c.file.clone(), c.name.clone())]);
        let fits = was.replaced(&c.file, &c.name).is_some_and(|o| o.is_empty() || out.same(files, &o, &to));
        if !fits {
            failed.entry(i).or_insert_with(|| Why::Replaces(c.file.clone()));
        }
    }

    for (i, (c, _)) in same.iter().enumerate() {
        let key = (c.file.clone(), c.name.clone());
        let why = failed.remove(&i);
        let from = if why.is_some() { out.from.remove(&key) } else { out.from.get(&key).cloned() };
        if why.is_none() {
            out.nodes.insert(c.node);
        }
        out.add(rep, c, from.into_iter().flatten().collect(), why);
    }
    out
}

/// What a name at the top level of a file stands for.
enum Stands {
    /// Not declared or imported there: a global, or a name of the code's own.
    Nothing,
    For(Origins),
    /// An import that leads out of the files read, by where it points and the name it asks for.
    Unknown((String, String)),
}

fn stands_for(t: &Tree, file: &str, name: &str) -> Stands {
    let Some(m) = t.module(file) else { return Stands::Unknown((file.to_string(), name.to_string())) };
    if let Some(b) = m.bindings.get(name) {
        return match t.behind(file, &b.spec, &b.imported, &mut HashSet::default()).filter(|o| !o.is_empty()) {
            Some(o) => Stands::For(o),
            None => Stands::Unknown((path_of(file, &b.spec), b.imported.clone())),
        };
    }
    if m.has(name) { Stands::For(Origins::from([(file.to_string(), name.to_string())])) } else { Stands::Nothing }
}

/// The path a relative import points at; any other specifier as it is.
fn path_of(file: &str, spec: &str) -> String {
    if spec.starts_with('.') { resolve::join(file.rsplit_once('/').map_or("", |(d, _)| d), spec) } else { spec.to_string() }
}

/// What a declaration names outside itself.
#[derive(Default)]
struct Names {
    names: BTreeSet<String>,
    /// Texts that start with `./` or `../`: a path from the file they are in.
    paths: BTreeSet<String>,
    /// `import.meta`: the file itself.
    own_file: bool,
}

impl<'a> Visit<'a> for Names {
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        // `same_code` numbers the locals.
        if !it.name.starts_with('#') {
            self.names.insert(it.name.to_string());
        }
    }

    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        self.path(js(it.value));
    }

    fn visit_template_element(&mut self, it: &TemplateElement<'a>) {
        self.path(cooked(it));
    }

    fn visit_import_meta(&mut self, _: &ImportMeta) {
        self.own_file = true;
    }
}

impl Names {
    fn path(&mut self, s: String) {
        if s.starts_with("./") || s.starts_with("../") {
            self.paths.insert(s);
        }
    }

    /// Those that stand for something else in `file` now than they did in `from`.
    #[allow(clippy::too_many_arguments)]
    fn other(&self, files: &Files, now: &Tree, was: &Tree, moved: &Moved, started: &HashSet<(&str, &str)>, from: &str, file: &str) -> Vec<String> {
        let reported = |to: &Origins| to.iter().all(|(f, n)| started.contains(&(f, n)) && !moved.from.contains_key(&(f.clone(), n.clone())));
        let differs = |name: &&String| match (stands_for(was, from, name), stands_for(now, file, name)) {
            (Stands::Nothing, Stands::Nothing) => false,
            (Stands::For(a), Stands::For(b)) => !moved.same(files, &a, &b) && !reported(&b),
            (Stands::Unknown(a), Stands::Unknown(b)) => a != b,
            _ => true,
        };
        let mut out: Vec<String> = self.names.iter().filter(differs).cloned().collect();
        let dir = |f: &str| f.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_string());
        if dir(from) != dir(file) {
            let elsewhere = |p: &&String| {
                let a: BTreeSet<String> = was.resolver.resolve(from, p).iter().map(|f| files.now_path(f).to_string()).collect();
                a.is_empty() || a != now.resolver.resolve(file, p).into_iter().collect()
            };
            out.extend(self.paths.iter().filter(elsewhere).map(|p| format!("'{p}'")));
        }
        for own in ["__filename", "__dirname"] {
            if self.names.contains(own) {
                out.push(own.to_string());
            }
        }
        if self.own_file {
            out.push("import.meta".to_string());
        }
        out
    }
}

/// The words of a declaration, sorted.
fn words_of<'t>(sts: &[&Statement], text: &'t str) -> Vec<&'t str> {
    let part = |s: &&Statement| s.span().source_text(text);
    let mut out: Vec<&str> = sts.iter().flat_map(|s| part(s).split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))).filter(|w| !w.is_empty()).collect();
    out.sort_unstable();
    out
}

/// At least half of the words of the longer one are in both.
fn alike(a: &[&str], b: &[&str]) -> bool {
    let (mut i, mut j, mut both) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => (i, j, both) = (i + 1, j + 1, both + 1),
        }
    }
    both * 2 >= a.len().max(b.len())
}

impl Moved {
    fn add(&mut self, rep: &Report, c: &Candidate, from: Vec<String>, why: Option<Why>) {
        self.rows.insert(c.node, Row { file: c.file.clone(), line: rep.line_of(c.node), name: c.name.clone(), from, why });
    }

    pub fn has(&self, node: u32) -> bool {
        self.nodes.contains(&node)
    }

    /// Also counts the whole-file node of a file that holds nothing else.
    pub fn add_whole(&mut self, node: u32) {
        self.nodes.insert(node);
    }

    /// Whether what a name stood for in the base version (`before`) is what it stands for now, wherever it moved.
    pub fn same(&self, files: &Files, before: &Origins, now: &Origins) -> bool {
        let one = |(f, n): &(String, String), to: &(String, String)| {
            *n == to.1 && (files.now_path(f) == to.0 || self.from.get(to).is_some_and(|from| from.contains(f)))
        };
        before.iter().all(|b| now.iter().any(|t| one(b, t))) && now.iter().all(|t| before.iter().any(|b| one(b, t)))
    }

    /// The unchanged ones: (where it was, where it is), as `file:name`.
    pub fn ids(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.from.iter().flat_map(|((f, n), from)| from.iter().map(move |o| (format!("{o}:{n}"), format!("{f}:{n}"))))
    }

    /// `moved from src/lib/orders.ts and edited`, for one that is still a change.
    pub fn note(&self, rep: &Report, node: u32) -> Option<String> {
        let r = self.rows.get(&node)?;
        let from: Vec<&str> = r.from.iter().map(|f| rep.short(f)).collect();
        let from = format!("moved from {}", from.join(", "));
        Some(match r.why.as_ref()? {
            Why::Edited => format!("{from} and edited"),
            Why::Reads(names) => format!("{from}, where {} {} something else", names.join(", "), if names.len() == 1 { "is" } else { "are" }),
            Why::Replaces(f) if *f == r.file => format!("{from}, and its new file takes the place of another"),
            Why::Replaces(f) => format!("{from}, and {} used another {} before", rep.short(f), r.name),
            Why::Directive => format!("{from}, under another 'use ...' directive"),
        })
    }

    pub fn json(&self) -> Option<Value> {
        let row = |r: &Row| {
            let change = match &r.why {
                None => Value::Null,
                Some(Why::Edited) => json!("edited"),
                Some(Why::Reads(_)) => json!("reads"),
                Some(Why::Replaces(_)) => json!("replaces"),
                Some(Why::Directive) => json!("directive"),
            };
            let mut v = json!({ "file": r.file, "line": r.line, "name": r.name, "from": r.from, "change": change });
            if let Some(Why::Reads(names)) = &r.why {
                v["reads"] = json!(names);
            }
            v
        };
        (!self.rows.is_empty()).then(|| Value::Array(self.rows.values().map(row).collect()))
    }

    /// The unchanged ones, one line per file and what they came from.
    pub fn text(&self, rep: &Report, all: bool) {
        let rows = self.rows.values().filter(|r| r.why.is_none()).map(|r| (r.file.as_str(), r.line, r.name.as_str(), r.from.as_slice()));
        crate::unchanged::list(rep, "Moved only (no change of their own)", rows, all);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_of_removed_declarations() {
        let d = "--- a/a.ts\n+++ b/a.ts\n@@ -1,3 +1 @@\n-export const total = (x) =>\n-  helper(x)\n---- a/no.ts\n+const added = 1\n--- a/b.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-function gone() {}";
        let words = removed_words(d);
        assert!(words["a.ts"].contains("total") && !words["a.ts"].contains("helper") && !words["a.ts"].contains("added"));
        assert!(words["b.ts"].contains("gone"));
        assert_eq!(words.len(), 2);
    }

    #[test]
    fn half_the_words() {
        assert!(alike(&["a", "b", "c"], &["a", "b", "d"]));
        assert!(!alike(&["a", "b", "c"], &["a", "d", "e"]));
    }
}
