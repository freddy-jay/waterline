//! What the surface layer needs from one parsed file, beside the declaration graph: calls that may open a popup
//! (`Alert.alert('Delete?')`, `confirmDestructive('Delete?')`) with their first string argument, and the keys of
//! object literals held in a `const` (a table of notice cards), at the top level or inside a component. Positions
//! only: `parse` gives each to the declarations that hold it.

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};

use crate::parse::static_string;

/// Calls and object keys, with their source position.
#[derive(Default)]
pub struct Scan {
    /// (position, callee as written: `Alert.alert`, `confirm`, first argument when it is a plain string).
    pub calls: Vec<(u32, String, Option<String>)>,
    /// Every `const X = { ... }`, top level or inside a function: (position, `X`, its keys, each with the components its
    /// value draws: `{ unfinished: <ResumeCard /> }`).
    pub objects: Vec<(u32, String, Keys)>,
}

/// The keys of an object literal, each with the components its value draws.
pub type Keys = Vec<(String, Vec<String>)>;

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

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (BindingPattern::BindingIdentifier(id), Some(init)) = (&it.id, &it.init)
            && let Some(keys) = object_keys(init)
        {
            self.objects.push((it.span.start, id.name.to_string(), keys));
        }
        walk::walk_variable_declarator(self, it);
    }
}

/// The components a value draws: the capitalised JSX elements in it.
#[derive(Default)]
struct Drawn(Vec<String>);

impl<'a> Visit<'a> for Drawn {
    fn visit_jsx_opening_element(&mut self, it: &JSXOpeningElement<'a>) {
        let name = match &it.name {
            JSXElementName::IdentifierReference(i) => Some(i.name.to_string()),
            JSXElementName::MemberExpression(m) => match &m.object {
                JSXMemberExpressionObject::IdentifierReference(o) => Some(format!("{}.{}", o.name, m.property.name)),
                _ => None,
            },
            _ => None,
        };
        if let Some(n) = name.filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase()))
            && !self.0.contains(&n)
        {
            self.0.push(n);
        }
        walk::walk_jsx_opening_element(self, it);
    }
}

/// The plain keys of an object literal, through `as const` and `satisfies`, each with the components its value draws.
fn object_keys(e: &Expression) -> Option<Keys> {
    match e.without_parentheses() {
        Expression::ObjectExpression(o) => Some(
            o.properties
                .iter()
                .filter_map(|p| match p {
                    ObjectPropertyKind::ObjectProperty(p) => {
                        let key = p.key.static_name().and_then(|k| k.as_str().map(str::to_string))?;
                        let mut d = Drawn::default();
                        d.visit_expression(&p.value);
                        Some((key, d.0))
                    }
                    _ => None,
                })
                .collect(),
        ),
        Expression::TSAsExpression(a) => object_keys(&a.expression),
        Expression::TSSatisfiesExpression(s) => object_keys(&s.expression),
        _ => None,
    }
}
