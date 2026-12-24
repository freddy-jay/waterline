//! Which command or route runs a part of a function: the arm of a `match` on a subcommand, an `if` on a flag, the
//! handler given to `.route("/cart", get(show))`.

use std::rc::Rc;

use syn::{BinOp, Expr, ExprMethodCall, Lit, Pat, UnOp};

use super::super::names::{Found, Ty};
use super::super::read::{VERBS, What, member};
use super::super::types::{ident, names};
use super::Walker;

/// A use, with the command or route it is under. Empty: under none. Kept for functions that have one.
#[derive(Debug, Clone)]
pub struct Arm {
    pub from: u32,
    pub to: u32,
    pub under: String,
}

impl Walker<'_> {
    /// Runs `f` under each of `more`, inside what is around it: `remote` and `add` make `remote add`.
    pub(super) fn gate<T>(&mut self, more: Vec<String>, f: impl FnOnce(&mut Self) -> T) -> T {
        if more.is_empty() {
            return f(self);
        }
        let had = self.under_gate.clone();
        self.under_gate = Rc::new(if had.is_empty() { more } else { had.iter().flat_map(|a| more.iter().map(move |b| format!("{a} {b}"))).take(16).collect() });
        let t = f(self);
        self.under_gate = had;
        t
    }

    /// Notes each use with what it is under, when the function has any such part.
    pub(super) fn arms(&mut self) {
        if self.touched.iter().all(|(_, g)| g.is_empty()) {
            return;
        }
        let mut v: Vec<(u32, String)> = Vec::new();
        for (to, g) in std::mem::take(&mut self.touched) {
            if g.is_empty() {
                v.push((to, String::new()));
            }
            v.extend(g.iter().map(|u| (to, u.clone())));
        }
        v.sort();
        v.dedup();
        self.out.arms.extend(v.into_iter().map(|(to, under)| Arm { from: self.nd, to, under }));
    }

    /// The type of a plain value, without noting a use.
    pub(super) fn peek(&self, e: &Expr) -> Ty {
        match e {
            Expr::Path(p) => p.path.get_ident().and_then(|i| self.local(&ident(i)).cloned()).unwrap_or_default(),
            Expr::Field(f) => self.n.field(&self.peek(&f.base), &member(&f.member)).map(|(_, t)| t).unwrap_or_default(),
            Expr::Reference(r) => self.peek(&r.expr),
            Expr::Paren(p) => self.peek(&p.expr),
            _ => Ty::Unknown,
        }
    }

    /// What the person types for a field of a clap struct or a variant of a clap enum.
    fn typed(&self, n: u32, name: &str) -> Option<String> {
        self.n.decl(n).typed.iter().find(|(f, t)| f == name && !t.is_empty()).map(|(_, t)| t.clone())
    }

    /// The flags that must be given for a condition to be true. Empty: it depends on something else.
    pub(super) fn flags(&self, e: &Expr) -> Vec<String> {
        match e {
            Expr::Field(f) => match self.peek(&f.base) {
                Ty::Decl(n, _) => self.typed(n, &member(&f.member)).into_iter().collect(),
                _ => Vec::new(),
            },
            Expr::Path(p) => p.path.get_ident().and_then(|i| self.local_val(&ident(i))).map(|v| v.flag).unwrap_or_default(),
            Expr::Reference(r) => self.flags(&r.expr),
            Expr::Paren(p) => self.flags(&p.expr),
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => self.flags(&u.expr),
            Expr::Let(l) => {
                let on = self.flags(&l.expr);
                match self.arm(&l.pat) {
                    v if !v.is_empty() => join(&on, v),
                    _ if sets(&l.pat) => on,
                    _ => Vec::new(),
                }
            }
            Expr::MethodCall(c) => {
                let name = ident(&c.method);
                if self.words && matches!(name.as_str(), "any" | "contains") {
                    let mut v = Vec::new();
                    c.args.iter().for_each(|a| dashes(a, &mut v));
                    return v;
                }
                match name.as_str() {
                    "is_none" | "is_empty" | "is_none_or" => Vec::new(),
                    _ => self.flags(&c.receiver),
                }
            }
            Expr::Binary(b) => match b.op {
                BinOp::And(_) => join(&self.flags(&b.left), self.flags(&b.right)),
                BinOp::Or(_) => {
                    let (mut a, b) = (self.flags(&b.left), self.flags(&b.right));
                    if a.is_empty() || b.is_empty() {
                        return Vec::new();
                    }
                    a.extend(b);
                    a
                }
                BinOp::Eq(_) if self.words => match (&*b.left, &*b.right) {
                    (Expr::Lit(l), _) | (_, Expr::Lit(l)) => word(&l.lit).into_iter().collect(),
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// The flags that must be missing for the other branch: `if !cli.json { .. } else { .. }`.
    pub(super) fn otherwise(&self, e: &Expr) -> Vec<String> {
        match e {
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => self.flags(&u.expr),
            Expr::MethodCall(c) if c.method == "is_none" || c.method == "is_empty" => self.flags(&c.receiver),
            _ => Vec::new(),
        }
    }

    /// The command a pattern stands for: `Some(Cmd::Import { .. })`, `Some("import")`.
    pub(super) fn arm(&self, p: &Pat) -> Vec<String> {
        match p {
            Pat::Lit(l) if self.words => word(&l.lit).into_iter().collect(),
            Pat::Path(p) => self.variant(&names(&p.path)),
            Pat::Ident(i) => match &i.subpat {
                Some((_, p)) => self.arm(p),
                None => self.variant(&[ident(&i.ident)]),
            },
            Pat::Struct(s) => self.variant(&names(&s.path)),
            Pat::TupleStruct(s) => {
                let own = self.variant(&names(&s.path));
                let inner: Vec<String> = s.elems.iter().flat_map(|e| self.arm(e)).collect();
                if inner.is_empty() { own } else { join(&own, inner) }
            }
            Pat::Tuple(t) => t.elems.iter().map(|e| self.arm(e)).fold(Vec::new(), |a, b| join(&a, b)),
            Pat::Slice(t) => t.elems.iter().map(|e| self.arm(e)).fold(Vec::new(), |a, b| join(&a, b)),
            Pat::Reference(r) => self.arm(&r.pat),
            Pat::Paren(r) => self.arm(&r.pat),
            Pat::Guard(g) => self.arm(&g.pat),
            // One case that is no command makes the arm run without one.
            Pat::Or(o) => {
                let v: Vec<Vec<String>> = o.cases.iter().map(|c| self.arm(c)).collect();
                if v.iter().any(Vec::is_empty) { Vec::new() } else { v.concat() }
            }
            _ => Vec::new(),
        }
    }

    fn variant(&self, path: &[String]) -> Vec<String> {
        let Some(name) = path.last() else { return Vec::new() };
        let of = match path {
            [one] | [one, _] if self.params.contains_key(one) => match &self.params[one] {
                Ty::Decl(n, _) => Some(*n),
                _ => None,
            },
            _ => self.n.path(self.m, path).iter().find_map(|f| match f {
                Found::Variant(n, _) => Some(*n),
                _ => None,
            }),
        };
        of.filter(|&n| self.n.decl(n).what == Some(What::Enum)).and_then(|n| self.typed(n, name)).into_iter().collect()
    }

    /// `.route("/cart", get(show).post(add))`: walks the handlers, each under its method and path. False: another call.
    pub(super) fn route(&mut self, c: &ExprMethodCall) -> bool {
        let (true, Some(Expr::Lit(l)), Some(h)) = (c.method == "route" && c.args.len() == 2, c.args.first(), c.args.get(1)) else { return false };
        let Lit::Str(path) = &l.lit else { return false };
        self.handlers(h, &path.value());
        true
    }

    /// The method that the handlers after it answer.
    fn handlers(&mut self, e: &Expr, path: &str) -> String {
        let verb = |n: &str| VERBS.contains(&n).then(|| n.to_uppercase());
        match e {
            Expr::MethodCall(c) => {
                let before = self.handlers(&c.receiver, path);
                let v = verb(&ident(&c.method)).unwrap_or(before);
                self.gate(vec![format!("{v} {path}")], |w| {
                    c.args.iter().for_each(|a| {
                        w.expr(a);
                    });
                });
                v
            }
            Expr::Call(c) => {
                let v = match &*c.func {
                    Expr::Path(p) => names(&p.path).last().and_then(|n| verb(n)),
                    _ => None,
                }.unwrap_or_else(|| "ANY".into());
                self.expr(&c.func);
                self.gate(vec![format!("{v} {path}")], |w| {
                    c.args.iter().for_each(|a| {
                        w.expr(a);
                    });
                });
                v
            }
            e => {
                self.gate(vec![format!("ANY {path}")], |w| w.expr(e));
                "ANY".into()
            }
        }
    }
}

pub(super) fn join(a: &[String], b: Vec<String>) -> Vec<String> {
    match (a, &b[..]) {
        ([], _) => b,
        (_, []) => a.to_vec(),
        _ => a.iter().flat_map(|a| b.iter().map(move |b| format!("{a} {b}"))).collect(),
    }
}

/// A pattern that only a value that is there matches: `Some(path)`.
pub(super) fn sets(p: &Pat) -> bool {
    match p {
        Pat::TupleStruct(s) => s.path.segments.last().is_some_and(|s| s.ident == "Some" || s.ident == "Ok"),
        Pat::Lit(l) => matches!(&l.lit, Lit::Bool(b) if b.value),
        Pat::Reference(r) => sets(&r.pat),
        _ => false,
    }
}

fn word(l: &Lit) -> Option<String> {
    match l {
        Lit::Str(s) => Some(s.value()).filter(|s| !s.is_empty() && !s.contains(char::is_whitespace)),
        _ => None,
    }
}

/// The flags written in an expression: `|a| a == "--json"`.
fn dashes(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Lit(l) => out.extend(word(&l.lit).filter(|w| w.starts_with('-'))),
        Expr::Closure(c) => dashes(&c.body, out),
        Expr::Reference(r) => dashes(&r.expr, out),
        Expr::Unary(r) => dashes(&r.expr, out),
        Expr::MethodCall(c) => dashes(&c.receiver, out),
        Expr::Binary(b) => {
            dashes(&b.left, out);
            dashes(&b.right, out);
        }
        _ => {}
    }
}
