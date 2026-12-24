//! Whether a save has a key that a second run brings again: an upsert on `id`, when the `id` comes from outside. One that
//! the code makes itself (`id: uuid()`) is new each time, and says nothing. Read by variable, not by name, and only for
//! files with such a save, or that call one.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{Semantic, SemanticBuilder};
use oxc_span::{GetSpan, SourceType};

use super::read::{callee, repeats};
use crate::parse::static_string;

/// By where a call stands in the text, as `Step::at`.
#[derive(Default)]
pub struct Keys {
    /// `id` for an upsert on `id`.
    pub saves: HashMap<u32, String>,
    /// Calls of a function whose arguments all come from outside.
    pub given: HashSet<u32>,
}

/// Whether a file may have a save with a key.
pub fn may_have(text: &str) -> bool {
    text.contains("upsert") || text.contains("onConflict")
}

pub fn read(path: &str, text: &str) -> Keys {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Keys::default();
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let mut r = Reader { sem: &sem, out: Keys::default() };
    r.visit_program(&ret.program);
    r.out
}

struct Reader<'s, 'a> {
    sem: &'s Semantic<'a>,
    out: Keys,
}

/// How far a value is followed through variables.
const DEPTH: usize = 6;

fn object<'a, 'b>(e: &'b Expression<'a>) -> Option<&'b ObjectExpression<'a>> {
    match e.get_inner_expression() {
        Expression::ObjectExpression(o) => Some(o),
        _ => None,
    }
}

fn prop<'a, 'b>(o: &'b ObjectExpression<'a>, name: &str) -> Option<&'b Expression<'a>> {
    o.properties.iter().rev().find_map(|p| match p {
        ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|n| n == name) => Some(&p.value),
        _ => None,
    })
}

fn arg<'a, 'b>(c: &'b CallExpression<'a>, i: usize) -> Option<&'b Expression<'a>> {
    c.arguments.get(i)?.as_expression()
}

/// What a method is called on, when that is a call too: `db.insert(t)` for `db.insert(t).values(x)`.
fn before<'a, 'b>(c: &'b CallExpression<'a>) -> Option<&'b CallExpression<'a>> {
    match on(c)?.get_inner_expression() {
        Expression::CallExpression(c) => Some(c),
        _ => None,
    }
}

fn on<'a, 'b>(c: &'b CallExpression<'a>) -> Option<&'b Expression<'a>> {
    match c.callee.get_inner_expression() {
        Expression::StaticMemberExpression(m) => Some(&m.object),
        _ => None,
    }
}

fn at(c: &CallExpression) -> u32 {
    c.callee.span().end.saturating_sub(1)
}

/// The value a short callback gives: `r => ({ id: r.id })`.
fn gives<'a, 'b>(e: &'b Expression<'a>) -> Option<&'b Expression<'a>> {
    let Expression::ArrowFunctionExpression(f) = e.get_inner_expression() else { return None };
    match &f.body {
        ArrowFunctionBody::FunctionBody(b) => match b.statements.as_slice() {
            [Statement::ReturnStatement(r)] => r.argument.as_ref(),
            _ => None,
        },
        b => b.as_expression(),
    }
}

/// Whether something in it is worked out when it runs: a call, a tagged template.
fn works<'a>(visit: impl FnOnce(&mut dyn FnMut(&Expression<'a>)), excluded: bool) -> bool {
    struct Works(bool, bool);
    impl<'a> Visit<'a> for Works {
        fn visit_call_expression(&mut self, _: &CallExpression<'a>) {
            self.0 = true;
        }
        fn visit_new_expression(&mut self, _: &NewExpression<'a>) {
            self.0 = true;
        }
        fn visit_tagged_template_expression(&mut self, it: &TaggedTemplateExpression<'a>) {
            // sql`excluded.total`: the new row's own value.
            let own = it.quasi.quasis.len() == 1 && it.quasi.quasis[0].value.raw.trim().starts_with("excluded.") && !it.quasi.quasis[0].value.raw.contains(['+', '-', '|', '(']);
            self.0 |= !(self.1 && own);
        }
    }
    let mut w = Works(false, excluded);
    visit(&mut |e| w.visit_expression(e));
    w.0
}

impl<'a> Reader<'_, 'a> {
    /// Whether a value is the same in a second run with the same input.
    fn given(&self, e: &Expression<'a>, depth: usize) -> bool {
        if depth == 0 {
            return false;
        }
        let ok = |e: &Expression<'a>| self.given(e, depth);
        match e.get_inner_expression() {
            Expression::Identifier(i) => i.name == "undefined" || self.name(i, depth - 1),
            Expression::StaticMemberExpression(m) => ok(&m.object),
            Expression::ComputedMemberExpression(m) => ok(&m.object) && ok(&m.expression),
            Expression::ChainExpression(c) => match &c.expression {
                ChainElement::StaticMemberExpression(m) => ok(&m.object),
                _ => false,
            },
            Expression::TemplateLiteral(t) => t.expressions.iter().all(ok),
            Expression::BinaryExpression(b) => ok(&b.left) && ok(&b.right),
            Expression::LogicalExpression(l) => ok(&l.left) && ok(&l.right),
            Expression::UnaryExpression(u) => ok(&u.argument),
            Expression::ConditionalExpression(c) => ok(&c.test) && ok(&c.consequent) && ok(&c.alternate),
            Expression::ArrayExpression(a) => a.elements.iter().all(|e| match e {
                ArrayExpressionElement::SpreadElement(s) => ok(&s.argument),
                ArrayExpressionElement::Elision(_) => true,
                e => e.as_expression().is_some_and(ok),
            }),
            Expression::ObjectExpression(o) => o.properties.iter().all(|p| match p {
                ObjectPropertyKind::ObjectProperty(p) => p.key.static_name().is_some() && ok(&p.value),
                ObjectPropertyKind::SpreadProperty(s) => ok(&s.argument),
                ObjectPropertyKind::MethodProperty(_) => false,
            }),
            Expression::CallExpression(c) => {
                let names = callee(c);
                let args = || c.arguments.iter().all(|a| a.as_expression().is_some_and(ok));
                match names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                    ["String" | "Number"] | ["JSON", "stringify"] => args(),
                    [.., "map" | "filter"] => on(c).is_some_and(ok) && arg(c, 0).and_then(gives).is_some_and(ok),
                    [.., "slice" | "trim" | "toLowerCase" | "toUpperCase" | "toString" | "join" | "concat"] => on(c).is_some_and(ok) && args(),
                    _ => false,
                }
            }
            e => e.is_literal(),
        }
    }

    fn name(&self, i: &IdentifierReference<'a>, depth: usize) -> bool {
        let scoping = self.sem.scoping();
        let Some(sym) = scoping.get_reference(i.reference_id()).symbol_id() else { return false };
        if scoping.symbol_is_mutated(sym) {
            return false;
        }
        let nodes = self.sem.nodes();
        let from = scoping.symbol_declaration(sym);
        for id in std::iter::once(from).chain(nodes.ancestor_ids(from)) {
            match nodes.kind(id) {
                AstKind::ImportDeclaration(_) => return true,
                AstKind::VariableDeclarator(d) => {
                    if works(|v| defaults(&d.id, v), false) {
                        return false;
                    }
                    if let Some(e) = &d.init {
                        return self.given(e, depth);
                    }
                    let list = nodes.parent_id(id);
                    return matches!(nodes.parent_kind(list), AstKind::ForOfStatement(f) if self.given(&f.right, depth));
                }
                AstKind::FormalParameter(p) => {
                    let made = p.initializer.as_ref().is_some_and(|e| works(|v| v(e), false)) || works(|v| defaults(&p.pattern, v), false);
                    return !made && self.parameter(nodes.ancestor_ids(id).find(|&f| matches!(nodes.kind(f), AstKind::Function(_) | AstKind::ArrowFunctionExpression(_))), depth);
                }
                AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) | AstKind::Class(_) | AstKind::CatchClause(_) => return false,
                _ => {}
            }
        }
        false
    }

    /// Whether a function gets its parameters from outside. A callback gets an item of a list, or something not known.
    fn parameter(&self, f: Option<oxc_semantic::NodeId>, depth: usize) -> bool {
        let Some(f) = f else { return false };
        let AstKind::CallExpression(c) = self.sem.nodes().parent_kind(f) else { return true };
        let names = callee(c);
        let last = names.last().map(String::as_str).unwrap_or_default();
        last.starts_with("use") || (last != "reduce" && repeats(last) && on(c).is_some_and(|o| self.given(o, depth)))
    }

    /// Whether a row, or each one of several, gets all of `columns` from outside. `said`: only when it names them.
    fn keyed(&self, row: &Expression<'a>, columns: &[String], said: bool, depth: usize) -> bool {
        if depth == 0 {
            return false;
        }
        match row.get_inner_expression() {
            Expression::ObjectExpression(o) => columns.iter().all(|c| {
                let place = o.properties.iter().rposition(|p| matches!(p, ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|n| n == c.as_str())));
                // What is spread later may set it again.
                let mut spread = o.properties.iter().skip(place.map_or(0, |i| i + 1)).filter_map(|p| if let ObjectPropertyKind::SpreadProperty(s) = p { Some(&s.argument) } else { None }).peekable();
                (place.is_some() || (!said && spread.peek().is_some())) && spread.all(|s| self.given(s, depth)) && place.is_none_or(|_| prop(o, c).is_some_and(|v| self.given(v, depth)))
            }),
            Expression::ArrayExpression(a) => !a.elements.is_empty() && a.elements.iter().all(|e| e.as_expression().is_some_and(|e| self.keyed(e, columns, said, depth))),
            Expression::CallExpression(c) if callee(c).last().is_some_and(|n| n == "map") => {
                on(c).is_some_and(|o| self.given(o, depth)) && arg(c, 0).and_then(gives).is_some_and(|r| self.keyed(r, columns, said, depth))
            }
            Expression::Identifier(i) => {
                let scoping = self.sem.scoping();
                let sym = scoping.get_reference(i.reference_id()).symbol_id().filter(|&s| !scoping.symbol_is_mutated(s));
                let init = sym.and_then(|s| match self.sem.nodes().kind(scoping.symbol_declaration(s)) {
                    AstKind::VariableDeclarator(d) if d.id.get_binding_identifier().is_some() => d.init.as_ref(),
                    _ => None,
                });
                match init {
                    Some(e) => self.keyed(e, columns, said, depth - 1),
                    None => !said && self.given(row, depth),
                }
            }
            _ => !said && self.given(row, depth),
        }
    }

    /// `client.from('orders').upsert(row, { onConflict: 'id' })`. Without `onConflict` it is the primary key: `id`, when
    /// the row names one.
    fn upsert(&self, c: &CallExpression<'a>) -> Option<Vec<String>> {
        let options = match arg(c, 1) {
            Some(e) => Some(object(e)?),
            None => None,
        };
        if options.is_some_and(|o| o.properties.iter().any(|p| matches!(p, ObjectPropertyKind::SpreadProperty(_)))) {
            return None;
        }
        let on = options.and_then(|o| prop(o, "onConflict"));
        let columns = match on {
            Some(e) => static_string(e)?.split(',').map(|c| c.trim().to_string()).collect(),
            None => vec!["id".to_string()],
        };
        self.keyed(arg(c, 0)?, &columns, on.is_none(), DEPTH).then_some(columns)
    }

    /// `prisma.order.upsert({ where: { id }, create: { id, ... }, update: { ... } })`.
    fn prisma(&self, c: &CallExpression<'a>) -> Option<Vec<String>> {
        let o = object(arg(c, 0)?)?;
        let place = object(prop(o, "where")?)?;
        let mut columns = Vec::new();
        for p in &place.properties {
            let ObjectPropertyKind::ObjectProperty(p) = p else { return None };
            if object(&p.value).is_some() || !self.given(&p.value, DEPTH) {
                return None;
            }
            columns.push(p.key.static_name()?.as_str()?.to_string());
        }
        // `{ count: { increment: 1 } }` counts twice.
        let update = object(prop(o, "update")?)?;
        let plain = update.properties.iter().all(|p| matches!(p, ObjectPropertyKind::ObjectProperty(p) if object(&p.value).is_none()));
        (plain && !columns.is_empty() && self.keyed(prop(o, "create")?, &columns, true, DEPTH)).then_some(columns)
    }

    /// `db.insert(orders).values(row).onConflictDoUpdate({ target: orders.id, set: { ... } })`: with the insert.
    fn conflict<'b>(&self, c: &'b CallExpression<'a>, updates: bool) -> Option<(&'b CallExpression<'a>, Vec<String>)> {
        let values = before(c).filter(|c| callee(c).last().is_some_and(|n| n == "values"))?;
        let insert = before(values).filter(|c| callee(c).last().is_some_and(|n| n == "insert"))?;
        let options = match arg(c, 0) {
            Some(e) => Some(object(e)?),
            None => None,
        };
        let column = |e: &Expression| match e.get_inner_expression() {
            Expression::StaticMemberExpression(m) => Some(m.property.name.to_string()),
            _ => None,
        };
        let target = options.and_then(|o| prop(o, "target"));
        let columns = match target.map(|t| t.get_inner_expression()) {
            Some(Expression::ArrayExpression(a)) => a.elements.iter().map(|e| e.as_expression().and_then(column)).collect::<Option<Vec<_>>>()?,
            Some(e) => vec![column(e)?],
            None if !updates => vec!["id".to_string()],
            None => return None,
        };
        // `set: { count: sql`count + 1` }` counts twice.
        if updates && works(|v| options.and_then(|o| prop(o, "set")).into_iter().for_each(v), true) {
            return None;
        }
        self.keyed(arg(values, 0)?, &columns, target.is_none(), DEPTH).then_some((insert, columns))
    }
}

/// The default values in a pattern: `uuid()` in `{ id = uuid() }`.
fn defaults<'a>(p: &BindingPattern<'a>, each: &mut dyn FnMut(&Expression<'a>)) {
    match p {
        BindingPattern::BindingIdentifier(_) => {}
        BindingPattern::ObjectPattern(o) => o.properties.iter().for_each(|p| defaults(&p.value, each)),
        BindingPattern::ArrayPattern(a) => a.elements.iter().filter_map(|e| e.as_binding_pattern()).for_each(|p| defaults(p, each)),
        BindingPattern::AssignmentPattern(a) => {
            each(&a.right);
            defaults(&a.left, each);
        }
    }
}

impl<'a> Visit<'a> for Reader<'_, 'a> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let names = callee(it);
        let last = names.last().map(String::as_str).unwrap_or_default();
        let found = match last {
            "upsert" if names.iter().any(|n| n == "from") => self.upsert(it).map(|k| (at(it), k)),
            "upsert" => self.prisma(it).map(|k| (at(it), k)),
            "onConflictDoNothing" | "onConflictDoUpdate" => self.conflict(it, last == "onConflictDoUpdate").map(|(c, k)| (at(c), k)),
            _ => None,
        };
        if let Some((at, columns)) = found {
            self.out.saves.insert(at, columns.join(", "));
        }
        if it.arguments.iter().all(|a| match a {
            Argument::SpreadElement(s) => self.given(&s.argument, DEPTH),
            a => self.given(a.to_expression(), DEPTH),
        }) {
            self.out.given.insert(at(it));
        }
        // rows.forEach(saveRow)
        if repeats(last) && matches!(arg(it, 0).map(|a| a.get_inner_expression()), Some(Expression::Identifier(_))) && on(it).is_some_and(|o| self.given(o, DEPTH)) {
            self.out.given.insert(it.span.start);
        }
        walk::walk_call_expression(self, it);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(body: &str) -> Vec<String> {
        let mut all: Vec<_> = read("a.ts", &format!("import {{ shop }} from './shop';\nexport async function save(order, rows, day) {{\n{body}\n}}\n")).saves.into_iter().collect();
        all.sort();
        all.into_iter().map(|k| k.1).collect()
    }

    #[test]
    fn the_key_comes_from_outside() {
        for (text, want) in [
            ("await db.from('orders').upsert(order, { onConflict: 'id' });", "id"),
            ("await db.from('orders').upsert({ id: order.id, at: new Date() });", "id"),
            ("await db.from('orders').upsert({ ...order, shop: shop.id, day }, { onConflict: 'shop, day', ignoreDuplicates: true });", "shop, day"),
            ("const row = { ...order, at: now() };\nconst id = order.id;\nawait db.from('orders').upsert({ ...order, id });", "id"),
            ("const all = rows.map((r) => ({ id: r.id, total: sum(r) }));\nawait db.from('orders').upsert(all);", "id"),
            ("for (const r of rows) await db.from('orders').upsert(r, { onConflict: 'id' });", "id"),
            ("rows.forEach((r) => db.from('orders').upsert({ id: `${day}-${r.id}` }));", "id"),
            ("await prisma.order.upsert({ where: { id: order.id }, create: { id: order.id, day }, update: { day } });", "id"),
            ("await db.insert(orders).values(order).onConflictDoNothing({ target: orders.id });", "id"),
            ("await db.insert(orders).values({ id: order.id, day }).onConflictDoNothing();", "id"),
            ("await db.insert(orders).values(rows).onConflictDoUpdate({ target: [orders.shop, orders.day], set: { total: sql`excluded.total` } });", "shop, day"),
        ] {
            assert_eq!(keys(text), [want], "{text}");
        }
    }

    #[test]
    fn a_new_key_each_time_or_none() {
        for text in [
            "await db.from('orders').upsert({ ...order, id: uuid() });",
            "const id = crypto.randomUUID();\nawait db.from('orders').upsert({ id, day });",
            "const row = { id: uuid(), day };\nawait db.from('orders').upsert(row, { onConflict: 'id' });",
            "await db.from('orders').upsert({ id: order.id, ...make() });",
            "await db.from('orders').upsert({ id: order.id ?? uuid() });",
            "await db.from('orders').upsert(rows.map(toRow), { onConflict: 'id' });",
            "await db.from('orders').upsert(rows.map((r) => ({ id: uuid(), r })));",
            "let id = order.id;\nif (day) id = uuid();\nawait db.from('orders').upsert({ id });",
            // Which key it is, is not said.
            "await db.from('orders').upsert(order);",
            "await db.from('orders').upsert({ day });",
            "await db.from('orders').upsert({ id: order.id }, { onConflict: 'shop' });",
            "await db.from('orders').upsert(order, options(day));",
            "await withOrder((id) => db.from('orders').upsert({ id }));",
            // A second run counts again.
            "await prisma.order.upsert({ where: { id: day }, create: { id: day }, update: { count: { increment: 1 } } });",
            "await db.insert(orders).values(order).onConflictDoUpdate({ target: orders.id, set: { count: sql`count + 1` } });",
            // It is not found again under this key.
            "await prisma.order.upsert({ where: { id: day }, create: { day }, update: { day } });",
            "await db.insert(orders).values(order);",
        ] {
            assert_eq!(keys(text), [] as [&str; 0], "{text}");
        }
        assert!(read("a.ts", "export const save = ({ id = uuid() }) => db.from('orders').upsert({ id });").saves.is_empty());
        assert_eq!(read("a.ts", "export const save = ({ id, day = 1 }) => db.from('orders').upsert({ id });").saves.len(), 1);
    }
}
