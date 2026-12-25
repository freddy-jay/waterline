//! Walks what a declaration runs and notes what it uses, with the types of its values as far as the source tells them.

mod asks;
mod closures;
mod flow;
mod gates;

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::rc::Rc;
use std::sync::Arc;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Attribute, BinOp, Block, Expr, FnArg, Lit, Macro, Member, Pat, Path, Signature, Stmt, Token, UnOp};

use super::ask::{Ask, Asked, Within, not};
use super::cfg::Cfg;
use super::names::{Found, Miss, Names, Params, Ty};
use super::outside;
use super::read::{Body, What, member, paths_in};
use super::types::{Written, ident, line, names, params};
pub use flow::{Given, Io, Piece, Text, Thing, param};
use flow::{Val, at};
pub use gates::{Arm, join};

/// How sure a use is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Sure {
    /// The source names it.
    Confirmed,
    /// Matched by its name alone, called through a trait, or called by code outside the repo.
    Inferred,
}

impl Sure {
    pub fn word(self) -> &'static str {
        match self {
            Sure::Confirmed => "confirmed",
            Sure::Inferred => "inferred",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    pub from: u32,
    pub to: u32,
    pub line: u32,
    pub sure: Sure,
    /// A `#[cfg]` inside the body, around this use alone.
    pub cfg: Cfg,
}

/// A call on a value whose type is not known, with a name several things have.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Unsure {
    pub from: u32,
    pub name: String,
    pub line: u32,
}

#[derive(Default)]
pub struct Out {
    pub uses: Vec<Use>,
    pub unsure: Vec<Unsure>,
    pub io: Vec<Io>,
    pub given: Vec<Given>,
    pub arms: Vec<Arm>,
    /// The uses of functions in which some depend on what is typed, and what functions that give a `bool` ask.
    pub asked: Vec<Asked>,
    pub gives: Vec<(u32, Ask)>,
    /// What the last line of a function gives back, when it is a text the source tells something of.
    pub texts: Vec<(u32, Text)>,
    /// Texts of one word, and the programs of the repo that code starts, for `proof`.
    pub words: Vec<(u32, String)>,
    pub programs: Vec<(u32, String)>,
}

pub struct Walker<'n> {
    n: &'n Names,
    out: &'n mut Out,
    nd: u32,
    /// The module the code is read in, and its package.
    m: usize,
    params: Params,
    /// Names that a `use` inside the function gives, with the path each stands for.
    uses: HashMap<String, Vec<String>>,
    locals: Vec<HashMap<String, (Ty, Val)>>,
    cfg: Cfg,
    /// What the function gives back, for `?`.
    gives: Ty,
    /// Everything used since the statement began, with what the variables it reads were made from.
    seen: Vec<u32>,
    /// What decides whether this part runs.
    around: Vec<u32>,
    /// What the next names bound hold.
    giving: Val,
    /// Variables that can change.
    changing: HashSet<String>,
    /// In a function inside a function, whose parameters are not those of the declaration.
    nested: bool,
    /// The commands or routes this part runs under, and every use with them.
    under_gate: Rc<Vec<String>>,
    touched: Vec<(u32, Rc<Vec<String>>)>,
    /// It reads the words of the command line itself, so a text compared with one is a command.
    words: bool,
    /// What must be asked for on the command line for this part to run, and every use with it.
    under_ask: Option<Arc<Within>>,
    when_asked: Vec<(u32, Option<Arc<Within>>)>,
    /// The text a condition is about, and the fields of the command line that code here sets itself.
    it: Option<String>,
    set_here: HashSet<String>,
    gives_bool: bool,
    closures: closures::Closures,
}

/// Walks one declaration in one module.
pub fn walk(n: &Names, out: &mut Out, nd: u32, m: usize, body: Option<&Body>) {
    let d = n.decl(nd);
    let (ios, givens) = (out.io.len(), out.given.len());
    let mut w = Walker { params: n.scope(nd, m), ..Walker::new(n, out, nd, m) };
    for (p, at) in &d.mentions {
        for f in w.path(p, *at) {
            // `#[serde(with = "dates")]` runs two functions of the module.
            if let Found::Module(m) = f {
                for n in ["serialize", "deserialize"].iter().filter_map(|f| n.modules[m].decls.get(*f)).flatten() {
                    w.add(*n, *at, Sure::Confirmed);
                }
            }
        }
    }
    for (p, at) in &d.macros {
        w.macro_path(p, *at);
    }
    for (name, at) in &d.derived {
        if let Some(&f) = n.derives.get(name) {
            w.add(f, *at, Sure::Confirmed);
        }
    }
    // The type around it, and the trait it fulfils.
    if d.in_impl.is_some()
        && let Some(Ty::Decl(t, _)) = w.params.get("Self").cloned()
    {
        w.add(t, d.first, Sure::Confirmed);
    }
    for (_, bounds) in &d.generics {
        bounds.iter().for_each(|b| w.written(b, d.first));
    }
    w.written(&d.ty, d.first);
    d.supers.iter().for_each(|b| w.written(b, d.first));
    match body {
        Some(Body::Fn(sig, block)) => {
            w.gives = n.ty(m, &d.ty, &w.params);
            w.function(sig, block.as_deref());
        }
        Some(Body::Value(e)) => {
            w.expr(e);
        }
        Some(Body::Tokens(t)) => w.tokens(t.clone(), d.what == Some(What::Macro)),
        None => {}
    }
    w.drop_called(ios, givens);
    w.arms();
    w.asks();
}

impl<'n> Walker<'n> {
    fn new(n: &'n Names, out: &'n mut Out, nd: u32, m: usize) -> Walker<'n> {
        Walker { n, out, nd, m, params: Params::default(), uses: HashMap::default(), locals: vec![HashMap::default()], cfg: Cfg::Always, gives: Ty::Unknown, seen: Vec::new(), around: Vec::new(), giving: Val::default(), changing: HashSet::default(), nested: false, under_gate: Rc::default(), touched: Vec::new(), words: false, under_ask: None, when_asked: Vec::new(), it: None, set_here: HashSet::default(), gives_bool: false, closures: closures::Closures::default() }
    }
}

impl Walker<'_> {
    fn add(&mut self, to: u32, line: u32, sure: Sure) {
        if to != self.nd {
            self.seen.push(to);
            self.touched.push((to, self.under_gate.clone()));
            self.when_asked.push((to, self.under_ask.clone()));
            self.out.uses.push(Use { from: self.nd, to, line, sure, cfg: self.cfg.clone() });
        }
    }

    /// Every type written here is one it uses.
    fn written(&mut self, w: &Written, at: u32) {
        let mut paths: Vec<Vec<String>> = Vec::new();
        w.each(&mut |p| paths.push(p.to_vec()));
        for p in paths {
            self.path(&p, at);
        }
    }

    /// Notes what a path names, and gives it back.
    /// A path without the short names that a `use` inside the function gives.
    fn whole(&self, p: &[String]) -> Vec<String> {
        match p.first().and_then(|f| self.uses.get(f)) {
            Some(of) => of.iter().chain(&p[1..]).cloned().collect(),
            None => p.to_vec(),
        }
    }

    fn lookup(&self, p: &[String]) -> Vec<Found> {
        if self.uses.is_empty() { self.n.path(self.m, p) } else { self.n.path(self.m, &self.whole(p)) }
    }

    fn path(&mut self, p: &[String], at: u32) -> Vec<Found> {
        let [first, rest @ ..] = p else { return Vec::new() };
        if let Some(t) = self.params.get(first).cloned() {
            if let Ty::Decl(n, _) = &t {
                self.add(*n, at, Sure::Confirmed);
            }
            return match (&t, rest) {
                (Ty::Decl(n, _), [name]) => self.member(*n, name, at),
                (_, [name]) => self.on_type(&t, name, at),
                _ => Vec::new(),
            };
        }
        let mut found = self.lookup(p);
        // A macro is in scope by the order of the text.
        if rest.is_empty()
            && !found.iter().any(|f| !matches!(f, Found::Outside(_)))
            && let Some(m) = self.n.macros(self.n.modules[self.m].krate, first)
        {
            found = vec![Found::Decl(m)];
        }
        let mut out = Vec::new();
        for f in found {
            match f {
                Found::Decl(n) | Found::Variant(n, _) => {
                    self.add(n, at, Sure::Confirmed);
                    out.push(f);
                }
                Found::Member(n, name) => {
                    self.add(n, at, Sure::Confirmed);
                    out.extend(self.member(n, &name, at));
                }
                f => out.push(f),
            }
        }
        out
    }

    /// The name of a macro or an attribute. A function or type of the same name is something else: `test` beside `#[test]`.
    fn macro_path(&mut self, p: &[String], at: u32) {
        let is_macro = |n: u32| {
            let d = self.n.decl(n);
            d.what == Some(What::Macro) || d.is_macro
        };
        let found = self.lookup(p).into_iter().find_map(|f| match f {
            Found::Decl(n) if is_macro(n) => Some(n),
            _ => None,
        });
        // A macro is in scope by the order of the text.
        let near = || if let [name] = p { self.n.macros(self.n.modules[self.m].krate, name) } else { None };
        if let Some(n) = found.or_else(near) {
            self.add(n, at, Sure::Confirmed);
        }
    }

    /// `Type::name` for a declared type, alias or trait.
    fn member(&mut self, n: u32, name: &str, at: u32) -> Vec<Found> {
        let d = self.n.decl(n);
        if d.variants.iter().any(|v| v == name) {
            return vec![Found::Variant(n, name.to_string())];
        }
        let ty = match d.what {
            Some(What::Trait) => Ty::Traits(vec![n]),
            Some(What::Alias) => self.n.ty(self.n.home(n), &d.ty, &Params::default()),
            _ => Ty::Decl(n, Vec::new()),
        };
        self.on_type(&ty, name, at)
    }

    fn on_type(&mut self, ty: &Ty, name: &str, at: u32) -> Vec<Found> {
        let v = self.n.method(ty, name).unwrap_or_default();
        for &(n, sure) in &v {
            self.add(n, at, if sure { Sure::Confirmed } else { Sure::Inferred });
        }
        v.into_iter().map(|(n, _)| Found::Decl(n)).collect()
    }

    fn ty(&mut self, w: &Written, at: u32) -> Ty {
        self.written(w, at);
        self.n.ty(self.m, w, &self.params)
    }

    fn bind(&mut self, name: String, t: Ty) {
        let v = self.giving.clone();
        self.locals.last_mut().unwrap().insert(name, (t, v));
    }

    /// Binds the names of a pattern to the parts of a value that holds `v`.
    fn give(&mut self, p: &Pat, t: Ty, v: Val) {
        let had = std::mem::replace(&mut self.giving, v);
        self.pat(p, t);
        self.giving = had;
    }

    fn local(&self, name: &str) -> Option<&Ty> {
        self.locals.iter().rev().find_map(|s| s.get(name)).map(|(t, _)| t)
    }

    fn scoped<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.locals.push(HashMap::default());
        let t = f(self);
        self.locals.pop();
        t
    }

    /// Walks code under its own `#[cfg]`.
    fn under<T>(&mut self, attrs: &[Attribute], f: impl FnOnce(&mut Self) -> T) -> T {
        if attrs.is_empty() {
            return f(self);
        }
        let around = self.cfg.clone();
        self.cfg = around.clone().and(Cfg::of(attrs));
        let t = f(self);
        self.cfg = around;
        t
    }

    fn function(&mut self, sig: &Signature, block: Option<&Block>) {
        for (i, a) in sig.inputs.iter().enumerate() {
            let v = self.a_param(i, &match a {
                FnArg::Typed(p) => match &*p.pat {
                    Pat::Ident(i) => ident(&i.ident),
                    _ => "value".into(),
                },
                FnArg::Receiver(_) => "self".into(),
            });
            match a {
                FnArg::Receiver(r) => {
                    let t = self.params.get("Self").cloned().unwrap_or_default();
                    self.giving = v;
                    self.bind("self".into(), t);
                    self.giving = Val::default();
                    if r.mutability.is_some() {
                        self.changing.insert("self".into());
                    }
                }
                FnArg::Typed(p) => {
                    let t = self.ty(&Written::of(&p.ty), line(p.span()));
                    if let Pat::Ident(i) = &*p.pat {
                        self.words |= matches!(ident(&i.ident).as_str(), "args" | "argv");
                        if matches!(&*p.ty, syn::Type::Reference(r) if r.mutability.is_some()) {
                            self.changing.insert(ident(&i.ident));
                        }
                    }
                    self.give(&p.pat, t, v);
                }
            }
        }
        // `fn is_rust(target: &str) -> bool` asks about its only text.
        if !self.nested && matches!(&sig.output, syn::ReturnType::Type(_, t) if matches!(&**t, syn::Type::Path(p) if p.path.is_ident("bool"))) {
            let mut texts = sig.inputs.iter().filter_map(|a| match a {
                FnArg::Typed(p) => match &*p.pat {
                    Pat::Ident(i) if matches!(self.local(&ident(&i.ident)), Some(Ty::Outside(t, _)) if t == "str" || t == "String") => Some(ident(&i.ident)),
                    _ => None,
                },
                _ => None,
            });
            self.it = texts.next().filter(|_| texts.next().is_none());
            self.gives_bool = true;
        }
        if let Some(b) = block {
            self.block(b);
        }
    }

    fn block(&mut self, b: &Block) -> Ty {
        let uses = self.uses.clone();
        let t = self.scoped(|w| {
            // Functions and types declared inside are found by name anywhere in the block.
            for s in &b.stmts {
                if let Stmt::Item(i) = s {
                    match i {
                        syn::Item::Fn(f) => {
                            let t = w.n.ty(w.m, &Written::returned(&f.sig.output), &w.params);
                            w.bind(ident(&f.sig.ident), Ty::Function(Box::new(t)));
                        }
                        syn::Item::Use(u) => w.inner_use(&u.tree, Vec::new()),
                        _ => {}
                    }
                }
            }
            let mut last = Ty::Tuple(Vec::new());
            let had = w.under_ask.clone();
            for (i, s) in b.stmts.iter().enumerate() {
                let start = w.seen.len();
                last = match s {
                    Stmt::Local(l) => {
                        w.under(&l.attrs, |w| {
                            let mut v = Val::default();
                            let t = match &l.init {
                                Some(i) if let Expr::Closure(c) = &*i.expr => {
                                    let (t, held) = w.held_closure(c);
                                    v = Val { made: w.kept(start), closure: Some(held), ..Val::default() };
                                    t
                                }
                                Some(i) => {
                                    let t = w.expr(&i.expr);
                                    v = Val { made: w.kept(start), text: Some(w.text(&i.expr)), flag: w.flags(&i.expr), ask: None, closure: None };
                                    let a = w.question(&i.expr);
                                    v.ask = (!a.is_open()).then(|| Rc::new(a));
                                    if let Some((_, e)) = &i.diverge {
                                        w.expr(e);
                                    }
                                    t
                                }
                                None => Ty::Unknown,
                            };
                            w.give(&l.pat, t, v);
                        });
                        Ty::Tuple(Vec::new())
                    }
                    Stmt::Expr(e, semi) => {
                        let t = w.expr(e);
                        // The body of the function itself, not a block inside it.
                        if semi.is_none() && i + 1 == b.stmts.len() && w.locals.len() == 2 && !w.nested {
                            w.tail(e);
                            if w.gives_bool {
                                w.gives_ask(e);
                            }
                        }
                        // `if cli.review { ..; return }`: the rest runs without it.
                        if let Expr::If(f) = e
                            && f.else_branch.is_none()
                            && asks::leaves(&f.then_branch)
                        {
                            w.ask(not(w.question(&f.cond)));
                        }
                        if semi.is_some() { Ty::Tuple(Vec::new()) } else { t }
                    }
                    Stmt::Macro(m) => w.under(&m.attrs, |w| w.mac(&m.mac)),
                    Stmt::Item(i) => {
                        w.item(i);
                        Ty::Tuple(Vec::new())
                    }
                };
                if i + 1 < b.stmts.len() || matches!(s, Stmt::Expr(_, Some(_))) {
                    w.seen.truncate(start);
                }
            }
            w.under_ask = had;
            last
        });
        self.uses = uses;
        t
    }

    /// `use crate::kinds::Kind;` inside a function: the name stands for the path until the block ends.
    fn inner_use(&mut self, t: &syn::UseTree, mut at: Vec<String>) {
        use syn::UseTree::*;
        match t {
            Path(p) => {
                at.push(ident(&p.ident));
                self.inner_use(&p.tree, at);
            }
            Name(n) => {
                if n.ident != "self" {
                    at.push(ident(&n.ident));
                }
                self.alias(at.last().cloned().unwrap_or_default(), &at);
            }
            Rename(r) => {
                at.push(ident(&r.ident));
                self.alias(ident(&r.rename), &at);
            }
            Glob(_) => {
                if let Some(Found::Decl(e)) = self.lookup(&at).first() {
                    for v in &self.n.decl(*e).variants {
                        self.params.insert(v.clone(), Ty::Decl(*e, Vec::new()));
                    }
                }
            }
            Group(g) => g.items.iter().for_each(|t| self.inner_use(t, at.clone())),
        }
    }

    fn alias(&mut self, name: String, path: &[String]) {
        // `use crate::a; use a::b;`
        let path = &self.whole(path);
        self.uses.insert(name.clone(), path.to_vec());
        match self.n.path(self.m, path).first() {
            Some(Found::Decl(n)) if matches!(self.n.decl(*n).what, Some(What::Struct | What::Enum)) => {
                self.params.insert(name, Ty::Decl(*n, Vec::new()));
            }
            Some(Found::Variant(n, _)) => {
                self.params.insert(name, Ty::Decl(*n, Vec::new()));
            }
            Some(Found::Decl(n)) if self.n.decl(*n).what == Some(What::Trait) => {
                self.params.insert(name, Ty::Traits(vec![*n]));
            }
            Some(Found::Decl(n)) => {
                let (n, l) = (*n, self.n.decl(*n));
                let t = if l.what == Some(What::Fn) { Ty::Function(Box::new(self.n.returns(n, &Ty::Unknown))) } else { self.n.ty(self.n.home(n), &l.ty, &Params::default()) };
                self.add(n, self.n.decl(self.nd).first, Sure::Confirmed);
                self.bind(name, t);
            }
            _ => {}
        }
    }

    /// An item inside a function belongs to the function.
    fn item(&mut self, i: &syn::Item) {
        match i {
            syn::Item::Fn(f) => self.scoped(|w| w.nested(&f.sig, Some(&f.block))),
            syn::Item::Impl(i) => {
                let own = self.params.get("Self").cloned();
                let t = self.ty(&Written::of(&i.self_ty), line(i.span()));
                self.params.insert("Self".into(), t);
                if let Some((t, _)) = &i.trait_ {
                    self.path(&names(t), line(t.span()));
                }
                for f in &i.items {
                    if let syn::ImplItem::Fn(f) = f {
                        self.scoped(|w| w.nested(&f.sig, Some(&f.block)));
                    }
                }
                match own {
                    Some(t) => self.params.insert("Self".into(), t),
                    None => self.params.remove("Self"),
                };
            }
            syn::Item::Const(c) => {
                let t = self.ty(&Written::of(&c.ty), line(c.span()));
                self.expr(&c.expr);
                self.bind(ident(&c.ident), t);
            }
            syn::Item::Static(c) => {
                let t = self.ty(&Written::of(&c.ty), line(c.span()));
                self.expr(&c.expr);
                self.bind(ident(&c.ident), t);
            }
            syn::Item::Struct(s) => {
                for f in &s.fields {
                    self.written(&Written::of(&f.ty), line(f.span()));
                }
            }
            _ => {}
        }
    }

    fn nested(&mut self, sig: &Signature, block: Option<&Block>) {
        let around = self.params.clone();
        let inner = params(&sig.generics);
        self.params = self.n.params(self.m, &inner, &around);
        let w = Written::returned(&sig.output);
        let gives = self.ty(&w, line(sig.span()));
        let gives = std::mem::replace(&mut self.gives, gives);
        let nested = std::mem::replace(&mut self.nested, true);
        self.function(sig, block);
        self.nested = nested;
        self.gives = gives;
        self.params = around;
    }

    /// Binds the names of a pattern to the parts of a value.
    fn pat(&mut self, p: &Pat, t: Ty) {
        match p {
            Pat::Ident(i) => {
                let name = ident(&i.ident);
                // A constant or a unit variant looks like a binding.
                if i.subpat.is_none() && name.starts_with(char::is_uppercase) {
                    self.path(&[name], line(i.span()));
                    return;
                }
                if i.mutability.is_some() {
                    self.changing.insert(name.clone());
                }
                if let Some((_, p)) = &i.subpat {
                    self.pat(p, t.clone());
                }
                self.bind(name, t);
            }
            Pat::Type(p) => {
                let t = self.ty(&Written::of(&p.ty), line(p.span()));
                self.pat(&p.pat, t);
            }
            Pat::Reference(r) => self.pat(&r.pat, t),
            Pat::Paren(r) => self.pat(&r.pat, t),
            Pat::Guard(g) => {
                self.pat(&g.pat, t);
                self.expr(&g.guard);
            }
            Pat::Or(o) => o.cases.iter().for_each(|c| self.pat(c, t.clone())),
            Pat::Tuple(v) => {
                (self.giving.text, self.giving.flag) = (None, Vec::new());
                let parts = if let Ty::Tuple(v) = t { v } else { Vec::new() };
                // `(first, .., last)`: what comes after `..` counts from the end.
                let rest = v.elems.iter().position(|e| matches!(e, Pat::Rest(_)));
                let from_end = v.elems.len();
                for (i, e) in v.elems.iter().enumerate() {
                    let at = match rest {
                        Some(r) if i > r => (parts.len() + i).checked_sub(from_end),
                        _ => Some(i),
                    };
                    self.pat(e, at.and_then(|i| parts.get(i)).cloned().unwrap_or_default());
                }
            }
            Pat::Slice(v) => {
                (self.giving.text, self.giving.flag) = (None, Vec::new());
                let one = outside::item(&t);
                for e in &v.elems {
                    match e {
                        // `rest @ ..` is a slice of them.
                        Pat::Ident(i) if i.subpat.is_some() => self.bind(ident(&i.ident), t.clone()),
                        e => self.pat(e, one.clone()),
                    }
                }
            }
            Pat::TupleStruct(s) => {
                let of = self.shape(&s.path, &t);
                for (i, e) in s.elems.iter().enumerate() {
                    let t = match &of {
                        Shape::Repo(t, prefix) => self.n.field(t, &format!("{prefix}{i}")).map(|(_, t)| t).unwrap_or_default(),
                        Shape::Outside(name) => match (name.as_str(), &t) {
                            ("Some" | "Ok", t) => outside::good(t),
                            ("Err", Ty::Outside(_, a)) => a.get(1).cloned().unwrap_or_default(),
                            _ => Ty::Unknown,
                        },
                    };
                    self.pat(e, t);
                }
            }
            Pat::Struct(s) => {
                let of = self.shape(&s.path, &t);
                self.giving.text = None;
                for f in &s.fields {
                    // `Cli { json, .. }`, `Cmd::Import { dry_run }`.
                    if let Shape::Repo(Ty::Decl(n, _), prefix) = &of {
                        let name = format!("{prefix}{}", member(&f.member));
                        self.giving.flag = self.n.decl(*n).typed.iter().filter(|(f, t)| *f == name && !t.is_empty()).map(|(_, t)| t.clone()).collect();
                    }
                    let t = match &of {
                        Shape::Repo(t, prefix) => self.n.field(t, &format!("{prefix}{}", member(&f.member))).map(|(_, t)| t).unwrap_or_default(),
                        _ => Ty::Unknown,
                    };
                    self.pat(&f.pat, t);
                }
            }
            Pat::Path(p) => {
                self.value(p);
            }
            Pat::Const(c) => {
                self.block(&c.block);
            }
            Pat::Macro(m) => {
                self.mac(&m.mac);
            }
            _ => {}
        }
    }

    /// The struct or variant a pattern or a literal names. `on`: the value's type, for its type arguments.
    fn shape(&mut self, p: &Path, on: &Ty) -> Shape {
        let path = names(p);
        let args = match on {
            Ty::Decl(_, a) => a.clone(),
            _ => Vec::new(),
        };
        // `Self { .. }` and `Self(..)`, also `use Kind::*` inside a function.
        if let [one] = &path[..]
            && let Some(Ty::Decl(n, _)) = self.params.get(one).cloned()
        {
            self.add(n, line(p.span()), Sure::Confirmed);
            let variant = self.n.decl(n).variants.contains(one);
            return Shape::Repo(Ty::Decl(n, args), if variant { format!("{one}.") } else { String::new() });
        }
        for f in self.path(&path, line(p.span())) {
            match f {
                Found::Variant(n, v) => return Shape::Repo(Ty::Decl(n, args), format!("{v}.")),
                Found::Decl(n) => match self.n.decl(n).what {
                    Some(What::Struct) => return Shape::Repo(Ty::Decl(n, args), String::new()),
                    Some(What::Alias) => return Shape::Repo(self.n.ty(self.m, &Written::Path(path, Vec::new()), &self.params), String::new()),
                    _ => {}
                },
                Found::Outside(p) => return Shape::Outside(p.last().cloned().unwrap_or_default()),
                _ => {}
            }
        }
        Shape::Outside(String::new())
    }

    /// A path used as a value.
    fn value(&mut self, p: &syn::ExprPath) -> Ty {
        let at = line(p.span());
        let path = names(&p.path);
        if let Some(q) = &p.qself {
            // `<Cart as Show>::show`.
            let on = self.ty(&Written::of(&q.ty), at);
            let Some((name, of)) = path.split_last() else { return Ty::Unknown };
            if !of.is_empty() {
                self.path(of, at);
            }
            let found = self.on_type(&on, name, at);
            if found.is_empty() && !of.is_empty() {
                self.path(&path, at);
            }
            return self.gives_of(found.first(), &on);
        }
        if let [one] = &path[..]
            && let Some((t, v)) = self.locals.iter().rev().find_map(|s| s.get(one))
        {
            let (t, v) = (t.clone(), v.made.clone());
            self.seen.extend(v.iter());
            return t;
        }
        if let Written::Path(_, args) = Written::path(&p.path) {
            args.iter().for_each(|a| self.written(a, at));
        }
        let found = self.path(&path, at);
        // `Cart::new`: what comes before the name is the type it is called on.
        let on = match &path[..] {
            [t, _] if self.params.contains_key(t) => self.params[t].clone(),
            [of @ .., _] if !of.is_empty() => match self.lookup(of).first() {
                Some(Found::Decl(n)) if matches!(self.n.decl(*n).what, Some(What::Struct | What::Enum)) => {
                    let args = if let Written::Path(_, a) = Written::path(&p.path) { a.iter().map(|a| self.n.ty(self.m, a, &self.params)).collect() } else { Vec::new() };
                    Ty::Decl(*n, args)
                }
                _ => Ty::Unknown,
            },
            _ => Ty::Unknown,
        };
        // A module can share its name with a function, and is no value.
        match found.iter().find(|f| !matches!(f, Found::Module(_))) {
            None if path.len() == 1 && self.params.contains_key(&path[0]) => self.params[&path[0]].clone(),
            // `#[derive(Default)]` and clap's `#[derive(Parser)]` write them.
            None if path.len() > 1 && path.last().is_some_and(|n| matches!(n.as_str(), "default" | "parse" | "parse_from")) => Ty::Function(Box::new(on)),
            f => self.gives_of(f, &on),
        }
    }

    /// The value a found name stands for: a function is a `Function` of its result.
    fn gives_of(&mut self, f: Option<&Found>, on: &Ty) -> Ty {
        match f {
            Some(Found::Decl(n)) => {
                let d = self.n.decl(*n);
                match d.what {
                    Some(What::Fn) => Ty::Function(Box::new(self.n.returns(*n, on))),
                    Some(What::Const | What::Static) => self.n.returns(*n, on),
                    // `Meters(3.0)`, and a unit struct as a value.
                    Some(What::Struct) if d.fields.first().is_some_and(|(f, _)| f == "0") => Ty::Function(Box::new(Ty::Decl(*n, Vec::new()))),
                    Some(What::Struct) => Ty::Decl(*n, Vec::new()),
                    _ => Ty::Unknown,
                }
            }
            Some(Found::Variant(n, v)) => {
                let t = Ty::Decl(*n, Vec::new());
                if self.n.decl(*n).fields.iter().any(|(f, _)| f == &format!("{v}.0")) { Ty::Function(Box::new(t)) } else { t }
            }
            Some(Found::Outside(p)) if p.last().is_some_and(|n| n == "None") => Ty::Outside("Option".into(), Vec::new()),
            _ => Ty::Unknown,
        }
    }

    /// A closure's result, with its parameters bound to `takes`.
    fn closure(&mut self, c: &syn::ExprClosure, takes: &[Ty], made: &Rc<Vec<u32>>) -> Ty {
        self.scoped(|w| {
            for (i, p) in c.inputs.iter().enumerate() {
                w.give(p, takes.get(i).cloned().unwrap_or_default(), Val { made: made.clone(), ..Val::default() });
            }
            let written = match &c.output {
                syn::ReturnType::Default => None,
                r => Some(Written::returned(r)),
            };
            let given = w.expr(&c.body);
            written.map_or(given, |t| w.ty(&t, line(c.span())))
        })
    }

    fn method(&mut self, c: &syn::ExprMethodCall) -> Ty {
        let start = self.seen.len();
        let mut parts: Vec<(usize, &Expr)> = vec![(start, &*c.receiver)];
        let on = self.expr(&c.receiver);
        let (name, at) = (ident(&c.method), line(c.method.span()));
        if let Some(t) = &c.turbofish {
            for a in &t.args {
                if let syn::GenericArgument::Type(t) = a {
                    self.written(&Written::of(t), at);
                }
            }
        }
        if matches!(name.as_str(), "push" | "extend" | "insert" | "retain" | "clear" | "take" | "append" | "truncate" | "remove" | "get_or_insert" | "get_or_insert_with")
            && let Expr::Field(f) = &*c.receiver
        {
            self.set_here.insert(member(&f.member));
        }
        let known = self.n.method(&on, &name);
        let mut takes = if known.is_ok() { Vec::new() } else { outside::closure_takes(&on, &name) };
        let (mut made, mut arg) = (None, None);
        let from = if c.args.iter().any(|a| matches!(a, Expr::Closure(_))) { self.kept(start) } else { Rc::default() };
        let routed = self.route(c);
        for (i, a) in c.args.iter().enumerate().filter(|_| !routed) {
            parts.push((self.seen.len(), a));
            let t = match a {
                Expr::Closure(c) => {
                    let t = self.closure(c, &takes, &from);
                    made.get_or_insert(t.clone());
                    t
                }
                a => {
                    let t = self.expr(a);
                    // `.map(Cart::total)`.
                    if let Ty::Function(r) = &t {
                        made.get_or_insert((**r).clone());
                    }
                    t
                }
            };
            if i == 0 {
                // `fold(Need::default(), |all, one| ..)`: the first value of the closure is what it starts from.
                if let ("fold" | "try_fold" | "scan", Some(all)) = (name.as_str(), takes.first_mut()) {
                    all.clone_from(&t);
                }
                arg = Some(t);
            }
        }
        match (name.as_str(), &known) {
            (_, Ok(_)) => {}
            ("open", _) => self.open_call(c, start, at),
            (n, _) if Self::is_ask(n) => self.query(&c.args.iter().collect::<Vec<_>>(), at),
            _ => {}
        }
        let to: Vec<u32> = known.iter().flatten().map(|&(n, _)| n).collect();
        self.called(&to, start, &parts, true);
        match known {
            Ok(v) => {
                for &(n, sure) in &v {
                    self.add(n, at, if sure { Sure::Confirmed } else { Sure::Inferred });
                }
                v.first().map(|&(n, _)| self.n.returns(n, &on)).unwrap_or_default()
            }
            Err(Miss::Outside) => {
                if name == "collect"
                    && let Some(syn::GenericArgument::Type(t)) = c.turbofish.as_ref().and_then(|t| t.args.first())
                {
                    return self.collected(&Written::of(t), &outside::item(&on));
                }
                outside::method(&on, &name, made.as_ref(), arg.as_ref())
            }
            Err(Miss::Unknown) => self.by_name(&name, at).unwrap_or_else(|| outside::method(&on, &name, made.as_ref(), arg.as_ref())),
        }
    }

    /// `collect::<Vec<_>>()`: the `_` is what the iterator gives.
    fn collected(&mut self, w: &Written, item: &Ty) -> Ty {
        match self.n.ty(self.m, w, &self.params) {
            Ty::Outside(n, a) => {
                let a = match (&a[..], item) {
                    ([Ty::Unknown], t) => vec![t.clone()],
                    ([k, v], Ty::Tuple(t)) if t.len() == 2 => [k, v].iter().zip(t).map(|(a, t)| if **a == Ty::Unknown { t.clone() } else { (*a).clone() }).collect(),
                    ([Ty::Outside(i, b)], t) if b[..] == [Ty::Unknown] => vec![Ty::Outside(i.clone(), vec![outside::good(t)])],
                    _ => a,
                };
                Ty::Outside(n, a)
            }
            t => t,
        }
    }

    /// A method on a value of unknown type: every method of that name the package can see, when they are few.
    fn by_name(&mut self, name: &str, at: u32) -> Option<Ty> {
        let here = self.n.modules[self.m].krate;
        let krate = &self.n.crates[here];
        let sees = &self.n.sees[krate.package];
        let all: Vec<u32> = self.n.methods.get(name)?.iter().copied().filter(|&n| {
            self.n.of_file[self.n.node_file[n as usize] as usize].iter().any(|&m| {
                let k = &self.n.crates[self.n.modules[m].krate];
                // Its own crate, or a library: no other crate can use what a program or a test holds.
                self.n.modules[m].krate == here || k.lib && sees.contains(&k.package)
            })
        }).collect();
        if all.is_empty() {
            return None;
        }
        if outside::COMMON.contains(&name) || all.len() > 12 {
            self.out.unsure.push(Unsure { from: self.nd, name: name.to_string(), line: at });
            return None;
        }
        for &n in &all {
            self.add(n, at, Sure::Inferred);
        }
        match all[..] {
            [n] => Some(self.n.returns(n, &Ty::Unknown)),
            _ => Some(Ty::Unknown),
        }
    }

    /// An operator on a type of the repo runs the function that defines it.
    fn operator(&mut self, on: &Ty, name: &str, at: u32) -> Ty {
        if !matches!(on, Ty::Decl(..)) {
            return if *on == Ty::Unknown { Ty::Unknown } else { Ty::Other };
        }
        match self.on_type(on, name, at).first() {
            Some(Found::Decl(n)) => {
                let t = self.n.returns(*n, on);
                // `type Output = Self` is written `Self::Output`.
                if t == Ty::Unknown { on.clone() } else { t }
            }
            _ => Ty::Other,
        }
    }

    fn all<'e>(&mut self, v: impl IntoIterator<Item = &'e Expr>) -> Vec<Ty> {
        v.into_iter().map(|e| self.expr(e)).collect()
    }

    fn call(&mut self, c: &syn::ExprCall) -> Ty {
        // The function first: it tells what a closure given to it takes only for the standard ones, which are methods.
        let start = self.seen.len();
        let f = self.expr(&c.func);
        // The last thing the path names is what runs.
        let named = matches!(&*c.func, Expr::Path(p) if p.path.get_ident().is_none_or(|i| self.local(&ident(i)).is_none()));
        let to: Vec<u32> = if named && matches!(f, Ty::Function(_)) { self.seen[start..].last().copied().into_iter().filter(|&n| param(n).is_none() && (n as usize) < self.n.node_file.len()).collect() } else { Vec::new() };
        let mut parts: Vec<(usize, &Expr)> = Vec::new();
        let args: Vec<Ty> = c.args.iter().map(|a| {
            parts.push((self.seen.len(), a));
            match a {
                Expr::Closure(c) => Ty::Function(Box::new(self.closure(c, &[], &Rc::default()))),
                a => self.expr(a),
            }
        }).collect();
        if to.is_empty()
            && let Expr::Path(p) = &*c.func
            && let Some(Found::Outside(o)) = self.lookup(&names(&p.path)).first()
        {
            let given: Vec<&Expr> = c.args.iter().collect();
            self.words |= matches!(&o[..], [.., a, b] if a == "env" && (b == "args" || b == "args_os"));
            self.starts(o.last().map_or("", String::as_str), &given);
            self.file_call(o, start, &given, at(c));
            if o.last().is_some_and(|n| Self::is_ask(n)) {
                self.query(&given, at(c));
            }
        }
        self.called(&to, start, &parts, false);
        self.call_held(&c.func, &c.args.iter().collect::<Vec<_>>(), start, c.paren_token.span.open());
        match f {
            Ty::Function(t) => *t,
            _ => {
                let Expr::Path(p) = &*c.func else { return Ty::Unknown };
                let path = names(&p.path);
                if self.local(&path[0]).is_some() && path.len() == 1 {
                    return Ty::Unknown;
                }
                match self.lookup(&path).first() {
                    Some(Found::Outside(o)) => {
                        let written = if let Written::Path(_, a) = Written::path(&p.path) { a.iter().map(|a| self.n.ty(self.m, a, &self.params)).collect() } else { Vec::new() };
                        outside::function(o, written, args.first())
                    }
                    _ => Ty::Unknown,
                }
            }
        }
    }

    fn expr(&mut self, e: &Expr) -> Ty {
        let none = || Ty::Tuple(Vec::new());
        match e {
            Expr::Path(p) => self.value(p),
            Expr::MethodCall(c) => self.under(&c.attrs, |w| w.method(c)),
            Expr::Call(c) => self.under(&c.attrs, |w| w.call(c)),
            Expr::Field(f) => {
                let on = self.expr(&f.base);
                if let (Ty::Tuple(v), Member::Unnamed(i)) = (&on, &f.member) {
                    return v.get(i.index as usize).cloned().unwrap_or_default();
                }
                match self.n.field(&on, &member(&f.member)) {
                    Some((n, t)) => {
                        self.add(n, line(f.span()), Sure::Confirmed);
                        t
                    }
                    None => Ty::Unknown,
                }
            }
            Expr::Reference(r) => self.expr(&r.expr),
            Expr::RawAddr(r) => self.expr(&r.expr),
            Expr::Paren(p) => self.expr(&p.expr),
            Expr::Group(p) => self.expr(&p.expr),
            Expr::Lit(l) => match &l.lit {
                Lit::Str(s) => {
                    self.literal(&s.value(), at(l));
                    Ty::Outside("str".into(), Vec::new())
                }
                _ => Ty::Other,
            },
            Expr::Struct(s) => {
                let of = self.shape(&s.path, &Ty::Unknown);
                for f in &s.fields {
                    self.under(&f.attrs, |w| w.expr(&f.expr));
                }
                if let Some(r) = &s.rest {
                    self.expr(r);
                }
                match of {
                    Shape::Repo(t, _) => t,
                    Shape::Outside(n) => Ty::Outside(n, Vec::new()),
                }
            }
            Expr::Block(b) => self.under(&b.attrs, |w| w.block(&b.block)),
            Expr::Unsafe(b) => self.block(&b.block),
            Expr::Const(b) => self.block(&b.block),
            // Awaiting gives the value: an async function is already read as what it gives.
            Expr::Async(b) => self.scoped(|w| {
                let gives = std::mem::take(&mut w.gives);
                let t = w.block(&b.block);
                w.gives = gives;
                t
            }),
            Expr::Await(a) => match self.expr(&a.base) {
                Ty::Outside(n, a) if n == "Pin" || n == "JoinHandle" => a.into_iter().next().unwrap_or_default(),
                t => t,
            },
            Expr::If(i) => self.scoped(|w| {
                let start = w.seen.len();
                // Before the condition binds its names.
                let (yes, no) = (w.flags(&i.cond), w.otherwise(&i.cond));
                let ask = w.question(&i.cond);
                w.expr(&i.cond);
                let on = w.made(start);
                let t = w.when(&on, |w| w.gate(yes, |w| w.asked(ask.clone(), |w| w.block(&i.then_branch))));
                let other = i.else_branch.as_ref().map(|(_, e)| w.when(&on, |w| w.gate(no, |w| w.asked(not(ask), |w| w.expr(e)))));
                if known(&t) { t } else { other.unwrap_or_default() }
            }),
            Expr::Let(l) => {
                let start = self.seen.len();
                let t = self.expr(&l.expr);
                let v = Val { made: self.kept(start), text: Some(self.text(&l.expr)), flag: self.flags(&l.expr), ask: None, closure: None };
                self.give(&l.pat, t, v);
                Ty::Other
            }
            Expr::Match(m) => {
                let start = self.seen.len();
                let on = self.expr(&m.expr);
                let v = Val { made: self.kept(start), text: Some(self.text(&m.expr)), flag: self.flags(&m.expr), ask: None, closure: None };
                let made = self.made(start);
                let mut out = Ty::Unknown;
                for a in &m.arms {
                    let mut command = self.arm(&a.pat);
                    if !command.is_empty() || gates::sets(&a.pat) {
                        command = gates::join(&v.flag, command);
                    }
                    let t = self.under(&a.attrs, |w| {
                        w.scoped(|w| {
                            w.give(&a.pat, on.clone(), v.clone());
                            let ask = asks::words_of(command.clone()).unwrap_or(Ask::Open);
                            w.when(&made, |w| w.gate(command, |w| w.asked(ask, |w| w.expr(&a.body))))
                        })
                    });
                    if !known(&out) {
                        out = t;
                    }
                }
                out
            }
            Expr::ForLoop(f) => self.scoped(|w| {
                let start = w.seen.len();
                let on = w.expr(&f.expr);
                let made = w.kept(start);
                w.give(&f.pat, outside::item(&on), Val { made, ..Val::default() });
                let on = w.made(start);
                w.when(&on, |w| w.block(&f.body));
                none()
            }),
            Expr::While(l) => self.scoped(|w| {
                let start = w.seen.len();
                w.expr(&l.cond);
                let on = w.made(start);
                w.when(&on, |w| w.block(&l.body));
                none()
            }),
            Expr::Loop(l) => {
                self.block(&l.body);
                Ty::Unknown
            }
            Expr::Closure(c) => {
                let t = self.closure(c, &[], &Rc::default());
                Ty::Function(Box::new(t))
            }
            Expr::Try(t) => {
                let on = self.expr(&t.expr);
                // The error goes through `From` of what the function gives back.
                if let Ty::Outside(_, a) = &self.gives
                    && let Some(e @ Ty::Decl(..)) = a.get(1).cloned()
                    && !matches!(&on, Ty::Outside(_, b) if b.get(1) == Some(&e))
                    && let Ok(v) = self.n.method(&e, "from")
                {
                    v.iter().for_each(|&(n, _)| self.add(n, line(t.span()), Sure::Inferred));
                }
                outside::good(&on)
            }
            Expr::Index(i) => {
                let on = self.expr(&i.expr);
                self.expr(&i.index);
                match &on {
                    Ty::Decl(..) => self.operator(&on, "index", line(i.span())),
                    // A slice of it is the same kind of thing.
                    _ if matches!(&*i.index, Expr::Range(_)) => on,
                    _ => outside::index(&on),
                }
            }
            Expr::Binary(b) => {
                let on = self.expr(&b.left);
                match b.op {
                    // The right side runs only after this answer of the left.
                    BinOp::And(_) => self.asked(self.question(&b.left), |w| w.expr(&b.right)),
                    BinOp::Or(_) => self.asked(not(self.question(&b.left)), |w| w.expr(&b.right)),
                    _ => self.expr(&b.right),
                };
                let at = line(b.span());
                let name = match b.op {
                    BinOp::Add(_) => "add",
                    BinOp::Sub(_) => "sub",
                    BinOp::Mul(_) => "mul",
                    BinOp::Div(_) => "div",
                    BinOp::Rem(_) => "rem",
                    BinOp::BitAnd(_) => "bitand",
                    BinOp::BitOr(_) => "bitor",
                    BinOp::BitXor(_) => "bitxor",
                    BinOp::Shl(_) => "shl",
                    BinOp::Shr(_) => "shr",
                    BinOp::AddAssign(_) => "add_assign",
                    BinOp::SubAssign(_) => "sub_assign",
                    BinOp::MulAssign(_) => "mul_assign",
                    BinOp::DivAssign(_) => "div_assign",
                    BinOp::Eq(_) | BinOp::Ne(_) => "eq",
                    BinOp::Lt(_) | BinOp::Le(_) | BinOp::Gt(_) | BinOp::Ge(_) => "partial_cmp",
                    _ => return Ty::Other,
                };
                self.operator(&on, name, at)
            }
            Expr::Unary(u) => {
                let on = self.expr(&u.expr);
                match u.op {
                    UnOp::Neg(_) => self.operator(&on, "neg", line(u.span())),
                    UnOp::Not(_) => self.operator(&on, "not", line(u.span())),
                    _ => on,
                }
            }
            Expr::Cast(c) => {
                self.expr(&c.expr);
                self.ty(&Written::of(&c.ty), line(c.span()))
            }
            Expr::Tuple(t) => {
                let v = self.all(&t.elems);
                Ty::Tuple(v)
            }
            Expr::Array(a) => {
                let v = self.all(&a.elems);
                Ty::Outside("Vec".into(), vec![v.into_iter().find(known).unwrap_or_default()])
            }
            Expr::Repeat(r) => {
                let t = self.expr(&r.expr);
                self.expr(&r.len);
                Ty::Outside("Vec".into(), vec![t])
            }
            Expr::Assign(a) => {
                self.under(&a.attrs, |w| {
                    let start = w.seen.len();
                    let t = w.expr(&a.right);
                    let v = Val { made: w.kept(start), text: Some(w.text(&a.right)), flag: Vec::new(), ask: None, closure: None };
                    let had = w.expr(&a.left);
                    w.assigned(&a.left, &v);
                    // `let x; x = Cart::new();`
                    if let (Expr::Path(p), false) = (&*a.left, known(&had))
                        && let Some(i) = p.path.get_ident()
                        && w.local(&ident(i)).is_some()
                    {
                        w.bind(ident(i), t);
                    }
                });
                none()
            }
            Expr::Return(r) => {
                let start = self.seen.len();
                if let Some(e) = &r.expr {
                    self.expr(e);
                }
                // Nothing that comes after is made from it.
                self.seen.truncate(start);
                Ty::Unknown
            }
            Expr::Break(b) => {
                let start = self.seen.len();
                if let Some(e) = &b.expr {
                    self.expr(e);
                }
                // Nothing that comes after is made from it.
                self.seen.truncate(start);
                Ty::Unknown
            }
            Expr::Yield(y) => {
                if let Some(e) = &y.expr {
                    self.expr(e);
                }
                Ty::Unknown
            }
            Expr::Range(r) => {
                let a = r.start.as_ref().map(|e| self.expr(e));
                let b = r.end.as_ref().map(|e| self.expr(e));
                Ty::Outside("Iterator".into(), vec![a.or(b).unwrap_or_default()])
            }
            Expr::Macro(m) => self.under(&m.attrs, |w| w.mac(&m.mac)),
            Expr::TryBlock(t) => self.block(&t.block),
            _ => Ty::Unknown,
        }
    }

    fn mac(&mut self, m: &Macro) -> Ty {
        let at = line(m.path.span());
        let path = names(&m.path);
        let name = path.last().cloned().unwrap_or_default();
        self.macro_path(&path, at);
        if let Ok(args) = m.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) {
            let start = self.seen.len();
            let v = self.all(&args);
            for a in args.iter().take(3) {
                if let Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. }) = a {
                    self.format_names(&s.value(), at);
                }
            }
            if matches!(name.as_str(), "include_str" | "include_bytes") {
                self.include(&args, m.path.span());
            } else if name.starts_with("cargo_bin") {
                self.starts(&name, &args.iter().collect::<Vec<_>>());
            } else if Self::is_ask(&name) {
                self.query(&args.iter().collect::<Vec<_>>(), at);
            }
            self.called(&[], start, &args.iter().map(|a| (start, a)).collect::<Vec<_>>(), false);
            return match name.as_str() {
                "vec" => Ty::Outside("Vec".into(), vec![v.into_iter().find(known).unwrap_or_default()]),
                "format" | "concat" | "stringify" | "include_str" | "env" => Ty::Outside("String".into(), Vec::new()),
                "dbg" => v.into_iter().next().unwrap_or_default(),
                "matches" => Ty::Other,
                _ => Ty::Unknown,
            };
        }
        self.tokens(m.tokens.clone(), false);
        match name.as_str() {
            "matches" => Ty::Other,
            "vec" => {
                // `vec![Cart::new(); 3]`.
                let Ok(r) = syn::parse2::<syn::ExprRepeat>(TokenStream::from(TokenTree::Group(proc_macro2::Group::new(Delimiter::Bracket, m.tokens.clone())))) else { return Ty::Unknown };
                let t = self.expr(&r.expr);
                Ty::Outside("Vec".into(), vec![t])
            }
            _ => Ty::Unknown,
        }
    }

    /// The tokens of a macro that are no plain arguments: `json!({ "total": cart.total() })`, `select! { .. }`. Reads
    /// each part that is code as code, and the names in the rest. `definition`: the body of a `macro_rules!`, whose
    /// `$name` parts say nothing, so its calls are only names.
    fn tokens(&mut self, t: TokenStream, definition: bool) {
        if !definition {
            // Between commas, semicolons, `=>` and a single `:` or `=`: each part that parses is an expression.
            let mut part: Vec<TokenTree> = Vec::new();
            let mut parts = Vec::new();
            let mut tokens = t.into_iter().peekable();
            while let Some(t) = tokens.next() {
                let stop = match &t {
                    TokenTree::Punct(p) => match p.as_char() {
                        ',' | ';' => true,
                        '=' | ':' | '<' | '>' | '!' | '+' | '-' | '&' | '|' if p.spacing() == proc_macro2::Spacing::Joint => {
                            let next = tokens.next();
                            let arrow = p.as_char() == '=' && matches!(&next, Some(TokenTree::Punct(n)) if n.as_char() == '>');
                            if !arrow {
                                part.push(t.clone());
                                part.extend(next);
                                continue;
                            }
                            true
                        }
                        ':' | '=' => true,
                        _ => false,
                    },
                    _ => false,
                };
                if stop {
                    parts.push(std::mem::take(&mut part));
                } else {
                    part.push(t);
                }
            }
            parts.push(part);
            for p in parts.into_iter().filter(|p| !p.is_empty()) {
                let s: TokenStream = p.iter().cloned().collect();
                if let Ok(e) = syn::parse2::<Expr>(s) {
                    self.expr(&e);
                    continue;
                }
                for t in p {
                    match t {
                        TokenTree::Group(g) => self.tokens(g.stream(), false),
                        TokenTree::Ident(_) => {
                            for (p, at) in paths_in(TokenStream::from(t), false) {
                                self.name(&p, at);
                            }
                        }
                        _ => {}
                    }
                }
            }
            return;
        }
        for (p, at) in paths_in(t, false) {
            self.name(&p, at);
        }
    }

    fn name(&mut self, p: &[String], at: u32) {
        if p.len() == 1 && self.local(&p[0]).is_some() {
            return;
        }
        self.path(p, at);
    }
}

enum Shape {
    /// The type and the prefix of its fields: empty, or `Variant.`.
    Repo(Ty, String),
    Outside(String),
}

fn known(t: &Ty) -> bool {
    match t {
        Ty::Unknown => false,
        Ty::Tuple(v) => !v.is_empty(),
        Ty::Outside(n, a) => !(a.is_empty() && matches!(n.as_str(), "Option" | "Vec")),
        _ => true,
    }
}
