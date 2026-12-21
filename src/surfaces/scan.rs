//! What the surface layer needs from one parsed file, beside the declaration graph: calls that may open a popup
//! (`Alert.alert('Delete?')`, `confirmDestructive('Delete?')`) with their first string argument, and the keys of
//! top-level object literals (a table of notice cards). Positions only: `parse` gives each to the declarations
//! that hold it.

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};

use crate::parse::static_string;

/// Calls and object keys, with their source position.
#[derive(Default)]
pub struct Scan {
    /// (position, callee as written: `Alert.alert`, `confirm`, first argument when it is a plain string).
    pub calls: Vec<(u32, String, Option<String>)>,
    /// (position, the keys of a top-level `const X = { ... }`).
    pub keys: Vec<(u32, Vec<String>)>,
}

/// Callees never worth keeping: translation and module calls take a string but open nothing.
const SKIP: [&str; 4] = ["t", "require", "i18n.t", "import"];

pub fn callee(e: &Expression) -> Option<String> {
    match e.without_parentheses() {
        Expression::Identifier(id) => Some(id.name.to_string()),
        Expression::StaticMemberExpression(m) => match m.object.without_parentheses() {
            Expression::Identifier(o) => Some(format!("{}.{}", o.name, m.property.name)),
            _ => None,
        },
        _ => None,
    }
}

impl<'a> Visit<'a> for Scan {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Some(name) = callee(&it.callee).filter(|n| !SKIP.contains(&n.as_str())) {
            let title = it.arguments.first().and_then(|a| a.as_expression()).and_then(static_string);
            // A call with no string first argument is kept only as a member call (`Alert.alert(t('x'))`): a plain
            // `f(x)` is too common to keep.
            if title.is_some() || name.contains('.') {
                self.calls.push((it.span.start, name, title));
            }
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_program(&mut self, it: &Program<'a>) {
        for st in &it.body {
            let decl = match st {
                Statement::VariableDeclaration(v) => Some(v.as_ref()),
                Statement::ExportDeclaration(e) => match &e.declaration {
                    Declaration::VariableDeclaration(v) => Some(v.as_ref()),
                    _ => None,
                },
                _ => None,
            };
            for d in decl.into_iter().flat_map(|v| &v.declarations) {
                if let Some(keys) = d.init.as_ref().and_then(object_keys) {
                    self.keys.push((d.span.start, keys));
                }
            }
        }
        walk::walk_program(self, it);
    }
}

/// The plain keys of an object literal, through `as const` and `satisfies`.
fn object_keys(e: &Expression) -> Option<Vec<String>> {
    match e.without_parentheses() {
        Expression::ObjectExpression(o) => Some(
            o.properties
                .iter()
                .filter_map(|p| match p {
                    ObjectPropertyKind::ObjectProperty(p) => p.key.static_name().and_then(|k| k.as_str().map(str::to_string)),
                    _ => None,
                })
                .collect(),
        ),
        Expression::TSAsExpression(a) => object_keys(&a.expression),
        Expression::TSSatisfiesExpression(s) => object_keys(&s.expression),
        _ => None,
    }
}
