//! What the app keeps on the device: AsyncStorage, SecureStore, `localStorage` and `sessionStorage`. One place saves a
//! text under a key, and any other place that reads the same key gets it, with no import between the two.
//!
//! Inferred, not proven: two keys are the same when the source says so, or may be when each has a part that is only
//! known at runtime. A store that a library writes to the device by itself (`persist`) is in `persisted`.

pub mod tables;

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use rayon::prelude::*;
use serde_json::{Value as Json, json};
use waterline_core::{INIT, TYPE_ONLY, Tier, Timing};

use crate::parse::js_text;
use crate::passed_text::{self, PassedText};
use crate::report::Report;
use crate::values::{Expr, Lower, Text, Value, Values};

/// How many calls away from the change a save is looked for.
const DEPTH: u32 = 3;
const FIRST: usize = 6;
const FIRST_COMPACT: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Shelf {
    Async,
    Secure,
    Local,
    Session,
    /// An object store in IndexedDB; the key is its name.
    IndexedDb,
    /// A table in a database on the device; the key is its name.
    Sqlite,
}

impl Use {
    /// The key is known well enough to tell it from another.
    pub fn is_known(&self) -> bool {
        known(&self.key)
    }
}

impl Does {
    pub fn word(self) -> &'static str {
        match self {
            Does::Read => "read",
            Does::Write => "write",
            Does::Remove => "remove",
        }
    }
}

impl Shelf {
    pub fn name(self) -> &'static str {
        match self {
            Shelf::Async => "AsyncStorage",
            Shelf::Secure => "SecureStore",
            Shelf::Local => "localStorage",
            Shelf::Session => "sessionStorage",
            Shelf::IndexedDb => "IndexedDB",
            Shelf::Sqlite => "SQLite",
        }
    }

    /// A database: what it has under one name is many items, not one text.
    pub fn is_database(self) -> bool {
        matches!(self, Shelf::IndexedDb | Shelf::Sqlite)
    }

    pub fn of_package(name: &str) -> Option<Shelf> {
        match name {
            "@react-native-async-storage/async-storage" => Some(Shelf::Async),
            "expo-secure-store" => Some(Shelf::Secure),
            _ => None,
        }
    }

    pub fn of_global(name: &str) -> Option<Shelf> {
        match name {
            "localStorage" => Some(Shelf::Local),
            "sessionStorage" => Some(Shelf::Session),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Does {
    Read,
    Write,
    Remove,
}

/// What a method does. None: nothing with one key.
pub fn does(method: &str) -> Option<Does> {
    Some(match method {
        "getItem" | "getItemAsync" | "multiGet" | "getMany" => Does::Read,
        "setItem" | "setItemAsync" | "mergeItem" | "multiSet" | "multiMerge" | "setMany" => Does::Write,
        "removeItem" | "deleteItemAsync" | "multiRemove" | "removeMany" => Does::Remove,
        _ => return None,
    })
}

/// One place that reads or saves a key.
#[derive(Debug, Clone)]
pub struct Use {
    pub node: u32,
    /// The line, and the byte.
    pub at: (u32, u32),
    pub shelf: Shelf,
    pub key: Text,
    pub does: Does,
}

/// A key that starts with something known. `` `${name}.count` `` could be any.
fn known(key: &Text) -> bool {
    !key.head.is_empty()
}

struct Raw {
    at: (u32, u32),
    shelf: Shelf,
    does: Does,
    key: Expr,
}

struct Reader<'a, 'b> {
    lower: Lower<'a, 'b>,
    lines: Vec<u32>,
    /// What an import calls a storage, or one function of it: local name, storage, imported name.
    imports: Vec<(&'a str, Shelf, String)>,
    out: Vec<Raw>,
}

impl<'a> Reader<'a, '_> {
    /// The storage and the method of a call: `AsyncStorage.getItem`, `window.localStorage.getItem`, `getItemAsync`.
    fn callee<'c>(&'c self, c: &'c CallExpression<'a>) -> Option<(Shelf, &'c str)> {
        let import = |name: &str| self.imports.iter().find(|i| i.0 == name);
        match c.callee.get_inner_expression() {
            Expression::Identifier(id) => import(&id.name).map(|i| (i.1, i.2.as_str())),
            Expression::StaticMemberExpression(m) => {
                let shelf = match m.object.get_inner_expression() {
                    Expression::Identifier(o) => import(&o.name).map(|i| i.1).or_else(|| Shelf::of_global(&o.name).filter(|_| self.lower.scoping.get_reference(o.reference_id()).symbol_id().is_none())),
                    Expression::StaticMemberExpression(o) => Shelf::of_global(&o.property.name),
                    _ => None,
                };
                Some((shelf?, m.property.name.as_str()))
            }
            _ => None,
        }
    }

    /// The keys in the first argument of a call.
    fn keys(&self, method: &str, arg: &Expression<'a>) -> Vec<Expr> {
        let many = method.starts_with("multi") || method.ends_with("Many");
        match arg.get_inner_expression() {
            // `multiSet([['a', x], ['b', y]])`
            Expression::ArrayExpression(list) if matches!(method, "multiSet" | "multiMerge") => {
                let first = |e: &ArrayExpressionElement<'a>| match e.as_expression()?.get_inner_expression() {
                    Expression::ArrayExpression(pair) => pair.elements.first()?.as_expression().map(|k| self.lower.expr(k)),
                    _ => Some(Expr::Unknown),
                };
                list.elements.iter().filter_map(first).collect()
            }
            e if many => vec![Expr::Any(self.lower.expr(e).into())],
            e => vec![self.lower.expr(e)],
        }
    }
}

impl<'a> Visit<'a> for Reader<'a, '_> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let (Some((shelf, method)), Some(arg)) = (self.callee(it), it.arguments.first().and_then(|a| a.as_expression())) {
            let at = (self.lines.partition_point(|&l| l <= it.span.start) as u32, it.span.start);
            // `const { getItem, setItem } = useAsyncStorage('draft')`
            let both = [Does::Read, Does::Write];
            let does: Vec<Does> = if method == "useAsyncStorage" { both.to_vec() } else { does(method).into_iter().collect() };
            let found: Vec<Raw> = self.keys(method, arg).into_iter().flat_map(|key| does.iter().map(move |&does| Raw { at, shelf, does, key: key.clone() })).collect();
            self.out.extend(found);
        }
        walk::walk_call_expression(self, it);
    }
}

fn read(path: &str, text: &str) -> Vec<Raw> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Vec::new();
    }
    let mut imports = Vec::new();
    for st in &ret.program.body {
        let Statement::ImportDeclaration(d) = st else { continue };
        let Some(shelf) = Shelf::of_package(&js_text(d.source.value)) else { continue };
        for s in d.specifiers.iter().flatten() {
            imports.push(match s {
                ImportDeclarationSpecifier::ImportSpecifier(s) => (s.local.name.as_str(), shelf, s.imported.name().to_string()),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (s.local.name.as_str(), shelf, "default".to_string()),
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (s.local.name.as_str(), shelf, "*".to_string()),
            });
        }
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let lines = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i as u32 + 1)).collect();
    let mut r = Reader { lower: Lower { nodes: sem.nodes(), scoping: sem.scoping() }, lines, imports, out: Vec::new() };
    r.visit_program(&ret.program);
    r.out
}

/// Whether a file may have one of the calls: reading the source is slow.
fn may_use(text: &str) -> bool {
    ["etItem", "Many(", "multi", "useAsyncStorage", "mergeItem", "removeItem", "deleteItemAsync"].iter().any(|w| text.contains(w))
}

/// Whether these declarations, or the functions they call, may save something on the device.
pub fn may_save(rep: &Report, nodes: impl Iterator<Item = u32>) -> bool {
    let g = &rep.built.graph;
    let files: BTreeSet<u32> = nodes.flat_map(|n| rep.engine.deps(n).map(|d| d.0).chain([n]).collect::<Vec<_>>()).map(|n| g.node_file[n as usize]).collect();
    let has = tables::has(rep);
    files.iter().any(|&f| std::fs::read_to_string(rep.cfg.root.join(rep.file(f))).is_ok_and(|t| may_use(&t) || has.may_use(&t)))
}

/// Every place in the app that reads or saves a key, outside the tests.
pub fn uses(rep: &Report) -> Vec<Use> {
    let g = &rep.built.graph;
    let has = tables::has(rep);
    // What each file has, and whether it may make a database or use one.
    let read: Vec<(usize, Vec<Raw>, bool, bool)> = g
        .files
        .par_iter()
        .enumerate()
        .filter(|(_, f)| !f.ends_with(".sql") && !crate::config::is_test_file(f))
        .filter_map(|(i, f)| {
            let text = std::fs::read_to_string(rep.cfg.root.join(f)).ok()?;
            let found = if may_use(&text) { read(f, &text) } else { Vec::new() };
            let (makes, uses) = (tables::may_make(&text), has.may_use(&text));
            (!found.is_empty() || makes || uses).then_some((i, found, makes, uses))
        })
        .collect();
    let mut out = Vec::new();
    if read.is_empty() {
        return out;
    }
    let files: HashSet<String> = g.files.iter().cloned().collect();
    let values = Values::new(rep.cfg, &files);
    let only = |which: fn(&(usize, Vec<Raw>, bool, bool)) -> bool| read.iter().filter(|r| which(r)).map(|r| r.0).collect::<Vec<_>>();
    let tables = tables::uses(rep, &values, has, &only(|r| r.2), &only(|r| r.3));
    let raw = read.into_iter().map(|r| (r.0, r.1)).filter(|r| !r.1.is_empty()).chain(tables);
    let users = crate::test_reach::users(rep);
    let is_test = |n: u32| crate::config::is_test_file(rep.file(g.node_file[n as usize]));
    let direct = |names: &HashSet<u32>| names.iter().flat_map(|&n| users[n as usize].iter().copied()).filter(|&n| !is_test(n)).collect::<BTreeSet<_>>().into_iter().collect();
    let mut passed = PassedText::new(rep.cfg, g, &rep.built.ranges, |n| passed_text::users(n, &rep.built.reexports, direct));
    for (file, found) in raw {
        let nodes = &rep.engine.file_nodes[file];
        let ranges = rep.built.ranges.get(&g.files[file]).map_or(&[][..], |r| r.as_slice());
        for r in found {
            // The smallest declaration around it.
            let name = ranges.iter().filter(|d| (d.1..=d.2).contains(&r.at.0) && d.0 != INIT).min_by_key(|d| d.2 - d.1).map_or(INIT, |d| d.0.as_str());
            let Some(&node) = nodes.iter().find(|&&n| g.node_name[n as usize] == name) else { continue };
            // `` `draft:${id}` `` is known well enough: the caller only knows the id.
            for s in passed.texts(&values, node, r.at, Value::new(r.key, &g.files[file]), |t| known(t)) {
                out.push(Use { node: s.node, at: s.at, shelf: r.shelf, key: s.text, does: r.does });
            }
        }
    }
    out.sort_by_key(|u| (rep.decl_id(u.node), u.at));
    out
}

/// One key that a change saves.
struct Key {
    shelf: Shelf,
    key: Text,
    calls: u32,
    by: BTreeSet<(u32, u32)>,
    /// Each screen with the declaration that reads the key for it, whether the source tells it is this key, and whether
    /// it reads only on an event or in an effect.
    screens: Vec<(u32, u32, bool, bool)>,
    layouts: usize,
}

#[derive(Default)]
pub struct Kept(Vec<Key>);

pub fn find(rep: &Report, starts: &[u32]) -> Kept {
    let mut out = Kept::default();
    if starts.is_empty() {
        return out;
    }
    let g = &rep.built.graph;
    let mut seen: HashSet<u32> = starts.iter().copied().collect();
    let mut near: Vec<(u32, u32)> = starts.iter().map(|&n| (n, 0)).collect();
    let mut i = 0;
    while let Some(&(n, calls)) = near.get(i) {
        i += 1;
        // One more than `DEPTH`: a function of the app's own around the storage, which takes the key.
        if calls > DEPTH {
            continue;
        }
        for (to, flags) in rep.engine.deps(n) {
            // A component it draws does not save by being drawn.
            let name = &g.node_name[to as usize];
            let runs = rep.built.reexports.contains(&to) || name.starts_with(|c: char| c.is_lowercase()) && name != "default" && !crate::actions::makes_store(rep, to);
            if flags & TYPE_ONLY == 0 && runs && seen.insert(to) {
                near.push((to, calls + 1));
            }
        }
    }
    let files: BTreeSet<u32> = near.iter().map(|n| g.node_file[n.0 as usize]).collect();
    let has = tables::has(rep);
    if !files.iter().any(|&f| std::fs::read_to_string(rep.cfg.root.join(rep.file(f))).is_ok_and(|t| may_use(&t) || has.may_use(&t))) {
        return out;
    }
    let all = uses(rep);
    let mut keys: BTreeMap<(Shelf, Text), (u32, BTreeSet<(u32, u32)>)> = BTreeMap::new();
    for (n, calls) in near.into_iter().filter(|n| n.1 <= DEPTH) {
        for u in all.iter().filter(|u| u.node == n && u.does != Does::Read && known(&u.key)) {
            keys.entry((u.shelf, u.key.clone())).or_insert_with(|| (calls, BTreeSet::new())).1.insert((n, u.at.0));
        }
    }
    for ((shelf, key), (calls, by)) in keys {
        let readers: BTreeMap<u32, bool> = all.iter().filter(|u| u.does == Does::Read && u.shelf == shelf).filter_map(|u| Some((u.node, key.same(&u.key).filter(|_| known(&u.key))?))).collect();
        // Screen to: how it reads it, the best first.
        let mut screens: BTreeMap<u32, (bool, bool, usize, u32)> = BTreeMap::new();
        let mut layouts = BTreeSet::new();
        for (reader, sure) in readers {
            let hit = rep.engine.impact(&[reader]);
            layouts.extend(hit.layouts.iter().filter(|l| l.tier == Tier::Draws).map(|l| l.layout));
            for h in &hit.draws {
                let one = (!sure, h.timing == Timing::Later, h.chain.len(), reader);
                let e = screens.entry(h.screen).or_insert(one);
                *e = (*e).min(one);
            }
        }
        let screens = screens.into_iter().map(|(s, (unsure, later, _, r))| (s, r, !unsure, later)).collect();
        out.0.push(Key { shelf, key, calls, by, screens, layouts: layouts.len() });
    }
    out.0.sort_by_key(|k| k.calls);
    out
}

impl Kept {
    pub fn json(&self, rep: &Report, compact: bool) -> Json {
        let first = if compact { FIRST_COMPACT } else { usize::MAX };
        let screen = |&(s, reader, sure, later): &(u32, u32, bool, bool)| {
            let mut v = if compact { json!({ "url": rep.built.graph.screens[s as usize].url }) } else { json!({ "screen": rep.screen_json(s) }) };
            v["reader"] = json!(rep.decl_id(reader));
            v["key_known"] = json!(sure);
            v["later"] = json!(later);
            v
        };
        let key = |k: &Key| {
            json!({
                "storage": k.shelf.name(),
                "key": k.key.to_string(),
                "calls": k.calls,
                "by": k.by.iter().map(|&(n, line)| json!({ "id": rep.decl_id(n), "line": line })).collect::<Vec<_>>(),
                "screens": k.screens.iter().take(first).map(screen).collect::<Vec<_>>(),
                "screens_more": k.screens.len().saturating_sub(first),
                "layouts": k.layouts,
            })
        };
        self.0.iter().map(key).collect()
    }

    pub fn text(&self, rep: &Report, all: bool) {
        if self.0.is_empty() {
            return;
        }
        let first = if all { usize::MAX } else { FIRST };
        println!("\n{}", rep.b("What it keeps on the device (inferred)"));
        for k in self.0.iter().take(first) {
            let by: Vec<String> = k.by.iter().map(|&(n, line)| format!("{}:{line}", rep.short(rep.file(rep.built.graph.node_file[n as usize])))).collect();
            println!("  {} {}  {}", k.shelf.name(), k.key, rep.d(&format!("in {}", by.join(", "))));
            let mut on: Vec<String> = Vec::new();
            // The ones the source tells first.
            for sure in [true, false] {
                for s in k.screens.iter().filter(|s| s.2 == sure) {
                    let u = format!("{}{}", rep.screen_label(s.0), if sure { "" } else { " (if the key matches)" });
                    if !on.contains(&u) {
                        on.push(u);
                    }
                }
            }
            let more = if on.len() > first { format!(" +{} more", on.len() - first) } else { String::new() };
            let layouts = (k.layouts > 0).then(|| format!("in {} shared layout{}", k.layouts, if k.layouts == 1 { "" } else { "s" }));
            let screens = (!on.is_empty()).then(|| format!("on {}{more}", on.iter().take(first).cloned().collect::<Vec<_>>().join(", ")));
            match layouts.into_iter().chain(screens).collect::<Vec<_>>() {
                l if l.is_empty() => println!("    {}", rep.d("no screen found that reads it")),
                l => println!("    read {}", l.join(", ")),
            }
        }
        if self.0.len() > first {
            println!("  {}", rep.d(&format!("+{} more (--all lists them)", self.0.len() - first)));
        }
    }
}
