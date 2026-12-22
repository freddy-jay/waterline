//! Where a stored JSX element is drawn. `const panel = <Compact/>` above `if (wide) return <Table/>` draws nothing: the
//! element shows where `panel` is used. The same holds for an element that a function returns, alone or as a property
//! (`const { panel } = usePanel()`).
//!
//! From the reference that makes the element, the value is followed up through JSX, `? :`, `&&`, objects and `const`s
//! to each place that uses it. Whatever is not understood (a call, a reassigned variable, a computed key) ends the walk
//! there, and the element counts as drawn at that place, which keeps the review from reporting a split that is not real.

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{AstNodes, NodeId, Scoping, SymbolId};
use oxc_span::GetSpan;

/// The property names that lead from a value to the element in it: `["panel"]` for `{ panel: <Compact/> }`.
pub type KeyPath = Vec<String>;

/// A place that uses an element.
pub struct Place {
    /// The nodes whose branches all hold there: the reference, then the use of each variable on the way.
    pub nodes: Vec<NodeId>,
    /// Where the element sits in the value the declaration returns, when it is returned.
    pub returned: Option<KeyPath>,
}

/// Variables followed for one reference, over all its uses. Past it, a variable counts as drawn where it is declared.
const MAX_VARIABLES: u32 = 32;

pub struct Flow<'s, 'a> {
    nodes: &'s AstNodes<'a>,
    scoping: &'s Scoping,
    left: u32,
}

/// True when the reference at `at` is what a call calls: `usePanel()`.
pub fn is_called(nodes: &AstNodes, at: NodeId) -> bool {
    matches!(nodes.parent_kind(at), AstKind::CallExpression(c) if c.callee.span() == nodes.kind(at).span())
}

/// The places that use what the reference at `at` makes: a JSX element, or a call that returns one at `path`.
pub fn places(nodes: &AstNodes, scoping: &Scoping, at: NodeId, path: Option<&KeyPath>) -> Vec<Place> {
    let mut flow = Flow { nodes, scoping, left: MAX_VARIABLES };
    let mut out = Vec::new();
    let mut top = at;
    while matches!(nodes.parent_kind(top), AstKind::JSXMemberExpression(_)) {
        top = nodes.parent_id(top);
    }
    if matches!(nodes.parent_kind(top), AstKind::JSXOpeningElement(e) if e.name.span() == nodes.kind(top).span()) {
        flow.follow(nodes.parent_id(top), Vec::new(), &[at], &mut out);
    } else if let (Some(path), true) = (path, is_called(nodes, at)) {
        flow.follow(nodes.parent_id(at), path.clone(), &[at], &mut out);
    }
    // Nothing uses it as far as the source tells, or it is no element.
    if out.is_empty() {
        out.push(Place { nodes: vec![at], returned: None });
    }
    out
}

impl Flow<'_, '_> {
    /// Follow the value at node `from`, with the element at `path` in it. `via` is the nodes passed so far.
    fn follow(&mut self, from: NodeId, mut path: KeyPath, via: &[NodeId], out: &mut Vec<Place>) {
        let mut at = from;
        let mut returned = None;
        loop {
            let span = self.nodes.kind(at).span();
            let up = self.nodes.parent_id(at);
            match self.nodes.kind(up) {
                // Inside another element: drawn when that one is.
                AstKind::JSXOpeningElement(_)
                | AstKind::JSXElement(_)
                | AstKind::JSXFragment(_)
                | AstKind::JSXExpressionContainer(_)
                | AstKind::JSXAttribute(_)
                | AstKind::JSXSpreadAttribute(_)
                | AstKind::JSXSpreadChild(_) => path.clear(),
                AstKind::ParenthesizedExpression(_)
                | AstKind::TSAsExpression(_)
                | AstKind::TSSatisfiesExpression(_)
                | AstKind::TSNonNullExpression(_) => {}
                AstKind::ConditionalExpression(c) if c.test.span() != span => {}
                AstKind::LogicalExpression(l) if l.right.span() == span => {}
                AstKind::ObjectExpression(_) => {}
                AstKind::ObjectProperty(p) if p.value.span() == span => {
                    let Some(key) = key_name(&p.key) else { break };
                    path.insert(0, key);
                }
                AstKind::StaticMemberExpression(m) if !path.is_empty() => {
                    if path[0] != m.property.name.as_str() {
                        return; // Another property of the value.
                    }
                    path.remove(0);
                }
                AstKind::VariableDeclarator(d) => {
                    if self.variable(&d.id, &path, via, out) {
                        return;
                    }
                    break;
                }
                AstKind::ReturnStatement(_) => {
                    if self.of_declaration(up) {
                        returned = Some(path);
                    }
                    break;
                }
                AstKind::ArrowFunctionExpression(_) => {
                    if self.of_declaration(at) {
                        returned = Some(path);
                    }
                    break;
                }
                _ => break,
            }
            at = up;
        }
        out.push(Place { nodes: via.to_vec(), returned });
    }

    /// Follow each use of the variable that `id` binds the element to. False when that cannot be told.
    fn variable(&mut self, id: &BindingPattern, path: &KeyPath, via: &[NodeId], out: &mut Vec<Place>) -> bool {
        let (symbol, path) = match bound(id, path) {
            Bound::Variable(symbol, path) => (symbol, path),
            Bound::NotTaken => return true,
            Bound::Unknown => return false,
        };
        let s = self.scoping;
        // A reassigned variable may hold something else, and a top-level one is a declaration of its own.
        if self.left == 0 || s.symbol_is_mutated(symbol) || s.symbol_scope_id(symbol) == s.root_scope_id() {
            return false;
        }
        self.left -= 1;
        let before = out.len();
        for &r in s.get_resolved_reference_ids(symbol) {
            let at = s.get_reference(r).node_id();
            let mut via = via.to_vec();
            via.push(at);
            self.follow(at, path.clone(), &via, out);
        }
        out.len() > before
    }

    /// True when the innermost function around `at` is the top-level declaration itself, called as written: not a
    /// callback in it, nor one handed to a wrapper, nor one whose result comes in a promise.
    fn of_declaration(&self, at: NodeId) -> bool {
        for f in self.nodes.ancestor_ids(at) {
            match self.nodes.kind(f) {
                AstKind::Function(x) if x.r#async || x.generator => return false,
                AstKind::ArrowFunctionExpression(x) if x.r#async => return false,
                AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) => {
                    return self.nodes.ancestor_kinds(f).all(|k| {
                        matches!(
                            k,
                            AstKind::Program(_)
                                | AstKind::ExportDeclaration(_)
                                | AstKind::ExportDefaultDeclaration(_)
                                | AstKind::VariableDeclaration(_)
                                | AstKind::VariableDeclarator(_)
                        )
                    });
                }
                _ => {}
            }
        }
        false
    }
}

/// What a pattern does with the element at a path.
enum Bound {
    /// This variable holds it, at the path left.
    Variable(SymbolId, KeyPath),
    /// The pattern takes other properties only.
    NotTaken,
    Unknown,
}

fn bound(id: &BindingPattern, path: &[String]) -> Bound {
    match id {
        BindingPattern::BindingIdentifier(b) => b.symbol_id.get().map_or(Bound::Unknown, |s| Bound::Variable(s, path.to_vec())),
        BindingPattern::AssignmentPattern(a) => bound(&a.left, path),
        BindingPattern::ObjectPattern(o) => {
            let Some((key, rest)) = path.split_first() else { return Bound::Unknown };
            if o.rest.is_some() || o.properties.iter().any(|p| key_name(&p.key).is_none()) {
                return Bound::Unknown;
            }
            let mut taken = o.properties.iter().filter(|p| key_name(&p.key).as_ref() == Some(key));
            match (taken.next(), taken.next()) {
                (None, _) => Bound::NotTaken,
                (Some(p), None) => bound(&p.value, rest),
                _ => Bound::Unknown,
            }
        }
        BindingPattern::ArrayPattern(_) => Bound::Unknown,
    }
}

fn key_name(k: &PropertyKey) -> Option<String> {
    k.static_name().and_then(|n| n.as_str().map(String::from))
}
