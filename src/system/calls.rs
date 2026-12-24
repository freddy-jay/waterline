//! Calls in JS and TS code that cross into another system: `.rpc('name')` (a database function), `.from('table')`
//! (a table), `.on('postgres_changes', { table })` (its saves), `.functions.invoke('name')` and `fetch('.../functions/v1/name')` (an edge function), plus the short
//! strings beside them, which may name columns.

use rustc_hash::FxHashMap as HashMap;

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};

use super::joins::{self, Select};
use super::sql::op;
use crate::parse::static_string;
use crate::values::{Expr, Lower};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A database function: `.rpc('name')`.
    Rpc,
    /// A table or view: `.from('name')`.
    Table,
    /// An edge function: `.functions.invoke('name')`, or a URL with `/functions/v1/name`.
    Endpoint,
}

#[derive(Debug, Clone)]
pub struct Call {
    pub target: Target,
    /// The name, when the code writes it as a string or `names` found what it stands for.
    pub name: Option<String>,
    /// What the code writes in place of a string: a constant, a parameter. `names` follows it.
    pub say: Option<Expr>,
    /// What the select of its chain reads: the tables it joins, and the columns when it is no plain string (those of a
    /// plain one are among the `strings` of the declaration).
    pub select: Select,
    /// A select that is not written as a string. `names` follows it.
    pub select_say: Option<Expr>,
    /// Found in a URL template, not a plain name.
    pub inferred: bool,
    /// In a `hubs` file: every call of its function makes it (see `crate::whole`).
    pub whole: bool,
    pub line: u32,
    /// For a table: what the call does with it (`sql::op`), `insert` for `.from('t').insert(row)`. Neither a select nor
    /// a save in the same chain (the query is kept in a variable): any of them.
    pub ops: u8,
    /// For `.rpc(name, args)`: the argument names, when the code writes them (`{ p_id, p_day: d }`, or none at all);
    /// None when they are known only at runtime (a variable, a spread, a computed key).
    pub args: Option<Vec<String>>,
}

impl Call {
    fn of(target: Target, name: Option<String>) -> Call {
        Call { target, name, say: None, select: Select::default(), select_say: None, inferred: false, whole: false, line: 0, ops: 0, args: Some(Vec::new()) }
    }
}

pub struct Calls<'a, 'b> {
    lower: Lower<'a, 'b>,
    /// (position, call).
    pub calls: Vec<(u32, Call)>,
    /// (position, string): short identifier-like strings (`'display_name'`, `'id, name'` split), for column matching.
    pub strings: Vec<(u32, String)>,
    /// What a chain does with its table, by the end of its `.from('t')` call.
    chained: HashMap<u32, u8>,
    /// What a chain selects, by the end of the call it starts with.
    selects: HashMap<u32, Expr>,
}

/// The method name of a call's callee: `x.rpc(...)` is `rpc`, `x.rpc<T>(...)` too.
fn method<'a, 'b>(c: &'b CallExpression<'a>) -> Option<(&'b str, &'b Expression<'a>)> {
    match c.callee.without_parentheses() {
        Expression::StaticMemberExpression(m) => Some((m.property.name.as_str(), &m.object)),
        _ => None,
    }
}

impl<'a> Visit<'a> for Calls<'a, '_> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let first = it.arguments.first().and_then(|a| a.as_expression());
        let name = first.and_then(static_string);
        let pos = it.span.start;
        if let Some((m, obj)) = method(it) {
            let ops = match m {
                "select" => op::READ,
                "insert" => op::INSERT,
                "update" => op::UPDATE,
                "upsert" => op::INSERT | op::UPDATE,
                "delete" => op::DELETE,
                _ => 0,
            };
            if ops != 0 {
                let select = first.filter(|_| m == "select").map(|e| self.lower.expr(e));
                self.chain(obj, ops, select);
            }
            let target = match m {
                "rpc" => Some(Target::Rpc),
                "from" if first.is_some() => {
                    // `Array.from(x)` and `Buffer.from(x)` take no table name.
                    let global = matches!(obj.without_parentheses(), Expression::Identifier(o) if o.name.chars().next().is_some_and(char::is_uppercase));
                    // `supabase.storage.from('bucket')` names a storage bucket.
                    let storage = matches!(obj.without_parentheses(), Expression::StaticMemberExpression(o) if o.property.name == "storage");
                    (!global && !storage && name.as_deref().is_none_or(is_table_name)).then_some(Target::Table)
                }
                "invoke" => {
                    let on_functions = matches!(obj.without_parentheses(), Expression::StaticMemberExpression(o) if o.property.name == "functions");
                    on_functions.then_some(Target::Endpoint)
                }
                _ => None,
            };
            if let Some(target) = target {
                let say = if name.is_none() { first.map(|e| self.lower.expr(e)) } else { None };
                let args = if target == Target::Rpc { rpc_args(it.arguments.get(1)) } else { Some(Vec::new()) };
                let ops = if target == Target::Table { self.chained.get(&it.span.end).copied().unwrap_or(op::READ | op::SAVE) } else { 0 };
                let mut call = Call { say, ops, args, ..Call::of(target, name.clone()) };
                match self.selects.remove(&it.span.end) {
                    // The columns stay with the strings.
                    Some(Expr::Text(t)) => call.select.joins = joins::read(&t).joins,
                    e => call.select_say = e,
                }
                self.calls.push((pos, call));
            }
        }
        if let Some(table) = listens(it) {
            let name = table.and_then(static_string);
            let say = table.filter(|_| name.is_none()).map(|e| self.lower.expr(e));
            self.calls.push((pos, Call { say, ops: op::READ, ..Call::of(Target::Table, name) }));
        }
        if deletes_user(it) {
            self.calls.push((pos, Call { ops: op::DELETE, ..Call::of(Target::Table, Some("auth.users".into())) }));
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        let s = crate::parse::js_text(it.value);
        self.string(it.span.start, &s);
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        let text: String = it.quasis.iter().map(|q| q.value.raw.to_string()).collect::<Vec<_>>().join("*");
        if let Some(n) = crate::system::sql::endpoint_in(&text) {
            self.calls.push((it.span.start, Call { inferred: true, ..Call::of(Target::Endpoint, Some(n)) }));
        }
        walk::walk_template_literal(self, it);
    }
}

impl<'a, 'b> Calls<'a, 'b> {
    pub fn new(lower: Lower<'a, 'b>) -> Self {
        Calls { lower, calls: Vec::new(), strings: Vec::new(), chained: HashMap::default(), selects: HashMap::default() }
    }

    /// `.insert(row)` on `on`: note it for the `.from('t')` the chain starts with. A select after a save returns the
    /// saved rows, so the save, which comes first in the chain, wins.
    fn chain(&mut self, mut on: &Expression, ops: u8, select: Option<Expr>) {
        while let Expression::CallExpression(c) = on.without_parentheses() {
            let Some((m, obj)) = method(c) else { return };
            if m == "from" || m == "rpc" {
                self.chained.insert(c.span.end, ops);
                if let Some(e) = select {
                    self.selects.insert(c.span.end, e);
                }
                return;
            }
            on = obj;
        }
    }

    fn string(&mut self, pos: u32, s: &str) {
        if let Some(n) = crate::system::sql::endpoint_in(s) {
            self.calls.push((pos, Call { inferred: true, ..Call::of(Target::Endpoint, Some(n)) }));
            return;
        }
        if s.len() > 400 {
            return;
        }
        // `select('id, name, sets(count)')`, `eq('user_id', x)`, `order('created_at')`: names in a short string.
        for part in s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            if part.len() > 1 && part.len() < 64 && part.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c == '_') {
                self.strings.push((pos, part.to_string()));
            }
        }
    }
}

/// `channel.on('postgres_changes', { table: 'orders' }, reload)` runs on every save of the table; Some(None): of any.
fn listens<'a, 'b>(c: &'b CallExpression<'a>) -> Option<Option<&'b Expression<'a>>> {
    let ("on", _) = method(c)? else { return None };
    if c.arguments.first()?.as_expression().and_then(static_string)? != "postgres_changes" {
        return None;
    }
    let Expression::ObjectExpression(o) = c.arguments.get(1)?.as_expression()?.get_inner_expression() else { return Some(None) };
    let named = |p: &'b ObjectPropertyKind<'a>| match p {
        ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|n| n.as_str() == Some("table")) => Some(&p.value),
        _ => None,
    };
    Some(o.properties.iter().find_map(named))
}

/// `db.auth.admin.deleteUser(id)`: Supabase deletes the row in `auth.users`, and what references it.
fn deletes_user(c: &CallExpression) -> bool {
    let Some(("deleteUser", on)) = method(c) else { return false };
    let Expression::StaticMemberExpression(admin) = on.without_parentheses() else { return false };
    admin.property.name == "admin" && matches!(admin.object.without_parentheses(), Expression::StaticMemberExpression(a) if a.property.name == "auth")
}

fn is_table_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// The argument names of `.rpc(name, args)`: `{ p_id, p_day: d, 'p_value': v }` gives all three, no argument gives
/// none, and anything else (a variable, a spread, a computed key) gives None.
fn rpc_args(arg: Option<&Argument>) -> Option<Vec<String>> {
    let Some(arg) = arg else { return Some(Vec::new()) };
    let Expression::ObjectExpression(o) = arg.as_expression()?.without_parentheses() else { return None };
    let mut out = Vec::new();
    for p in &o.properties {
        let ObjectPropertyKind::ObjectProperty(p) = p else { return None };
        out.push(match &p.key {
            PropertyKey::StaticIdentifier(id) => id.name.to_string(),
            PropertyKey::StaticStringLiteral(s) | PropertyKey::StringLiteral(s) => crate::parse::js_text(s.value),
            _ => return None,
        });
    }
    Some(out)
}
