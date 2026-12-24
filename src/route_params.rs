//! What a screen is given in its address: `router.push({ pathname: '/show', params: { total } })` hands `total` to the
//! screen that reads it with `useLocalSearchParams`. The two sides only share a name, so a change to one of them does
//! not show in the types.
//!
//! Inferred, not proven: what is passed is read from the source of the change and of the functions it calls, and what is
//! read from the code the screen draws. A name that is only known at runtime counts as any.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, Scoping, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType};
use serde_json::{Value, json};
use waterline_core::{INIT, TYPE_ONLY};

use crate::parse::{cooked, js_text};
use crate::report::Report;

/// How many calls away from the change a move is looked for, and how many declarations a screen's reader may be from it.
const DEPTH: u32 = 3;
const READ_DEPTH: u32 = 4;
const FIRST: usize = 6;
const FIRST_COMPACT: usize = 10;
/// Calls and props that take an address.
const GOES: [&str; 9] = ["push", "replace", "navigate", "dismissTo", "prefetch", "redirect", "href", "to", "permanentRedirect"];
const HOOKS: [&str; 5] = ["useLocalSearchParams", "useGlobalSearchParams", "useSearchParams", "useParams", "useRoute"];

/// Some names, or any of them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Names {
    known: BTreeSet<String>,
    any: bool,
}

impl Names {
    fn add(&mut self, name: Option<String>) {
        match name {
            Some(n) => drop(self.known.insert(n)),
            None => self.any = true,
        }
    }
}

/// An address in the source: its path, with `*` for what is filled in, and what is passed beside the path.
#[derive(Debug, PartialEq)]
struct Pass {
    line: u32,
    path: String,
    names: Names,
}

struct File<'a, 'b> {
    nodes: &'b AstNodes<'a>,
    scoping: &'b Scoping,
    /// The first and last line looked at, and where each line starts.
    lines: (u32, u32),
    starts: Vec<u32>,
}

fn with_file<R>(path: &str, text: &str, lines: (u32, u32), f: impl FnOnce(&File) -> R) -> Option<R> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return None;
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let starts = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i as u32 + 1)).collect();
    Some(f(&File { nodes: sem.nodes(), scoping: sem.scoping(), lines, starts }))
}

impl<'a> File<'a, '_> {
    /// The line of a node, when it is one of those looked at.
    fn line(&self, at: u32) -> Option<u32> {
        let line = self.starts.partition_point(|&s| s <= at) as u32;
        (self.lines.0..=self.lines.1).contains(&line).then_some(line)
    }

    /// Whether a text stands where an address goes: `push('/x')`, `<Link href="/x">`, or a function that returns it.
    fn goes(&self, n: NodeId) -> bool {
        for k in self.nodes.ancestor_kinds(n).take(8) {
            match k {
                AstKind::CallExpression(c) => return c.callee_name().is_some_and(|n| GOES.contains(&n)),
                AstKind::JSXAttribute(a) => return matches!(&a.name, JSXAttributeName::Identifier(i) if GOES.contains(&i.name.as_str())),
                AstKind::ObjectProperty(p) => return p.key.static_name().is_some_and(|k| k.as_str().is_some_and(|k| GOES.contains(&k))),
                AstKind::ReturnStatement(_) | AstKind::ArrowFunctionExpression(_) => return true,
                AstKind::ConditionalExpression(_) | AstKind::LogicalExpression(_) | AstKind::TSAsExpression(_) | AstKind::ParenthesizedExpression(_) => {}
                AstKind::JSXExpressionContainer(_) | AstKind::ExpressionStatement(_) => {}
                _ => return false,
            }
        }
        false
    }

    fn passes(&self) -> Vec<Pass> {
        let mut out = Vec::new();
        for n in self.nodes.iter() {
            let Some(line) = self.line(n.kind().span().start) else { continue };
            match n.kind() {
                AstKind::ObjectExpression(o) => {
                    let prop = |name: &str| {
                        o.properties.iter().find_map(|p| match p {
                            ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|k| k.as_str() == Some(name)) => Some(&p.value),
                            _ => None,
                        })
                    };
                    let Some(path) = prop("pathname").and_then(address) else { continue };
                    let mut pass = split(line, &path);
                    for e in [prop("params"), prop("query")].into_iter().flatten() {
                        given(e, &mut pass.names);
                    }
                    out.push(pass);
                }
                AstKind::StringLiteral(s) if self.goes(n.id()) => out.push(split(line, &js_text(s.value))),
                AstKind::TemplateLiteral(t) if self.goes(n.id()) => out.push(split(line, &template(t))),
                _ => {}
            }
        }
        out.retain(|p| p.path.starts_with('/'));
        out
    }

    fn reads(&self) -> Names {
        let mut out = Names::default();
        for n in self.nodes.iter() {
            let AstKind::CallExpression(c) = n.kind() else { continue };
            if !c.callee_name().is_some_and(|n| HOOKS.contains(&n)) || self.line(c.span.start).is_none() {
                continue;
            }
            self.value(n.id(), &mut out);
        }
        out
    }

    /// The names read of a node that holds all of them.
    fn value(&self, mut n: NodeId, out: &mut Names) {
        loop {
            let p = self.nodes.parent_id(n);
            match self.nodes.kind(p) {
                AstKind::ParenthesizedExpression(_) | AstKind::TSAsExpression(_) | AstKind::TSNonNullExpression(_) | AstKind::ChainExpression(_) | AstKind::AwaitExpression(_) => n = p,
                AstKind::VariableDeclarator(d) => return self.pattern(&d.id, out),
                AstKind::StaticMemberExpression(m) => {
                    // `params.get('tab')` of the browser's own type; `route.params.id` of React Navigation.
                    if m.property.name == "params" {
                        n = p;
                        continue;
                    }
                    let call = match self.nodes.parent_kind(p) {
                        AstKind::CallExpression(c) if c.callee.span() == m.span => Some(c),
                        _ => None,
                    };
                    return match call {
                        Some(c) if matches!(m.property.name.as_str(), "get" | "getAll" | "has") => {
                            out.add(c.arguments.first().and_then(|a| a.as_expression()).and_then(crate::parse::static_string));
                        }
                        Some(_) => out.any = true,
                        None => out.add(Some(m.property.name.to_string())),
                    };
                }
                AstKind::ExpressionStatement(_) => return,
                _ => return out.any = true,
            }
        }
    }

    fn pattern(&self, p: &BindingPattern, out: &mut Names) {
        let refs = |s: SymbolId, out: &mut Names| {
            for &r in self.scoping.get_resolved_reference_ids(s) {
                let r = self.scoping.get_reference(r);
                if !r.is_type() {
                    self.value(r.node_id(), out);
                }
            }
        };
        match p {
            BindingPattern::BindingIdentifier(id) => refs(id.symbol_id(), out),
            BindingPattern::ObjectPattern(o) => {
                for p in &o.properties {
                    match p.key.static_name().and_then(|n| n.as_str().map(String::from)) {
                        Some(k) if k == "params" => self.pattern(&p.value, out),
                        k => out.add(k),
                    }
                }
                out.any |= o.rest.is_some();
            }
            // `const [params, setParams] = useSearchParams()`
            BindingPattern::ArrayPattern(a) => {
                if let Some(first) = a.elements.first().and_then(|e| e.as_binding_pattern()) {
                    self.pattern(first, out);
                }
            }
            BindingPattern::AssignmentPattern(a) => self.pattern(&a.left, out),
        }
    }
}

/// The names of `{ total, from: x }`, of both sides of `late ? { from } : {}`.
fn given(e: &Expression, out: &mut Names) {
    match e.get_inner_expression() {
        Expression::ObjectExpression(o) => o.properties.iter().for_each(|p| match p {
            ObjectPropertyKind::ObjectProperty(p) => out.add(p.key.static_name().and_then(|n| n.as_str().map(String::from))),
            ObjectPropertyKind::SpreadProperty(s) => given(&s.argument, out),
            ObjectPropertyKind::MethodProperty(_) => {}
        }),
        Expression::ConditionalExpression(c) => {
            given(&c.consequent, out);
            given(&c.alternate, out);
        }
        // `...(late && { from })`
        Expression::LogicalExpression(l) if l.operator == LogicalOperator::And => given(&l.right, out),
        _ if e.get_inner_expression().is_undefined() => {}
        _ => out.any = true,
    }
}

fn template(t: &TemplateLiteral) -> String {
    t.quasis.iter().map(cooked).collect::<Vec<_>>().join("*")
}

fn address(e: &Expression) -> Option<String> {
    match e.get_inner_expression() {
        Expression::StringLiteral(s) => Some(js_text(s.value)),
        Expression::TemplateLiteral(t) => Some(template(t)),
        _ => None,
    }
}

/// `/orders/*?tab=open&from=*` passes `tab` and `from`.
fn split(line: u32, address: &str) -> Pass {
    let address = address.split('#').next().unwrap_or(address);
    let (path, query) = address.split_once('?').unwrap_or((address, ""));
    let mut names = Names::default();
    for part in query.split('&').filter(|p| !p.is_empty()) {
        let name = part.split('=').next().unwrap_or(part);
        names.add((!name.contains('*')).then(|| name.to_string()));
    }
    Pass { line, path: path.to_string(), names }
}

/// The names in the address of a screen: `/item/[id]`, `/item/:id`, `/docs/[...rest]`.
fn segments(url: &str) -> impl Iterator<Item = String> {
    url.split('/').filter_map(|s| {
        let s = s.strip_prefix(':').or_else(|| s.trim_start_matches('[').trim_start_matches("...").strip_suffix(']').map(|s| s.trim_end_matches(']')).filter(|_| s.starts_with('[')))?;
        Some(s.trim_end_matches('?').to_string())
    })
}

/// What the change passes to one screen.
struct Given {
    screen: u32,
    calls: u32,
    by: BTreeSet<(u32, u32)>,
    names: Names,
    /// The declarations that read a name there, or any name.
    readers: Vec<(u32, Names)>,
}

impl Given {
    fn read_by(&self, name: &str) -> impl Iterator<Item = u32> {
        self.readers.iter().filter(move |r| r.1.any || r.1.known.contains(name)).map(|r| r.0)
    }

    /// The names nothing on the screen reads. None is told when a reader takes them all, or when there is none: the
    /// screen may read them in a way that is not known.
    fn unread(&self) -> Vec<&str> {
        let sure = !self.readers.is_empty() && self.readers.iter().all(|r| !r.1.any);
        self.names.known.iter().map(String::as_str).filter(|n| sure && self.read_by(n).next().is_none()).collect()
    }
}

#[derive(Default)]
pub struct Passed(Vec<Given>);

/// The lines of a declaration; of a file's own code, all of them.
fn lines(rep: &Report, n: u32) -> (u32, u32) {
    let g = &rep.built.graph;
    let of = rep.built.ranges.get(rep.file(g.node_file[n as usize]));
    of.and_then(|r| r.iter().find(|r| r.0 == g.node_name[n as usize])).map_or((1, u32::MAX), |r| (r.1, r.2))
}

fn source(rep: &Report, n: u32, words: &[&str]) -> Option<String> {
    let text = std::fs::read_to_string(rep.cfg.root.join(rep.file(rep.built.graph.node_file[n as usize]))).ok()?;
    words.iter().any(|w| text.contains(w)).then_some(text)
}

/// `starts` and what they use, with how far each is. `follow`: whether to go on to a declaration.
fn near(rep: &Report, starts: &[u32], depth: u32, follow: impl Fn(u32) -> bool) -> Vec<(u32, u32)> {
    let mut seen: HashSet<u32> = starts.iter().copied().collect();
    let mut out: Vec<(u32, u32)> = starts.iter().map(|&n| (n, 0)).collect();
    let mut i = 0;
    while let Some(&(n, calls)) = out.get(i) {
        i += 1;
        if calls < depth {
            out.extend(rep.engine.deps(n).filter(|&(to, f)| f & TYPE_ONLY == 0 && follow(to) && seen.insert(to)).map(|(to, _)| (to, calls + 1)));
        }
    }
    out
}

pub fn find(rep: &Report, starts: &[u32]) -> Passed {
    let g = &rep.built.graph;
    let is_code = |n: u32| !rep.file(g.node_file[n as usize]).ends_with(".sql");
    let starts: Vec<u32> = starts.iter().copied().filter(|&n| is_code(n) && !crate::config::is_test_file(rep.file(g.node_file[n as usize]))).collect();
    // A component it draws has moves of its own.
    let runs = |n: u32| is_code(n) && (rep.built.reexports.contains(&n) || g.node_name[n as usize].starts_with(|c: char| c.is_lowercase()) && g.node_name[n as usize] != "default" && !crate::actions::makes_store(rep, n));
    let mut passes: Vec<(u32, u32, Pass)> = Vec::new();
    for (n, calls) in near(rep, &starts, DEPTH, runs) {
        // The code outside every declaration says where nothing goes.
        if g.node_name[n as usize] == INIT {
            continue;
        }
        let Some(text) = source(rep, n, &["pathname", "'/", "\"/", "`/"]) else { continue };
        let found = with_file(rep.file(g.node_file[n as usize]), &text, lines(rep, n), |f| f.passes()).unwrap_or_default();
        passes.extend(found.into_iter().map(|p| (n, calls, p)));
    }
    let mut out = Passed::default();
    if passes.is_empty() {
        return out;
    }
    let Ok(adapter) = crate::routes::adapter(rep.cfg) else { return out };
    let mut by: BTreeMap<u32, Given> = BTreeMap::new();
    let mut opened: HashMap<String, Vec<u32>> = HashMap::default();
    for (n, calls, p) in passes {
        let screens = opened.entry(p.path.clone()).or_insert_with(|| {
            let all = (0..g.screens.len() as u32).filter(|&s| adapter.opens(&p.path, &g.screens[s as usize].url)).collect();
            crate::routes::most_specific(&p.path, all, |s| g.screens[s as usize].url.as_str())
        });
        for &screen in screens.iter() {
            let mut names = p.names.clone();
            names.known.extend(segments(&g.screens[screen as usize].url));
            if names == Names::default() {
                continue;
            }
            let e = by.entry(screen).or_insert_with(|| Given { screen, calls, by: BTreeSet::new(), names: Names::default(), readers: Vec::new() });
            e.by.insert((n, p.line));
            e.names.known.extend(names.known);
            e.names.any |= names.any;
        }
    }
    for mut e in by.into_values() {
        for (n, _) in near(rep, &g.screens[e.screen as usize].nodes, READ_DEPTH, |n| is_code(n) && !crate::actions::makes_store(rep, n)) {
            if g.node_name[n as usize] == INIT {
                continue;
            }
            let Some(text) = source(rep, n, &HOOKS) else { continue };
            let names = with_file(rep.file(g.node_file[n as usize]), &text, lines(rep, n), |f| f.reads()).unwrap_or_default();
            if names != Names::default() {
                e.readers.push((n, names));
            }
        }
        out.0.push(e);
    }
    out.0.sort_by_key(|e| (e.calls, e.screen));
    out
}

impl Passed {
    pub fn json(&self, rep: &Report, compact: bool) -> Value {
        let first = if compact { FIRST_COMPACT } else { usize::MAX };
        let one = |e: &Given| {
            let mut v = if compact { json!({ "url": rep.built.graph.screens[e.screen as usize].url }) } else { json!({ "screen": rep.screen_json(e.screen) }) };
            v["calls"] = json!(e.calls);
            v["by"] = e.by.iter().map(|&(n, line)| json!({ "id": rep.decl_id(n), "line": line })).collect();
            v["params"] = e.names.known.iter().map(|p| json!({ "name": p, "read_by": e.read_by(p).map(|n| rep.decl_id(n)).collect::<Vec<_>>() })).collect();
            v["more_params"] = json!(e.names.any);
            v["unread"] = json!(e.unread());
            v
        };
        self.0.iter().take(first).map(one).collect()
    }

    pub fn text(&self, rep: &Report, all: bool) {
        if self.0.is_empty() {
            return;
        }
        let first = if all { usize::MAX } else { FIRST };
        println!("\n{}", rep.b("What it passes to screens (inferred)"));
        let place = |n: u32, line: Option<u32>| format!("{}{}", rep.short(rep.file(rep.built.graph.node_file[n as usize])), line.map_or_else(String::new, |l| format!(":{l}")));
        // The lines of one screen, and how many tab stacks show it with the same ones.
        let mut shown: Vec<(&Given, Vec<String>, usize)> = Vec::new();
        for e in &self.0 {
            let by: Vec<String> = e.by.iter().map(|&(n, line)| place(n, Some(line))).collect();
            let names: Vec<&str> = e.names.known.iter().map(String::as_str).chain(e.names.any.then_some("*")).collect();
            let mut lines = vec![format!("{}  {}", names.join(", "), rep.d(&format!("in {}", by.join(", "))))];
            let reads = |r: &Names| e.names.any || r.any || !r.known.is_disjoint(&e.names.known);
            let reader = |n: u32| format!("{}  {}", rep.built.graph.node_name[n as usize], rep.d(&place(n, rep.line_of(n))));
            let readers: Vec<String> = e.readers.iter().filter(|r| reads(&r.1)).map(|r| reader(r.0)).collect();
            if !readers.is_empty() {
                lines.push(format!("read by {}", readers.join(", ")));
            }
            let unread = e.unread();
            if !unread.is_empty() {
                lines.push(rep.b(&format!("nothing found there that reads {}", unread.join(", "))));
            }
            let url = |e: &Given| &rep.built.graph.screens[e.screen as usize].url;
            match shown.iter_mut().find(|o| url(o.0) == url(e) && o.1 == lines) {
                Some(o) => o.2 += 1,
                None => shown.push((e, lines, 1)),
            }
        }
        for (e, lines, stacks) in shown.iter().take(first) {
            let label = if *stacks > 1 { format!("{} (in {stacks} tab stacks)", rep.built.graph.screens[e.screen as usize].url) } else { rep.screen_label(e.screen) };
            println!("  {label}: {}", lines[0]);
            for l in &lines[1..] {
                println!("    {l}");
            }
        }
        if shown.len() > first {
            println!("  {}", rep.d(&format!("+{} more (--all lists them)", shown.len() - first)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passes(src: &str) -> Vec<String> {
        let one = |p: &Pass| format!("{} {}{}", p.path, p.names.known.iter().cloned().collect::<Vec<_>>().join(" "), if p.names.any { "*" } else { "" });
        with_file("a.tsx", src, (1, u32::MAX), |f| f.passes()).unwrap().iter().map(one).collect()
    }

    fn reads(src: &str) -> String {
        let n = with_file("a.tsx", src, (1, u32::MAX), |f| f.reads()).unwrap();
        format!("{}{}", n.known.into_iter().collect::<Vec<_>>().join(" "), if n.any { "*" } else { "" })
    }

    #[test]
    fn what_an_address_passes() {
        assert_eq!(passes("router.push({ pathname: '/show', params: { total: 1, from } });"), ["/show from total"]);
        assert_eq!(passes("router.push({ pathname: '/show', params: { ...rest } });"), ["/show *"]);
        assert_eq!(passes("router.push({ pathname: '/show', params: late ? { from, ...(x && { total }) } : undefined });"), ["/show from total"]);
        assert_eq!(passes("router.replace(`/orders/${id}?tab=open&from=${x}`);"), ["/orders/* from tab"]);
        assert_eq!(passes("const a = <Link href={late ? '/a?x=1' : '/b'}>go</Link>;"), ["/a x", "/b "]);
        assert_eq!(passes("const href = (id) => `/item/${id}`;"), ["/item/* "]);
        assert_eq!(passes("fetch('/orders?x=1'); const s = '/orders?x=1';"), Vec::<String>::new());
    }

    #[test]
    fn what_a_screen_reads() {
        assert_eq!(reads("const { id, tab: t } = useLocalSearchParams<{ id: string }>();"), "id tab");
        assert_eq!(reads("const p = useLocalSearchParams(); show(p.id, p.tab);"), "id tab");
        assert_eq!(reads("const p = useLocalSearchParams(); show(p);"), "*");
        assert_eq!(reads("const [p, set] = useSearchParams(); show(p.get('tab'));"), "tab");
        assert_eq!(reads("const tab = useSearchParams()?.get('tab');"), "tab");
        assert_eq!(reads("const { params: { id } } = useRoute(); const r = useRoute(); show(r.params.tab);"), "id tab");
    }

    #[test]
    fn the_names_in_an_address() {
        assert_eq!(segments("/item/[id]/:tab?/[...rest]/[[...all]]/plain").collect::<Vec<_>>(), ["id", "tab", "rest", "all"]);
    }
}
