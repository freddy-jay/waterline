//! The databases on the device: an object store in IndexedDB (on its own, through `idb`, or a table of Dexie) and a table
//! in SQLite. Each is one more place that code saves to and reads from, by the name of the store or table.
//!
//! Only what the source says: `store.put(x)` where `store` comes from `objectStore('outbox')`, `db.put('outbox', x)` for a
//! store that the app creates, `db.outbox.add(x)` for a table that the app names in `stores({ ... })`, and the statements
//! in the text that an SQLite call gets. A store that is handed to a function is written or read as its transaction says.

use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{NodeId, SemanticBuilder};
use oxc_span::{GetSpan, SourceType};
use rayon::prelude::*;
use rustc_hash::FxHashSet as HashSet;

use super::{Does, Raw, Shelf};
use crate::report::Report;
use crate::values::{Expr, Lower, Text, Value, Values, name_of};

/// Which of the databases the app has, by the packages it uses.
#[derive(Default, Clone, Copy)]
pub struct Has {
    idb: bool,
    dexie: bool,
    sqlite: bool,
}

pub fn has(rep: &Report) -> Has {
    let mut out = Has::default();
    for (spec, _) in rep.built.packages.values().flatten() {
        match spec.as_str() {
            "idb" => out.idb = true,
            "dexie" => out.dexie = true,
            s if s.starts_with("expo-sqlite") || matches!(s, "@op-engineering/op-sqlite" | "react-native-quick-sqlite" | "react-native-sqlite-storage" | "@capacitor-community/sqlite") => out.sqlite = true,
            _ => {}
        }
    }
    out
}

impl Has {
    /// Whether the app has a package for one of them. IndexedDB needs none.
    pub fn any(self) -> bool {
        self.idb || self.dexie || self.sqlite
    }

    /// Whether a file may have a call to one of them: reading the source is slow.
    pub fn may_use(self, text: &str) -> bool {
        text.contains("objectStore(") || self.sqlite && SQL_CALLS.iter().any(|w| text.contains(w)) || (self.idb || self.dexie) && ["db.", "Db.", "DB.", "Db(", "DB(", "db)", "atabase"].iter().any(|w| text.contains(w))
    }
}

/// Whether a file may make one: its name counts in the other files.
pub fn may_make(text: &str) -> bool {
    text.contains("createObjectStore(") || text.contains(".stores(")
}

const SQL_CALLS: [&str; 11] = ["runAsync", "runSync", "execAsync", "execSync", "getAllAsync", "getAllSync", "getFirstAsync", "getFirstSync", "getEachAsync", "executeSql", "execute"];
/// The calls of `idb` that take the name of a store first.
const IDB_CALLS: [&str; 14] =
    ["add", "put", "get", "getAll", "getAllKeys", "getAllFromIndex", "getFromIndex", "getKey", "getKeyFromIndex", "getAllKeysFromIndex", "count", "countFromIndex", "delete", "clear"];

/// What a method of an object store, or of a table of Dexie, does. None: something else.
fn does(method: &str) -> Option<Does> {
    Some(match method {
        "add" | "put" | "bulkAdd" | "bulkPut" | "update" | "bulkUpdate" | "upsert" | "modify" => Does::Write,
        "delete" | "clear" | "bulkDelete" => Does::Remove,
        "get" | "getAll" | "getAllKeys" | "getKey" | "getAllFromIndex" | "getFromIndex" | "getKeyFromIndex" | "getAllKeysFromIndex" | "count" | "countFromIndex" | "openCursor" | "openKeyCursor" | "index" => Does::Read,
        "toArray" | "bulkGet" | "where" | "orderBy" | "toCollection" | "each" | "filter" | "limit" | "offset" | "reverse" => Does::Read,
        _ => return None,
    })
}

/// What has to be true for a call to be one.
enum When {
    Always,
    /// The app creates an object store with this name.
    Created,
    /// The app names this table in `stores({ ... })`.
    Dexie,
    /// The key is the text of statements.
    Sql,
}

#[derive(Default)]
struct Found {
    calls: Vec<(Raw, When)>,
    /// The names of the object stores and of the tables of Dexie that the file makes.
    created: Vec<Expr>,
    dexie: Vec<String>,
}

struct Reader<'a, 'b> {
    lower: Lower<'a, 'b>,
    lines: Vec<u32>,
    has: Has,
    out: Found,
}

/// The last name in an expression: `db` in `this.db`, `getDb` in `(await getDb())`.
fn last_name<'c>(e: &'c Expression) -> Option<&'c str> {
    match e.get_inner_expression() {
        Expression::Identifier(id) => Some(id.name.as_str()),
        Expression::StaticMemberExpression(m) => Some(m.property.name.as_str()),
        Expression::CallExpression(c) => last_name(&c.callee),
        Expression::AwaitExpression(a) => last_name(&a.argument),
        _ => None,
    }
}

/// Whether an expression is a database by its name: `db`, `offlineDb`, `database`. `params.get('id')` is none.
fn is_database(e: &Expression) -> bool {
    last_name(e).is_some_and(|n| {
        let n = n.to_ascii_lowercase();
        n.contains("db") || n.contains("dexie") || n.contains("database")
    })
}

impl<'a> Reader<'a, '_> {
    fn add(&mut self, at: &impl GetSpan, shelf: Shelf, does: Does, key: Expr, when: When) {
        let start = at.span().start;
        let at = (self.lines.partition_point(|&l| l <= start) as u32, start);
        self.out.calls.push((Raw { at, shelf, does, key }, when));
    }

    /// The method that is called on the value of a node, and the node of that call.
    fn method(&self, of: NodeId) -> Option<(&'a str, NodeId)> {
        let nodes = self.lower.nodes;
        let mut up = nodes.parent_id(of);
        while matches!(nodes.kind(up), AstKind::ParenthesizedExpression(_) | AstKind::TSNonNullExpression(_) | AstKind::TSAsExpression(_) | AstKind::AwaitExpression(_)) {
            up = nodes.parent_id(up);
        }
        let AstKind::StaticMemberExpression(m) = nodes.kind(up) else { return None };
        let call = nodes.parent_id(up);
        matches!(nodes.kind(call), AstKind::CallExpression(c) if c.callee.span().contains_inclusive(m.span)).then_some((m.property.name.as_str(), call))
    }

    /// What is done with an object store: with the value itself, or with the name it gets.
    fn store_calls(&self, call: NodeId) -> Vec<Does> {
        let nodes = self.lower.nodes;
        if let Some((m, _)) = self.method(call) {
            return does(m).into_iter().collect();
        }
        let AstKind::VariableDeclarator(d) = nodes.parent_kind(call) else { return Vec::new() };
        let Some(id) = d.id.get_binding_identifier() else { return Vec::new() };
        let uses = self.lower.scoping.get_resolved_references(id.symbol_id());
        uses.filter_map(|r| self.method(r.node_id())).filter_map(|(m, _)| does(m)).collect()
    }

    /// The mode of the transaction that an object store is of: `db.transaction('a', 'readwrite').objectStore('a')`.
    fn mode(&self, of: &Expression<'a>, left: u8) -> Option<Does> {
        let left = left.checked_sub(1)?;
        match of.get_inner_expression() {
            Expression::CallExpression(c) if last_name(&c.callee) == Some("transaction") => match c.arguments.get(1).and_then(|a| a.as_expression()) {
                None => Some(Does::Read),
                Some(Expression::StringLiteral(s)) => Some(if s.value.as_str() == Some("readwrite") { Does::Write } else { Does::Read }),
                Some(_) => None,
            },
            Expression::Identifier(id) => {
                let symbol = self.lower.scoping.get_reference(id.reference_id()).symbol_id()?;
                match self.lower.nodes.kind(self.lower.scoping.symbol_declaration(symbol)) {
                    AstKind::VariableDeclarator(d) => self.mode(d.init.as_ref()?, left),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// What a call on a table of Dexie comes to: `db.outbox.where('id').equals(id).delete()`.
    fn chain(&self, method: &str, call: NodeId) -> Option<Does> {
        let first = does(method)?;
        let (mut at, mut out) = (call, first);
        while let Some((m, next)) = self.method(at) {
            match m {
                "delete" => out = Does::Remove,
                "modify" => out = Does::Write,
                _ => {}
            }
            at = next;
        }
        Some(if first == Does::Read { out } else { first })
    }

    fn call(&mut self, c: &CallExpression<'a>) {
        let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() else { return };
        let method = m.property.name.as_str();
        let first = c.arguments.first().and_then(|a| a.as_expression());
        match (method, first) {
            ("createObjectStore", Some(name)) => {
                let name = self.lower.expr(name);
                self.out.created.push(name);
            }
            ("stores", Some(Expression::ObjectExpression(o))) if self.has.dexie => {
                self.out.dexie.extend(o.properties.iter().filter_map(|p| if let ObjectPropertyKind::ObjectProperty(p) = p { name_of(&p.key) } else { None }));
            }
            ("objectStore", Some(name)) => {
                let mut all = self.store_calls(c.node_id());
                if all.is_empty() {
                    all.extend(self.mode(&m.object, 4));
                }
                all.sort_unstable();
                all.dedup();
                for does in all {
                    let name = self.lower.expr(name);
                    self.add(c, Shelf::IndexedDb, does, name, When::Always);
                }
            }
            (_, Some(text)) if self.has.sqlite && SQL_CALLS.contains(&method) => {
                let text = self.lower.expr(text);
                self.add(c, Shelf::Sqlite, Does::Read, text, When::Sql);
            }
            (_, Some(name)) if self.has.idb && IDB_CALLS.contains(&method) && is_database(&m.object) => {
                if let Some(does) = does(method) {
                    let name = self.lower.expr(name);
                    self.add(c, Shelf::IndexedDb, does, name, When::Created);
                }
            }
            _ => {}
        }
        if self.has.dexie
            && let Some(table) = self.dexie_table(&m.object)
            && let Some(does) = self.chain(method, c.node_id())
        {
            self.add(c, Shelf::IndexedDb, does, table, When::Dexie);
        }
    }

    /// `db.outbox`, `db.table('outbox')`.
    fn dexie_table(&self, e: &Expression<'a>) -> Option<Expr> {
        match e.get_inner_expression() {
            Expression::StaticMemberExpression(m) if is_database(&m.object) => Some(Expr::Text(m.property.name.to_string())),
            Expression::CallExpression(c) => match c.callee.get_inner_expression() {
                Expression::StaticMemberExpression(m) if m.property.name == "table" && is_database(&m.object) => Some(self.lower.expr(c.arguments.first()?.as_expression()?)),
                _ => None,
            },
            _ => None,
        }
    }
}

impl<'a> Visit<'a> for Reader<'a, '_> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        self.call(it);
        walk::walk_call_expression(self, it);
    }
}

fn read(path: &str, text: &str, has: Has) -> Found {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Found::default();
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let lines = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i as u32 + 1)).collect();
    let mut r = Reader { lower: Lower { nodes: sem.nodes(), scoping: sem.scoping() }, lines, has, out: Found::default() };
    r.visit_program(&ret.program);
    r.out
}

/// The tables in the text of statements, with what is done to each. What makes or changes a table is not data.
fn statements(sql: &str) -> Vec<(String, Does)> {
    let mut out = Vec::new();
    for one in sql.split(';') {
        let words: Vec<&str> = one.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))).filter(|w| !w.is_empty()).collect();
        let is = |i: usize, w: &str| words.get(i).is_some_and(|x| x.eq_ignore_ascii_case(w));
        if ["create", "alter", "drop", "pragma"].iter().any(|w| is(0, w)) {
            continue;
        }
        for i in 0..words.len() {
            let does = if is(i, "into") {
                Does::Write
            } else if is(i, "update") && (i == 0 || is(i + 2, "set")) && !is(i + 1, "set") {
                Does::Write
            } else if is(i, "from") && i > 0 && is(i - 1, "delete") {
                Does::Remove
            } else if is(i, "from") || is(i, "join") {
                Does::Read
            } else {
                continue;
            };
            // `UPDATE OR IGNORE orders`
            let name = if does == Does::Write && is(i + 1, "or") { i + 3 } else { i + 1 };
            if let Some(t) = words.get(name).filter(|t| !t.eq_ignore_ascii_case("select")) {
                out.push((t.to_string(), does));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Every call to one of these databases, by file. The key is the name of the store or table, as the code writes it.
/// `makes` and `may`: the files for which `may_make` and `may_use` say so.
pub(super) fn uses(rep: &Report, values: &Values, has: Has, makes: &[usize], may: &[usize]) -> Vec<(usize, Vec<Raw>)> {
    let files = &rep.built.graph.files;
    let source = |i: usize| std::fs::read_to_string(rep.cfg.root.join(&files[i])).ok();
    // What the app makes, before what uses it: a table of Dexie is a name like any other.
    let made: Vec<(usize, Found)> = makes.par_iter().filter_map(|&i| Some((i, read(&files[i], &source(i)?, has)))).collect();
    let created: HashSet<Text> = made.iter().flat_map(|(i, m)| m.created.iter().flat_map(|e| values.texts(&Value::new(e.clone(), &files[*i])))).filter(|t| t.whole).collect();
    let dexie: HashSet<&String> = made.iter().flat_map(|m| &m.1.dexie).collect();
    let calls = |&i: &usize| {
        let f = &files[i];
        let text = source(i)?;
        let has = Has { idb: has.idb && !created.is_empty(), dexie: has.dexie && dexie.iter().any(|d| text.contains(d.as_str())), ..has };
        if !text.contains("objectStore(") && !has.any() {
            return None;
        }
        let mut out = Vec::new();
        for (raw, when) in read(f, &text, has).calls {
            let texts = || values.texts(&Value::new(raw.key.clone(), f));
            match when {
                When::Always => out.push(raw),
                When::Created if texts().iter().any(|t| created.contains(t)) => out.push(raw),
                When::Dexie if texts().iter().any(|t| t.whole && dexie.contains(&t.head)) => out.push(raw),
                When::Sql => {
                    for (table, does) in texts().iter().flat_map(|t| statements(&t.head)) {
                        out.push(Raw { at: raw.at, shelf: raw.shelf, does, key: Expr::Text(table) });
                    }
                }
                _ => {}
            }
        }
        (!out.is_empty()).then_some((i, out))
    };
    may.par_iter().filter_map(calls).collect()
}

#[cfg(test)]
mod tests {
    use super::{Does, statements};

    #[test]
    fn what_a_statement_does() {
        let one = |sql: &str| statements(sql).into_iter().map(|(t, d)| format!("{} {t}", d.word())).collect::<Vec<_>>().join(", ");
        for (sql, want) in [
            ("INSERT INTO outbox (id, body) VALUES (?, ?)", "write outbox"),
            ("insert or replace into \"outbox\" (id) values (?)", "write outbox"),
            ("INSERT INTO outbox (id) VALUES (?) ON CONFLICT (id) DO UPDATE SET id = 1", "write outbox"),
            ("UPDATE outbox SET tries = tries + 1 WHERE id = ?", "write outbox"),
            ("UPDATE OR IGNORE outbox SET tries = 1", "write outbox"),
            ("DELETE FROM outbox WHERE id = ?", "remove outbox"),
            ("SELECT * FROM outbox o JOIN orders ON orders.id = o.order_id", "read orders, read outbox"),
            ("DELETE FROM `outbox`; DELETE FROM orders;", "remove orders, remove outbox"),
            ("INSERT INTO done SELECT * FROM outbox", "write done, read outbox"),
            ("CREATE TABLE IF NOT EXISTS outbox (id TEXT); PRAGMA user_version = 1", ""),
            ("BEGIN", ""),
        ] {
            assert_eq!(one(sql), want, "{sql}");
        }
        assert_eq!(Does::Remove.word(), "remove");
    }
}
