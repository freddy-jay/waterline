//! A loop that saves, and goes on to the next item without a word when it could not read what it needs for this one:
//! `if (error || !order) continue;`. The item looks like one with nothing to do. Read from the source, by name inside
//! one loop. An item that is skipped for what it is gets no line, nor does a skip that logs or counts it.

use rustc_hash::FxHashSet as HashSet;

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_span::{GetSpan, Span};
use oxc_semantic::ScopeFlags;

use super::after::names_in;
use super::read::{fails, gives_error};

type Names = HashSet<String>;

pub struct Skip {
    /// The loop, as positions in the text.
    pub of: Span,
    /// The condition, and what was read for it.
    pub at: u32,
    pub read: Span,
    /// The condition only asks whether there is data: the error of the read is not looked at.
    pub unseen: bool,
}

/// What a loop reads: `const { data, error } = await db.from('orders').select()`.
struct Read {
    names: Names,
    at: Span,
    /// It gives an error back, and the code leaves it out.
    unseen: bool,
}

struct Skips<'e> {
    errors: &'e Names,
    /// The loops around this place, up to the function, and what each one has read so far.
    loops: Vec<(Span, Vec<Read>)>,
    found: Vec<Skip>,
}

/// The skips of a file. `errors`: the names in it that hold an error.
pub fn read(program: &Program, text: &str, errors: &Names) -> Vec<Skip> {
    // Most files have none, and are not read again.
    if !text.contains("continue") || !text.contains("await") {
        return Vec::new();
    }
    let mut s = Skips { errors, loops: Vec::new(), found: Vec::new() };
    s.visit_program(program);
    s.found
}

/// Nothing but `continue`.
fn only_goes_on(s: &Statement) -> bool {
    match s {
        Statement::ContinueStatement(_) => true,
        Statement::BlockStatement(b) => matches!(b.body.as_slice(), [one] if only_goes_on(one)),
        _ => false,
    }
}

/// The names that a condition finds empty: `order` in `!order`, `!order?.id`, `order == null || late`.
fn empty(e: &Expression, out: &mut Names) {
    match e.get_inner_expression() {
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot && !matches!(u.argument.get_inner_expression(), Expression::CallExpression(_)) => out.extend(names_in(&u.argument)),
        Expression::BinaryExpression(b) if matches!(b.operator, BinaryOperator::Equality | BinaryOperator::StrictEquality) && matches!(b.right.get_inner_expression(), Expression::NullLiteral(_)) => out.extend(names_in(&b.left)),
        Expression::LogicalExpression(l) if l.operator == LogicalOperator::Or => {
            empty(&l.left, out);
            empty(&l.right, out);
        }
        _ => {}
    }
}

impl Skips<'_> {
    fn around(&mut self, of: Span, walk: impl FnOnce(&mut Self)) {
        self.loops.push((of, Vec::new()));
        walk(self);
        self.loops.pop();
    }

    fn apart(&mut self, walk: impl FnOnce(&mut Self)) {
        let outer = std::mem::take(&mut self.loops);
        walk(self);
        self.loops = outer;
    }
}

impl<'a> Visit<'a> for Skips<'_> {
    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        self.around(it.span, |s| walk::walk_for_of_statement(s, it));
    }

    fn visit_for_in_statement(&mut self, it: &ForInStatement<'a>) {
        self.around(it.span, |s| walk::walk_for_in_statement(s, it));
    }

    fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
        self.around(it.span, |s| walk::walk_for_statement(s, it));
    }

    fn visit_while_statement(&mut self, it: &WhileStatement<'a>) {
        self.around(it.span, |s| walk::walk_while_statement(s, it));
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.apart(|s| walk::walk_function(s, it, flags));
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.apart(|s| walk::walk_arrow_function_expression(s, it));
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        walk::walk_variable_declarator(self, it);
        let (Some((_, reads)), Some(Expression::AwaitExpression(a))) = (self.loops.last_mut(), &it.init) else { return };
        let names: Names = it.id.get_binding_identifiers().iter().map(|b| b.name.to_string()).collect();
        let unseen = match &it.id {
            BindingPattern::ObjectPattern(p) => p.rest.is_none() && gives_error(&a.argument) && !p.properties.iter().any(|p| p.key.static_name().is_none_or(|k| k == "error")),
            _ => false,
        };
        reads.push(Read { names, at: a.span, unseen });
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        if let (Some((of, reads)), true) = (self.loops.last(), it.alternate.is_none() && only_goes_on(&it.consequent)) {
            let names = names_in(&it.test);
            let mut none = Names::default();
            empty(&it.test, &mut none);
            let of_failure = fails(&it.test, self.errors) == Some(true);
            let read = reads.iter().rev().find(|r| if r.unseen { !r.names.is_disjoint(&none) } else { of_failure && !r.names.is_disjoint(&names) });
            self.found.extend(read.map(|r| Skip { of: *of, at: it.test.span().start, read: r.at, unseen: r.unseen }));
        }
        walk::walk_if_statement(self, it);
    }
}

#[cfg(test)]
mod tests {
    /// The skips of a loop with `body`: whether the error is looked at.
    fn skips(body: &str) -> Vec<bool> {
        let text = format!("async function f() {{ for (const o of orders) {{\n{body}\nawait db.from('sent').insert(o); }} }}");
        let found = super::super::read::read("a.ts", &text, &Default::default());
        found.iter().flat_map(|f| &f.skips).map(|s| !s.unseen).collect()
    }

    #[test]
    fn a_read_that_failed() {
        for body in [
            "const { data, error } = await db.from('a').select(); if (error) continue;",
            "const { data, error: countError } = await db.from('a').select(); if (countError || !data) { continue; }",
            "const r = await db.from('a').select(); if (r.error) continue;",
            "const r = await fetch('/a'); if (!r.ok) continue;",
        ] {
            assert_eq!(skips(body), [true], "{body}");
        }
        for body in ["const { data } = await db.from('a').select(); if (!data) continue;", "const { data: a } = await db.from('a').select().single(); if (!a?.email || o.old) continue;", "const { data } = await db.from('a').select(); if (data == null) continue;"] {
            assert_eq!(skips(body), [false], "{body}");
        }
    }

    #[test]
    fn another_reason() {
        for body in [
            "if (o.sent) continue;",
            "const { data, error } = await db.from('a').select(); if (!data) continue;",
            "const { data } = await db.from('a').select(); if (data.sent) continue;",
            "const a = await load(o); if (!a) continue;",
            "const { data, error } = await db.from('a').select(); if (error) { console.warn(error); continue; }",
            "const { data, error } = await db.from('a').select(); if (error) { failed += 1; continue; }",
            "const { data, error } = await db.from('a').select(); rows.forEach(async (r) => { for (const x of r) { if (error) continue; } });",
        ] {
            assert!(skips(body).is_empty(), "{body}");
        }
    }
}
