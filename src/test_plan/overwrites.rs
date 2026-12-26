//! Saves that write over what this device never saw: they delete the rows that a list lacks, take a whole list away and
//! add their own, or set a list in one column. What another device added since is then lost, and a test with one device
//! cannot show it.
//!
//! Read in the changed functions, and in the ones that save what a changed function returns (`saved_by`).

use std::path::Path;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::ScopeFlags;
use oxc_span::{GetSpan, SourceType, Span};
use rayon::prelude::*;
use serde_json::{Value, json};

use super::paths::{Form, Lines};
use super::saves::{How, chain, how};
use super::{Item, realtime};
use crate::actions::results::kept::To;
use crate::actions::results::tables;
use crate::diff::Touched;
use crate::parse::static_string;
use crate::report::Report;
use crate::system::Role;
use crate::system::sql::{self, Kind, Tok, Token, op, word};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum What {
    /// Deletes the rows that are not in its list.
    Missing(String),
    /// Deletes rows, then adds its own.
    Replaced(String),
    /// Sets a list or a document in one column, by table and column.
    Column(String, String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Overwrite {
    /// The declaration that does it, with the action of a store.
    by: u32,
    action: Option<String>,
    line: u32,
    what: What,
}

/// One found in a file, with the lines of the function it is in.
#[derive(Debug)]
struct Found {
    what: What,
    line: u32,
    around: Lines,
    /// It adds no rows itself: one of these functions that it calls has to.
    adds: Option<HashSet<String>>,
}

/// A name of what tells an old copy from a new one: a save that compares it is safe.
fn is_guard(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["version", "revision", "updated", "modified", "etag", "synced", "created"].iter().any(|w| n.contains(w)) || n == "rev"
}

struct Reader<'t> {
    text: &'t str,
    starts: Vec<u32>,
    /// Where the chains start that were read already: `a.b().c()` holds `a.b()`.
    read: HashSet<u32>,
    /// Callbacks that a call runs itself.
    inline: HashSet<u32>,
    functions: Vec<Scope>,
    out: Vec<Found>,
}

#[derive(Default)]
struct Scope {
    lines: Lines,
    /// Tables that rows were deleted from, with the line.
    deleted: HashMap<String, u32>,
    /// The names that hold rows it read, or their ids, with the table.
    rows: HashMap<String, String>,
    /// Of those, the ones that stand for one row after the other in a loop.
    each: HashSet<String>,
    /// And the ones that hold only what its own list lacks: `old.filter((l) => !ids.has(l.id))`.
    lacks: HashSet<String>,
    /// Rows that it read and then deletes, by line.
    replaced: Vec<(What, u32)>,
    /// The tables that it adds rows to, and the functions it calls.
    added: HashSet<String>,
    called: HashSet<String>,
}

/// The local names in an expression.
#[derive(Default)]
struct Names(Vec<String>);

impl<'a> Visit<'a> for Names {
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        self.0.push(it.name.to_string());
    }
}

/// The table that `await db.from('lines').select('id')`, `db.select().from(lines)` or `prisma.line.findMany()` reads.
fn read_from(e: &Expression) -> Option<String> {
    let e = match e.get_inner_expression() {
        Expression::AwaitExpression(a) => a.argument.get_inner_expression(),
        e => e,
    };
    let Expression::CallExpression(c) = e else { return None };
    let mut list = Vec::new();
    calls(c, &mut list);
    if list.iter().any(|l| matches!(l.0, "insert" | "upsert" | "update" | "delete")) {
        return None;
    }
    let mut path = Vec::new();
    chain(&c.callee, &mut path);
    if path.last().is_some_and(|l| l == "findMany") && path.len() > 2 {
        return path.get(path.len() - 2).cloned();
    }
    let from = list.iter().find(|l| l.0 == "from").filter(|_| list.iter().any(|l| l.0 == "select"))?.1;
    match from.arguments.first().and_then(|a| a.as_expression())? {
        Expression::Identifier(i) => Some(i.name.to_string()),
        e => static_string(e),
    }
}

/// The calls of a chain, the first one first: `from`, `delete`, `eq`.
fn calls<'b, 'a>(c: &'b CallExpression<'a>, out: &mut Vec<(&'b str, &'b CallExpression<'a>)>) {
    if let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() {
        let mut at = m.object.get_inner_expression();
        while let Expression::StaticMemberExpression(o) = at {
            at = o.object.get_inner_expression();
        }
        if let Expression::CallExpression(inner) = at {
            calls(inner, out);
        }
        out.push((m.property.name.as_str(), c));
    }
}

impl Reader<'_> {
    fn line(&self, pos: u32) -> u32 {
        self.starts.partition_point(|&s| s <= pos) as u32
    }

    fn found(&mut self, what: What, line: u32) {
        let around = self.functions.last().map_or((line, line), |f| f.lines);
        self.out.push(Found { what, line, around, adds: None });
    }

    fn enter(&mut self, span: Span) {
        self.functions.push(Scope { lines: (self.line(span.start), self.line(span.end)), ..Default::default() });
    }

    /// The new rows may go in before the old ones go, so this is known at the end.
    fn leave(&mut self) {
        let Some(f) = self.functions.pop() else { return };
        for (what, line) in f.replaced {
            let adds = matches!(&what, What::Missing(t) | What::Replaced(t) if !f.added.contains(t)).then(|| f.called.clone());
            self.out.push(Found { what, line, around: f.lines, adds });
        }
    }

    /// `db.from('lines').delete().eq('order_id', id)`, `prisma.line.deleteMany(...)`, `db.delete(lines)`.
    fn save(&mut self, whole: &CallExpression) {
        let mut list = Vec::new();
        calls(whole, &mut list);
        let Some((verb, call)) = list.iter().find(|(n, c)| matches!(*n, "insert" | "upsert" | "update" | "delete" | "deleteMany" | "createMany") && how(c) == Some(How::Database)) else { return };
        let first = |c: &CallExpression| c.arguments.first().and_then(|a| a.as_expression()).and_then(static_string);
        let mut path = Vec::new();
        chain(&call.callee, &mut path);
        let table = match list.iter().find(|(n, _)| *n == "from") {
            Some((_, from)) => first(from),
            None if verb.ends_with("Many") && path.len() > 2 => path.get(path.len() - 2).cloned(),
            None => match call.arguments.first().and_then(|a| a.as_expression()) {
                Some(Expression::Identifier(i)) => Some(i.name.to_string()),
                _ => None,
            },
        };
        let Some(table) = table else { return };
        let line = self.line(call.callee.span().end.saturating_sub(1));
        let text = &self.text[whole.span.start as usize..whole.span.end as usize];
        // The columns that the filters after it name.
        let filters: Vec<(&str, Option<String>, &CallExpression)> = list.iter().map(|(n, c)| (*n, first(c), *c)).filter(|f| !matches!(f.0, "from" | "select" | "insert" | "update" | "upsert")).collect();
        if filters.iter().any(|f| f.1.as_deref().is_some_and(is_guard)) {
            return;
        }
        match *verb {
            "delete" | "deleteMany" => {
                let second = |c: &CallExpression| c.arguments.get(1).and_then(|a| a.as_expression()).and_then(static_string);
                let lacks = filters.iter().any(|(n, _, c)| *n == "notIn" || matches!(*n, "not" | "filter") && second(c).is_some_and(|o| o == "in" || o == "not.in"));
                if lacks || text.contains("notInArray(") || text.contains("notIn:") {
                    self.found(What::Missing(table), line);
                } else if let Some(f) = self.functions.last_mut() {
                    // `delete().in('id', old.map((l) => l.id))`, or one by one in a loop.
                    let mut names = Names::default();
                    names.visit_call_expression(whole);
                    let list = text.contains(".in(") || text.contains("inArray(") || text.contains("in:");
                    if let Some(n) = names.0.iter().find(|n| f.rows.get(*n) == Some(&table) && (list || f.each.contains(*n))) {
                        let what = if f.lacks.contains(n) { What::Missing(table) } else { What::Replaced(table) };
                        f.replaced.push((what, line));
                    } else if !filters.iter().any(|f| f.1.as_deref() == Some("id")) && !text.contains("id:") {
                        f.deleted.insert(table, line);
                    }
                }
            }
            "insert" | "upsert" | "createMany" => {
                let Some(f) = self.functions.last_mut() else { return };
                f.added.insert(table.clone());
                if let Some(at) = f.deleted.remove(&table) {
                    self.found(What::Replaced(table), at);
                }
            }
            _ => {
                let Some(Expression::ObjectExpression(o)) = call.arguments.first().and_then(|a| a.as_expression()).map(|e| e.get_inner_expression()) else { return };
                for p in &o.properties {
                    let ObjectPropertyKind::ObjectProperty(p) = p else { continue };
                    let fixed = matches!(p.value.get_inner_expression(), Expression::NullLiteral(_) | Expression::BooleanLiteral(_) | Expression::NumericLiteral(_) | Expression::StringLiteral(_));
                    if let (Some(k), false) = (crate::values::name_of(&p.key), fixed) {
                        self.found(What::Column(table.clone(), k), line);
                    }
                }
            }
        }
    }

}

impl<'a> Visit<'a> for Reader<'_> {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (Some(init), Some(f)) = (&it.init, self.functions.last_mut()) {
            let inner = init.get_inner_expression();
            let table = read_from(init).or_else(|| {
                // `const ids = old.map((l) => l.id)`. What a call answers is something else.
                if matches!(inner, Expression::AwaitExpression(_) | Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)) {
                    return None;
                }
                let mut names = Names::default();
                names.visit_expression(init);
                names.0.iter().find_map(|n| f.rows.get(n).cloned())
            });
            if let Some(t) = table {
                let mut names = Names::default();
                names.visit_expression(init);
                let text = &self.text[init.span().start as usize..init.span().end as usize];
                let lacks = text.split_once(".filter(").is_some_and(|(_, t)| t.contains('!')) || names.0.iter().any(|n| f.lacks.contains(n));
                for i in it.id.get_binding_identifiers() {
                    if lacks {
                        f.lacks.insert(i.name.to_string());
                    }
                    f.rows.insert(i.name.to_string(), t.clone());
                }
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        if let (ForStatementLeft::VariableDeclaration(d), Some(f)) = (&it.left, self.functions.last_mut()) {
            let mut names = Names::default();
            names.visit_expression(&it.right);
            if let Some(t) = names.0.iter().find_map(|n| f.rows.get(n).cloned()) {
                let lacks = names.0.iter().any(|n| f.lacks.contains(n));
                for i in d.declarations.iter().flat_map(|d| d.id.get_binding_identifiers()) {
                    if lacks {
                        f.lacks.insert(i.name.to_string());
                    }
                    f.rows.insert(i.name.to_string(), t.clone());
                    f.each.insert(i.name.to_string());
                }
            }
        }
        walk::walk_for_of_statement(self, it);
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.enter(it.span);
        walk::walk_function(self, it, flags);
        self.leave();
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        // Part of the function around it: `await db.transaction(async (tx) => { ... })`.
        if self.inline.contains(&it.span.start) && !self.functions.is_empty() {
            return walk::walk_arrow_function_expression(self, it);
        }
        self.enter(it.span);
        walk::walk_arrow_function_expression(self, it);
        self.leave();
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let (Expression::Identifier(i), Some(f)) = (it.callee.get_inner_expression(), self.functions.last_mut()) {
            f.called.insert(i.name.to_string());
        }
        if self.read.insert(it.span.start) {
            self.save(it);
        }
        if !it.callee_name().is_some_and(|n| n.starts_with("use")) {
            self.inline.extend(it.arguments.iter().filter_map(|a| a.as_expression()).filter(|e| matches!(e, Expression::ArrowFunctionExpression(_))).map(|e| e.span().start));
        }
        walk::walk_call_expression(self, it);
    }
}

fn read(path: &str, text: &str) -> Vec<Found> {
    if !["delete", ".update("].iter().any(|w| text.contains(w)) {
        return Vec::new();
    }
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Vec::new();
    }
    let starts = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let mut r = Reader { text, starts, read: HashSet::default(), inline: HashSet::default(), functions: Vec::new(), out: Vec::new() };
    r.visit_program(&ret.program);
    r.out
}

/// What a database function is handed: a document with rows, only a list (of ids, mostly), or neither.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Handed {
    Rows,
    List,
    Nothing,
}

fn handed(t: &[Token]) -> Handed {
    let head = || (0..t.len()).take_while(|&i| !matches!(word(t, i), "returns" | "as"));
    if head().any(|i| matches!(word(t, i), "json" | "jsonb")) {
        Handed::Rows
    } else if head().any(|i| t[i].tok == Tok::Punct('[') || word(t, i) == "array") {
        Handed::List
    } else {
        Handed::Nothing
    }
}

/// The same in the body of a database function, when it is given a list. One that works its rows out from other tables
/// overwrites nothing that a device added.
fn read_sql(t: &[Token], given: Handed) -> Vec<(What, u32)> {
    let list = |n: &str| matches!(n, "unnest" | "any" | "all") || n.starts_with("json") && (n.contains("_elements") || n.contains("record"));
    if given == Handed::Nothing || !t.windows(2).any(|w| matches!(&w[0].tok, Tok::Ident(n) if list(n)) && w[1].tok == Tok::Punct('(')) {
        return Vec::new();
    }
    let punct = |i: usize, c: char| t.get(i).is_some_and(|x| x.tok == Tok::Punct(c));
    // The variables that hold rows or ids read before: `select array_agg(id) into old from lines`, `old := array(select ...)`.
    let mut held: Vec<(&str, String)> = Vec::new();
    for s in t.split(|x| x.tok == Tok::Punct(';')) {
        let into = (1..s.len()).find(|&i| word(s, i - 1) == "into" && (i < 2 || !matches!(word(s, i - 2), "insert" | "merge")));
        let set = (1..s.len()).find(|&i| s[i].tok == Tok::Punct(':') && s.get(i + 1).is_some_and(|x| x.tok == Tok::Punct('='))).map(|i| i - 1);
        let writes = (0..s.len()).any(|k| sql::save_at(s, k).is_some());
        let table = (1..s.len()).find(|&i| word(s, i - 1) == "from" && !word(s, i).is_empty() && word(s, i) != "unnest").map(|i| sql::norm(word(s, i)));
        if let (Some(v), Some(t), false) = (into.or(set), table, writes) {
            held.push((word(s, v), t));
        }
    }
    let mut out = Vec::new();
    let mut deleted: HashMap<String, u32> = HashMap::default();
    // The old rows, by ids read before: they may go after the new ones are in.
    let (mut old, mut added): (Vec<(String, u32)>, HashSet<String>) = Default::default();
    for k in 0..t.len() {
        let Tok::Ident(name) = &t[k].tok else { continue };
        let table = sql::norm(name);
        match sql::save_at(t, k) {
            Some(op::DELETE) if k > 1 && word(t, k - 1) == "from" => {
                let end = (k..t.len()).find(|&i| t[i].tok == Tok::Punct(';')).unwrap_or(t.len());
                let column = |i: usize| word(t, i).rsplit('.').next().unwrap_or_default().to_string();
                if (k..end).any(|i| is_guard(&column(i))) {
                    continue;
                }
                let lacks = (k..end).any(|i| word(t, i) == "not" && word(t, i + 1) == "in" || punct(i, '<') && punct(i + 1, '>') && word(t, i + 2) == "all");
                // `not (id = any(ids))`.
                let lacks = lacks || (k..end).any(|i| word(t, i) == "not" && (i..(i + 6).min(end)).any(|j| word(t, j) == "any"));
                if lacks {
                    out.push((What::Missing(table), t[k].line));
                } else if !(k..end).any(|i| column(i) == "id" && punct(i + 1, '=')) {
                    deleted.insert(table, t[k].line);
                } else if held.iter().any(|(v, of)| *of == table && (k..end).any(|i| word(t, i) == *v)) && (k..end).any(|i| matches!(word(t, i), "any" | "in")) {
                    old.push((table, t[k].line));
                }
            }
            Some(op::INSERT) => {
                added.insert(table.clone());
                // One that is handed ids works the rows out from other tables.
                if let (Some(line), Handed::Rows) = (deleted.remove(&table), given) {
                    out.push((What::Replaced(table), line));
                }
            }
            _ => {}
        }
    }
    if given == Handed::Rows {
        out.extend(old.into_iter().filter(|o| added.contains(&o.0)).map(|(table, line)| (What::Replaced(table), line)));
    }
    out
}

/// Where to look: a declaration, the lines of it that count, and the changed lines.
struct Look {
    node: u32,
    action: Option<String>,
    ranges: Vec<Lines>,
    touched: Option<Vec<u32>>,
}

/// For each item, what it overwrites itself, and what the code does that saves what it returns.
pub(super) fn find(rep: &Report, items: &[Item], touched: Option<&Touched>) -> Vec<Vec<Overwrite>> {
    let g = &rep.built.graph;
    let file = |n: u32| rep.file(g.node_file[n as usize]);
    let function = |name: &str| {
        let sys = rep.built.system.as_ref()?;
        sys.info.iter().find(|(_, i)| i.kind == Kind::Function && i.role == Role::Def && i.key.split('/').next() == Some(name)).map(|(&n, _)| n)
    };
    let looks: Vec<Vec<Look>> = items
        .iter()
        .map(|it| {
            if it.parts_only || matches!(it.form, None | Some(Form::Value | Form::Data)) {
                return Vec::new();
            }
            let changed = touched.and_then(|t| t.get(file(it.node))).and_then(|l| l.as_deref()).map(<[u32]>::to_vec);
            let own = Look { node: it.node, action: it.action.clone(), ranges: it.ranges.clone(), touched: changed };
            let handed = it.saved_by.list.iter().map(|k| {
                let node = if let To::Call(How::Rpc(n)) = &k.to { function(&sql::norm(n)).unwrap_or(k.by) } else { k.by };
                // An action has its line, and the store many: only that function counts.
                let touched = k.action.as_ref().and(k.line).map(|l| vec![l]);
                Look { node, action: k.action.clone(), ranges: super::ask(rep, node).ranges, touched }
            });
            std::iter::once(own).chain(handed).collect()
        })
        .collect();
    let files: HashSet<&str> = looks.iter().flatten().map(|l| file(l.node)).filter(|f| !f.ends_with(".sql")).collect();
    let texts: HashMap<&str, Vec<Found>> = files
        .into_par_iter()
        .map(|f| (f, std::fs::read_to_string(rep.cfg.root.join(f)).map(|t| read(f, &t)).unwrap_or_default()))
        .collect();
    let one = |l: &Look| -> Vec<Overwrite> {
        let make = |what: What, line: u32| Overwrite { by: l.node, action: l.action.clone(), line, what };
        let inside = |line: u32| l.ranges.iter().any(|(a, b)| *a <= line && line <= *b);
        if file(l.node).ends_with(".sql") {
            if !rep.built.system.as_ref().and_then(|s| s.info.get(&l.node)).is_some_and(|i| i.kind == Kind::Function) {
                return Vec::new();
            }
            let text = std::fs::read_to_string(rep.cfg.root.join(file(l.node))).unwrap_or_default();
            let bodies = sql::statements(&text).into_iter().filter(|(a, z, _)| l.ranges.iter().any(|(x, y)| x <= a && z <= y)).filter_map(|s| Some((sql::quoted_body(&s.2)?, handed(&s.2))));
            let found = bodies.flat_map(|((b, line), given)| read_sql(&sql::tokens(&b, line), given));
            return found.filter(|(w, _)| matches!(w, What::Missing(t) | What::Replaced(t) if is_table(rep, t))).map(|(w, line)| make(w, line)).collect();
        }
        let here = texts.get(file(l.node)).into_iter().flatten().filter(|f| inside(f.line));
        let here = here.filter(|f| l.touched.as_ref().is_none_or(|t| t.iter().any(|x| f.around.0 <= *x && *x <= f.around.1)));
        // Through a function that it calls: `await addLines(order, lines)`.
        let adds = |names: &HashSet<String>, table: &str| {
            let sys = rep.built.system.as_ref();
            let of = |n: u32| tables::saved(rep, n).into_iter().any(|(t, ops)| ops & op::INSERT != 0 && sys.and_then(|s| s.info.get(&t)).is_some_and(|i| i.key == table || i.key.rsplit('.').next() == Some(table)));
            rep.engine.deps(l.node).map(|d| super::named(rep, d.0)).any(|d| names.contains(g.node_name[d as usize].as_str()) && of(d))
        };
        here.filter_map(|f| {
            if let (Some(names), What::Replaced(t) | What::Missing(t)) = (&f.adds, &f.what)
                && !adds(names, t)
            {
                return None;
            }
            let what = match &f.what {
                What::Column(t, c) if !realtime::grows(rep, t, c) => return None,
                w => w.clone(),
            };
            Some(make(what, f.line))
        })
        .collect()
    };
    looks
        .iter()
        .map(|list| {
            let mut out: Vec<Overwrite> = Vec::new();
            for o in list.iter().flat_map(one) {
                if !out.contains(&o) {
                    out.push(o);
                }
            }
            out
        })
        .collect()
}

fn is_table(rep: &Report, name: &str) -> bool {
    rep.built.system.as_ref().is_some_and(|s| s.info.values().any(|i| i.kind == Kind::Table && i.role == Role::Def && i.key == name))
}

impl What {
    fn text(&self) -> String {
        match self {
            What::Missing(t) => format!("deletes the rows of {t} that its list lacks"),
            What::Replaced(t) => format!("deletes rows of {t} and adds its own"),
            What::Column(t, c) => format!("sets all of {t}.{c}"),
        }
    }

    fn word(&self) -> &'static str {
        match self {
            What::Missing(_) => "missing",
            What::Replaced(_) => "replaced",
            What::Column(..) => "column",
        }
    }
}

/// `own`: the declaration that the plan is on.
pub fn text(rep: &Report, own: u32, list: &[Overwrite], all: bool) {
    if list.is_empty() {
        return;
    }
    let few = if all { usize::MAX } else { 4 };
    println!("  {}", rep.b("Writes over what it may not have seen"));
    for o in list.iter().take(few) {
        let at = if o.by == own { format!(":{}", o.line) } else { format!("{}{}:{}", rep.decl_id(o.by), o.action.as_ref().map_or(String::new(), |a| format!(".{a}")), o.line) };
        println!("    {}  {}", rep.d(&at), o.what.text());
    }
    if list.len() > few {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", list.len() - few)));
    }
    println!("    test: add one on another device, then save here");
}

pub fn json(rep: &Report, list: &[Overwrite]) -> Value {
    let one = |o: &Overwrite| {
        let (of, part) = match &o.what {
            What::Missing(t) | What::Replaced(t) => (t, None),
            What::Column(t, k) => (t, Some(k)),
        };
        json!({ "kind": o.what.word(), "of": of, "part": part, "by": format!("{}{}", rep.decl_id(o.by), o.action.as_ref().map_or(String::new(), |a| format!(".{a}"))), "line": o.line })
    };
    list.iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<What> {
        read("a.ts", text).into_iter().map(|f| f.what).collect()
    }

    #[test]
    fn in_code() {
        let lines = || "lines".to_string();
        for t in ["db.from('lines').delete().eq('order_id', o).not('id', 'in', `(${ids})`)", "db.delete(lines).where(notInArray(lines.id, ids))"] {
            assert_eq!(found(&format!("const f = async (o, ids) => {{ await {t}; }};")), [What::Missing(lines())], "{t}");
        }
        assert_eq!(found("async function f(o, l) {\n await db.from('lines').delete().eq('order_id', o);\n await db.from('lines').insert(l);\n}"), [What::Replaced(lines())]);
        assert_eq!(found("const f = (o, l) => db.transaction(async (tx) => { await tx.delete(lines); await tx.insert(lines); });"), [What::Replaced(lines())]);
        // The old ones by the ids it read, after the new ones: in one go, and one by one.
        let old = "const { data: old } = await db.from('lines').select('id').eq('order_id', o);";
        let add = "await db.from('lines').insert(l);";
        for t in ["await db.from('lines').delete().in('id', old.map((x) => x.id));", "const ids = old.map((x) => x.id); await db.from('lines').delete().in('id', ids);", "for (const x of old) await db.from('lines').delete().eq('id', x.id);"] {
            assert_eq!(found(&format!("async function f(o, l) {{ {old} {add} {t} }}")), [What::Replaced(lines())], "{t}");
        }
        assert_eq!(found("async function f(o, l) { const old = await tx.select().from(lines).where(eq(lines.order, o)); await tx.insert(lines).values(l); await tx.delete(lines).where(inArray(lines.id, old.map((x) => x.id))); }"), [What::Replaced(lines())]);
        // Only those that its list lacks.
        assert_eq!(found(&format!("async function f(o, l) {{ {old} const gone = old.filter((x) => !l.some((y) => y.id === x.id)); {add} await db.from('lines').delete().in('id', gone.map((x) => x.id)); }}")), [What::Missing(lines())]);
        // What it added itself, taken back, and rows of another table.
        assert!(found("async function f(l) { const { data: added } = await db.from('lines').insert(l).select('id'); await db.from('lines').delete().in('id', added.map((x) => x.id)); }").is_empty());
        assert!(found("async function f(o, l) { const { data: old } = await db.from('orders').select('id'); await db.from('lines').insert(l); await db.from('lines').delete().in('id', old.map((x) => x.id)); }").is_empty());
        // One row, two functions, and a save that compares the version.
        assert!(found("async function f(o, l) { await db.from('lines').delete().eq('id', o); await db.from('lines').insert(l); }").is_empty());
        assert!(found("const f = (o) => db.from('lines').delete().eq('order_id', o);\nconst g = (l) => db.from('lines').insert(l);").is_empty());
        assert!(found("const f = (o, items) => db.from('orders').update({ items }).eq('id', o.id).eq('version', o.version);").is_empty());
        assert_eq!(found("const f = (o, items) => db.from('orders').update({ items, open: true }).eq('id', o.id);"), [What::Column("orders".into(), "items".into())]);
    }

    #[test]
    fn in_a_database_function() {
        let of = |t: &str| read_sql(&sql::tokens(t, 1), Handed::Rows).into_iter().map(|x| x.0).collect::<Vec<_>>();
        assert_eq!(of("begin delete from public.lines where order_id = o and id not in (select id from unnest(ids)); end"), [What::Missing("lines".into())]);
        assert_eq!(of("begin delete from lines l where l.order_id = o and l.id <> all(ids); end"), [What::Missing("lines".into())]);
        assert_eq!(of("begin delete from lines where order_id = o; insert into lines select * from jsonb_to_recordset(l); end"), [What::Replaced("lines".into())]);
        assert!(of("begin delete from lines where order_id = o; insert into lines select * from old; end").is_empty());
        for read in ["select array_agg(id) into old from lines where order_id = o", "old := array(select id from public.lines where order_id = o)"] {
            assert_eq!(of(&format!("begin {read}; insert into lines select * from jsonb_to_recordset(l); delete from lines where id = any(old); end")), [What::Replaced("lines".into())], "{read}");
        }
        assert_eq!(of("begin insert into lines select * from jsonb_to_recordset(l); delete from lines where order_id = o and not (id = any(ids)); end"), [What::Missing("lines".into())]);
        assert!(of("begin delete from lines where id = l; insert into lines values (l); end").is_empty());
        // Handed ids, or nothing.
        let ids = "begin delete from facts where order_id = any(ids); insert into facts select * from orders; end";
        assert!([Handed::List, Handed::Nothing].iter().all(|h| read_sql(&sql::tokens(ids, 1), *h).is_empty()));
        assert!(handed(&sql::tokens("create function f(o uuid, l jsonb) returns void as $$ $$", 1)) == Handed::Rows);
        assert!(handed(&sql::tokens("create function f(ids uuid[]) returns jsonb as $$ $$", 1)) == Handed::List);
        assert!(handed(&sql::tokens("create function f() returns jsonb as $$ $$", 1)) == Handed::Nothing);
        assert!(of("begin insert into lines values (l); delete from lines where order_id = o; end").is_empty());
    }
}
