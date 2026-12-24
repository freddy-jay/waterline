//! The title a call or an element gives its popup (`Alert.alert('Delete?')`, `<AlertDialog title={t('x')} />`),
//! written in place or held in a `const` of the same file. The scan that makes the ids and the triggers that make
//! the edges both read titles here, so an edge finds the id.

use rustc_hash::FxHashMap as HashMap;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{AstNodes, Scoping};

use super::triggers::translation;
use crate::parse::{js_text, static_string};

/// The identifiers of one file that stand for a title: the position of each use of `const title = t('key')`, with
/// the title. Uses come from the scopes, so a parameter or a local of the same name is not one.
#[derive(Default)]
pub struct Titles(HashMap<u32, String>);

impl Titles {
    pub fn new(nodes: &AstNodes, scoping: &Scoping) -> Titles {
        let mut titles = Titles::default();
        // In source order, so `const b = a` reads an `a` declared above it.
        for n in nodes.iter() {
            let AstKind::VariableDeclarator(d) = n.kind() else { continue };
            let (BindingPattern::BindingIdentifier(id), Some(init)) = (&d.id, &d.init) else { continue };
            if !scoping.symbol_flags(id.symbol_id()).is_const_variable() {
                continue;
            }
            let Some(title) = titles.of(init) else { continue };
            for &r in scoping.get_resolved_reference_ids(id.symbol_id()) {
                let at = nodes.kind(scoping.get_reference(r).node_id());
                if let AstKind::IdentifierReference(i) = at {
                    titles.0.insert(i.span.start, title.clone());
                }
            }
        }
        titles
    }

    /// A plain string, `t('key')` kept as `t(key)` for the locale to resolve, or a `const` that holds one of them.
    fn of(&self, e: &Expression) -> Option<String> {
        match e.without_parentheses() {
            Expression::Identifier(i) => self.0.get(&i.span.start).cloned(),
            Expression::TSAsExpression(x) => self.of(&x.expression),
            Expression::TSSatisfiesExpression(x) => self.of(&x.expression),
            e => static_string(e).or_else(|| translation(e).map(|k| format!("t({k})"))),
        }
    }

    /// The title of a call: its first argument, or the `title` of an options object
    /// (`confirmDelete({ title, message })`).
    pub fn call(&self, first: Option<&Expression>) -> Option<String> {
        let e = first?.without_parentheses();
        self.of(e).or_else(|| match e {
            Expression::ObjectExpression(o) => o.properties.iter().find_map(|p| match p {
                ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|k| k.as_str() == Some("title")) => {
                    self.of(&p.value)
                }
                _ => None,
            }),
            _ => None,
        })
    }

    /// The `title` of an element.
    pub fn element(&self, o: &JSXOpeningElement) -> Option<String> {
        o.attributes.iter().find_map(|a| match a {
            JSXAttributeItem::Attribute(a) if matches!(&a.name, JSXAttributeName::Identifier(i) if i.name == "title") => match &a.value {
                Some(JSXAttributeValue::StringLiteral(s)) => Some(js_text(s.value)),
                Some(JSXAttributeValue::ExpressionContainer(c)) => c.expression.as_expression().and_then(|e| self.of(e)),
                _ => None,
            },
            _ => None,
        })
    }
}
