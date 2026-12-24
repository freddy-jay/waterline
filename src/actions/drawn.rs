//! Whether a component shows a value it reads, or only decides something with it: `disabled={orders.length === 0}`,
//! `if (!orders.length) return null`, `orders.length > 0 && <Badge />`. Such a screen is not where a person looks at the
//! value. Only what the source proves counts: a value that goes to a function or another component may be shown.

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::NodeId;
use oxc_span::GetSpan;

use super::read::{File, identifier};
use crate::parse::is_handler_name;

/// How many names a value is followed through: `const n = orders.length; const empty = n === 0`.
const NAMES: u8 = 6;

/// Props that take a yes or no.
const SWITCHES: [&str; 12] = [
    "disabled", "enabled", "hidden", "visible", "open", "loading", "refreshing", "checked", "selected", "active", "aria-disabled", "aria-hidden",
];

/// Methods that say yes or no about a list or a text.
const TESTS: [&str; 6] = ["some", "every", "includes", "has", "startsWith", "endsWith"];

/// Whether the value of `n` may be drawn. `false` only when every use of it is a condition or runs on an event.
pub(super) fn may_draw(f: &File, n: NodeId) -> bool {
    follow(f, n, NAMES)
}

/// `may_draw` of each place that reads a name.
pub(super) fn name_may_draw(f: &File, p: &BindingPattern) -> bool {
    bound(f, p, NAMES)
}

fn bound(f: &File, p: &BindingPattern, left: u8) -> bool {
    let p = if let BindingPattern::AssignmentPattern(a) = p { &a.left } else { p };
    match identifier(p) {
        Some(sym) => left == 0 || f.refs(sym).into_iter().any(|r| follow(f, r, left - 1)),
        None => true,
    }
}

fn follow(f: &File, from: NodeId, left: u8) -> bool {
    if on_event(f, from) {
        return false;
    }
    let mut n = from;
    loop {
        let (at, p) = (f.nodes.kind(n).span(), f.nodes.parent_id(n));
        match f.nodes.kind(p) {
            AstKind::ParenthesizedExpression(_) | AstKind::TSAsExpression(_) | AstKind::TSNonNullExpression(_) | AstKind::TSSatisfiesExpression(_) | AstKind::ChainExpression(_) => {}
            AstKind::StaticMemberExpression(_) => {}
            AstKind::ComputedMemberExpression(m) if m.object.span() == at => {}
            // Yes or no from here on.
            AstKind::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => return false,
            AstKind::BinaryExpression(b) if b.operator.is_equality() || b.operator.is_compare() => return false,
            AstKind::BinaryExpression(_) => {}
            AstKind::LogicalExpression(l) if l.operator == LogicalOperator::And && l.left.span() == at => return false,
            AstKind::LogicalExpression(_) => {}
            AstKind::ConditionalExpression(c) if c.test.span() == at => return false,
            AstKind::ConditionalExpression(_) => {}
            AstKind::IfStatement(_) => return false,
            AstKind::CallExpression(c) if c.callee.span() == at => {
                if matches!(c.callee.get_inner_expression(), Expression::StaticMemberExpression(m) if TESTS.contains(&m.property.name.as_str())) {
                    return false;
                }
            }
            AstKind::CallExpression(c) if c.callee_name() == Some("Boolean") => return false,
            // `useMemo(() => ..., [orders])`: the function names it too.
            AstKind::ArrayExpression(_) if f.is_deps(p) => return false,
            // `useOrders((s) => s.orders)`, `useMemo(() => orders.length, [orders])`: the call gives the value.
            AstKind::ArrowFunctionExpression(a) if a.body.as_expression().is_some_and(|e| e.span() == at) => {
                match given_by(f, p) {
                    Some(call) => {
                        n = call;
                        continue;
                    }
                    None => return true,
                }
            }
            AstKind::VariableDeclarator(d) => return bound(f, &d.id, left),
            AstKind::JSXExpressionContainer(_) => {
                return match f.nodes.parent_kind(p) {
                    AstKind::JSXAttribute(a) => !matches!(&a.name, JSXAttributeName::Identifier(i) if SWITCHES.contains(&i.name.as_str())),
                    _ => true,
                };
            }
            _ => return true,
        }
        n = p;
    }
}

/// The hook call that gives what the function `arrow` gives: a selector, also in `useShallow`, or `useMemo`.
fn given_by(f: &File, arrow: NodeId) -> Option<NodeId> {
    let mut n = arrow;
    loop {
        let p = f.nodes.parent_id(n);
        let AstKind::CallExpression(c) = f.nodes.kind(p) else { return (n != arrow).then_some(n) };
        let at = f.nodes.kind(n).span();
        let place = c.arguments.iter().position(|a| a.span() == at);
        let hook = c.callee_name().is_some_and(|n| n.starts_with("use") && !crate::parse::LATER_CALLS.contains(&n));
        // Only `useStore(store, selector)` takes the function second.
        match place {
            Some(i) if hook && i <= 1 => n = p,
            _ => return (n != arrow).then_some(n),
        }
    }
}

/// Inside the handler of an element: it runs when a person taps.
fn on_event(f: &File, n: NodeId) -> bool {
    f.nodes.ancestor_kinds(n).any(|k| matches!(k, AstKind::JSXAttribute(a) if matches!(&a.name, JSXAttributeName::Identifier(i) if is_handler_name(&i.name))))
}
