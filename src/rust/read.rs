//! One Rust file in, its items, modules and imports out, and the bodies that `body` walks once every file is read.

use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::spanned::Spanned;
use syn::{Attribute, Block, Expr, Fields, ImplItem, Item, Member, Meta, Signature, TraitItem, UseTree, Visibility};

use super::cfg::Cfg;
use super::types::{Written, bounds, ident, line, names, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Fn,
    Struct,
    Enum,
    Trait,
    Alias,
    Const,
    Static,
    Macro,
    /// Code a macro makes at the top level of a file, not followed.
    Made,
}

impl What {
    pub fn word(self) -> &'static str {
        match self {
            What::Fn => "fn",
            What::Struct => "struct",
            What::Enum => "enum",
            What::Trait => "trait",
            What::Alias => "type",
            What::Const => "const",
            What::Static => "static",
            What::Macro => "macro",
            What::Made => "macro call",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Decl {
    pub what: Option<What>,
    /// The inline modules around it in the file.
    pub within: Vec<String>,
    pub name: String,
    /// As shown and as asked for: `tests::rounds`, `Cart::total`, `<Cart as Show>::show`.
    pub path: String,
    pub first: u32,
    pub cfg: Cfg,
    pub public: bool,
    /// Has a test attribute: `cargo test` runs it.
    pub test: bool,
    pub ignored: bool,
    /// The first name given to a macro at the top level: of the test it writes, when it writes one.
    pub makes: Option<String>,
    /// The `impl` it is in, an index in `Source::impls`, or the trait, an index in `Source::decls`.
    pub in_impl: Option<usize>,
    pub in_trait: Option<usize>,
    pub generics: Vec<(String, Vec<Written>)>,
    /// A function's result, a constant's or alias's type.
    pub ty: Written,
    pub has_self: bool,
    /// A trait function with a body.
    pub default: bool,
    /// Named or numbered fields of a struct; of an enum, those of every variant as `Variant.field`.
    pub fields: Vec<(String, Written)>,
    pub variants: Vec<String>,
    /// The traits a trait builds on.
    pub supers: Vec<Written>,
    /// Paths its attributes and derives name, and the types outside its body, each with a line.
    pub mentions: Vec<(Vec<String>, u32)>,
    /// The macros it calls by name: its attributes, and `name!` for code that a macro makes. A function can share the name:
    /// `#[test]` below `use crate::audit::test`.
    pub macros: Vec<(Vec<String>, u32)>,
    /// A `#[proc_macro]` or `#[proc_macro_attribute]` function, which is called as a macro.
    pub is_macro: bool,
    /// The names in `#[derive(..)]`: macros, which can share a name with a type here.
    pub derived: Vec<(String, u32)>,
    /// The derive a `#[proc_macro_derive(Name)]` function makes.
    pub derives: Option<String>,
    /// Of a clap struct or enum: the field or variant, and what the person types for it (`--dry-run`, `<FILE>`, `sync`).
    pub typed: Vec<(String, String)>,
    /// `#[get("/cart")]` on a handler: `GET /cart`.
    pub route: Option<String>,
    /// The text a constant holds.
    pub text: Option<String>,
    /// Its code without comments and layout, when `read` is asked to keep it: two versions with the same text run the same.
    pub code: String,
}

#[derive(Debug, Clone)]
pub struct Impl {
    pub within: Vec<String>,
    pub generics: Vec<(String, Vec<Written>)>,
    pub of: Written,
    pub for_trait: Option<Vec<String>>,
    /// Its associated types: `type Target = X;`.
    pub types: Vec<(String, Written)>,
}

#[derive(Debug, Clone)]
pub struct Module {
    pub within: Vec<String>,
    pub name: String,
    pub cfg: Cfg,
    /// `#[path = "..."]`.
    pub path: Option<String>,
    pub inline: bool,
    pub public: bool,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub within: Vec<String>,
    pub path: Vec<String>,
    /// None: everything in it (`*`).
    pub name: Option<String>,
    pub public: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Source {
    pub decls: Vec<Decl>,
    pub impls: Vec<Impl>,
    pub modules: Vec<Module>,
    pub imports: Vec<Import>,
    /// `#![cfg(...)]` on the file.
    pub cfg: Cfg,
}

/// What a declaration runs. Holds syntax, which cannot leave the thread that parsed it.
pub enum Body {
    Fn(Box<Signature>, Option<Box<Block>>),
    Value(Box<Expr>),
    Tokens(TokenStream),
}

struct Reader {
    keep: bool,
    out: Source,
    bodies: Vec<(usize, Body)>,
    within: Vec<String>,
    cfgs: Vec<Cfg>,
}

/// `keep`: fill in `Decl::code`.
pub fn read(text: &str, keep: bool) -> Result<(Source, Vec<(usize, Body)>), String> {
    let file = syn::parse_file(text).map_err(|e| format!("{e} at line {}", line(e.span())))?;
    let mut r = Reader { keep, out: Source { cfg: Cfg::of(&file.attrs), ..Source::default() }, bodies: Vec::new(), within: Vec::new(), cfgs: Vec::new() };
    r.items(file.items);
    Ok((r.out, r.bodies))
}

/// The text of some code, without doc comments.
fn plain(tokens: TokenStream, out: &mut String) {
    let mut tokens = tokens.into_iter().peekable();
    while let Some(t) = tokens.next() {
        match t {
            TokenTree::Punct(p) if p.as_char() == '#' && matches!(tokens.peek(), Some(TokenTree::Group(g)) if g.stream().into_iter().next().is_some_and(|t| t.to_string() == "doc")) => {
                tokens.next();
            }
            TokenTree::Group(g) => {
                let (open, close) = match g.delimiter() {
                    proc_macro2::Delimiter::Parenthesis => ("(", ")"),
                    proc_macro2::Delimiter::Brace => ("{", "}"),
                    proc_macro2::Delimiter::Bracket => ("[", "]"),
                    proc_macro2::Delimiter::None => ("", ""),
                };
                out.push_str(open);
                // `f(a, b,)` is `f(a, b)`.
                plain(g.stream(), out);
                if out.ends_with(", ") {
                    out.truncate(out.len() - 2);
                }
                out.push_str(close);
            }
            t => {
                out.push_str(&t.to_string());
                out.push(' ');
            }
        }
    }
}

/// Attributes of the language whose words name no code of the repo.
const BUILT_IN: [&str; 9] = ["allow", "expect", "warn", "deny", "forbid", "should_panic", "deprecated", "repr", "inline"];

/// `#[test]`, `#[tokio::test]`, `#[rstest]`, `#[test_case(..)]` and the like.
fn is_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| a.path().segments.last().is_some_and(|s| matches!(ident(&s.ident).as_str(), "test" | "rstest" | "test_case" | "quickcheck" | "wasm_bindgen_test")))
}

/// Whether the tokens of a macro hold `#[test]`.
fn has_test(t: &TokenStream) -> bool {
    let v: Vec<TokenTree> = t.clone().into_iter().collect();
    v.windows(2).any(|w| matches!(w, [TokenTree::Punct(p), TokenTree::Group(g)] if p.as_char() == '#' && matches!(g.stream().into_iter().last(), Some(TokenTree::Ident(i)) if i == "test")))
        || v.iter().any(|t| matches!(t, TokenTree::Group(g) if has_test(&g.stream())))
}

fn public(v: &Visibility) -> bool {
    matches!(v, Visibility::Public(_))
}

impl Reader {
    fn items(&mut self, items: Vec<Item>) {
        for i in items {
            self.item(i);
        }
    }

    fn decl(&mut self, what: What, name: String, whole: proc_macro2::Span, attrs: &[Attribute], vis: Option<&Visibility>) -> Decl {
        let cfg = self.cfgs.iter().cloned().fold(Cfg::Always, Cfg::and).and(Cfg::of(attrs));
        let (mut mentions, mut macros, mut derived) = (Vec::new(), Vec::new(), Vec::new());
        for a in attrs.iter().filter(|a| !a.path().is_ident("doc") && !a.path().is_ident("cfg")) {
            let at = line(a.span());
            if let Meta::List(l) = &a.meta
                && l.path.is_ident("derive")
            {
                let _ = l.parse_nested_meta(|m| {
                    derived.extend(names(&m.path).pop().map(|n| (n, at)));
                    Ok(())
                });
            } else {
                macros.push((names(a.path()), at));
                // `#[serde(with = "crate::dates")]`, `#[arg(value_parser = parse_age)]`.
                if let Meta::List(l) = &a.meta
                    && !BUILT_IN.iter().any(|b| l.path.is_ident(b))
                {
                    // `#[cfg_attr(test, path)]`: a condition, then an attribute.
                    let skip = if l.path.is_ident("cfg_attr") { l.tokens.clone().into_iter().position(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == ',')).unwrap_or(0) } else { 0 };
                    mentions.extend(paths_in(l.tokens.clone().into_iter().skip(skip).collect(), true));
                }
            }
        }
        let path = self.within.iter().cloned().chain([name.clone()]).collect::<Vec<_>>().join("::");
        // Doc comments are attributes too: a change to one is no change to the code, but its lines are the item's.
        let first = line(whole);
        Decl { what: Some(what), within: self.within.clone(), name, path, first, cfg, public: vis.is_some_and(public), test: is_test(attrs), ignored: attrs.iter().any(|a| a.path().is_ident("ignore")), mentions, macros, is_macro: attrs.iter().any(|a| a.path().is_ident("proc_macro") || a.path().is_ident("proc_macro_attribute")), derived, ..Decl::default() }
    }

    fn add(&mut self, d: Decl, body: Option<Body>) -> usize {
        self.out.decls.push(d);
        let i = self.out.decls.len() - 1;
        self.bodies.extend(body.map(|b| (i, b)));
        i
    }

    fn code(&self, t: &impl ToTokens) -> String {
        let mut s = String::new();
        if self.keep {
            plain(t.to_token_stream(), &mut s);
        }
        s
    }

    fn item(&mut self, item: Item) {
        let span = item.span();
        let before = self.out.decls.len();
        // A trait and an `impl` are read by their parts, a module by its items.
        let code = if matches!(item, Item::Trait(_) | Item::Impl(_) | Item::Mod(_)) { String::new() } else { self.code(&item) };
        self.item_of(item, span);
        if let [d] = &mut self.out.decls[before..]
            && !code.is_empty()
        {
            d.code = code;
        }
    }

    fn item_of(&mut self, item: Item, span: proc_macro2::Span) {
        match item {
            Item::Fn(f) => {
                let mut d = self.decl(What::Fn, ident(&f.sig.ident), span, &f.attrs, Some(&f.vis));
                signature(&mut d, &f.sig);
                d.derives = f.attrs.iter().find(|a| a.path().is_ident("proc_macro_derive")).and_then(|a| match &a.meta {
                    Meta::List(l) => l.tokens.clone().into_iter().next().map(|t| t.to_string()),
                    _ => None,
                });
                d.route = f.attrs.iter().find_map(route);
                self.add(d, Some(Body::Fn(Box::new(f.sig), Some(f.block))));
            }
            Item::Struct(s) => {
                let mut d = self.decl(What::Struct, ident(&s.ident), span, &s.attrs, Some(&s.vis));
                d.generics = params(&s.generics);
                fields(&mut d, &s.fields, "");
                if d.derived.iter().any(|(n, _)| matches!(n.as_str(), "Parser" | "Args")) {
                    d.typed = s.fields.iter().filter_map(|f| f.ident.as_ref().map(|i| (ident(i), typed_field(i, &f.attrs)))).collect();
                }
                self.add(d, None);
            }
            Item::Union(u) => {
                let mut d = self.decl(What::Struct, ident(&u.ident), span, &u.attrs, Some(&u.vis));
                d.generics = params(&u.generics);
                fields(&mut d, &Fields::Named(u.fields), "");
                self.add(d, None);
            }
            Item::Enum(e) => {
                let mut d = self.decl(What::Enum, ident(&e.ident), span, &e.attrs, Some(&e.vis));
                d.generics = params(&e.generics);
                let typed = d.derived.iter().any(|(n, _)| matches!(n.as_str(), "Subcommand" | "Parser" | "ValueEnum"));
                for v in &e.variants {
                    let name = ident(&v.ident);
                    if typed {
                        d.typed.push((name.clone(), set(&v.attrs, "name").unwrap_or_else(|| kebab(&name))));
                        // `Import { #[arg(long)] dry_run: bool }`.
                        d.typed.extend(v.fields.iter().filter_map(|f| f.ident.as_ref().map(|i| (format!("{name}.{}", ident(i)), typed_field(i, &f.attrs)))));
                    }
                    fields(&mut d, &v.fields, &format!("{name}."));
                    d.variants.push(name);
                }
                self.add(d, None);
            }
            Item::Type(t) => {
                let mut d = self.decl(What::Alias, ident(&t.ident), span, &t.attrs, Some(&t.vis));
                d.generics = params(&t.generics);
                d.ty = Written::of(&t.ty);
                self.add(d, None);
            }
            Item::Const(c) => {
                let mut d = self.decl(What::Const, ident(&c.ident), span, &c.attrs, Some(&c.vis));
                d.ty = Written::of(&c.ty);
                d.text = literal(&c.expr);
                self.add(d, Some(Body::Value(c.expr)));
            }
            Item::Static(s) => {
                let mut d = self.decl(What::Static, ident(&s.ident), span, &s.attrs, Some(&s.vis));
                d.ty = Written::of(&s.ty);
                d.text = literal(&s.expr);
                self.add(d, Some(Body::Value(s.expr)));
            }
            Item::Trait(t) => self.a_trait(t, span),
            Item::Impl(i) => self.an_impl(i),
            Item::Mod(m) => {
                let cfg = Cfg::of(&m.attrs);
                let path = m.attrs.iter().find(|a| a.path().is_ident("path")).and_then(|a| match &a.meta {
                    Meta::NameValue(nv) => match &nv.value {
                        Expr::Lit(l) => match &l.lit {
                            syn::Lit::Str(s) => Some(s.value()),
                            _ => None,
                        },
                        _ => None,
                    },
                    _ => None,
                });
                let name = ident(&m.ident);
                self.out.modules.push(Module { within: self.within.clone(), name: name.clone(), cfg: cfg.clone(), path, inline: m.content.is_some(), public: public(&m.vis) });
                if let Some((_, items)) = m.content {
                    self.within.push(name);
                    self.cfgs.push(cfg);
                    self.items(items);
                    self.cfgs.pop();
                    self.within.pop();
                }
            }
            Item::Use(u) => {
                let mut found = Vec::new();
                let at = if u.leading_colon.is_some() { vec![String::new()] } else { Vec::new() };
                imports(&u.tree, at, &mut found);
                self.out.imports.extend(found.into_iter().map(|(path, name)| Import { within: self.within.clone(), path, name, public: public(&u.vis) }));
            }
            Item::ExternCrate(e) => {
                if let Some((_, name)) = &e.rename {
                    self.out.imports.push(Import { within: self.within.clone(), path: vec![String::new(), ident(&e.ident)], name: Some(ident(name)), public: public(&e.vis) });
                }
            }
            Item::Macro(m) => match &m.ident {
                Some(name) => {
                    let exported = m.attrs.iter().any(|a| a.path().is_ident("macro_export"));
                    let mut d = self.decl(What::Macro, ident(name), span, &m.attrs, None);
                    d.public = exported;
                    d.test = has_test(&m.mac.tokens);
                    self.add(d, Some(Body::Tokens(m.mac.tokens)));
                }
                None => {
                    // `cfg_if!` and macros like it hold plain items. Others make code this cannot see.
                    if let Ok(file) = syn::parse2::<syn::File>(m.mac.tokens.clone())
                        && !file.items.is_empty()
                    {
                        return self.items(file.items);
                    }
                    let called = m.mac.path.segments.last().map(|s| ident(&s.ident)).unwrap_or_default();
                    let mut d = self.decl(What::Made, format!("{called}!@{}", line(span)), span, &m.attrs, None);
                    d.macros.push((names(&m.mac.path), line(span)));
                    d.test = has_test(&m.mac.tokens);
                    d.makes = match m.mac.tokens.clone().into_iter().next() {
                        Some(TokenTree::Ident(i)) if !d.test => Some(ident(&i)),
                        _ => None,
                    };
                    self.add(d, Some(Body::Tokens(m.mac.tokens)));
                }
            },
            _ => {}
        }
    }

    fn a_trait(&mut self, t: syn::ItemTrait, span: proc_macro2::Span) {
        let mut d = self.decl(What::Trait, ident(&t.ident), span, &t.attrs, Some(&t.vis));
        d.generics = params(&t.generics);
        d.supers = bounds(&t.supertraits);
        d.code = self.code(&t.generics) + &self.code(&t.supertraits);
        for i in t.items.iter().filter(|i| !matches!(i, TraitItem::Fn(_) | TraitItem::Const(_))) {
            d.code += &self.code(i);
        }
        let (owner, cfg, open) = (d.path.clone(), d.cfg.clone(), d.public);
        let at = self.add(d, None);
        for i in t.items {
            let span = i.span();
            let code = self.code(&i);
            let (mut d, body) = match i {
                TraitItem::Fn(f) => {
                    let mut d = self.decl(What::Fn, ident(&f.sig.ident), span, &f.attrs, None);
                    signature(&mut d, &f.sig);
                    d.default = f.default.is_some();
                    (d, Body::Fn(Box::new(f.sig), f.default.map(Box::new)))
                }
                TraitItem::Const(c) => {
                    let mut d = self.decl(What::Const, ident(&c.ident), span, &c.attrs, None);
                    d.ty = Written::of(&c.ty);
                    d.default = c.default.is_some();
                    d.code = code.clone();
                    let Some((_, e)) = c.default else {
                        (d.path, d.in_trait, d.public) = (format!("{owner}::{}", d.name), Some(at), open);
                        self.add(d, None);
                        continue;
                    };
                    (d, Body::Value(Box::new(e)))
                }
                _ => continue,
            };
            (d.path, d.in_trait, d.public) = (format!("{owner}::{}", d.name), Some(at), open);
            d.cfg = cfg.clone().and(d.cfg);
            d.code = code;
            self.add(d, Some(body));
        }
    }

    fn an_impl(&mut self, i: syn::ItemImpl) {
        let of = Written::of(&i.self_ty);
        let text = |t: TokenStream| t.to_string().replace(' ', "").replace(',', ", ").replace("dyn", "dyn ").replace("&mut", "&mut ");
        let short = match &*i.self_ty {
            // `impl<T> Cart<T>` is `Cart`, as people say it.
            syn::Type::Path(p) if p.qself.is_none() => p.path.segments.last().map(|s| ident(&s.ident)).unwrap_or_default(),
            t => text(t.to_token_stream()),
        };
        let owner = match &i.trait_ {
            Some((t, _)) => {
                // The last segment with its arguments: `From<u8>` and `From<u16>` are two impls.
                let last = t.segments.last().map(|s| text(s.to_token_stream())).unwrap_or_default();
                format!("<{short} as {last}>")
            }
            None => short,
        };
        let mut im = Impl { within: self.within.clone(), generics: params(&i.generics), of, for_trait: i.trait_.as_ref().map(|(t, _)| names(t)), types: Vec::new() };
        let at = self.out.impls.len();
        self.cfgs.push(Cfg::of(&i.attrs));
        let mut decls = Vec::new();
        for it in i.items {
            let span = it.span();
            let code = self.code(&it);
            match it {
                ImplItem::Fn(f) => {
                    let mut d = self.decl(What::Fn, ident(&f.sig.ident), span, &f.attrs, Some(&f.vis));
                    signature(&mut d, &f.sig);
                    d.code = code;
                    decls.push((d, Body::Fn(Box::new(f.sig), Some(Box::new(f.block)))));
                }
                ImplItem::Const(c) => {
                    let mut d = self.decl(What::Const, ident(&c.ident), span, &c.attrs, Some(&c.vis));
                    d.ty = Written::of(&c.ty);
                    d.text = literal(&c.expr);
                    d.code = code;
                    decls.push((d, Body::Value(Box::new(c.expr))));
                }
                ImplItem::Type(t) => im.types.push((ident(&t.ident), Written::of(&t.ty))),
                _ => {}
            }
        }
        self.cfgs.pop();
        self.out.impls.push(im);
        for (mut d, body) in decls {
            let prefix = self.within.iter().map(|w| format!("{w}::")).collect::<String>();
            d.path = format!("{prefix}{owner}::{}", d.name);
            d.in_impl = Some(at);
            self.add(d, Some(body));
        }
    }
}

fn literal(e: &Expr) -> Option<String> {
    match e {
        Expr::Lit(l) => match &l.lit {
            syn::Lit::Str(s) => Some(s.value()),
            _ => None,
        },
        _ => None,
    }
}

/// `dry_run` and `DryRun` as clap writes them: `dry-run`.
fn kebab(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c == '_' || (c.is_uppercase() && i > 0) {
            out.push('-');
        }
        if c != '_' {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// The text a clap attribute gives a key: `#[arg(long = "set")]`, `#[command(name = "sync")]`.
fn set(attrs: &[Attribute], key: &str) -> Option<String> {
    attrs.iter().filter(|a| ["arg", "clap", "command", "value"].iter().any(|n| a.path().is_ident(n))).find_map(|a| {
        let Meta::List(l) = &a.meta else { return None };
        let t: Vec<TokenTree> = l.tokens.clone().into_iter().collect();
        t.windows(3).find_map(|w| match w {
            [TokenTree::Ident(k), TokenTree::Punct(e), TokenTree::Literal(v)] if k == key && e.as_char() == '=' => Some(v.to_string().trim_matches('"').to_string()),
            _ => None,
        })
    })
}

fn typed_field(name: &proc_macro2::Ident, attrs: &[Attribute]) -> String {
    let named = |k: &str| {
        attrs.iter().any(|a| match &a.meta {
            Meta::List(l) => l.tokens.clone().into_iter().any(|t| matches!(t, TokenTree::Ident(i) if i == k)),
            _ => false,
        })
    };
    let plain = ident(name);
    match set(attrs, "long") {
        Some(l) => format!("--{l}"),
        None if named("long") => format!("--{}", kebab(&plain)),
        None if named("short") => format!("-{}", plain.chars().next().unwrap_or('?')),
        // A field that holds the subcommand is not typed itself.
        None if named("subcommand") || named("flatten") => String::new(),
        None => format!("<{}>", plain.to_uppercase()),
    }
}

/// The HTTP methods, as handler attributes and router functions name them.
pub const VERBS: [&str; 8] = ["get", "post", "put", "patch", "delete", "head", "options", "any"];

fn route(a: &Attribute) -> Option<String> {
    let verb = ident(&a.path().segments.last()?.ident);
    let Meta::List(l) = &a.meta else { return None };
    let Some(TokenTree::Literal(path)) = l.tokens.clone().into_iter().next() else { return None };
    let path = path.to_string().trim_matches('"').to_string();
    (VERBS.contains(&verb.as_str()) && path.starts_with('/')).then(|| format!("{} {path}", verb.to_uppercase()))
}

fn signature(d: &mut Decl, s: &Signature) {
    d.generics = params(&s.generics);
    d.ty = Written::returned(&s.output);
    d.has_self = s.receiver().is_some();
}

fn fields(d: &mut Decl, f: &Fields, prefix: &str) {
    for (i, f) in f.iter().enumerate() {
        let name = f.ident.as_ref().map(ident).unwrap_or(i.to_string());
        let ty = Written::of(&f.ty);
        let at = line(f.ty.span());
        ty.each(&mut |p| d.mentions.push((p.to_vec(), at)));
        // `#[serde(default = "port")]` on a field.
        for a in f.attrs.iter().filter(|a| !a.path().is_ident("doc")) {
            if let Meta::List(l) = &a.meta {
                d.mentions.extend(paths_in(l.tokens.clone(), true));
            }
        }
        d.fields.push((format!("{prefix}{name}"), ty));
    }
}

fn imports(t: &UseTree, mut at: Vec<String>, out: &mut Vec<(Vec<String>, Option<String>)>) {
    match t {
        UseTree::Path(p) => {
            at.push(ident(&p.ident));
            imports(&p.tree, at, out);
        }
        UseTree::Name(n) => {
            let name = ident(&n.ident);
            // `use a::b::{self}` names `b`.
            if name == "self" {
                let last = at.last().cloned();
                out.push((at, last));
            } else {
                at.push(name.clone());
                out.push((at, Some(name)));
            }
        }
        UseTree::Rename(r) => {
            if r.ident != "self" {
                at.push(ident(&r.ident));
            }
            out.push((at, Some(ident(&r.rename))));
        }
        UseTree::Glob(_) => out.push((at, None)),
        UseTree::Group(g) => g.items.iter().for_each(|t| imports(t, at.clone(), out)),
    }
}

pub fn member(m: &Member) -> String {
    match m {
        Member::Named(i) => ident(i),
        Member::Unnamed(i) => i.index.to_string(),
    }
}

/// The paths in the tokens of a macro or an attribute: `a::b`, `name`, and with `strings` those in a string literal
/// that holds one path (`with = "crate::dates"`). A name after a dot is not one.
pub fn paths_in(tokens: TokenStream, strings: bool) -> Vec<(Vec<String>, u32)> {
    let mut out = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let (mut at, mut colons, mut dot, mut dollar) = (0, 0, false, false);
    for t in tokens {
        match t {
            TokenTree::Ident(i) => {
                if colons < 2 && !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), at));
                }
                if !dot && !(dollar && i != "crate") {
                    at = line(i.span());
                    cur.push(ident(&i));
                }
                (colons, dot, dollar) = (0, false, false);
            }
            TokenTree::Punct(p) if p.as_char() == ':' => colons += 1,
            other => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), at));
                }
                let was_dot = dot;
                (colons, dot, dollar) = (0, false, false);
                match other {
                    // `x.name` is a member, `..name` is not.
                    TokenTree::Punct(p) => (dot, dollar) = (p.as_char() == '.' && !was_dot, p.as_char() == '$'),
                    TokenTree::Group(g) => out.extend(paths_in(g.stream(), strings)),
                    TokenTree::Literal(l) if strings => {
                        let text = l.to_string();
                        if let Some(p) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"'))
                            && p.split("::").all(|s| !s.is_empty() && s.chars().all(|c| c == '_' || c.is_alphanumeric()))
                        {
                            out.push((p.split("::").map(String::from).collect(), line(l.span())));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push((cur, at));
    }
    out
}
