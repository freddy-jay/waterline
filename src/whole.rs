//! What a function in a shared-state file (`hubs`) always uses: `apply` in `export function undo() { return apply() }`.
//! Whoever calls the function runs all of it, so `--impact` follows such a use through the hub. A store's value, or a
//! function that hands out an object of actions, has parts a user may not touch: a use inside one part is not whole.

use rustc_hash::FxHashSet as HashSet;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::NodeId;
use oxc_span::GetSpan;

use crate::parse::{Deferral, is_handler_name};

pub struct Whole<'d, 'a, 'b> {
    pub dfr: &'d Deferral<'a, 'b>,
}

impl Whole<'_, '_, '_> {
    /// A reference that every call of its top-level function uses, not one it hands out as part of an object or array.
    pub fn reference(&self, r: NodeId) -> bool {
        self.value(r, &mut HashSet::default())
    }

    /// A call or a string that every call of its top-level function meets.
    pub fn runs(&self, n: NodeId) -> bool {
        self.enclosed(n, &mut HashSet::default())
    }

    fn value(&self, r: NodeId, seen: &mut HashSet<NodeId>) -> bool {
        let nodes = self.dfr.nodes;
        let (p, span) = self.dfr.value_of(r, nodes.get_node(r).span());
        let part = match nodes.kind(p) {
            AstKind::ObjectProperty(op) => op.value.span() == span,
            AstKind::ArrayExpression(_) => true,
            _ => false,
        };
        !part && self.enclosed(r, seen)
    }

    /// Every function around `n` runs with, or is, what the top-level function gives.
    fn enclosed(&self, n: NodeId, seen: &mut HashSet<NodeId>) -> bool {
        let nodes = self.dfr.nodes;
        for a in nodes.ancestor_ids(n) {
            match nodes.kind(a) {
                AstKind::Class(_) => return false,
                AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) => {
                    if self.top_level(a) {
                        return true;
                    }
                    if !self.runs_inside(a, seen) {
                        return false;
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// A function that is itself a top-level declaration: a graph node.
    fn top_level(&self, f: NodeId) -> bool {
        let nodes = self.dfr.nodes;
        let root = self.dfr.scoping.root_scope_id();
        let at_root = |id: &BindingIdentifier| self.dfr.scoping.symbol_scope_id(id.symbol_id()) == root;
        if let AstKind::Function(func) = nodes.kind(f)
            && func.is_declaration()
            && let Some(id) = &func.id
        {
            return at_root(id);
        }
        let mut p = nodes.parent_id(f);
        while matches!(nodes.kind(p), AstKind::ParenthesizedExpression(_)) {
            p = nodes.parent_id(p);
        }
        match nodes.kind(p) {
            AstKind::ExportDefaultDeclaration(_) => true,
            AstKind::VariableDeclarator(d) => d.id.get_binding_identifier().is_some_and(at_root),
            _ => false,
        }
    }

    /// An inner function that runs with the outer one: a callback, a local function it uses, an event handler of what
    /// it draws, or the one function it returns. Not a function held by an object, an array or a class.
    fn runs_inside(&self, f: NodeId, seen: &mut HashSet<NodeId>) -> bool {
        if !seen.insert(f) {
            return false; // only used by itself, so far
        }
        let nodes = self.dfr.nodes;
        let span = nodes.get_node(f).span();
        if let Some(sym) = self.dfr.local_symbol(f) {
            return self.dfr.scoping.get_resolved_reference_ids(sym).iter().any(|&rid| {
                let r = self.dfr.scoping.get_reference(rid).node_id();
                !span.contains_inclusive(nodes.get_node(r).span()) && self.value(r, seen)
            });
        }
        let (p, span) = self.dfr.value_of(f, span);
        match nodes.kind(p) {
            // `useCallback(fn)` is `fn`: it matters where that goes.
            AstKind::CallExpression(c) if c.callee_name() == Some("useCallback") => {
                let (p, _) = self.dfr.value_of(p, c.span);
                !matches!(nodes.kind(p), AstKind::ObjectProperty(_) | AstKind::ArrayExpression(_))
            }
            AstKind::CallExpression(_)
            | AstKind::NewExpression(_)
            | AstKind::JSXExpressionContainer(_)
            | AstKind::ReturnStatement(_)
            | AstKind::ArrowFunctionExpression(_) => true,
            // `mutate(x, { onSuccess: () => apply() })`
            AstKind::ObjectProperty(op) if op.value.span() == span => {
                op.key.static_name().and_then(|k| k.as_str().map(String::from)).is_some_and(|k| is_handler_name(&k))
                    && matches!(nodes.parent_kind(nodes.parent_id(p)), AstKind::CallExpression(_))
            }
            _ => false,
        }
    }
}
