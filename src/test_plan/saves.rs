//! Where code saves, sends or deletes data: a database write, a request that sends something, a write to storage on the
//! device. Read from the calls as written, for the risk level of a test plan (`risk`).

use std::collections::BTreeSet;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use oxc_semantic::ScopeFlags;

use super::paths::Lines;
use super::steps::names_in;
use crate::parse::static_string;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    /// `.from('orders').insert(...)`, `db.update(orders)`, an SQL string.
    Database,
    /// `fetch(url, { method: 'POST' })`, `axios.post(...)`, an upload.
    Send,
    /// `AsyncStorage.setItem(...)`, a file, a persisted store.
    Device,
    /// A database function: whether it writes is in its SQL.
    Rpc(String),
    /// `.functions.invoke('name')`: whether it writes is not known.
    Invoke(String),
}

#[derive(Debug, Clone)]
pub struct Save {
    pub how: How,
    pub line: u32,
    /// What the call starts from: `db` in `db.from('orders').insert()`.
    pub root: String,
    owner: usize,
}

struct Fun {
    lines: Lines,
    owner: usize,
}

/// The saves of one file, and its functions: a change in one handler of a component says nothing about the next one.
#[derive(Default)]
pub struct Facts {
    saves: Vec<Save>,
    functions: Vec<Fun>,
    owners: usize,
    stack: Vec<usize>,
    /// Starts of callbacks a call runs itself (`rows.forEach((r) => ...)`): part of the function around them.
    inline: HashSet<u32>,
    line_starts: Vec<u32>,
    /// Lines of the stores this file keeps on the device (`create(persist(...))`).
    persisted: Vec<Lines>,
    /// What a variable starts from: `getDb` for `const db = getDb()`.
    from: HashMap<String, String>,
    /// Names it calls, by line: `save` and `store` for `save(store.load())`.
    called: HashSet<(u32, String)>,
}

pub fn read(path: &str, text: &str) -> Option<Facts> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return None;
    }
    let line_starts = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let mut f = Facts { line_starts, ..Default::default() };
    f.visit_program(&ret.program);
    for s in &mut f.saves {
        if let Some(r) = f.from.get(&s.root) {
            s.root = r.clone();
        }
    }
    Some(f)
}

impl Facts {
    fn line(&self, pos: u32) -> u32 {
        self.line_starts.partition_point(|&s| s <= pos) as u32
    }

    /// The function a line is in: the innermost one, with the callbacks it runs. 0: none.
    fn owner(&self, line: u32) -> usize {
        let around = self.functions.iter().filter(|f| f.lines.0 <= line && line <= f.lines.1);
        around.min_by_key(|f| f.lines.1 - f.lines.0).map_or(0, |f| f.owner)
    }

    /// The lines of `ranges` in a function that a changed line is in. All of them when the changed lines are not known.
    pub fn around(&self, ranges: &[Lines], touched: Option<&[u32]>) -> BTreeSet<u32> {
        let all = ranges.iter().flat_map(|&(a, b)| a..=b);
        let Some(touched) = touched else { return all.collect() };
        let inside: Vec<u32> = touched.iter().copied().filter(|l| ranges.iter().any(|(a, b)| a <= l && l <= b)).collect();
        let owners: HashSet<usize> = inside.iter().map(|&l| self.owner(l)).collect();
        all.filter(|l| owners.contains(&self.owner(*l))).chain(inside).collect()
    }

    pub fn saves<'a>(&'a self, lines: &'a BTreeSet<u32>) -> impl Iterator<Item = &'a Save> {
        let owners: HashSet<usize> = lines.iter().map(|&l| self.owner(l)).collect();
        self.saves.iter().filter(move |s| lines.contains(&s.line) && (owners.contains(&s.owner)))
    }

    pub fn calls(&self, name: &str, lines: &BTreeSet<u32>) -> bool {
        self.called.iter().any(|(l, n)| n == name && lines.contains(l))
    }

    fn save(&mut self, pos: u32, how: How, root: &str) {
        let owner = self.stack.last().copied().unwrap_or(0);
        self.saves.push(Save { how, line: self.line(pos), root: root.to_string(), owner });
    }

    fn enter(&mut self, span: oxc_span::Span) {
        let owner = match self.stack.last() {
            Some(&o) if self.inline.contains(&span.start) => o,
            _ => {
                self.owners += 1;
                self.owners
            }
        };
        self.functions.push(Fun { lines: (self.line(span.start), self.line(span.end)), owner });
        self.stack.push(owner);
    }
}

/// `a.b.c` as its names, through calls and parentheses: `db.from('t').insert` is `[db, from, insert]`.
pub(crate) fn chain(e: &Expression, out: &mut Vec<String>) {
    match e.get_inner_expression() {
        Expression::Identifier(i) => out.push(i.name.to_string()),
        Expression::ThisExpression(_) => out.push("this".into()),
        Expression::StaticMemberExpression(m) => {
            chain(&m.object, out);
            out.push(m.property.name.to_string());
        }
        Expression::CallExpression(c) => chain(&c.callee, out),
        Expression::AwaitExpression(a) => chain(&a.argument, out),
        Expression::ChainExpression(c) => {
            if let ChainElement::CallExpression(c) = &c.expression {
                chain(&c.callee, out);
            } else if let ChainElement::StaticMemberExpression(m) = &c.expression {
                chain(&m.object, out);
                out.push(m.property.name.to_string());
            }
        }
        _ => {}
    }
}

/// `{ method: 'POST' }` among the arguments, or a stored request that is sent again.
fn sends(c: &CallExpression) -> bool {
    let objects = c.arguments.iter().filter_map(|a| match a.as_expression()?.get_inner_expression() {
        Expression::ObjectExpression(o) => Some(o),
        _ => None,
    });
    objects.into_iter().any(|o| {
        let named = |name: &str| {
            o.properties.iter().find_map(|p| match p {
                ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|n| n == name) => Some(&p.value),
                _ => None,
            })
        };
        let Some(method) = named("method") else { return false };
        match static_string(method) {
            Some(m) => matches!(m.to_ascii_uppercase().as_str(), "POST" | "PUT" | "PATCH" | "DELETE"),
            None => named("body").is_some_and(|body| stored_request(c, method, body)),
        }
    })
}

/// `fetch(item.url, { method: item.method, body: item.body })`: all from one object, so the request was made earlier and
/// kept, and what is kept is a save. `fetch(url, { method, body })` is a client that reads too.
fn stored_request(c: &CallExpression, method: &Expression, body: &Expression) -> bool {
    let Expression::StaticMemberExpression(m) = method.get_inner_expression() else { return false };
    let Expression::Identifier(of) = m.object.get_inner_expression() else { return false };
    let url = c.arguments.first().and_then(|a| a.as_expression());
    c.callee.get_identifier_reference().is_some_and(|f| f.name == "fetch") && [url, Some(body)].into_iter().all(|e| e.is_some_and(|e| names_in(e).contains(of.name.as_str())))
}

pub(super) fn writes_sql(text: &str) -> bool {
    let t = text.trim_start().to_ascii_lowercase();
    ["insert into ", "insert or ", "update ", "delete from ", "replace into "].iter().any(|v| t.starts_with(v))
}

/// The same for a whole text. `Alert.alert('Update available')` is a message: an update in SQL says what it sets.
pub(super) fn is_sql_save(text: &str) -> bool {
    writes_sql(text) && (!text.trim_start().to_ascii_lowercase().starts_with("update ") || text.split_whitespace().any(|w| w.eq_ignore_ascii_case("set")))
}

/// The same for a template, by all that is written in it.
pub(crate) fn is_sql_template(t: &TemplateLiteral) -> bool {
    t.quasis.first().is_some_and(|q| writes_sql(q.value.raw.as_str())) && is_sql_save(&t.quasis.iter().map(|q| q.value.raw.as_str()).collect::<Vec<_>>().join(" "))
}

/// How a call saves, sends or deletes.
pub fn how(c: &CallExpression) -> Option<How> {
    let mut names = Vec::new();
    chain(&c.callee, &mut names);
    let last = names.last()?.as_str();
    let root = names[0].to_ascii_lowercase();
    let has = |n: &str| names[..names.len() - 1].iter().any(|x| x == n);
    let first = c.arguments.first().and_then(|a| a.as_expression());
    let name = || first.and_then(static_string);
    let is_db = matches!(root.as_str(), "db" | "tx" | "trx" | "prisma" | "database") || (root == "this" && names.len() > 2 && matches!(names[1].as_str(), "db" | "prisma"));
    match last {
        "rpc" if names.len() > 1 => return Some(How::Rpc(name().unwrap_or_default())),
        "invoke" if has("functions") => return Some(How::Invoke(name().unwrap_or_default())),
        "upload" | "remove" | "uploadToSignedUrl" if has("storage") => return Some(How::Send),
        // Dexie: `db.outbox.update(id, changes)`, `db.outbox.delete(id)`. Prisma takes one object: `db.order.update({ where, data })`.
        "update" | "delete" if is_db && root != "prisma" && !has("from") && names.len() > if root == "this" { 3 } else { 2 } && c.arguments.len() == if last == "update" { 2 } else { 1 } && !matches!(first, Some(Expression::ObjectExpression(_))) => {
            return Some(How::Device);
        }
        "insert" | "upsert" | "update" | "delete" if has("from") || is_db => return Some(How::Database),
        "create" | "createMany" | "updateMany" | "deleteMany" if is_db => return Some(How::Database),
        "setItem" | "removeItem" | "mergeItem" | "multiSet" | "multiRemove" | "multiMerge" if !has("sessionStorage") && names.len() > 1 => return Some(How::Device),
        "setItemAsync" | "deleteItemAsync" | "writeAsStringAsync" | "deleteAsync" => return Some(How::Device),
        "post" | "put" | "patch" | "delete" if names.len() > 1 && matches!(root.as_str(), "axios" | "api" | "client" | "http" | "ky" | "apiclient" | "httpclient") => {
            return Some(How::Send);
        }
        _ => {}
    }
    if sends(c) {
        return Some(How::Send);
    }
    let sql = match first.map(|e| e.get_inner_expression()) {
        Some(Expression::TemplateLiteral(t)) => is_sql_template(t),
        Some(e) => static_string(e).is_some_and(|s| is_sql_save(&s)),
        None => false,
    };
    // SQLite on the device has names of its own for them.
    let on_device = matches!(last, "runAsync" | "runSync" | "execAsync" | "execSync" | "getAllAsync" | "getAllSync" | "getFirstAsync" | "getFirstSync" | "executeSql");
    (sql && names.len() > 1).then_some(if on_device { How::Device } else { How::Database })
}

/// Whether a source has the name of some call that `saving` knows, or SQL that saves.
pub fn may_save(text: &str) -> bool {
    const CALLS: [&str; 16] = ["insert", "INSERT", "upsert", "update", "UPDATE", "REPLACE", "replace into", "create", "rpc", "invoke", "upload", "method", "setItem", "multi", "writeAsString", "axios"];
    CALLS.iter().any(|w| text.contains(w)) || [".post(", ".put(", ".patch("].iter().any(|w| text.contains(w))
}

/// How a call saves what it is given, and how many of its first arguments only say where: the key of `setItem(key, value)`.
/// None for one that only deletes, or that reads as far as its name tells.
pub fn saving(c: &CallExpression) -> Option<(How, usize)> {
    let last = c.callee_name()?;
    // `db.insert(orders).values(rows)`, `db.update(orders).set(row)`.
    if matches!(last, "values" | "set") {
        let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() else { return None };
        let Expression::CallExpression(table) = m.object.get_inner_expression() else { return None };
        return (how(table)? == How::Database).then_some((How::Database, 0));
    }
    if ["delete", "remove", "multiRemove"].iter().any(|p| last.starts_with(p)) {
        return None;
    }
    let how = how(c)?;
    let skip = match &how {
        How::Rpc(n) | How::Invoke(n) if super::reads(n) => return None,
        How::Rpc(_) | How::Invoke(_) | How::Send => 1,
        How::Database => usize::from(!matches!(last, "insert" | "upsert" | "update" | "create" | "createMany" | "updateMany")),
        How::Device => usize::from(!last.starts_with("multi")),
    };
    Some((how, skip))
}

impl<'a> Visit<'a> for Facts {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (BindingPattern::BindingIdentifier(id), Some(e)) = (&it.id, &it.init) {
            let mut names = Vec::new();
            chain(e, &mut names);
            if let Some(root) = names.into_iter().next() {
                self.from.insert(id.name.to_string(), root);
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.enter(it.span);
        walk::walk_function(self, it, flags);
        self.stack.pop();
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.enter(it.span);
        walk::walk_arrow_function_expression(self, it);
        self.stack.pop();
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let mut names = Vec::new();
        chain(&it.callee, &mut names);
        let callee = names.last().map(String::as_str).unwrap_or_default();
        if let Some(root) = names.first() {
            self.called.insert((self.line(it.span.start), root.clone()));
        }
        // An effect or a `useCallback` runs apart from the function that sets it up.
        if !callee.starts_with("use") {
            for f in it.arguments.iter().filter_map(|a| a.as_expression()) {
                if matches!(f, Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)) {
                    self.inline.insert(f.span().start);
                }
            }
        }
        if callee == "persist" && names.len() == 1 {
            self.persisted.push((self.line(it.span.start), self.line(it.span.end)));
        }
        // What an action of a persisted store sets is saved.
        let at = self.line(it.span.start);
        if callee == "set" && names.len() == 1 && self.persisted.iter().any(|(a, b)| *a <= at && at <= *b) {
            self.save(it.span.start, How::Device, "set");
        } else if let Some(h) = how(it) {
            // At the method, not at the start of a long chain.
            let end = it.callee.span().end;
            self.save(end.saturating_sub(1), h, &names[0]);
        }
        walk::walk_call_expression(self, it);
    }

    // db.execute(sql`insert into ...`)
    fn visit_tagged_template_expression(&mut self, it: &TaggedTemplateExpression<'a>) {
        if is_sql_template(&it.quasi) {
            let mut names = Vec::new();
            chain(&it.tag, &mut names);
            self.save(it.span.start, How::Database, names.first().map_or("", String::as_str));
        }
        walk::walk_tagged_template_expression(self, it);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<How> {
        let f = read("a.tsx", text).unwrap();
        f.saves(&(1..=text.lines().count() as u32).collect()).map(|s| s.how.clone()).collect()
    }

    #[test]
    fn writes_and_reads() {
        for t in ["db.from('orders').insert({ a })", "client\n.from('orders')\n.update(x)\n.eq('id', 1)", "prisma.order.deleteMany()", "db.run('DELETE FROM a')", "sql`insert into a values (1)`", "db.run(`update ${table}\n set at = 1`)", "sql`UPDATE a SET b = 1`"] {
            assert_eq!(found(t), [How::Database], "{t}");
        }
        for t in ["fetch(url, { method: 'POST', body })", "fetch(`${BASE}${item.path}`, { method: item.method, body: item.body })", "axios.patch(url, x)", "c.storage.from('photos').upload(p, f)"] {
            assert_eq!(found(t), [How::Send], "{t}");
        }
        for t in ["AsyncStorage.setItem('a', b)", "SecureStore.deleteItemAsync('a')"] {
            assert_eq!(found(t), [How::Device], "{t}");
        }
        for t in ["db.runAsync('INSERT INTO outbox (id) VALUES (?)', id)", "tx.executeSql('DELETE FROM outbox WHERE id = ?', [id])", "db.outbox.update(id, { tries: 1 })", "this.db.outbox.delete(id)"] {
            assert_eq!(found(t), [How::Device], "{t}");
        }
        for t in ["db.order.update({ where, data })", "db.delete(orders)", "db.from('orders').delete()", "prisma.order.delete(args)", "db.run('DELETE FROM orders')"] {
            assert_eq!(found(t), [How::Database], "{t}");
        }
        for t in ["db.from('orders').select('*').eq('a', 1)", "fetch(url)", "fetch(url, { method, body })", "fetch(url, { method: options.method, body: options.body })", "hash.update(x)", "map.delete(k)", "set.insert(1)", "sessionStorage.setItem('a', b)", "AsyncStorage.getItem('a')", "log('update the list')", "Alert.alert('Update available', text)", "toast.show(`Update ${name} now`)"] {
            assert_eq!(found(t), [], "{t}");
        }
        assert_eq!(found("db.rpc('save_order', { a })"), [How::Rpc("save_order".into())]);
    }

    #[test]
    fn what_a_call_saves() {
        let saving = |text: &str| {
            let alloc = Allocator::default();
            let p = Parser::new(&alloc, text, SourceType::ts()).parse().program;
            let Some(Statement::ExpressionStatement(s)) = p.body.first() else { panic!("{text}") };
            let Expression::CallExpression(c) = &s.expression else { panic!("{text}") };
            super::saving(c)
        };
        for (t, want) in [
            ("db.from('orders').upsert(rows)", Some((How::Database, 0))),
            ("db.insert(orders).values(rows)", Some((How::Database, 0))),
            ("db.run('INSERT INTO a VALUES (?)', rows)", Some((How::Database, 1))),
            ("fetch(url, { method: 'POST', body })", Some((How::Send, 1))),
            ("AsyncStorage.setItem('a', b)", Some((How::Device, 1))),
            ("AsyncStorage.multiSet(rows)", Some((How::Device, 0))),
            ("db.rpc('save_order', { a })", Some((How::Rpc("save_order".into()), 1))),
            ("db.rpc('get_order', { a })", None),
            ("db.from('orders').delete()", None),
            ("AsyncStorage.removeItem(a)", None),
            ("map.set(a, b)", None),
        ] {
            assert!(may_save(t) || want.is_none(), "{t}");
            assert_eq!(saving(t), want, "{t}");
        }
    }

    #[test]
    fn where_a_call_starts() {
        let f = read("a.ts", "function save() {\n  const db = await getDb();\n  return db.from('a').insert(1);\n}\n").unwrap();
        assert_eq!(f.saves(&(1..=4).collect()).next().unwrap().root, "getDb");
    }

    #[test]
    fn a_change_counts_for_its_own_function() {
        let text = "function Orders() {\n  const save = () => {\n    rows.forEach((r) => {\n      db.from('orders').insert(r);\n    });\n    note();\n  };\n  useEffect(() => {\n    AsyncStorage.setItem('seen', 1);\n  }, []);\n  return <View onPress={save} />;\n}\n";
        let f = read("a.tsx", text).unwrap();
        let at = |l: u32| f.saves(&f.around(&[(1, 12)], Some(&[l]))).map(|s| s.line).collect::<Vec<_>>();
        assert_eq!((at(6), at(9), at(11)), (vec![4], vec![9], vec![]));
        assert_eq!(f.saves(&f.around(&[(1, 12)], None)).count(), 2);
    }
}
