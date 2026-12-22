//! Controls written as data: `<ActionSheet items={[{ label: 'Add', onPress: add }]} />`. An object with an `on...`
//! property is a control when it is passed to a component: in place, or through a `const`, a condition, a spread,
//! `useMemo` or the callback of a `map`. This finds the objects an expression holds; `triggers` reads their handlers.

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};

use super::scan::callee;
use super::triggers::{LABELS, Label, label_of_expr};
use crate::parse::is_handler_name;

/// Something an expression passes on: an object literal, by its position, or whatever a name holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    Object(u32),
    Name(String),
}

/// The objects and names in a value, those nested in its objects too (`{ title: 'More', items: [...] }`).
pub fn held(e: &Expression) -> Vec<Held> {
    let mut out = Vec::new();
    hold(e, &mut out);
    out
}

fn hold(e: &Expression, out: &mut Vec<Held>) {
    match e.without_parentheses() {
        Expression::Identifier(i) => out.push(Held::Name(i.name.to_string())),
        Expression::ObjectExpression(o) => {
            out.push(Held::Object(o.span.start));
            for p in &o.properties {
                if let ObjectPropertyKind::ObjectProperty(p) = p
                    && !is_handler(&p.key)
                {
                    hold(&p.value, out);
                }
            }
        }
        Expression::ArrayExpression(a) => {
            for x in &a.elements {
                match x {
                    ArrayExpressionElement::SpreadElement(s) => hold(&s.argument, out),
                    x => x.as_expression().into_iter().for_each(|e| hold(e, out)),
                }
            }
        }
        Expression::ConditionalExpression(c) => {
            hold(&c.consequent, out);
            hold(&c.alternate, out);
        }
        Expression::LogicalExpression(l) => {
            if l.operator != LogicalOperator::And {
                hold(&l.left, out);
            }
            hold(&l.right, out);
        }
        Expression::TSAsExpression(x) => hold(&x.expression, out),
        Expression::TSSatisfiesExpression(x) => hold(&x.expression, out),
        Expression::TSNonNullExpression(x) => hold(&x.expression, out),
        Expression::CallExpression(c) => {
            let first = c.arguments.first().and_then(|a| a.as_expression());
            if callee(&c.callee).is_some_and(|n| n == "useMemo" || n == "React.useMemo") {
                first.into_iter().for_each(|f| result(f, out));
            } else if let Expression::StaticMemberExpression(m) = c.callee.without_parentheses() {
                match m.property.name.as_str() {
                    "map" | "flatMap" => first.into_iter().for_each(|f| result(f, out)),
                    "filter" | "slice" => hold(&m.object, out),
                    "concat" => {
                        hold(&m.object, out);
                        c.arguments.iter().filter_map(|a| a.as_expression()).for_each(|e| hold(e, out));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// What a callback gives, on every branch.
fn result(f: &Expression, out: &mut Vec<Held>) {
    let mut r = Results(out);
    match f.without_parentheses() {
        Expression::ArrowFunctionExpression(a) => match a.get_expression() {
            Some(e) => hold(e, r.0),
            None => walk::walk_arrow_function_expression(&mut r, a),
        },
        Expression::FunctionExpression(f) => f.body.iter().for_each(|b| r.visit_function_body(b)),
        _ => {}
    }
}

struct Results<'o>(&'o mut Vec<Held>);

impl<'a> Visit<'a> for Results<'_> {
    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        it.argument.iter().for_each(|e| hold(e, self.0));
    }

    fn visit_function(&mut self, _: &Function<'a>, _: oxc_semantic::ScopeFlags) {}

    fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}
}

/// `onPress`, `onSelect`, ...: a property that holds a handler.
pub fn is_handler(k: &PropertyKey) -> bool {
    k.static_name().is_some_and(|k| k.as_str().is_some_and(is_handler_name))
}

/// The label an object gives its control, from the same names as an element's attributes.
pub fn label(o: &ObjectExpression) -> Option<Label> {
    LABELS.iter().find_map(|want| {
        o.properties.iter().find_map(|p| match p {
            ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|k| k.as_str() == Some(want)) => {
                label_of_expr(&p.value)
            }
            _ => None,
        })
    })
}
