//! Whether a value has nothing in it: `[]`, or a constant that is one. React code often names it (`NO_ORDERS`), as a
//! new `[]` each time draws the screen again.

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::SymbolId;

use crate::actions::read::{File, with_file};

/// `elsewhere`: whether a constant that the file imports by this name is empty.
pub fn is_empty(f: &File, e: &Expression, elsewhere: &dyn Fn(&str) -> bool) -> bool {
    match e.get_inner_expression() {
        Expression::ArrayExpression(a) => a.elements.is_empty(),
        Expression::ObjectExpression(o) => o.properties.is_empty(),
        Expression::NullLiteral(_) => true,
        Expression::StringLiteral(s) => s.value.is_empty(),
        Expression::CallExpression(c) => is_frozen(c) && c.arguments.first().and_then(|a| a.as_expression()).is_some_and(|e| is_empty(f, e, elsewhere)),
        Expression::Identifier(i) => f.scoping.get_reference(i.reference_id()).symbol_id().is_some_and(|s| constant(f, s, elsewhere)),
        _ => false,
    }
}

/// `Object.freeze([])`
fn is_frozen(c: &CallExpression) -> bool {
    matches!(c.callee.get_inner_expression(), Expression::StaticMemberExpression(m) if m.property.name == "freeze" && matches!(&m.object, Expression::Identifier(i) if i.name == "Object"))
}

/// Only one at the top of a file: a list inside a function is there to be filled.
fn constant(f: &File, sym: SymbolId, elsewhere: &dyn Fn(&str) -> bool) -> bool {
    match f.nodes.kind(f.scoping.symbol_declaration(sym)) {
        AstKind::ImportSpecifier(s) => elsewhere(s.imported.name().as_str()),
        AstKind::VariableDeclarator(d) if f.scoping.symbol_scope_id(sym) == f.scoping.root_scope_id() && !f.scoping.symbol_is_mutated(sym) => {
            let filled = f.refs(sym).into_iter().any(|r| matches!(f.nodes.parent_kind(r), AstKind::StaticMemberExpression(_) | AstKind::ComputedMemberExpression(_)));
            !filled && d.init.as_ref().is_some_and(|e| is_empty(f, e, &|_| false))
        }
        _ => false,
    }
}

/// Whether the declaration `name` of a file is such a constant.
pub fn is_constant(path: &str, text: &str, name: &str) -> bool {
    with_file(path, text, |f| f.scoping.get_root_binding(name.into()).is_some_and(|s| constant(f, s, &|_| false))).unwrap_or_default()
}
