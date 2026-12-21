//! What the surface layer needs from one parsed file, beside the declaration graph: calls that may open a popup
//! (`Alert.alert('Delete?')`, `confirmDestructive({ title: t('delete.title') })`) with their title, the components
//! each declaration draws (`<AlertDialog title="Finish?" />`) with how deep and their title, and the keys of
//! object literals held in a `const` (a table of notice cards), at the top level or inside a component. Positions
//! only: `parse` gives each to the declarations that hold it.

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};

use crate::parse::static_string;

/// Calls and object keys, with their source position.
#[derive(Default)]
pub struct Scan {
    /// (position, callee as written: `Alert.alert`, `confirm`, its title as `call_title` reads it).
    pub calls: Vec<(u32, String, Option<String>)>,
    /// Every capitalised JSX element: (position, name as written, how many elements and fragments it is inside, its
    /// `title`).
    pub elements: Vec<(u32, String, u32, Option<String>)>,
    /// Every `const X = { ... }`, top level or inside a function: (position, `X`, its keys, each with the components its
    /// value draws: `{ unfinished: <ResumeCard /> }`).
    pub objects: Vec<(u32, String, Keys)>,
    depth: u32,
}

/// The keys of an object literal, each with the components its value draws.
pub type Keys = Vec<(String, Vec<String>)>;

/// The title a call or an element gives its popup: a plain string, or `t('key')` kept as `t(key)` for the locale
/// to resolve.
pub fn title_of(e: &Expression) -> Option<String> {
    let e = e.without_parentheses();
    static_string(e).or_else(|| super::triggers::translation(e).map(|k| format!("t({k})")))
}

/// The title of a call: its first argument as `title_of` reads it, or the `title` of an options object
/// (`confirmDestructive({ title, message })`).
pub fn call_title(first: Option<&Expression>) -> Option<String> {
    let e = first?.without_parentheses();
    title_of(e).or_else(|| match e {
        Expression::ObjectExpression(o) => o.properties.iter().find_map(|p| match p {
            ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|k| k.as_str() == Some("title")) => {
                title_of(&p.value)
            }
            _ => None,
        }),
        _ => None,
    })
}

/// The `title` of an element, as `title_of` reads it.
pub fn element_title(o: &JSXOpeningElement) -> Option<String> {
    o.attributes.iter().find_map(|a| match a {
        JSXAttributeItem::Attribute(a) if matches!(&a.name, JSXAttributeName::Identifier(i) if i.name == "title") => match &a.value {
            Some(JSXAttributeValue::StringLiteral(s)) => Some(crate::parse::js_text(s.value)),
            Some(JSXAttributeValue::ExpressionContainer(c)) => c.expression.as_expression().and_then(title_of),
            _ => None,
        },
        _ => None,
    })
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
            let title = call_title(it.arguments.first().and_then(|a| a.as_expression()));
            // A call with no string first argument is kept only as a member call (`Alert.alert(t('x'))`): a plain
            // `f(x)` is too common to keep.
            if title.is_some() || name.contains('.') {
                self.calls.push((it.span.start, name, title));
            }
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        let o = &it.opening_element;
        if let Some(name) = element_name(&o.name).filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase())) {
            let title = element_title(o);
            self.elements.push((it.span.start, name, self.depth, title));
        }
        self.depth += 1;
        walk::walk_jsx_element(self, it);
        self.depth -= 1;
    }

    fn visit_jsx_fragment(&mut self, it: &JSXFragment<'a>) {
        self.depth += 1;
        walk::walk_jsx_fragment(self, it);
        self.depth -= 1;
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

/// `Sheet`, or `Menu.Item` for a member of an identifier.
fn element_name(n: &JSXElementName) -> Option<String> {
    match n {
        JSXElementName::IdentifierReference(i) => Some(i.name.to_string()),
        JSXElementName::MemberExpression(m) => match &m.object {
            JSXMemberExpressionObject::IdentifierReference(o) => Some(format!("{}.{}", o.name, m.property.name)),
            _ => None,
        },
        _ => None,
    }
}

impl<'a> Visit<'a> for Drawn {
    fn visit_jsx_opening_element(&mut self, it: &JSXOpeningElement<'a>) {
        if let Some(n) = element_name(&it.name).filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase()))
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
