//! A check that keeps one "no" out and lets a new one by: `if (agreed === undefined) return` waits for an answer, and
//! `null` gets past it as if it were one. What runs then may be decided by something else, such as `if (!may)`.

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

use super::acts::Act;
use super::answers::No;
use super::value::{Answer, DEPTH, Val};

/// Code behind such a check.
#[derive(Debug, Clone)]
pub struct Past {
    /// The older values that the check keeps out.
    pub stops: Vec<No>,
    /// The part of the condition that tells them apart, and its line.
    pub check: (String, u32),
    /// What is deleted, cleared or signed out there.
    pub acts: Vec<Act>,
}

/// The code that runs when a condition holds, or when it does not.
pub struct Behind {
    pub span: Span,
    pub stops: Vec<No>,
    pub check: Span,
}

impl Answer<'_, '_, '_> {
    /// Whether the code that runs when `test` is `holds` is closed to some of `olds`, and open to `no` as to a real value.
    /// Another part may open it for all of them: in `!user || agreed !== undefined`, a guest has nothing to wait for.
    pub fn past(&self, test: &Expression, holds: bool, no: No, olds: &[No]) -> Option<(Vec<No>, Span)> {
        let shut = Some(!holds);
        let (new, real) = self.both(test, no);
        if new == shut || real == shut {
            return None;
        }
        let stops: Vec<(No, Span)> = olds.iter().filter(|&&o| self.both(test, o).0 != Some(holds)).filter_map(|&o| Some((o, self.tells(test, holds, o, no, DEPTH)?))).collect();
        let check = stops.first()?.1;
        Some((stops.into_iter().filter(|s| s.1 == check).map(|s| s.0).collect(), check))
    }

    /// The comparison that is `holds` for `no` and not for `old`, out of `!known || !ready`. None when another part may ask about the
    /// answer too, in a way that is not read here: `known && !isMissing(agreed)`.
    fn tells(&self, e: &Expression, holds: bool, old: No, no: No, depth: u8) -> Option<Span> {
        let e = e.get_inner_expression();
        match e {
            Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => self.tells(&u.argument, !holds, old, no, depth),
            Expression::LogicalExpression(l) => {
                let (a, b) = (self.tells(&l.left, holds, old, no, depth), self.tells(&l.right, holds, old, no, depth));
                match (a, b) {
                    (Some(a), Some(_)) => Some(a),
                    (Some(a), None) => (!self.unread(&l.right, no)).then_some(a),
                    (None, b) => b.filter(|_| !self.unread(&l.left, no)),
                }
            }
            Expression::Identifier(i) if depth > 0 => {
                let sym = self.f.scoping.get_reference(i.reference_id()).symbol_id()?;
                let AstKind::VariableDeclarator(d) = self.f.nodes.kind(self.f.scoping.symbol_declaration(sym)) else { return None };
                if self.held.contains(&sym) || self.f.scoping.symbol_is_mutated(sym) {
                    return None;
                }
                self.tells(d.init.as_ref()?, holds, old, no, depth - 1)
            }
            _ => {
                let (a, b) = (self.both(e, old).0?, self.both(e, no).0?);
                (a != b && b == holds).then(|| e.span())
            }
        }
    }

    /// Whether a part has the answer in it and cannot be told.
    fn unread(&self, e: &Expression, no: No) -> bool {
        self.both(e, no).0.is_none() && self.has(e, DEPTH)
    }

    fn has(&self, e: &Expression, depth: u8) -> bool {
        let span = e.span();
        span.contains_inclusive(self.call)
            || self.f.nodes.iter().filter(|n| span.contains_inclusive(n.span())).any(|n| {
                let AstKind::IdentifierReference(i) = n.kind() else { return false };
                let Some(sym) = self.f.scoping.get_reference(i.reference_id()).symbol_id() else { return false };
                let init = || match self.f.nodes.kind(self.f.scoping.symbol_declaration(sym)) {
                    AstKind::VariableDeclarator(d) => d.init.as_ref(),
                    _ => None,
                };
                self.held.contains(&sym) || depth > 0 && init().is_some_and(|e| self.has(e, depth - 1))
            })
    }

    /// Whether the code in `scope` asks for `no` itself somewhere: who wrote it knew of it.
    pub fn knows(&self, scope: Span, no: No) -> bool {
        self.f.nodes.iter().filter(|n| scope.contains_inclusive(n.span())).any(|n| {
            let AstKind::BinaryExpression(b) = n.kind() else { return false };
            let loose = matches!(b.operator, BinaryOperator::Equality | BinaryOperator::Inequality);
            let same = |v: Val| v == Val::No(no) || loose && no != No::False && matches!(v, Val::No(No::Null | No::Undefined));
            // A value that is as the answer is, whatever the answer.
            let is_it = |e: &Expression| self.value(e, Val::Other, DEPTH) == Val::Other && self.value(e, Val::Any, DEPTH) == Val::Any;
            let is_no = |e: &Expression| same(self.value(e, Val::Any, DEPTH));
            b.operator.is_equality() && (is_it(&b.left) && is_no(&b.right) || is_it(&b.right) && is_no(&b.left))
        })
    }
}
