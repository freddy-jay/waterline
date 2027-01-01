//! What a condition says when a call gave a certain "no", and when it gave a real value: `if (!ok)`, `ok === null`.

use rustc_hash::FxHashSet as HashSet;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::SymbolId;
use oxc_span::{GetSpan, Span};

use super::answers::No;
use crate::actions::read::File;

/// How many constants are followed: `const blocked = !ok`.
pub const DEPTH: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Val {
    No(No),
    /// `true`, or an object.
    Yes,
    /// A text or a number as written.
    Other,
    Any,
}

impl Val {
    fn holds(self) -> Option<bool> {
        match self {
            Val::No(_) => Some(false),
            Val::Yes | Val::Other => Some(true),
            Val::Any => None,
        }
    }

    fn of(holds: Option<bool>) -> Val {
        match holds {
            Some(true) => Val::Yes,
            Some(false) => Val::No(No::False),
            None => Val::Any,
        }
    }

    fn is_empty(self) -> bool {
        matches!(self, Val::No(No::Null | No::Undefined))
    }
}

/// The answer, and where it is: the call itself, and the variables that hold it.
pub struct Answer<'a, 'b, 'o> {
    pub f: &'o File<'a, 'b>,
    pub call: Span,
    pub held: HashSet<SymbolId>,
}

impl Answer<'_, '_, '_> {
    /// Whether a condition holds, when the answer is `no` and when it is a real value.
    pub fn both(&self, e: &Expression, no: No) -> (Option<bool>, Option<bool>) {
        (self.value(e, Val::No(no), DEPTH).holds(), self.value(e, Val::Yes, DEPTH).holds())
    }

    pub fn is(&self, e: &Expression, no: No) -> (Val, Val) {
        (self.value(e, Val::No(no), DEPTH), self.value(e, Val::Yes, DEPTH))
    }

    /// Whether a condition asks for `false` or `true` by name: who wrote it thought of other values.
    pub fn names_it(&self, e: &Expression) -> bool {
        self.compares(e.span())
    }

    /// The same anywhere in `span`, or a value for when there is none: `agreed ?? true`.
    pub fn names_one(&self, span: Span) -> bool {
        let instead = |k: AstKind| matches!(k, AstKind::LogicalExpression(l) if l.operator == LogicalOperator::Coalesce && self.value(&l.left, Val::Other, DEPTH) == Val::Other && self.value(&l.left, Val::Any, DEPTH) == Val::Any);
        self.compares(span) || self.f.nodes.iter().any(|n| span.contains_inclusive(n.span()) && instead(n.kind()))
    }

    fn compares(&self, span: Span) -> bool {
        self.f.nodes.iter().filter(|n| span.contains_inclusive(n.span())).any(|n| {
            let AstKind::BinaryExpression(b) = n.kind() else { return false };
            b.operator.is_equality()
                && [(&b.left, &b.right), (&b.right, &b.left)].iter().any(|(a, b)| matches!(a.get_inner_expression(), Expression::BooleanLiteral(_)) && self.value(b, Val::Other, DEPTH) == Val::Other)
        })
    }

    pub fn value(&self, e: &Expression, answer: Val, depth: u8) -> Val {
        let go = |e: &Expression| self.value(e, answer, depth);
        let e = e.get_inner_expression();
        if e.span() == self.call {
            return answer;
        }
        match e {
            Expression::BooleanLiteral(b) => if b.value { Val::Yes } else { Val::No(No::False) },
            Expression::NullLiteral(_) => Val::No(No::Null),
            Expression::StringLiteral(s) if !s.value.is_empty() => Val::Other,
            Expression::NumericLiteral(n) if n.value != 0.0 => Val::Other,
            Expression::AwaitExpression(a) => go(&a.argument),
            Expression::Identifier(i) => {
                let Some(sym) = self.f.scoping.get_reference(i.reference_id()).symbol_id() else {
                    return if i.name == "undefined" { Val::No(No::Undefined) } else { Val::Any };
                };
                if self.held.contains(&sym) {
                    return answer;
                }
                match self.f.nodes.kind(self.f.scoping.symbol_declaration(sym)) {
                    AstKind::VariableDeclarator(d) if depth > 0 && !self.f.scoping.symbol_is_mutated(sym) && d.id.get_binding_identifier().is_some() => {
                        d.init.as_ref().map_or(Val::Any, |e| self.value(e, answer, depth - 1))
                    }
                    _ => Val::Any,
                }
            }
            Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => Val::of(go(&u.argument).holds().map(|h| !h)),
            Expression::LogicalExpression(l) => {
                let (a, b) = (go(&l.left), go(&l.right));
                match (l.operator, a.holds()) {
                    (LogicalOperator::And, Some(false)) | (LogicalOperator::Or, Some(true)) => a,
                    (LogicalOperator::And | LogicalOperator::Or, Some(_)) => b,
                    (LogicalOperator::And, None) => if b.holds() == Some(false) { b } else { Val::Any },
                    (LogicalOperator::Or, None) => if b.holds() == Some(true) { b } else { Val::Any },
                    (LogicalOperator::Coalesce, _) => if a.is_empty() { b } else { a },
                }
            }
            Expression::ConditionalExpression(c) => match go(&c.test).holds() {
                Some(true) => go(&c.consequent),
                Some(false) => go(&c.alternate),
                None => Val::Any,
            },
            Expression::BinaryExpression(b) if b.operator.is_equality() => {
                let (x, y) = (go(&b.left), go(&b.right));
                let loose = matches!(b.operator, BinaryOperator::Equality | BinaryOperator::Inequality);
                let not = matches!(b.operator, BinaryOperator::Inequality | BinaryOperator::StrictInequality);
                let same = match (x, y) {
                    (Val::Any, _) | (_, Val::Any) | (Val::Other, _) | (_, Val::Other) if !matches!((x, y), (Val::No(_), Val::Other) | (Val::Other, Val::No(_))) => None,
                    (Val::No(a), Val::No(b)) => Some(a == b || loose && x.is_empty() && y.is_empty()),
                    (Val::Yes, Val::Yes) => Some(true),
                    _ => Some(false),
                };
                Val::of(same.map(|s| s != not))
            }
            Expression::CallExpression(c) if matches!(c.callee.get_inner_expression(), Expression::Identifier(i) if i.name == "Boolean") => {
                c.arguments.first().and_then(|a| a.as_expression()).map_or(Val::Any, |e| Val::of(go(e).holds()))
            }
            _ => Val::Any,
        }
    }
}
