//! The system around the app: database migrations, edge functions, webhooks, workers and scheduled jobs. With a
//! `[system]` table in waterline.toml, or a layout `--impact` knows (see `detect`), the graph also holds the database's functions, tables, columns, policies,
//! triggers, views and jobs, read from the migrations, and the calls that cross from code into them (`.rpc('x')`,
//! `.from('t')`, `.functions.invoke('f')`). `--impact` then answers, for any starting point: what could break, who
//! would notice, how to verify it, and what it depends on.
//!
//! Every connection carries how sure it is: confirmed (an import, a call by its exact name, a statement that names
//! it), inferred (a name found in dynamic SQL or a URL, a column matched by name), or unknown (a call whose target is
//! built at runtime). An unknown is reported as missing evidence, never as a break.

pub mod calls;
mod cascade;
mod joins;
pub mod detect;
pub mod impact;
pub mod names;
pub mod need;
pub mod run;
pub mod sql;

use std::collections::BTreeMap;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::fs;
use std::path::Path;

use anyhow::{Result, bail};
use globset::{Glob, GlobSet, GlobSetBuilder};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::Deserialize;

use calls::Target;
use sql::{Kind, Schema, Use, op};

/// `[system]` as written.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemFile {
    /// Directories of SQL migrations, read in file name order.
    pub migrations: Option<Vec<String>>,
    /// Directories (or files) of SQL tests: each is a test that runs the functions and tables it names.
    pub sql_tests: Option<Vec<String>>,
    /// How to run tests, by glob: `"supabase/tests/*.sql" = "bash scripts/sql_test.sh {files}"`. `{files}` is the list
    /// of matching test files from the repo root; `{files:DIR}` lists them relative to DIR, for a command that runs inside
    /// a package. A command without either runs once as written. Where globs overlap, the last one in the file that matches wins,
    /// so each key keeps its place in the file.
    pub run: Option<BTreeMap<toml::Spanned<String>, String>>,
    /// Files generated from the database schema (`database.types.ts`): their declarations depend, as types, on every
    /// table, view, column and function.
    pub types: Option<Vec<String>>,
    /// A generated file to the source it is built from (`"supabase/functions/_shared/core.js" =
    /// "packages/core/src/index.ts"`): an import of the generated file is an import of the source.
    pub generated: Option<BTreeMap<String, String>>,
    /// Entry points beside the app's screens.
    pub entry: Option<Vec<EntryFile>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryFile {
    /// `endpoint` (an HTTP function the app or others call), `webhook` (called by an outside service), `worker`, or
    /// `job` (run on a schedule).
    pub kind: String,
    /// Globs of the files that are entry points of this kind. The name is the file's directory for an `index` file,
    /// else its name.
    pub files: Vec<String>,
    /// Who notices when it breaks (`The courier, when an account disconnects`).
    pub who: Option<String>,
}

pub const KINDS: [&str; 4] = ["endpoint", "webhook", "worker", "job"];

#[derive(Debug, Clone)]
pub struct EntryRule {
    pub kind: String,
    pub globs: GlobSet,
    /// The name of the entry point, when its path does not give it (`entry_name`).
    pub name: Option<String>,
    pub who: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct System {
    pub migrations: Vec<String>,
    pub sql_tests: Vec<String>,
    /// (glob, the glob as written, command), in the order of the file: the last match wins.
    pub run: Vec<(GlobSet, String, String)>,
    pub types: Vec<String>,
    pub generated: Vec<(String, String)>,
    pub entries: Vec<EntryRule>,
    /// What it was detected from (`supabase`, `apps/api/wrangler.toml`). Empty when waterline.toml declares it.
    pub detected: Vec<String>,
}

impl System {
    pub fn from_file(f: SystemFile) -> Result<System> {
        let trim = |v: Option<Vec<String>>| -> Vec<String> {
            v.unwrap_or_default().into_iter().map(|x| x.trim_end_matches('/').to_string()).collect()
        };
        let mut entries = Vec::new();
        for e in f.entry.unwrap_or_default() {
            if !KINDS.contains(&e.kind.as_str()) {
                bail!("system.entry: kind {:?} (expected {})", e.kind, KINDS.join(", "));
            }
            let mut b = GlobSetBuilder::new();
            for g in &e.files {
                b.add(Glob::new(g)?);
            }
            entries.push(EntryRule { kind: e.kind, globs: b.build()?, name: None, who: e.who });
        }
        let mut run: Vec<(toml::Spanned<String>, String)> = f.run.unwrap_or_default().into_iter().collect();
        run.sort_by_key(|(g, _)| g.span().start);
        Ok(System {
            migrations: trim(f.migrations),
            sql_tests: trim(f.sql_tests),
            run: run
                .into_iter()
                .map(|(g, c)| -> Result<_> {
                    let g = g.into_inner();
                    Ok((GlobSetBuilder::new().add(Glob::new(&g)?).build()?, g, c))
                })
                .collect::<Result<Vec<_>>>()?,
            types: f.types.unwrap_or_default(),
            generated: f.generated.unwrap_or_default().into_iter().collect(),
            entries,
            detected: Vec::new(),
        })
    }

    /// Directories whose changes the diff should read beside the code sources.
    pub fn dirs(&self) -> Vec<String> {
        self.migrations.iter().chain(&self.sql_tests).cloned().collect()
    }

    /// Whether `file` is SQL that `link` reads.
    pub fn reads(&self, file: &str) -> bool {
        self.migrations.iter().chain(&self.sql_tests).any(|d| {
            file == d || (file.ends_with(".sql") && (d == "." || file.strip_prefix(d.as_str()).is_some_and(|r| r.starts_with('/'))))
        })
    }
}

/// An entry point that is not a screen.
#[derive(Debug, Clone)]
pub struct Entry {
    pub kind: String,
    pub name: String,
    pub node: u32,
    pub who: Option<String>,
    /// For a job: its schedule and command.
    pub schedule: Option<String>,
    pub command: Option<String>,
}

/// What a system node is, for reports.
#[derive(Debug, Clone)]
pub struct NodeInfo {
    pub kind: Kind,
    pub key: String,
    /// For a policy: its roles.
    pub roles: Vec<String>,
    /// What the node stands for: the live definition, one a later migration replaced, or a later change to it.
    pub role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Def,
    Replaced,
    /// The verb is the node name's start.
    Change,
}

/// The system layer of a built graph.
#[derive(Debug, Default)]
pub struct SystemBuilt {
    pub entries: Vec<Entry>,
    /// Edges found by name only (dynamic SQL, a URL, a column name): (from, to).
    pub inferred: HashSet<(u32, u32)>,
    /// Edges only a call to an endpoint makes (`.functions.invoke('x')`, its URL), from code to the entry's file: a
    /// request to another deployment, not an import.
    pub requests: HashSet<(u32, u32)>,
    /// Edges from a function in a `hubs` file to what every call of it reaches, as `Built::whole`.
    pub whole: HashSet<(u32, u32)>,
    /// What an edge to a table or a column does with it, as `sql::op` bits: `save_order()` inserts into `orders`.
    pub access: rustc_hash::FxHashMap<(u32, u32), u8>,
    /// Per table with a trigger, or a policy for saves alone: the nodes that stand for its saves (`insert on orders`). Code that
    /// saves depends on them, and they on what the save runs, so a read does not lead to a trigger.
    pub saves: HashMap<u32, Vec<u32>>,
    /// Per node: what it could not follow.
    pub unknown: Vec<(u32, String)>,
    /// The node of each SQL test file.
    pub sql_tests: Vec<u32>,
    /// Database nodes: what each is.
    pub info: rustc_hash::FxHashMap<u32, NodeInfo>,
    pub sql_files: usize,
}

impl SystemBuilt {
    /// An edge, sure or found by name only. One that was sure stays so.
    fn link(&mut self, from: u32, to: u32, inferred: bool, edge: &mut dyn FnMut(u32, u32, u32) -> bool) {
        if edge(from, to, 0) && inferred {
            self.inferred.insert((from, to));
        } else if !inferred {
            self.inferred.remove(&(from, to));
        }
    }
}

/// What `graph::build` hands over to link the system in: ways to make nodes and edges.
pub struct Linker<'a> {
    pub node: &'a mut dyn FnMut(&str, &str) -> u32,
    /// True when the edge was not there before.
    pub edge: &'a mut dyn FnMut(u32, u32, u32) -> bool,
    pub ranges: &'a mut HashMap<String, Vec<(String, u32, u32)>>,
}

/// One code declaration's calls into other systems.
pub struct Crossing {
    pub node: u32,
    pub calls: Vec<calls::Call>,
    pub strings: Vec<String>,
}

/// What `link` needs from the code, kept until a query asks for the links.
pub struct Unlinked {
    pub crossings: Vec<Crossing>,
    /// The declarations of the generated types files.
    pub types: Vec<u32>,
}

/// The entry points among the code files: the last rule that matches a file wins. `node` makes the node of a file's
/// top-level code.
pub fn entries(sys: &System, code_files: &[String], mut node: impl FnMut(&str) -> u32) -> Vec<Entry> {
    code_files
        .iter()
        .filter_map(|f| {
            let rule = sys.entries.iter().rev().find(|r| r.globs.is_match(f))?;
            Some(Entry { kind: rule.kind.clone(), name: rule.name.clone().unwrap_or_else(|| entry_name(f)), node: node(f), who: rule.who.clone(), schedule: None, command: None })
        })
        .collect()
}

fn read_dir_sql(root: &Path, dirs: &[String]) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for d in dirs {
        let path = root.join(d);
        if path.is_file() {
            found.push((d.clone(), path));
            continue;
        }
        let walker = ignore::WalkBuilder::new(&path).require_git(false).build();
        for e in walker.flatten() {
            if e.file_type().is_some_and(|t| t.is_file()) && e.path().extension().is_some_and(|x| x == "sql")
                && let Ok(rel) = e.path().strip_prefix(root)
            {
                found.push((rel.to_string_lossy().replace('\\', "/"), e.path().to_path_buf()));
            }
        }
    }
    let mut out: Vec<(String, String)> = found.into_par_iter().filter_map(|(f, path)| Some((f, fs::read_to_string(path).ok()?))).collect();
    out.sort_by(|a, b| a.0.rsplit('/').next().cmp(&b.0.rsplit('/').next()).then(a.0.cmp(&b.0)));
    out
}

/// The SQL of the app, read. It needs nothing of the code, so it can be read while the code is.
pub struct Sql {
    files: Vec<String>,
    schema: Schema,
    /// Each SQL test: its file, its last line and what it uses.
    tests: Vec<(String, u32, Vec<(Use, bool)>)>,
}

impl Sql {
    pub fn read(root: &Path, sys: &System) -> Sql {
        Self::read_dirs(root, &sys.migrations, &sys.sql_tests)
    }

    /// Reads it on another thread.
    pub fn start(root: &Path, sys: &System) -> std::thread::JoinHandle<Sql> {
        let (root, migrations, tests) = (root.to_path_buf(), sys.migrations.clone(), sys.sql_tests.clone());
        std::thread::spawn(move || Self::read_dirs(&root, &migrations, &tests))
    }

    fn read_dirs(root: &Path, migrations: &[String], tests: &[String]) -> Sql {
        let test = |(f, text): (String, String)| {
            let last = text.lines().count().max(1) as u32;
            let mut uses = Vec::new();
            sql::body_uses(&sql::tokens(&text, 1), &mut uses, &mut Vec::new(), false);
            uses.retain(|(u, _)| !matches!(u, Use::Column(_)));
            (f, last, uses)
        };
        let tests = read_dir_sql(root, tests).into_par_iter().map(test).collect();
        let migrations = read_dir_sql(root, migrations);
        let schema = Schema::read(&migrations);
        Sql { files: migrations.into_iter().map(|m| m.0).collect(), schema, tests }
    }
}

/// The database alone, as the migrations leave it.
pub fn schema(root: &Path, sys: &System) -> Schema {
    Schema::read(&read_dir_sql(root, &sys.migrations))
}

/// The entry name of a file: its directory for `index.*`, else its name without extensions.
pub fn entry_name(file: &str) -> String {
    let mut parts = file.rsplit('/');
    let base = parts.next().unwrap_or(file);
    let stem = base.split('.').next().unwrap_or(base);
    if stem == "index" {
        parts.next().unwrap_or(stem).to_string()
    } else {
        stem.to_string()
    }
}

/// A node's name for people. A function's key is `name/arity`: `name()`, or `name(2 args)` when it has overloads.
fn label(kind: Kind, key: &str, multi: &HashSet<String>) -> String {
    match kind {
        Kind::Function => {
            let (n, a) = key.rsplit_once('/').unwrap_or((key, "0"));
            if multi.contains(n) {
                format!("{n}({a} args)")
            } else {
                format!("{n}()")
            }
        }
        Kind::Table => format!("table {key}"),
        Kind::Column => key.to_string(),
        Kind::Policy => {
            let (t, p) = key.split_once('/').unwrap_or(("", key));
            format!("policy \"{p}\" on {t}")
        }
        Kind::Trigger => {
            let (t, p) = key.split_once('/').unwrap_or(("", key));
            format!("trigger {p} on {t}")
        }
        Kind::View => format!("view {key}"),
        Kind::Job => format!("job {key}"),
    }
}

/// The nodes of the live definitions, found by a name without making a key for each question.
struct Names<'s> {
    ids: FxHashMap<Kind, FxHashMap<&'s str, u32>>,
    /// Per table, its columns by name.
    columns: FxHashMap<&'s str, FxHashMap<&'s str, u32>>,
    /// Per name of a function, its overloads by key.
    functions: FxHashMap<&'s str, Vec<(&'s str, u32)>>,
}

impl<'s> Names<'s> {
    /// `ids` are the nodes of `schema.defs`, in its order.
    fn new(schema: &'s Schema, ids: &[u32]) -> Names<'s> {
        let mut out = Names { ids: Default::default(), columns: Default::default(), functions: Default::default() };
        for ((k, key), &id) in schema.defs.keys().zip(ids) {
            out.ids.entry(*k).or_default().insert(key, id);
            match k {
                Kind::Column => {
                    if let Some((t, c)) = key.rsplit_once('.') {
                        out.columns.entry(t).or_default().insert(c, id);
                    }
                }
                Kind::Function => {
                    if let Some((n, _)) = key.rsplit_once('/') {
                        out.functions.entry(n).or_default().push((key, id));
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn get(&self, k: Kind, key: &str) -> Option<u32> {
        self.ids.get(&k)?.get(key).copied()
    }

    /// The node of a definition of the schema.
    fn id(&self, (k, key): &(Kind, String)) -> u32 {
        self.ids[k][key.as_str()]
    }

    /// The table of that name, or else the view.
    fn table(&self, name: &str) -> Option<u32> {
        self.get(Kind::Table, name).or_else(|| self.get(Kind::View, name))
    }

    fn column(&self, table: &str, name: &str) -> Option<u32> {
        self.columns.get(table)?.get(name).copied()
    }

    fn overloads(&self, name: &str) -> &[(&'s str, u32)] {
        self.functions.get(name).map_or(&[], Vec::as_slice)
    }
}

/// Reads the SQL and links it with the code. `entries`: the entry points among the code files.
pub fn link(sql: Sql, entries: Vec<Entry>, code: &Unlinked, l: Linker) -> SystemBuilt {
    let Linker { node, edge, ranges } = l;
    let mut out = SystemBuilt { entries, ..Default::default() };
    let Sql { files, schema, tests } = sql;
    out.sql_files = files.len();
    let mut seen_names: HashSet<String> = HashSet::default();
    let mut multi: HashSet<String> = HashSet::default();
    for (k, key) in schema.defs.keys() {
        if *k == Kind::Function {
            let n = key.rsplit_once('/').map_or(key.as_str(), |(n, _)| n).to_string();
            if !seen_names.insert(n.clone()) {
                multi.insert(n);
            }
        }
    }
    let label = |k: Kind, key: &str| label(k, key, &multi);

    // Nodes: one per live definition, one per replaced definition, one per change. Names are unique per file.
    let mut taken: HashSet<(String, String)> = HashSet::default();
    let mut unique = |file: &str, name: String| -> String {
        let mut n = name.clone();
        let mut i = 2;
        while !taken.insert((file.to_string(), n.clone())) {
            n = format!("{name} #{i}");
            i += 1;
        }
        n
    };
    let mut ids: Vec<u32> = Vec::with_capacity(schema.defs.len());
    let add_range = |ranges: &mut HashMap<String, Vec<(String, u32, u32)>>, file: &str, name: &str, lines: (u32, u32)| {
        ranges.entry(file.to_string()).or_default().push((name.to_string(), lines.0, lines.1));
    };
    for d in schema.defs.values() {
        let name = unique(&d.file, label(d.kind, &d.key));
        let id = node(&d.file, &name);
        add_range(ranges, &d.file, &name, d.lines);
        ids.push(id);
        out.info.insert(id, NodeInfo { kind: d.kind, key: d.key.clone(), roles: d.roles.clone(), role: Role::Def });
    }
    for (d, why) in &schema.replaced {
        let name = unique(&d.file, format!("{} ({why})", label(d.kind, &d.key)));
        let id = node(&d.file, &name);
        add_range(ranges, &d.file, &name, d.lines);
        out.info.insert(id, NodeInfo { kind: d.kind, key: d.key.clone(), roles: d.roles.clone(), role: Role::Replaced });
    }
    // Make sure a migration with no definition still is a file of the graph.
    for f in files {
        ranges.entry(f).or_default();
    }

    let names = Names::new(&schema, &ids);
    let entry_of_name: HashMap<String, u32> = out.entries.iter().map(|e| (e.name.clone(), e.node)).collect();

    // What a use points at: (node, inferred).
    let tables_of = |uses: &[(Use, bool)], own: Option<&String>| -> Vec<String> {
        let mut t: Vec<String> = uses
            .iter()
            .filter_map(|(u, _)| match u {
                Use::Table(n) | Use::Save(n, _) => Some(n.clone()),
                _ => None,
            })
            .chain(own.cloned())
            .collect();
        t.sort();
        t.dedup();
        t
    };
    let resolve = |u: &Use, inf: bool, tables: &[String], out: &mut Vec<(u32, bool)>| match u {
        Use::Call(n) => {
            let exact = names.overloads(n);
            if !exact.is_empty() {
                out.extend(exact.iter().map(|&(_, id)| (id, inf)));
            } else {
                let short = n.rsplit('.').next().unwrap_or(n);
                out.extend(names.overloads(short).iter().map(|&(_, id)| (id, true)));
            }
        }
        Use::Table(n) | Use::Save(n, _) => {
            out.extend([Kind::Table, Kind::View].into_iter().filter_map(|k| names.get(k, n)).map(|id| (id, inf)));
        }
        Use::Column(c) => {
            out.extend(tables.iter().filter_map(|t| names.column(t, c)).map(|id| (id, true)));
        }
        Use::Endpoint(n) => {
            if let Some(&id) = entry_of_name.get(n) {
                out.push((id, true));
            }
        }
    };
    // Per table and kind of save: its node. Only for the saves that run something.
    let mut save_nodes: HashMap<(u32, u8), u32> = HashMap::default();
    for d in schema.defs.values().filter(|d| matches!(d.kind, Kind::Policy | Kind::Trigger) && d.ops & op::READ == 0) {
        let Some((key, td)) = d.table.as_ref().map(|t| (Kind::Table, t.clone())).and_then(|k| Some((k.clone(), schema.defs.get(&k)?))) else { continue };
        let Some(table) = names.get(key.0, &key.1) else { continue };
        for (o, word) in op::SAVES.into_iter().filter(|(o, _)| d.ops & o != 0) {
            save_nodes.entry((table, o)).or_insert_with(|| {
                let id = node(&td.file, &unique(&td.file, format!("{word} on {}", d.table.as_ref().unwrap())));
                out.saves.entry(table).or_default().push(id);
                id
            });
        }
    }
    let save_nodes = save_nodes;
    // Per table that foreign keys point at: the node of what goes with a deleted row. Its triggers run there, but not
    // its policies: the database itself makes these changes. The table may be one no migration makes (`auth.users`).
    let mut cascades: HashMap<&str, u32> = HashMap::default();
    for c in schema.cascades.iter() {
        if let Some(d) = schema.defs.get(&(Kind::Table, c.from.clone())) {
            cascades.entry(&c.to).or_insert_with(|| node(&d.file, &unique(&d.file, format!("foreign key effects of a delete on {}", c.to))));
        }
    }
    // A trigger on a table no migration makes has no table to hang on.
    for (k, d) in schema.defs.iter().filter(|(_, d)| d.kind == Kind::Trigger && d.ops & op::DELETE != 0) {
        if let Some(t) = d.table.as_ref().filter(|t| names.get(Kind::Table, t).is_none()) {
            let all = *cascades.entry(t).or_insert_with(|| node(&d.file, &unique(&d.file, format!("foreign key effects of a delete on {t}"))));
            out.link(all, names.id(k), d.sometimes, edge);
        }
    }
    for c in schema.cascades.iter() {
        let (Some(&all), Some(table)) = (cascades.get(c.to.as_str()), names.get(Kind::Table, &c.from)) else { continue };
        *out.access.entry((all, table)).or_default() |= c.op;
        out.link(all, table, false, edge);
        for (k, d) in schema.defs.iter().filter(|(_, d)| d.kind == Kind::Trigger && d.ops & c.op != 0 && d.table.as_ref() == Some(&c.from)) {
            out.link(all, names.id(k), d.sometimes, edge);
        }
        if let Some(&next) = cascades.get(c.from.as_str()).filter(|&&n| c.op == op::DELETE && n != all) {
            out.link(all, next, false, edge);
        }
    }
    // `from` saves to a table: it depends on what each save runs. Of two saves at once only the first is sure.
    let link_saves = |from: u32, name: &str, table: Option<u32>, ops: u8, inferred: bool, out: &mut SystemBuilt, edge: &mut dyn FnMut(u32, u32, u32) -> bool| {
        let first = op::SAVES.into_iter().find(|(o, _)| ops & o != 0).map(|(o, _)| o);
        for (o, _) in op::SAVES.into_iter().filter(|(o, _)| ops & o != 0) {
            let runs = table.and_then(|t| save_nodes.get(&(t, o)));
            for &n in runs.into_iter().chain(cascades.get(name).filter(|_| o == op::DELETE)) {
                out.link(from, n, inferred || Some(o) != first || ops & op::READ != 0, edge);
            }
        }
    };
    let link_uses = |from: u32, uses: &[(Use, bool)], own: Option<&String>, skip_own: bool, out: &mut SystemBuilt, edge: &mut dyn FnMut(u32, u32, u32) -> bool| {
        let tables = tables_of(uses, own);
        let mut to = Vec::new();
        for (u, inf) in uses {
            let (name, ops) = match u {
                Use::Table(n) => (n, op::READ),
                Use::Save(n, ops) => (n, *ops),
                _ => continue,
            };
            let t = names.table(name);
            if let Some(t) = t {
                *out.access.entry((from, t)).or_default() |= ops;
            }
            link_saves(from, name, t, ops, *inf, out, edge);
        }
        for (u, inf) in uses {
            if skip_own && matches!(u, Use::Table(t) if Some(t) == own) {
                continue;
            }
            resolve(u, *inf, &tables, &mut to);
        }
        for (t, inf) in to {
            if t == from {
                continue;
            }
            out.link(from, t, inf, edge);
        }
        // A column is read or saved as its table is.
        for t in &tables {
            let Some(&ops) = names.get(Kind::Table, t).and_then(|tid| out.access.get(&(from, tid))) else { continue };
            let columns = uses.iter().filter_map(|(u, _)| if let Use::Column(c) = u { names.column(t, c) } else { None });
            out.access.extend(columns.map(|c| ((from, c), ops)));
        }
    };
    for (k, d) in &schema.defs {
        let id = names.id(k);
        link_uses(id, &d.uses, d.table.as_ref(), d.kind == Kind::Policy, &mut out, edge);
        for u in &d.unknown {
            out.unknown.push((id, u.clone()));
        }
        // A table depends on its policies: a read goes through them. What only a save meets, a trigger or a policy
        // for inserts, hangs on the save's node. A column depends on its table.
        if let (Some(t), true) = (&d.table, matches!(d.kind, Kind::Policy | Kind::Trigger | Kind::Column)) {
            if let Some(tid) = names.get(Kind::Table, t) {
                if d.kind == Kind::Column {
                    edge(id, tid, 0);
                } else if d.ops & op::READ != 0 {
                    edge(tid, id, 0);
                } else {
                    for (o, _) in op::SAVES.into_iter().filter(|(o, _)| d.ops & o != 0) {
                        out.link(save_nodes[&(tid, o)], id, d.sometimes, edge);
                    }
                }
            }
        }
        if d.kind == Kind::Job {
            let file_node = id;
            out.entries.push(Entry {
                kind: "job".into(),
                name: d.key.clone(),
                    node: file_node,
                who: None,
                schedule: d.schedule.clone(),
                command: d.command.clone(),
            });
        }
    }
    // A change made after the definition: what it changes depends on it.
    for c in &schema.changes {
        let target = names.get(c.target.0, &c.target.1);
        let key = &c.target.1;
        let what = match c.target.0 {
            Kind::Function => format!("{} {}", c.verb, label(Kind::Function, key)),
            Kind::Table | Kind::View if c.verb.contains("table") || c.verb.ends_with("into") || c.verb.ends_with("from") || c.verb == "update" => {
                format!("{} {key}", c.verb)
            }
            Kind::Policy | Kind::Trigger => format!("{} {}", c.verb, label(c.target.0, key)),
            Kind::Column => format!("{} {key}", c.verb),
            _ => format!("{} on {key}", c.verb),
        };
        let name = unique(&c.file, what);
        let id = node(&c.file, &name);
        add_range(ranges, &c.file, &name, c.lines);
        out.info.insert(id, NodeInfo { kind: c.target.0, key: c.target.1.clone(), roles: Vec::new(), role: Role::Change });
        if let Some(t) = target {
            edge(t, id, 0);
            // An index changes how fast a query runs, not what it returns.
            if c.verb == "create index" {
                out.inferred.insert((t, id));
            }
        }
        let own = (c.target.0 == Kind::Table).then(|| c.target.1.clone());
        link_uses(id, &c.uses, own.as_ref(), true, &mut out, edge);
    }

    // Code that crosses into the database or an endpoint.
    for x in &code.crossings {
        let mut tables: Vec<(String, u8)> = Vec::new();
        for c in &x.calls {
            let Some(name) = &c.name else {
                let what = match c.target {
                    Target::Rpc => "calls a database function named at runtime (.rpc)",
                    // Not known to be a table: nothing of the database follows (`gsap.from(box)`).
                    Target::Table if c.ops == op::READ | op::SAVE => continue,
                    Target::Table => "reads or saves a table named at runtime (.from)",
                    Target::Endpoint => "calls an edge function named at runtime (.functions.invoke)",
                };
                out.unknown.push((x.node, format!("{what}, line {}", c.line)));
                continue;
            };
            // (node, inferred) for each thing the call reaches.
            let targets: Vec<(u32, bool)> = match c.target {
                Target::Rpc => {
                    let n = sql::norm(name);
                    let ids = names.overloads(&n);
                    match ids.len() {
                        0 => Vec::new(),
                        1 => vec![(ids[0].1, c.inferred)],
                        _ => {
                            // Overloads: the argument names pick the one that runs, the way PostgREST does.
                            let fits = |k: &str| match &c.args {
                                Some(args) => schema.defs.get(&(Kind::Function, k.to_string())).and_then(|d| sql::takes(&d.params, args)),
                                None => None,
                            };
                            let sure: Vec<u32> = ids.iter().filter(|(k, _)| fits(k) == Some(true)).map(|&(_, id)| id).collect();
                            let maybe: Vec<u32> = ids.iter().filter(|(k, _)| fits(k).is_none()).map(|&(_, id)| id).collect();
                            if sure.len() == 1 && maybe.is_empty() {
                                vec![(sure[0], c.inferred)]
                            } else {
                                let why = match &c.args {
                                    None => "with arguments named at runtime".to_string(),
                                    Some(a) if sure.is_empty() && maybe.is_empty() => format!("with arguments ({}) that no overload takes", a.join(", ")),
                                    Some(a) => format!("with arguments ({}) that more than one overload takes", a.join(", ")),
                                };
                                let pick: Vec<u32> = if sure.is_empty() && maybe.is_empty() { ids.iter().map(|&(_, id)| id).collect() } else { sure.into_iter().chain(maybe).collect() };
                                out.unknown.push((x.node, format!("calls {n} {why}: linked to {} of its {} overloads (line {})", pick.len(), ids.len(), c.line)));
                                pick.into_iter().map(|id| (id, true)).collect()
                            }
                        }
                    }
                }
                Target::Table => {
                    let n = sql::norm(name);
                    let t = names.table(&n);
                    link_saves(x.node, &n, t, c.ops, c.inferred, &mut out, edge);
                    if let Some(t) = t {
                        tables.push((n, c.ops));
                        *out.access.entry((x.node, t)).or_default() |= c.ops;
                    }
                    t.map(|t| (t, c.inferred)).into_iter().collect()
                }
                Target::Endpoint => entry_of_name.get(name).map(|&t| (t, c.inferred)).into_iter().collect(),
            };
            if targets.is_empty() {
                match c.target {
                    Target::Rpc => out.unknown.push((x.node, format!("calls database function {name}, which no migration defines (line {})", c.line))),
                    Target::Endpoint if !c.inferred => {
                        out.unknown.push((x.node, format!("calls edge function {name}, which no entry point names (line {})", c.line)))
                    }
                    _ => {}
                }
            }
            for (t, inferred) in targets {
                if c.whole {
                    out.whole.insert((x.node, t));
                }
                if edge(x.node, t, 0) && matches!(c.target, Target::Endpoint) {
                    out.requests.insert((x.node, t));
                }
                if inferred {
                    out.inferred.insert((x.node, t));
                }
            }
        }
        // What the selects name: the tables they join, and the columns of each.
        for c in &x.calls {
            let own = c.name.as_deref().filter(|_| c.target == Target::Table).map(sql::norm);
            let mut joined: Vec<Option<String>> = Vec::new();
            for j in &c.select.joins {
                let known = |t: &String| names.table(t).is_some();
                let outer = j.on.map_or(own.as_ref(), |i| joined[i].as_ref());
                let t = Some(sql::norm(&j.name)).filter(known).or_else(|| schema.cascades.to(outer?, &j.name).map(String::from));
                joined.push(t);
            }
            let of_joins = joined.iter().zip(&c.select.joins).map(|(t, j)| (t, &j.columns, true));
            for (t, columns, join) in std::iter::once((&own, &c.select.columns, false)).chain(of_joins) {
                let Some(t) = t else { continue };
                let table = names.table(t).filter(|_| join);
                let columns = columns.iter().filter_map(|c| names.column(t, c));
                for (id, inferred) in table.map(|t| (t, c.inferred)).into_iter().chain(columns.map(|c| (c, true))) {
                    if edge(x.node, id, 0) && inferred {
                        out.inferred.insert((x.node, id));
                    }
                    if c.whole {
                        out.whole.insert((x.node, id));
                    }
                    *out.access.entry((x.node, id)).or_default() |= op::READ;
                }
            }
        }
        // Columns: names in the declaration's strings that are columns of a table it reads or writes.
        tables.sort();
        tables.dedup();
        for (t, ops) in &tables {
            let whole = x.calls.iter().any(|c| c.whole && c.target == Target::Table && c.name.as_deref().is_some_and(|n| sql::norm(n) == *t));
            for id in x.strings.iter().filter_map(|c| names.column(t, c)) {
                edge(x.node, id, 0);
                out.inferred.insert((x.node, id));
                *out.access.entry((x.node, id)).or_default() |= ops;
                if whole {
                    out.whole.insert((x.node, id));
                }
            }
        }
    }

    // Generated types: every declaration of the file is typed by the whole schema.
    let schema_nodes: Vec<u32> =
        [Kind::Table, Kind::View, Kind::Column, Kind::Function].iter().filter_map(|k| names.ids.get(k)).flat_map(|m| m.values().copied()).collect();
    for &n in &code.types {
        for &t in &schema_nodes {
            edge(n, t, waterline_core::TYPE_ONLY);
        }
    }

    // SQL tests: a test runs the functions it calls and reads the tables it names.
    for (f, last, uses) in tests {
        let id = node(&f, crate::parse::INIT);
        ranges.entry(f.clone()).or_default().push((crate::parse::INIT.to_string(), 1, last));
        link_uses(id, &uses, None, false, &mut out, edge);
        out.sql_tests.push(id);
    }
    out
}

/// Counts for `--doctor`: what the system layer read.
fn counts(rep: &crate::report::Report) -> Option<(BTreeMap<&'static str, usize>, BTreeMap<String, usize>, usize, usize, usize)> {
    let s = rep.built.system.as_ref()?;
    let mut defs: BTreeMap<&'static str, usize> = BTreeMap::new();
    for i in s.info.values().filter(|i| i.role == Role::Def) {
        *defs.entry(i.kind.word()).or_default() += 1;
    }
    let mut entries: BTreeMap<String, usize> = BTreeMap::new();
    for e in &s.entries {
        *entries.entry(e.kind.clone()).or_default() += 1;
    }
    Some((defs, entries, s.sql_files, s.sql_tests.len(), s.unknown.len()))
}

pub fn doctor_json(rep: &crate::report::Report) -> Option<serde_json::Value> {
    let (defs, entries, files, tests, unknown) = counts(rep)?;
    let detected = rep.cfg.system.as_ref().map(|s| &s.detected);
    Some(serde_json::json!({ "detected": detected, "migrations": files, "definitions": defs, "entries": entries, "sql_tests": tests, "unknown": unknown }))
}

pub fn doctor_text(rep: &crate::report::Report) {
    let Some((defs, entries, files, tests, unknown)) = counts(rep) else { return };
    let plural = |k: &str| if let Some(s) = k.strip_suffix('y') { format!("{s}ies") } else { format!("{k}s") };
    let list = |m: Vec<(String, usize)>| m.into_iter().map(|(k, n)| format!("{n} {}", plural(&k))).collect::<Vec<_>>().join(", ");
    println!("\n{}", rep.b("System"));
    if let Some(s) = rep.cfg.system.as_ref().filter(|s| !s.detected.is_empty()) {
        println!("  detected   {} (for --impact, --data and --test-plan; a [system] table in waterline.toml replaces it)", s.detected.join(", "));
    }
    println!("  migrations {files} files: {}", list(defs.into_iter().map(|(k, n)| (k.to_string(), n)).collect()));
    println!("  entries    {}", if entries.is_empty() { "none (add [[system.entry]] rules)".to_string() } else { list(entries.into_iter().collect()) });
    println!("  sql tests  {tests}");
    println!("  unknown    {unknown} calls the readers could not follow (`--impact` lists those near a change)");
}
