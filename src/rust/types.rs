//! Types as the source writes them. They outlive the syntax tree, so every file can look up what the others declare.

use proc_macro2::Span;
use quote::ToTokens;
use syn::{GenericArgument, GenericParam, Generics, Path, PathArguments, ReturnType, Type, TypeParamBound, WherePredicate};

use super::read::paths_in;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Written {
    #[default]
    Unknown,
    Path(Vec<String>, Vec<Written>),
    /// `<T as Trait>::Name`.
    Qualified(Box<Written>, Vec<String>),
    Tuple(Vec<Written>),
    /// `[T]`, and `[T; N]` with the paths that `N` names.
    List(Box<Written>, Vec<Vec<String>>),
    /// `dyn A + B` and `impl A + B`. A closure bound is `Fn` with what it returns, then what it takes.
    Traits(Vec<Written>),
    /// What a function pointer gives back, and what it takes.
    Function(Box<Written>, Vec<Written>),
}

impl Written {
    pub fn of(t: &Type) -> Written {
        match t {
            Type::Path(p) => match &p.qself {
                Some(q) => Written::Qualified(Box::new(Written::of(&q.ty)), names(&p.path)),
                None => Written::path(&p.path),
            },
            Type::Reference(r) => Written::of(&r.elem),
            Type::Paren(p) => Written::of(&p.elem),
            Type::Group(g) => Written::of(&g.elem),
            Type::Ptr(p) => Written::of(&p.elem),
            Type::Slice(s) => Written::List(Box::new(Written::of(&s.elem)), Vec::new()),
            Type::Array(a) => Written::List(Box::new(Written::of(&a.elem)), paths_in(a.len.to_token_stream(), false).into_iter().map(|(p, _)| p).collect()),
            Type::Tuple(t) => Written::Tuple(t.elems.iter().map(Written::of).collect()),
            Type::FnPtr(f) => Written::Function(Box::new(Written::returned(&f.output)), f.inputs.iter().map(|a| Written::of(&a.ty)).collect()),
            Type::ImplTrait(t) => Written::Traits(bounds(&t.bounds)),
            Type::TraitObject(t) => Written::Traits(bounds(&t.bounds)),
            _ => Written::Unknown,
        }
    }

    /// A path with the type arguments of its last segment that has some: `Vec::<T>::new` keeps `T`.
    pub fn path(p: &Path) -> Written {
        let mut args = Vec::new();
        for s in &p.segments {
            match &s.arguments {
                PathArguments::AngleBracketed(a) => {
                    args = a.args.iter().filter_map(|a| match a {
                        GenericArgument::Type(t) => Some(Written::of(t)),
                        GenericArgument::AssocType(t) => Some(Written::of(&t.ty)),
                        _ => None,
                    }).collect();
                }
                PathArguments::Parenthesized(a) => args = [Written::returned(&a.output)].into_iter().chain(a.inputs.iter().map(|i| Written::of(&i.ty))).collect(),
                PathArguments::None => {}
            }
        }
        Written::Path(names(p), args)
    }

    pub fn returned(r: &ReturnType) -> Written {
        match r {
            ReturnType::Default => Written::Tuple(Vec::new()),
            ReturnType::Type(_, t) => Written::of(t),
        }
    }

    /// Every path in it.
    pub fn each<'a>(&'a self, f: &mut dyn FnMut(&'a [String])) {
        match self {
            Written::Unknown => {}
            Written::Path(p, args) => {
                f(p);
                args.iter().for_each(|a| a.each(f));
            }
            Written::Qualified(t, p) => {
                t.each(f);
                f(&p[..p.len().saturating_sub(1)]);
            }
            Written::Tuple(v) | Written::Traits(v) => v.iter().for_each(|a| a.each(f)),
            Written::Function(t, takes) => {
                t.each(f);
                takes.iter().for_each(|t| t.each(f));
            }
            Written::List(t, len) => {
                t.each(f);
                len.iter().for_each(|p| f(p));
            }
        }
    }
}

pub fn names(p: &Path) -> Vec<String> {
    let mut v: Vec<String> = p.segments.iter().map(|s| ident(&s.ident)).collect();
    if p.leading_colon.is_some() {
        v.insert(0, String::new());
    }
    v
}

/// A name without `r#`.
pub fn ident(i: &proc_macro2::Ident) -> String {
    let s = i.to_string();
    s.strip_prefix("r#").map(String::from).unwrap_or(s)
}

pub fn line(s: Span) -> u32 {
    s.start().line as u32
}

pub fn bounds<'a>(b: impl IntoIterator<Item = &'a TypeParamBound>) -> Vec<Written> {
    b.into_iter().filter_map(|b| match b {
        TypeParamBound::Trait(t) => Some(Written::path(&t.path)),
        _ => None,
    }).collect()
}

/// The type parameters with the traits each must have, `where` included.
pub fn params(g: &Generics) -> Vec<(String, Vec<Written>)> {
    let mut out: Vec<(String, Vec<Written>)> = g.params.iter().filter_map(|p| match p {
        GenericParam::Type(t) => Some((ident(&t.ident), bounds(&t.bounds))),
        _ => None,
    }).collect();
    for w in g.where_clause.iter().flat_map(|w| &w.predicates) {
        if let WherePredicate::Type(t) = w
            && let Written::Path(p, _) = Written::of(&t.bounded_ty)
            && let Some((_, b)) = out.iter_mut().find(|(n, _)| p.len() == 1 && *n == p[0])
        {
            b.extend(bounds(&t.bounds));
        }
    }
    out
}
