//! Whether the words of a declaration can show where a file uses it. `<Text>{label(x)}</Text>` and `const s = label(x)`
//! read what it gives, and `if (await askToDelete())` waits for an answer to it. `save()` alone in a statement only runs
//! code: its words count when a component or a hook runs it on an event (`onPress={() => save()}`), and not when an effect
//! or other code does. When in doubt they count.

use rustc_hash::FxHashMap as HashMap;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, Semantic, SymbolId};
use oxc_span::GetSpan;

use crate::parse::{LATER_CALLS, is_handler_name};
use crate::surfaces::triggers::attr_name;

/// Each use of a top-level name or an import: position, the name its own file gives it, and whether its words count.
pub fn uses(sem: &Semantic) -> Vec<(u32, String, bool)> {
    let (nodes, scoping) = (sem.nodes(), sem.scoping());
    let mut imported: HashMap<SymbolId, String> = HashMap::default();
    for n in nodes.iter() {
        if let AstKind::ImportSpecifier(s) = n.kind() {
            imported.insert(s.local.symbol_id(), s.imported.name().to_string());
        }
    }
    let mut out = Vec::new();
    for symbol in scoping.symbol_ids().filter(|&s| scoping.symbol_scope_id(s) == scoping.root_scope_id()) {
        let name = imported.get(&symbol).cloned().unwrap_or_else(|| scoping.symbol_name(symbol).to_string());
        for r in scoping.get_resolved_references(symbol).filter(|r| r.is_value()) {
            let at = r.node_id();
            out.push((nodes.kind(at).span().start, name.clone(), is_read(sem, at) || on_event(sem, at)));
        }
    }
    out
}

/// The top-level constants whose value a call makes: `const useCart = create<Cart>()(...)`.
pub fn made(program: &Program) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for st in &program.body {
        let declared = match st {
            Statement::VariableDeclaration(d) => Some(d),
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::VariableDeclaration(d) => Some(d),
                _ => None,
            },
            _ => None,
        };
        for d in declared.into_iter().flat_map(|d| &d.declarations) {
            if let (BindingPattern::BindingIdentifier(id), Some(Expression::CallExpression(_))) = (&d.id, d.init.as_ref().map(|e| e.get_inner_expression())) {
                out.push((d.span.start, id.name.to_string()));
            }
        }
    }
    out
}

/// Something takes its value: it is no statement of its own and no handler.
fn is_read(sem: &Semantic, at: NodeId) -> bool {
    let nodes = sem.nodes();
    let mut span = nodes.kind(at).span();
    for p in nodes.ancestor_ids(at) {
        let kind = nodes.kind(p);
        let goes_on = match kind {
            AstKind::StaticMemberExpression(m) => m.object.span() == span,
            AstKind::ComputedMemberExpression(m) => m.object.span() == span,
            AstKind::CallExpression(c) => c.callee.span() == span,
            AstKind::ChainExpression(_)
            | AstKind::ParenthesizedExpression(_)
            | AstKind::AwaitExpression(_)
            | AstKind::TSAsExpression(_)
            | AstKind::TSNonNullExpression(_)
            | AstKind::TSSatisfiesExpression(_) => true,
            // `void save()`. Not `!f()`: a condition reads it.
            AstKind::UnaryExpression(u) => u.operator == UnaryOperator::Void,
            // `ready && save()`.
            AstKind::LogicalExpression(l) => l.right.span() == span,
            AstKind::ConditionalExpression(c) => c.test.span() != span,
            AstKind::ExpressionStatement(_) => return false,
            AstKind::ArrowFunctionExpression(_) => return !is_run(sem, p),
            AstKind::JSXExpressionContainer(_) => return !is_handler(sem, p),
            _ => false,
        };
        if !goes_on {
            return true;
        }
        span = kind.span();
    }
    true
}

/// Written in a component or a hook, and in no effect.
fn on_event(sem: &Semantic, at: NodeId) -> bool {
    let nodes = sem.nodes();
    let mut drawn = false;
    for a in nodes.ancestor_ids(at) {
        let (name, function) = match nodes.kind(a) {
            AstKind::CallExpression(c) if is_effect(c) => return false,
            AstKind::Function(f) => (f.id.as_ref().map(|i| i.name.as_str()), true),
            AstKind::VariableDeclarator(d) => match &d.id {
                BindingPattern::BindingIdentifier(i) => (Some(i.name.as_str()), d.init.as_ref().is_some_and(Expression::is_function)),
                _ => continue,
            },
            _ => continue,
        };
        // The outermost name is the declaration's.
        drawn = name.is_none_or(|n| n.starts_with(|c: char| c.is_ascii_uppercase()) || (function && n.starts_with("use")));
    }
    drawn
}

fn is_effect(c: &CallExpression) -> bool {
    matches!(&c.callee, Expression::Identifier(i) if i.name.starts_with("use") && LATER_CALLS.contains(&i.name.as_str()))
}

/// The value of an attribute such as `onPress`.
fn is_handler(sem: &Semantic, container: NodeId) -> bool {
    matches!(sem.nodes().parent_kind(container), AstKind::JSXAttribute(a) if is_handler_name(&attr_name(a)))
}

/// Whoever is given this function only runs it.
fn is_run(sem: &Semantic, arrow: NodeId) -> bool {
    let nodes = sem.nodes();
    let p = nodes.parent_id(arrow);
    match nodes.kind(p) {
        AstKind::JSXExpressionContainer(_) => is_handler(sem, p),
        AstKind::ObjectProperty(o) => crate::surfaces::items::is_handler(&o.key),
        AstKind::CallExpression(c) => {
            let name = match &c.callee {
                Expression::Identifier(i) => i.name.as_str(),
                Expression::StaticMemberExpression(m) => m.property.name.as_str(),
                _ => return false,
            };
            LATER_CALLS.contains(&name) || matches!(name, "addListener" | "forEach")
        }
        _ => false,
    }
}
