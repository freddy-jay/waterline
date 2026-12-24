//! Reads one source file for `query_cache`: the queries its declarations read, and the ones they refresh or write.
//! React Query (`useQuery`, `invalidateQueries`, ...) and SWR (`useSWR`, `mutate`).

use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_semantic::{NodeId, SemanticBuilder};
use oxc_span::{GetSpan, SourceType, Span};

use crate::parse::{INIT, js_text};
use crate::values::{Expr, Lower};

/// The two libraries: a key of one says nothing about the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lib {
    ReactQuery,
    Swr,
}

impl Lib {
    pub fn of(package: &str) -> Option<Lib> {
        match package {
            "swr" => Some(Lib::Swr),
            "react-query" => Some(Lib::ReactQuery),
            p if p.starts_with("swr/") => Some(Lib::Swr),
            p if p.starts_with("@tanstack/") && p.contains("query") => Some(Lib::ReactQuery),
            _ => None,
        }
    }
}

/// How a call names its key.
#[derive(Debug, Clone)]
pub enum Named {
    /// The key itself.
    Key(Expr),
    /// The options of a query, which hold it: `useQuery(ordersQuery)`, `useQuery({ queryKey })`.
    Options(Expr),
    /// Options for several queries: `useQueries({ queries })`.
    Several(Expr),
    /// A filter that names no key: every query.
    All,
}

#[derive(Debug, Clone)]
pub struct Use {
    pub decl: String,
    /// Where the call starts, as a byte position and a line.
    pub at: u32,
    pub line: u32,
    pub lib: Lib,
    pub named: Named,
    /// It reads the query while it renders; else it refreshes or writes it.
    pub reads: bool,
    /// Only the query of exactly this key, not the ones that start with it.
    pub exact: bool,
}

/// Words in the text of a file that uses a query, without which it is not parsed.
pub const READS: [&str; 5] = ["useQuer", "useInfinite", "useSuspense", "usePrefetch", "useSWR"];
pub const WRITES: [&str; 7] =
    ["invalidateQueries", "setQueryData", "setQueriesData", "refetchQueries", "resetQueries", "removeQueries", "mutate"];

pub fn uses(path: &str, text: &str) -> Vec<Use> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Vec::new();
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let (nodes, scoping) = (sem.nodes(), sem.scoping());
    let starts: Vec<u32> = std::iter::once(0).chain(text.bytes().enumerate().filter(|b| b.1 == b'\n').map(|b| b.0 as u32 + 1)).collect();
    let lower = Lower { nodes, scoping };
    let mut out = Vec::new();
    for n in nodes.iter() {
        let AstKind::CallExpression(c) = n.kind() else { continue };
        let arg = |i: usize| c.arguments.get(i).and_then(|a| a.as_expression());
        // What a package names a plain call: `useQuery`, or `mutate` taken from a hook of SWR.
        let called = match c.callee.get_inner_expression() {
            Expression::Identifier(id) => scoping.get_reference(id.reference_id()).symbol_id().and_then(|s| match nodes.kind(scoping.symbol_declaration(s)) {
                AstKind::ImportSpecifier(i) => Some((package(nodes, scoping.symbol_declaration(s))?, i.imported.name().to_string(), None)),
                AstKind::ImportDefaultSpecifier(_) => Some((package(nodes, scoping.symbol_declaration(s))?, "default".into(), None)),
                AstKind::VariableDeclarator(d) if d.id.is_object_pattern() => {
                    let BindingPattern::ObjectPattern(o) = &d.id else { return None };
                    let taken = o.properties.iter().find(|p| p.value.get_binding_identifier().is_some_and(|b| b.symbol_id() == s))?;
                    let Expression::CallExpression(hook) = d.init.as_ref()?.get_inner_expression() else { return None };
                    let Expression::Identifier(h) = hook.callee.get_inner_expression() else { return None };
                    let decl = scoping.symbol_declaration(scoping.get_reference(h.reference_id()).symbol_id()?);
                    let lib = package(nodes, decl)?;
                    (lib == Lib::Swr && taken.key.static_name().is_some_and(|k| k == "mutate")).then(|| {
                        let config = matches!(nodes.kind(decl), AstKind::ImportSpecifier(i) if i.imported.name() == "useSWRConfig");
                        (lib, "mutate".to_string(), (!config).then_some(hook))
                    })
                }
                _ => None,
            }),
            _ => None,
        };
        // (named, reads, exact)
        let found = match (&called, c.callee.get_inner_expression()) {
            (Some((Lib::ReactQuery, name, _)), _) => match name.as_str() {
                "useQuery" | "useSuspenseQuery" | "useInfiniteQuery" | "useSuspenseInfiniteQuery" => arg(0).map(|e| (Named::Options(lower.expr(e)), true, true)),
                "useQueries" | "useSuspenseQueries" => arg(0).map(|e| (Named::Several(lower.expr(e)), true, true)),
                _ => None,
            },
            // `const { mutate } = useSWR(key)`: `mutate()` refreshes that key.
            (Some((Lib::Swr, _, Some(hook))), _) => hook.arguments.first().and_then(|a| a.as_expression()).map(|e| (Named::Key(result(&lower, e)), false, true)),
            (Some((Lib::Swr, name, None)), _) => match name.as_str() {
                "default" | "useSWR" | "useSWRImmutable" | "useSWRInfinite" => arg(0).map(|e| (Named::Key(result(&lower, e)), true, true)),
                "useSWRMutation" | "mutate" => arg(0).map(|e| (Named::Key(lower.expr(e)), false, true)),
                _ => None,
            },
            (None, Expression::StaticMemberExpression(m)) => match m.property.name.as_str() {
                "setQueryData" => arg(0).map(|e| (Named::Key(lower.expr(e)), false, true)),
                "invalidateQueries" | "refetchQueries" | "resetQueries" | "removeQueries" | "setQueriesData" => Some(filter(&lower, arg(0))),
                _ => None,
            },
            _ => None,
        };
        if let Some((named, reads, exact)) = found {
            let lib = called.map_or(Lib::ReactQuery, |c| c.0);
            let line = starts.partition_point(|&s| s <= c.span.start) as u32;
            out.push(Use { decl: decl_of(nodes, n.id()), at: c.span.start, line, lib, named, reads, exact });
        }
    }
    out
}

/// The code of one save in a declaration: the span of a `useMutation(...)` call or of a function, and the names in it.
pub struct Group {
    pub span: Span,
    pub names: HashSet<String>,
}

/// The places in `decl` that use `name`, with what stands beside it. `onSuccess` of a mutation belongs to its
/// `mutationFn`; the next mutation of the same component does not.
pub fn beside(path: &str, text: &str, decl: &str, name: &str) -> Vec<Group> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Vec::new();
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let nodes = sem.nodes();
    let named = |n: &oxc_semantic::AstNode| matches!(n.kind(), AstKind::IdentifierReference(i) if i.name == name);
    let mut spans: Vec<Span> = Vec::new();
    for n in nodes.iter().filter(|n| named(n) && decl_of(nodes, n.id()) == decl) {
        let mut around = None;
        for a in nodes.ancestors(n.id()) {
            match a.kind() {
                AstKind::CallExpression(c) if c.callee_name().is_some_and(|n| n.contains("Mutation")) => {
                    around = Some(c.span);
                    break;
                }
                AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) => {
                    around = Some(a.kind().span());
                    // A callback runs as part of the function around the call: `save().then(() => refresh())`.
                    let callback = matches!(nodes.parent_kind(a.id()), AstKind::CallExpression(c) if c.callee.span() != a.kind().span());
                    let property = matches!(nodes.parent_kind(a.id()), AstKind::ObjectProperty(_));
                    if !callback && !property {
                        break;
                    }
                }
                _ => {}
            }
        }
        spans.extend(around.filter(|s| !spans.contains(s)));
    }
    spans
        .into_iter()
        .map(|s| {
            let names = nodes.iter().filter_map(|n| match n.kind() {
                AstKind::IdentifierReference(i) if s.start <= i.span.start && i.span.end <= s.end => Some(i.name.to_string()),
                _ => None,
            });
            Group { span: s, names: names.collect() }
        })
        .collect()
}

/// `useSWR(() => id ? ['orders', id] : null)`: a function gives the key.
fn result<'a>(lower: &Lower<'a, '_>, e: &Expression<'a>) -> Expr {
    match lower.expr(e) {
        Expr::Func(f) => f.1.clone(),
        e => e,
    }
}

/// `{ queryKey, exact }`, or the key itself as older versions take it.
fn filter<'a>(lower: &Lower<'a, '_>, e: Option<&Expression<'a>>) -> (Named, bool, bool) {
    let Some(e) = e else { return (Named::All, false, false) };
    let x = lower.expr(e);
    let Expr::Object(ps) = &x else {
        let list = matches!(x, Expr::List(_) | Expr::Text(_) | Expr::Join(_));
        return (if list { Named::Key(x) } else { Named::Options(x) }, false, false);
    };
    let exact = ps.iter().any(|(k, v)| k.as_deref() == Some("exact") && matches!(v, Expr::Text(t) if t == "true"));
    // A predicate picks queries at runtime, so what it picks is not known.
    let names = ps.iter().any(|(k, _)| k.as_deref().is_none_or(|k| k == "queryKey" || k == "predicate"));
    (if names { Named::Options(x) } else { Named::All }, false, exact)
}

/// The query library an import comes from.
fn package(nodes: &oxc_semantic::AstNodes, import: NodeId) -> Option<Lib> {
    nodes.ancestor_kinds(import).find_map(|k| match k {
        AstKind::ImportDeclaration(d) => Lib::of(&js_text(d.source.value)),
        _ => None,
    })
}

/// The top-level declaration a node is in, by its name in the graph.
fn decl_of(nodes: &oxc_semantic::AstNodes, at: NodeId) -> String {
    let mut name = None;
    for k in nodes.ancestor_kinds(at) {
        match k {
            AstKind::VariableDeclarator(d) => name = d.id.get_binding_identifiers().first().map(|i| i.name.to_string()),
            AstKind::Function(f) if f.is_declaration() => name = f.id.as_ref().map(|i| i.name.to_string()),
            AstKind::Class(c) if c.is_declaration() => name = c.id.as_ref().map(|i| i.name.to_string()),
            AstKind::ExportDefaultDeclaration(_) => return name.unwrap_or_else(|| "default".into()),
            _ => {}
        }
    }
    name.unwrap_or_else(|| INIT.into())
}
