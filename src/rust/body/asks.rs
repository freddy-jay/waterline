//! Reads the conditions around code as questions about the command line: `if cli.review && !cli.targets.is_empty()`.

use std::sync::Arc;

use syn::{BinOp, Block, Expr, ExprMethodCall, Lit, Pat, Stmt, UnOp};

use super::super::ask::{Ask, Asked, How, Within, not};
use super::super::names::{Found, Ty};
use super::super::read::{What, member};
use super::super::types::{ident, names};
use super::Walker;

impl Walker<'_> {
    /// Runs `f` where this holds too.
    pub(super) fn asked<T>(&mut self, a: Ask, f: impl FnOnce(&mut Self) -> T) -> T {
        let had = self.under_ask.clone();
        self.ask(a);
        let t = f(self);
        self.under_ask = had;
        t
    }

    /// From here on this holds.
    pub(super) fn ask(&mut self, a: Ask) {
        if !a.is_open() {
            self.under_ask = Some(Arc::new(Within { ask: a, around: self.under_ask.take() }));
        }
    }

    /// Notes each use with what must be asked for, when some must.
    pub(super) fn asks(&mut self) {
        if self.when_asked.iter().any(|(_, a)| a.is_some()) {
            let from = self.nd;
            self.out.asked.extend(std::mem::take(&mut self.when_asked).into_iter().map(|(to, when)| Asked { from, to, when }));
        }
    }

    /// What a function that gives back a `bool` asks.
    pub(super) fn gives_ask(&mut self, e: &Expr) {
        let a = self.question(e);
        if !a.is_open() {
            self.out.gives.push((self.nd, a));
        }
    }

    /// The field of the command line that this is and nothing more, so that its absence tells something too.
    fn typed_as(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Field(f) => {
                let Ty::Decl(n, _) = self.peek(&f.base) else { return None };
                let name = member(&f.member);
                if self.set_here.contains(&name) {
                    return None;
                }
                self.n.decl(n).typed.iter().find(|(f, t)| *f == name && !t.is_empty()).map(|(_, t)| t.clone())
            }
            Expr::Reference(r) => self.typed_as(&r.expr),
            Expr::Paren(r) => self.typed_as(&r.expr),
            Expr::MethodCall(c) if matches!(ident(&c.method).as_str(), "as_ref" | "as_deref" | "iter" | "as_slice" | "clone") => self.typed_as(&c.receiver),
            _ => None,
        }
    }

    pub(super) fn question(&self, e: &Expr) -> Ask {
        // A flag has a part in it: it must be typed, and that may not be enough.
        let part = |e: &Expr| words_of(self.flags(e)).map_or(Ask::Open, |a| Ask::All(vec![a, Ask::Open]));
        match e {
            Expr::Paren(p) => self.question(&p.expr),
            Expr::Group(p) => self.question(&p.expr),
            Expr::Reference(p) => self.question(&p.expr),
            Expr::Lit(l) => match &l.lit {
                Lit::Bool(b) => if b.value { Ask::All(Vec::new()) } else { Ask::One(Vec::new()) },
                _ => Ask::Open,
            },
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => not(self.question(&u.expr)),
            Expr::Unary(u) => self.question(&u.expr),
            Expr::Binary(b) => match b.op {
                BinOp::And(_) => Ask::All(vec![self.question(&b.left), self.question(&b.right)]),
                BinOp::Or(_) => Ask::One(vec![self.question(&b.left), self.question(&b.right)]),
                _ => part(e),
            },
            Expr::Block(b) => match &b.block.stmts[..] {
                [Stmt::Expr(e, None)] => self.question(e),
                _ => Ask::Open,
            },
            Expr::If(i) => {
                let (Some((_, no)), [Stmt::Expr(yes, None)]) = (&i.else_branch, &i.then_branch.stmts[..]) else { return Ask::Open };
                let on = self.question(&i.cond);
                Ask::One(vec![Ask::All(vec![on.clone(), self.question(yes)]), Ask::All(vec![not(on), self.question(no)])])
            }
            Expr::Let(l) => match (&*l.pat, self.typed_as(&l.expr)) {
                (Pat::TupleStruct(s), Some(w)) if s.path.is_ident("Some") && matches!(s.elems.first(), Some(Pat::Ident(_) | Pat::Wild(_))) => Ask::Typed(w),
                _ => part(e),
            },
            Expr::Field(_) => match self.typed_as(e) {
                Some(w) => Ask::Typed(w),
                None => part(e),
            },
            Expr::Path(p) => match p.path.get_ident().map(ident).and_then(|i| (!self.changing.contains(&i)).then(|| self.local_val(&i)).flatten()).and_then(|v| v.ask) {
                Some(a) => (*a).clone(),
                None => part(e),
            },
            Expr::Call(c) => self.asks_function(c).unwrap_or(Ask::Open),
            Expr::MethodCall(c) => self.asks_method(c).unwrap_or_else(|| part(e)),
            _ => Ask::Open,
        }
    }

    fn is_it(&self, e: &Expr) -> bool {
        match e {
            Expr::Path(p) => self.it.is_some() && p.path.get_ident().map(ident) == self.it,
            Expr::Reference(r) => self.is_it(&r.expr),
            Expr::Paren(r) => self.is_it(&r.expr),
            Expr::Unary(u) => matches!(u.op, UnOp::Deref(_)) && self.is_it(&u.expr),
            Expr::MethodCall(c) => c.args.is_empty() && matches!(ident(&c.method).as_str(), "as_str" | "as_ref" | "to_string" | "clone") && self.is_it(&c.receiver),
            _ => false,
        }
    }

    /// `is_rust(target)`, `only_targets(&cli)`: a function of the repo asked about nothing else.
    fn asks_function(&self, c: &syn::ExprCall) -> Option<Ask> {
        let Expr::Path(p) = &*c.func else { return None };
        let same = |e: &Expr| self.is_it(e) || matches!(self.peek(e), Ty::Decl(n, _) if !self.n.decl(n).typed.is_empty());
        (!c.args.is_empty() && c.args.iter().all(same)).then(|| self.one_function(p)).flatten()
    }

    fn one_function(&self, p: &syn::ExprPath) -> Option<Ask> {
        let path = names(&p.path);
        if path.len() == 1 && self.local(&path[0]).is_some() {
            return None;
        }
        match self.lookup(&path)[..] {
            [Found::Decl(f)] if self.n.decl(f).what == Some(What::Fn) => Some(Ask::Call(f)),
            _ => None,
        }
    }

    fn asks_method(&self, c: &ExprMethodCall) -> Option<Ask> {
        let name = ident(&c.method);
        if self.is_it(&c.receiver) {
            let how = match name.as_str() {
                "starts_with" => How::Starts,
                "ends_with" => How::Ends,
                "contains" => How::Holds,
                _ => return Some(Ask::Open),
            };
            let mut v = Vec::new();
            return Some(if texts(c.args.first()?, &mut v) { Ask::One(v.into_iter().map(|t| Ask::Text(how, t)).collect()) } else { Ask::Open });
        }
        let w = self.typed_as(&c.receiver)?;
        match name.as_str() {
            "is_some" => Some(Ask::Typed(w)),
            "is_none" | "is_empty" => Some(not(Ask::Typed(w))),
            "is_none_or" => Some(Ask::One(vec![not(Ask::Typed(w)), Ask::Open])),
            "all" | "any" if w.starts_with('<') => {
                let of = match c.args.first()? {
                    Expr::Closure(f) => match f.inputs.first()? {
                        Pat::Ident(i) => self.question_of(ident(&i.ident), &f.body),
                        _ => Ask::Open,
                    },
                    Expr::Path(p) => self.one_function(p).unwrap_or(Ask::Open),
                    _ => Ask::Open,
                };
                Some(Ask::Each(name == "all", Box::new(of)))
            }
            // None typed: it holds for all of them.
            "all" => Some(Ask::Open),
            _ => None,
        }
    }

    /// Asks about a text with this name. Conditions on it hold nothing of the locals around it with the same name.
    fn question_of(&self, it: String, e: &Expr) -> Ask {
        let mut inner = super::Out::default();
        let w = Walker { it: Some(it), locals: self.locals.clone(), params: self.params.clone(), uses: self.uses.clone(), changing: self.changing.clone(), set_here: self.set_here.clone(), ..Walker::new(self.n, &mut inner, self.nd, self.m) };
        w.question(e)
    }
}

/// The flags as typed, one of which must be there: `a b` is both.
pub(super) fn words_of(v: Vec<String>) -> Option<Ask> {
    let one = |s: String| Ask::All(s.split_whitespace().map(|w| Ask::Typed(w.to_string())).collect());
    (!v.is_empty()).then(|| Ask::One(v.into_iter().map(one).collect()))
}

/// The texts a condition compares with: `".rs"`, `'/'`, `['/', '.']`. False: something else is among them.
fn texts(e: &Expr, out: &mut Vec<String>) -> bool {
    match e {
        Expr::Lit(l) => match &l.lit {
            Lit::Str(s) => out.push(s.value()),
            Lit::Char(c) => out.push(c.value().to_string()),
            _ => return false,
        },
        Expr::Reference(r) => return texts(&r.expr, out),
        Expr::Array(a) => return a.elems.iter().all(|e| texts(e, out)),
        _ => return false,
    }
    true
}

/// Whether nothing after this block runs once it did.
pub(super) fn leaves(b: &Block) -> bool {
    match b.stmts.last() {
        Some(Stmt::Expr(e, _)) => match e {
            Expr::Return(_) | Expr::Continue(_) | Expr::Break(_) => true,
            Expr::Block(b) => leaves(&b.block),
            Expr::If(i) => i.else_branch.as_ref().is_some_and(|(_, e)| leaves(&i.then_branch) && matches!(&**e, Expr::Block(b) if leaves(&b.block))),
            Expr::Macro(m) => stops(&m.mac),
            Expr::Call(c) => matches!(&*c.func, Expr::Path(p) if names(&p.path).ends_with(&["process".into(), "exit".into()])),
            _ => false,
        },
        Some(Stmt::Macro(m)) => stops(&m.mac),
        _ => false,
    }
}

fn stops(m: &syn::Macro) -> bool {
    m.path.segments.last().is_some_and(|s| ["bail", "panic", "unreachable", "todo", "unimplemented"].iter().any(|n| s.ident == n))
}
