//! Where a file asks one of the check functions of the config (`asked_by`) before it goes on: `if (!(await ensureAgreed())) return`,
//! `allowed && <Notes />`, `if (agreed) row.note = note`.

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, SymbolId};
use oxc_span::{GetSpan, Span};

use super::read::Check;
use crate::actions::read::{File, key_of};

/// The check functions, one bit for each entry of the config.
pub type Mask = u128;
pub const MANY: usize = Mask::BITS as usize;

pub struct Asks<'f, 'a, 'b> {
    f: &'f File<'a, 'b>,
    /// Names whose value is the answer of a check, by where they stand.
    marks: Vec<(u32, Mask)>,
    /// Conditions that pick a value by such an answer, by where they start.
    picks: Vec<(u32, Mask)>,
    /// Names of this file, by where they stand.
    names: Vec<(u32, SymbolId)>,
}

impl<'f, 'a, 'b> Asks<'f, 'a, 'b> {
    /// `from`: where a name of this file is from.
    pub fn new(f: &'f File<'a, 'b>, from: &dyn Fn(&str) -> Option<(String, String)>, check: Check) -> Self {
        let mut out = Asks { f, marks: Vec::new(), picks: Vec::new(), names: Vec::new() };
        let top = |id: &IdentifierReference| f.scoping.get_reference(id.reference_id()).symbol_id().is_none_or(|s| f.scoping.symbol_scope_id(s) == f.scoping.root_scope_id());
        for n in f.nodes.iter() {
            let AstKind::IdentifierReference(id) = n.kind() else { continue };
            let from = from(&id.name);
            let name = from.as_ref().map_or(id.name.as_str(), |f| f.1.as_str());
            let whole = match f.nodes.parent_kind(n.id()) {
                AstKind::StaticMemberExpression(m) if m.object.span() == id.span => format!("{}.{}", id.name, m.property.name),
                _ => id.name.to_string(),
            };
            let mask = check(from.as_ref().map(|f| f.0.as_str()), name, &whole);
            if mask != 0 && top(id) {
                out.marks.push((id.span.start, mask));
            }
        }
        // `const allowed = useAllowed()`, `const can = allowed && online`.
        for _ in 0..3 {
            if out.marks.is_empty() {
                break;
            }
            out.marks.sort_unstable();
            let mut new = Vec::new();
            for n in f.nodes.iter() {
                let (syms, mask): (Vec<SymbolId>, Mask) = match n.kind() {
                    AstKind::VariableDeclarator(d) => match &d.init {
                        Some(e) if !is_function(e) => (d.id.get_binding_identifiers().iter().map(|i| i.symbol_id()).collect(), out.within(e.span())),
                        _ => continue,
                    },
                    AstKind::AssignmentExpression(a) if !is_function(&a.right) => match &a.left {
                        AssignmentTarget::AssignmentTargetIdentifier(i) => (f.scoping.get_reference(i.reference_id()).symbol_id().into_iter().collect(), out.within(a.right.span())),
                        _ => continue,
                    },
                    _ => continue,
                };
                if mask != 0 {
                    for r in syms.iter().flat_map(|&s| f.scoping.get_resolved_reference_ids(s)) {
                        new.push((f.nodes.kind(f.scoping.get_reference(*r).node_id()).span().start, mask));
                    }
                }
            }
            let before = out.marks.len();
            out.marks.extend(new);
            out.marks.sort_unstable();
            out.marks.dedup();
            if out.marks.len() == before {
                break;
            }
        }
        if out.marks.is_empty() {
            return out;
        }
        for n in f.nodes.iter() {
            let (mask, at) = match n.kind() {
                AstKind::ConditionalExpression(c) => (out.within(c.test.span()), c.span),
                AstKind::LogicalExpression(l) if l.operator.is_and() => (out.within(l.left.span()), l.span),
                AstKind::ObjectExpression(o) => (out.enabled(o), o.span),
                AstKind::IdentifierReference(i) => {
                    out.names.extend(f.scoping.get_reference(i.reference_id()).symbol_id().map(|s| (i.span.start, s)));
                    continue;
                }
                _ => continue,
            };
            if mask != 0 {
                out.picks.push((at.start, mask));
            }
        }
        out.picks.sort_unstable();
        out.names.sort_unstable();
        out
    }

    fn within(&self, s: Span) -> Mask {
        part(&self.marks, s).iter().fold(0, |a, m| a | m.1)
    }

    /// What was asked before the code at this place runs.
    pub fn before(&self, at: NodeId) -> Mask {
        if self.marks.is_empty() {
            return 0;
        }
        let nodes = self.f.nodes;
        let mut out = 0;
        let mut inner = nodes.kind(at).span();
        for k in nodes.ancestor_kinds(at) {
            out |= match k {
                AstKind::IfStatement(s) if s.test.span() != inner => self.within(s.test.span()),
                AstKind::ConditionalExpression(c) if c.test.span() != inner => self.within(c.test.span()),
                AstKind::LogicalExpression(l) if l.right.span() == inner => self.within(l.left.span()),
                // `ensureAgreed().then((ok) => ...)`, `whenAgreed(() => ...)`.
                AstKind::CallExpression(c) if c.callee.span() != inner => self.within(c.callee.span()),
                AstKind::BlockStatement(b) => self.earlier(&b.body, inner),
                AstKind::FunctionBody(b) => self.earlier(&b.statements, inner),
                AstKind::ObjectExpression(o) => self.enabled(o),
                AstKind::JSXOpeningElement(e) => e.attributes.iter().filter_map(|a| a.as_attribute()).filter(|a| matches!(&a.name, JSXAttributeName::Identifier(n) if matches!(n.name.as_str(), "disabled" | "enabled"))).fold(0, |m, a| m | self.within(a.span)),
                _ => 0,
            };
            inner = k.span();
        }
        out
    }

    /// `if (!agreed) return;` and `await ensureAgreed();`, which may throw, in front of a statement.
    fn earlier(&self, list: &[Statement<'a>], at: Span) -> Mask {
        list.iter().take_while(|s| s.span().end <= at.start).fold(0, |m, s| {
            m | match s {
                Statement::IfStatement(i) if exits(&i.consequent) => self.within(i.test.span()),
                Statement::ExpressionStatement(e) => {
                    let mut e = e.expression.get_inner_expression();
                    if let Expression::AwaitExpression(a) = e {
                        e = a.argument.get_inner_expression();
                    }
                    if let Expression::CallExpression(c) = e { self.within(c.callee.span()) } else { 0 }
                }
                _ => 0,
            }
        })
    }

    /// `useQuery({ enabled: allowed, ... })`.
    fn enabled(&self, o: &ObjectExpression<'a>) -> Mask {
        let on = |p: &ObjectPropertyKind<'a>| if let ObjectPropertyKind::ObjectProperty(p) = p { (key_of(&p.key).as_deref() == Some("enabled")).then(|| self.within(p.value.span())) } else { None };
        o.properties.iter().filter_map(on).fold(0, |a, m| a | m)
    }

    /// What is asked for a part of a value: `{ note: allowed ? note : null }`, and `if (allowed) row.note = note` for `row`.
    pub fn of_value(&self, at: Span) -> Mask {
        if self.marks.is_empty() { 0 } else { self.picked(at, 0) }
    }

    fn picked(&self, at: Span, depth: u8) -> Mask {
        let (f, nodes) = (self.f, self.f.nodes);
        let mut out = part(&self.picks, at).iter().fold(0, |a, m| a | m.1);
        if depth == 2 {
            return out;
        }
        for &(_, sym) in part(&self.names, at) {
            if let AstKind::VariableDeclarator(d) = nodes.kind(f.scoping.symbol_declaration(sym))
                && let Some(e) = d.init.as_ref().filter(|e| !is_function(e))
            {
                out |= self.picked(e.span(), depth + 1);
            }
            for r in f.scoping.get_resolved_reference_ids(sym) {
                let r = f.scoping.get_reference(*r).node_id();
                let member = nodes.parent_id(r);
                let set = matches!(nodes.kind(member), AstKind::StaticMemberExpression(_) | AstKind::ComputedMemberExpression(_))
                    && match nodes.parent_kind(member) {
                        AstKind::AssignmentExpression(a) => a.left.span() == nodes.kind(member).span(),
                        AstKind::UnaryExpression(u) => u.operator == UnaryOperator::Delete,
                        _ => false,
                    };
                if set {
                    out |= self.before(r);
                }
            }
        }
        out
    }
}

/// Those of a sorted list that stand in a span.
fn part<T>(list: &[(u32, T)], s: Span) -> &[(u32, T)] {
    let from = list.partition_point(|m| m.0 < s.start);
    &list[from..from + list[from..].partition_point(|m| m.0 < s.end)]
}

fn is_function(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) => true,
        // `useCallback(() => ...)`
        Expression::CallExpression(c) => matches!(c.callee_name(), Some("useCallback" | "useEvent" | "useEffectEvent")),
        _ => false,
    }
}

fn exits(s: &Statement) -> bool {
    match s {
        Statement::ReturnStatement(_) | Statement::ThrowStatement(_) | Statement::ContinueStatement(_) | Statement::BreakStatement(_) => true,
        Statement::BlockStatement(b) => b.body.last().is_some_and(exits),
        _ => false,
    }
}
