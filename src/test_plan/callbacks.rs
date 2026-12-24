//! A function that hands a callback to a helper: `mergeById(mine, theirs, (m, t) => ({ ...m, count: t.count }))`. When
//! the callback runs is decided in the helper, so its conditions belong to the plan of the function that calls it.

use rustc_hash::FxHashMap as HashMap;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, Semantic, SymbolId};
use oxc_span::{GetSpan, Span};
use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::TYPE_ONLY;

use super::paths::{self, Lines, PathPoint, Want};
use super::{Item, risk};
use crate::report::Report;

/// Conditions of one helper shown in the text.
const SHOWN: usize = 6;

/// A call that hands over a function.
pub struct Given {
    /// The name of the called function, where it is declared.
    pub name: String,
    pub span: Span,
    /// Which arguments may be a function, from 0.
    pub places: Vec<usize>,
}

/// The same, for one declaration.
pub struct Call {
    pub name: String,
    pub line: u32,
    pub places: Vec<usize>,
    /// None without a diff.
    pub changed: Option<bool>,
}

/// A helper that runs a callback it is given.
pub struct Helper {
    pub node: u32,
    /// Where it is called.
    pub line: u32,
    pub paths: Vec<PathPoint>,
}

/// Every call in a file that hands a function to another one by name.
pub fn given(sem: &Semantic) -> Vec<Given> {
    let scoping = sem.scoping();
    let declared = |i: &IdentifierReference| Some(sem.nodes().kind(scoping.symbol_declaration(symbol(sem, i)?)));
    let function = |a: &Argument| match a.as_expression().map(|e| e.get_inner_expression()) {
        Some(Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)) => true,
        // Whether an imported name is a function, the helper shows: it calls it.
        Some(Expression::Identifier(i)) => match declared(i) {
            Some(AstKind::Function(_) | AstKind::ImportSpecifier(_)) => true,
            Some(AstKind::VariableDeclarator(d)) => {
                matches!(d.init.as_ref().map(|e| e.get_inner_expression()), Some(Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)))
            }
            _ => false,
        },
        _ => false,
    };
    let mut out = Vec::new();
    for node in sem.nodes().iter() {
        let AstKind::CallExpression(c) = node.kind() else { continue };
        let Expression::Identifier(i) = c.callee.get_inner_expression() else { continue };
        let places: Vec<usize> = c.arguments.iter().enumerate().filter(|(_, a)| function(a)).map(|(n, _)| n).collect();
        if places.is_empty() || !risk::is_function(&i.name) {
            continue;
        }
        let name = match declared(i) {
            Some(AstKind::ImportSpecifier(s)) => s.imported.name().to_string(),
            _ => i.name.to_string(),
        };
        out.push(Given { name, span: c.span, places });
    }
    out
}

fn symbol(sem: &Semantic, i: &IdentifierReference) -> Option<SymbolId> {
    sem.scoping().get_reference(i.reference_id.get()?).symbol_id()
}

/// The parameters of a function (from 0) that it calls, or hands on to a call.
pub fn runs(sem: &Semantic, function: NodeId) -> Vec<usize> {
    let nodes = sem.nodes();
    let params = match nodes.kind(function) {
        AstKind::Function(f) => &f.params,
        AstKind::ArrowFunctionExpression(f) => &f.params,
        _ => return Vec::new(),
    };
    let called = |p: &&FormalParameter| {
        let Some(s) = p.pattern.get_binding_identifier().and_then(|b| b.symbol_id.get()) else { return false };
        // `pick(a, b)`, `pick?.(a, b)`, `rows.map(pick)`
        sem.scoping().get_resolved_references(s).any(|r| {
            let own = nodes.kind(r.node_id()).span();
            matches!(nodes.parent_kind(r.node_id()), AstKind::CallExpression(c) if c.callee.span() == own || c.arguments.iter().any(|a| a.span() == own))
        })
    };
    params.items.iter().enumerate().filter(|(_, p)| called(p)).map(|(n, _)| n).collect()
}

/// The helpers with a condition of their own that each item hands a callback to. `calls`: those of each item.
pub fn find(rep: &Report, items: &[Item], calls: &[Vec<Call>]) -> Vec<Vec<Helper>> {
    let g = &rep.built.graph;
    let to = |it: &Item, c: &Call| {
        let mut near = rep.engine.deps(it.node).filter(|(_, f)| f & TYPE_ONLY == 0).map(|(n, _)| super::named(rep, n));
        near.find(|&n| n != it.node && g.node_name[n as usize] == c.name && !rep.built.types.contains(&n))
    };
    let mut wanted: Vec<Vec<(u32, &Call)>> = items.iter().zip(calls).map(|(it, l)| l.iter().filter_map(|c| Some((to(it, c)?, c))).collect()).collect();
    let mut nodes: Vec<u32> = wanted.iter().flatten().map(|w| w.0).collect();
    nodes.sort_unstable();
    nodes.dedup();
    let read = |n: u32| {
        let file = rep.file(g.node_file[n as usize]);
        let ranges: Vec<Lines> = super::ask(rep, n).ranges;
        let text = std::fs::read_to_string(rep.cfg.root.join(file)).ok()?;
        paths::read(file, &text, &[Want { ranges: &ranges, touched: None }])?.pop()
    };
    let shapes: HashMap<u32, paths::Shape> = nodes.into_par_iter().filter_map(|n| Some((n, read(n)?))).collect();
    let out = wanted.iter_mut().map(|list| {
        let mut out: Vec<Helper> = Vec::new();
        for (n, c) in list.iter() {
            let Some(s) = shapes.get(n).filter(|s| !s.paths.is_empty() && c.places.iter().any(|p| s.runs.contains(p))) else { continue };
            if !out.iter().any(|h| h.node == *n) {
                out.push(Helper { node: *n, line: c.line, paths: s.paths.clone() });
            }
        }
        out
    });
    out.collect()
}

pub fn text(rep: &Report, list: &[Helper], all: bool) {
    let g = &rep.built.graph;
    let limit = |n: usize| if all { usize::MAX } else { n };
    for h in list.iter().take(limit(3)) {
        let at = rep.d(&format!("({})", rep.file(g.node_file[h.node as usize])));
        println!("    {}  {} decides when this callback runs {at}", rep.d(&format!(":{}", h.line)), g.node_name[h.node as usize]);
        for p in h.paths.iter().take(limit(SHOWN)) {
            println!("         {}  {}", rep.d(&format!(":{}", p.line)), p.label());
        }
        if h.paths.len() > limit(SHOWN) {
            println!("         {}", rep.d(&format!("+{} more (--all lists them)", h.paths.len() - SHOWN)));
        }
    }
    if list.len() > limit(3) {
        println!("    {}", rep.d(&format!("+{} more callbacks (--all lists them)", list.len() - 3)));
    }
}

pub fn json(rep: &Report, list: &[Helper]) -> Value {
    list.iter().map(|h| json!({ "id": rep.decl_id(h.node), "line": h.line, "paths": h.paths.iter().map(PathPoint::json).collect::<Vec<_>>() })).collect()
}
