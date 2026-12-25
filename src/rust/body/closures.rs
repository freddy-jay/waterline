//! A closure that a variable holds: `let read = |name: &str| std::fs::read_to_string(format!("data/{name}"))`. The files
//! it saves or reads, and what it hands on to functions, are noted once per call with what that call gives.

use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::{Expr, ExprClosure};

use super::super::names::Ty;
use super::super::types::{ident, line};
use super::flow::{Piece, Text, Thing, Val};
use super::{Walker, Written};

/// What the body of a closure did, as places in `Out`, and the text it gives back.
#[derive(Debug, Default)]
pub struct Closure {
    id: usize,
    io: Range<usize>,
    given: Range<usize>,
    text: Text,
}

/// The closures of one declaration.
#[derive(Default)]
pub struct Closures {
    count: usize,
    /// Those that a call here says more about.
    called: BTreeSet<usize>,
}

impl Walker<'_> {
    /// `let name = |..| ..`.
    pub(super) fn held_closure(&mut self, c: &ExprClosure) -> (Ty, Rc<Closure>) {
        self.closures.count += 1;
        let id = self.closures.count;
        let (io, given) = (self.out.io.len(), self.out.given.len());
        let (t, text) = self.scoped(|w| {
            for (i, p) in c.inputs.iter().enumerate() {
                let name = match p {
                    syn::Pat::Ident(p) => ident(&p.ident),
                    syn::Pat::Type(t) if let syn::Pat::Ident(p) = &*t.pat => ident(&p.ident),
                    _ => "value".to_string(),
                };
                w.give(p, Ty::Unknown, Val { text: Some(Text(vec![Piece::Own(id, i, name)])), ..Val::default() });
            }
            let t = w.expr(&c.body);
            let t = match &c.output {
                syn::ReturnType::Default => t,
                r => w.ty(&Written::returned(r), line(c.span())),
            };
            (t, w.text(&c.body))
        });
        (Ty::Function(Box::new(t)), Rc::new(Closure { id, io: io..self.out.io.len(), given: given..self.out.given.len(), text }))
    }

    fn held(&self, f: &Expr) -> Option<Rc<Closure>> {
        let Expr::Path(p) = f else { return None };
        self.local_val(&ident(p.path.get_ident()?))?.closure
    }

    /// A call of a closure that a variable holds.
    pub(super) fn call_held(&mut self, f: &Expr, args: &[&Expr], start: usize, at: Span) {
        let Some(c) = self.held(f) else { return };
        if c.io.is_empty() && c.given.is_empty() {
            return;
        }
        let texts: Vec<Text> = args.iter().map(|a| self.text(a)).collect();
        let made = self.made(start);
        for i in c.io.clone() {
            let Thing::File(t) = &self.out.io[i].thing else { continue };
            if !t.has_own(|id| id == c.id) {
                if self.out.io[i].save {
                    self.out.io[i].of.extend(&made);
                }
                continue;
            }
            let mut io = self.out.io[i].clone();
            io.thing = Thing::File(t.with_own(c.id, &texts));
            io.line = line(at);
            if io.save {
                io.of.extend(&made);
            }
            self.out.io.push(io);
        }
        for i in c.given.clone() {
            let has = |t: &Option<Text>| t.as_ref().is_some_and(|t| t.has_own(|id| id == c.id));
            if !self.out.given[i].args.iter().any(|(t, _)| has(t)) {
                continue;
            }
            let mut g = self.out.given[i].clone();
            for (t, of) in g.args.iter_mut().filter(|(t, _)| has(t)) {
                *t = t.as_ref().map(|t| t.with_own(c.id, &texts));
                of.extend(&made);
            }
            self.out.given.push(g);
        }
        self.closures.called.insert(c.id);
    }

    /// Leaves out what the calls noted again. `io` and `given`: where this declaration begins in `Out`.
    pub(super) fn drop_called(&mut self, io: usize, given: usize) {
        if self.closures.called.is_empty() {
            return;
        }
        let called = |t: &Text| t.has_own(|id| self.closures.called.contains(&id));
        let ios = self.out.io.split_off(io);
        self.out.io.extend(ios.into_iter().filter(|io| !matches!(&io.thing, Thing::File(t) if called(t))));
        let givens = self.out.given.split_off(given);
        self.out.given.extend(givens.into_iter().filter(|g| !g.args.iter().any(|(t, _)| t.as_ref().is_some_and(called))));
    }

    /// The text that a call of such a closure gives back.
    pub(super) fn held_text(&self, f: &Expr, args: impl Iterator<Item = Text>) -> Option<Text> {
        let c = self.held(f)?;
        Some(c.text.with_own(c.id, &args.collect::<Vec<_>>()))
    }
}
