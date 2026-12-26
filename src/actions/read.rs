//! Reads one source file for `actions`: the members a Zustand store's creator returns, and where a file runs one of
//! them. A value is followed from the store through selectors, destructuring, locals and object literals, up to the
//! place that calls it. What cannot be followed is reported, never guessed.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, Scoping, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType, Span};

use super::excerpt::excerpt;
use crate::parse::{INIT, LATER_CALLS, is_handler_name, js_text, static_string};

/// Why a place that holds the action itself is lost.
pub const ACTION_ON: &str = "hands the action on";

/// The keys that lead to an action in its store: `["add"]`, or `["actions", "add"]` for a nested one.
pub type Keys = Vec<String>;

/// One key of the object a creator returns.
#[derive(Debug, Clone)]
pub struct Member {
    pub path: Keys,
    /// Where it is written, as byte ranges: the property, and the local function it names (`{ add }`).
    pub spans: Vec<(u32, u32)>,
    pub line: u32,
    /// Its value is a function; else it is state.
    pub action: bool,
}

/// What a declaration that makes a store, or a part of one, holds.
#[derive(Debug, Clone, Default)]
pub struct Def {
    pub members: Vec<Member>,
    /// Functions whose result is spread into it or used as its creator (`...createBagSlice(...a)`).
    pub parts: Vec<String>,
    /// It is a function, not a store: a slice, or a factory that makes a store on each call.
    pub function: bool,
    line_starts: Vec<u32>,
}

impl Def {
    pub fn actions(&self) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(|m| m.action)
    }

    /// The member a byte position is in.
    pub fn at(&self, pos: u32) -> Option<&Member> {
        self.members.iter().find(|m| m.spans.iter().any(|&(a, b)| pos >= a && pos < b))
    }

    /// The first and last line of each place a member is written.
    pub fn lines(&self, m: &Member) -> Vec<(u32, u32)> {
        let line_of = |pos: u32| self.line_starts.partition_point(|&s| s <= pos) as u32;
        m.spans.iter().map(|&(a, b)| (line_of(a), line_of(b.saturating_sub(1)))).collect()
    }

    /// The members written on a 1-based line.
    pub fn on_line(&self, line: u32) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(move |m| self.lines(m).iter().any(|&(a, b)| a <= line && line <= b))
    }
}

/// What a file is searched for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    /// A store: `useBag(...)`, `useBag.getState()`.
    Store,
    /// A function whose result holds the action: `const useAdd = () => useBag((s) => s.add)`.
    Result,
}

/// How a place uses an action.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    /// `add()`.
    Call,
    /// Handed to an event or a timer, by its name: `onPress={add}`, `setTimeout(add)`.
    Handler(String),
    /// Returned by the declaration's own function, at these keys of the result.
    Returned(Keys),
}

/// One place found: the top-level declaration that holds it, its byte position and line.
#[derive(Debug, Clone)]
pub struct Place<T> {
    pub decl: String,
    pub pos: u32,
    pub line: u32,
    pub what: T,
}

#[derive(Debug, Default)]
pub struct Found {
    /// Per path asked for, by its index.
    pub uses: Vec<(usize, Place<How>)>,
    /// Places where the action may run but cannot be followed, and why.
    pub lost: Vec<(usize, Place<String>)>,
    /// The declarations with a reference to the source.
    pub seen: HashSet<String>,
}

/// What a file is asked: which names stand for the source, and which declarations are part of the store itself.
pub struct Ask<'q> {
    pub source: Source,
    pub paths: &'q [Keys],
    /// The source's own name, when it is declared in this file.
    pub own: Option<&'q str>,
    /// Whether an import is the source: (specifier, imported name). For `*`: the names of it that are.
    pub import: &'q dyn Fn(&str, &str) -> Vec<String>,
    /// Declarations here whose creator's `get` is this store's.
    pub parts: &'q [String],
}

pub(super) struct File<'a, 'b> {
    pub(super) nodes: &'b AstNodes<'a>,
    pub(super) scoping: &'b Scoping,
    pub(super) program: &'b Program<'a>,
    line_starts: &'b [u32],
}

pub(super) fn with_file<R>(path: &str, text: &str, f: impl FnOnce(&File) -> R) -> Option<R> {
    parsed(path, text, false, f)
}

/// The same with only the declarations `keep` of it (`excerpt`), or all of it when that is no code that can be read.
pub(super) fn with_part<R>(path: &str, text: &str, ranges: &[(String, u32, u32)], keep: &[&str], f: impl Fn(&File) -> R) -> Option<R> {
    let part = excerpt(text, ranges, keep).and_then(|t| parsed(path, &t, true, &f));
    part.or_else(|| with_file(path, text, f))
}

fn parsed<R>(path: &str, text: &str, clean: bool, f: impl FnOnce(&File) -> R) -> Option<R> {
    let alloc = Allocator::default();
    let st = SourceType::from_path(Path::new(path)).unwrap_or_default();
    let ret = Parser::new(&alloc, text, st).parse();
    if ret.fatal_error || clean && !ret.diagnostics.is_empty() {
        return None;
    }
    let line_starts: Vec<u32> =
        std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    Some(f(&File { nodes: sem.nodes(), scoping: sem.scoping(), program: &ret.program, line_starts: &line_starts }))
}

/// The members of the store, or store part, a top-level declaration makes; None when the file has no such declaration
/// or it is no creator that can be read.
pub fn def(path: &str, text: &str, name: &str) -> Option<Def> {
    with_file(path, text, |f| {
        let mut out = Def { line_starts: f.line_starts.to_vec(), ..Default::default() };
        let read = match f.top(name)? {
            Top::Expr(e) => {
                out.function = !matches!(e.get_inner_expression(), Expression::CallExpression(_));
                f.creators(e, 0)
            }
            Top::Func(func) => {
                out.function = true;
                f.of_function(func, 0)
            }
        };
        for o in &read.objects {
            f.members(o, &[], &mut out);
        }
        out.parts.extend(read.parts);
        (!out.members.is_empty() || !out.parts.is_empty()).then_some(out)
    })?
}

/// Where a file uses the actions of `ask`.
pub fn uses(path: &str, text: &str, ask: &Ask) -> Option<Found> {
    with_file(path, text, |f| uses_in(f, ask))
}

/// `uses`, in a file that is read already.
pub(super) fn uses_in(f: &File, ask: &Ask) -> Found {
    let mut out = Found::default();
    let named = f.named(ask);
    for (i, keys) in ask.paths.iter().enumerate() {
        let mut w = Follow { f, path: i, keys, out: &mut out, done: HashSet::default() };
        w.file(ask, &named);
    }
    out
}

/// A name of a file that stands for the source, or for a module that exports it: then the names it goes by there.
struct Named {
    sym: SymbolId,
    module: Option<Vec<String>>,
}

/// Which of `names` (file, exported name) an import stands for: `imported` from what `resolve` finds, `*` for any of
/// them. A file imports many names and few of them are asked for, so only those are resolved.
pub(super) fn imported_as(names: &HashSet<(String, String)>, imported: &str, resolve: impl FnOnce() -> Vec<String>) -> Vec<String> {
    let mut of = names.iter().filter(|(_, n)| imported == "*" || n == imported).peekable();
    if of.peek().is_none() {
        return Vec::new();
    }
    let to = resolve();
    of.filter(|(f, _)| to.contains(f)).map(|(_, n)| n.clone()).collect()
}

enum Top<'a, 'b> {
    Expr(&'b Expression<'a>),
    Func(&'b Function<'a>),
}

/// What a creator returns.
#[derive(Default)]
pub(super) struct Read<'a, 'b> {
    objects: Vec<&'b ObjectExpression<'a>>,
    parts: Vec<String>,
    /// The creator's `set`, `get` and `api` parameters.
    pub(super) set: Vec<SymbolId>,
    pub(super) get: Vec<SymbolId>,
    pub(super) api: Vec<SymbolId>,
}

/// A function's parameters and its node.
pub(super) type Func<'a, 'b> = (&'b FormalParameters<'a>, NodeId);

pub(super) fn func_of<'a, 'b>(e: &'b Expression<'a>) -> Option<Func<'a, 'b>> {
    match e.get_inner_expression() {
        Expression::ArrowFunctionExpression(a) => Some((&a.params, a.node_id.get())),
        Expression::FunctionExpression(f) => Some((&f.params, f.node_id.get())),
        _ => None,
    }
}

pub(super) fn key_of(k: &PropertyKey) -> Option<String> {
    k.static_name().and_then(|n| n.as_str().map(String::from))
}

pub(super) fn identifier(p: &BindingPattern) -> Option<SymbolId> {
    match p {
        BindingPattern::BindingIdentifier(id) => Some(id.symbol_id()),
        _ => None,
    }
}

impl<'a, 'b> File<'a, 'b> {
    pub(super) fn line(&self, pos: u32) -> u32 {
        self.line_starts.partition_point(|&s| s <= pos) as u32
    }

    /// The names of this file that stand for the source of `ask`.
    fn named(&self, ask: &Ask) -> Vec<Named> {
        let mut imports: HashMap<&str, (String, String)> = HashMap::default();
        for st in &self.program.body {
            let Statement::ImportDeclaration(d) = st else { continue };
            for s in d.specifiers.iter().flatten() {
                let (local, imported) = match s {
                    ImportDeclarationSpecifier::ImportSpecifier(s) => (s.local.name.as_str(), s.imported.name().to_string()),
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (s.local.name.as_str(), "default".to_string()),
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (s.local.name.as_str(), "*".to_string()),
                };
                imports.insert(local, (js_text(d.source.value), imported));
            }
        }
        let mut out = Vec::new();
        for sym in self.scoping.iter_bindings_in(self.scoping.root_scope_id()) {
            let name = self.scoping.symbol_name(sym);
            match imports.get(name) {
                Some((spec, imported)) => {
                    let names = (ask.import)(spec, imported);
                    if !names.is_empty() {
                        out.push(Named { sym, module: (imported == "*").then_some(names) });
                    }
                }
                None if ask.own == Some(name) => out.push(Named { sym, module: None }),
                None => {}
            }
        }
        out
    }

    /// A top-level declaration by its name in the graph.
    fn top(&self, name: &str) -> Option<Top<'a, 'b>> {
        let of = |d: &'b Declaration<'a>| match d {
            Declaration::VariableDeclaration(v) => v
                .declarations
                .iter()
                .find(|x| x.id.get_binding_identifier().is_some_and(|i| i.name == name))
                .and_then(|x| x.init.as_ref())
                .map(Top::Expr),
            Declaration::FunctionDeclaration(f) if f.id.as_ref().is_some_and(|i| i.name == name) => Some(Top::Func(f)),
            _ => None,
        };
        self.program.body.iter().find_map(|st| match st {
            Statement::ExportDeclaration(d) => of(&d.declaration),
            Statement::ExportDefaultDeclaration(d) => match &d.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(f) if f.id.as_ref().map_or("default", |i| i.name.as_str()) == name => {
                    Some(Top::Func(f))
                }
                other if name == "default" => other.as_expression().map(Top::Expr),
                _ => None,
            },
            st => st.as_declaration().and_then(of),
        })
    }

    /// What the store, or store part, of this name is made from.
    pub(super) fn creator(&self, name: &str) -> Option<Read<'a, 'b>> {
        Some(match self.top(name)? {
            Top::Expr(e) => self.creators(e, 0),
            Top::Func(func) => self.of_function(func, 0),
        })
    }

    /// The places that read a name.
    pub(super) fn refs(&self, sym: SymbolId) -> Vec<NodeId> {
        self.scoping
            .get_resolved_reference_ids(sym)
            .iter()
            .map(|&r| self.scoping.get_reference(r))
            .filter(|r| r.is_read() && !r.is_type())
            .map(|r| r.node_id())
            .collect()
    }

    /// The objects a creator returns: `create((set, get) => ({ ... }))`, through middleware (`persist(creator, options)`),
    /// `combine(state, creator)` and the curried `create<T>()(creator)`.
    fn creators(&self, e: &'b Expression<'a>, depth: u8) -> Read<'a, 'b> {
        let mut out = Read::default();
        if depth > 8 {
            return out;
        }
        match e.get_inner_expression() {
            Expression::CallExpression(c) => {
                let arg = |i: usize| c.arguments.get(i).and_then(|a| a.as_expression());
                match c.callee_name() {
                    Some("redux") => {}
                    Some("combine") => {
                        if let Some(Expression::ObjectExpression(o)) = arg(0).map(|e| e.get_inner_expression()) {
                            out.objects.push(o);
                        }
                        if let Some(e) = arg(1) {
                            out.join(self.creators(e, depth + 1));
                        }
                    }
                    _ => {
                        if let Some(e) = arg(0) {
                            out.join(self.creators(e, depth + 1));
                        }
                    }
                }
            }
            Expression::Identifier(id) => out.parts.push(id.name.to_string()),
            Expression::ArrowFunctionExpression(a) => {
                self.params(&a.params, &mut out);
                match &a.body {
                    ArrowFunctionBody::FunctionBody(b) => self.returned(b, depth, &mut out),
                    b => {
                        if let Some(e) = b.as_expression() {
                            self.result(e, depth, &mut out);
                        }
                    }
                }
            }
            Expression::FunctionExpression(f) => out.join(self.of_function(f, depth)),
            _ => {}
        }
        out
    }

    fn of_function(&self, f: &'b Function<'a>, depth: u8) -> Read<'a, 'b> {
        let mut out = Read::default();
        self.params(&f.params, &mut out);
        if let Some(b) = &f.body {
            self.returned(b, depth, &mut out);
        }
        out
    }

    fn params(&self, p: &'b FormalParameters<'a>, out: &mut Read<'a, 'b>) {
        out.set.extend(p.items.first().and_then(|p| identifier(&p.pattern)));
        out.get.extend(p.items.get(1).and_then(|p| identifier(&p.pattern)));
        out.api.extend(p.items.get(2).and_then(|p| identifier(&p.pattern)));
    }

    fn returned(&self, b: &'b FunctionBody<'a>, depth: u8, out: &mut Read<'a, 'b>) {
        if let Some(Statement::ReturnStatement(r)) = b.statements.last()
            && let Some(e) = &r.argument
        {
            self.result(e, depth, out);
        }
    }

    fn result(&self, e: &'b Expression<'a>, depth: u8, out: &mut Read<'a, 'b>) {
        match e.get_inner_expression() {
            Expression::ObjectExpression(o) => out.objects.push(o),
            Expression::Identifier(_) => {}
            e => out.join(self.creators(e, depth + 1)),
        }
    }

    fn members(&self, o: &'b ObjectExpression<'a>, prefix: &[String], out: &mut Def) {
        for p in &o.properties {
            let (key, span) = match p {
                ObjectPropertyKind::ObjectProperty(p) => (key_of(&p.key), p.span),
                ObjectPropertyKind::MethodProperty(p) => (key_of(&p.key), p.span),
                ObjectPropertyKind::SpreadProperty(s) => {
                    if let Expression::CallExpression(c) = s.argument.get_inner_expression()
                        && let Expression::Identifier(id) = c.callee.get_inner_expression()
                    {
                        out.parts.push(id.name.to_string());
                    }
                    continue;
                }
            };
            let Some(key) = key else { continue };
            let path: Keys = prefix.iter().cloned().chain([key]).collect();
            let mut spans = vec![(span.start, span.end)];
            let action = match p {
                ObjectPropertyKind::ObjectProperty(p) => match p.value.get_inner_expression() {
                    Expression::ObjectExpression(inner) => {
                        let mut nested = Def::default();
                        self.members(inner, &path, &mut nested);
                        out.parts.append(&mut nested.parts);
                        if nested.actions().next().is_some() {
                            out.members.append(&mut nested.members);
                            continue;
                        }
                        false
                    }
                    // `{ add }`, a local function of the creator.
                    Expression::Identifier(id) => match self.function_named(id) {
                        Some((s, local)) => {
                            if local {
                                spans.push((s.start, s.end));
                            }
                            true
                        }
                        None => false,
                    },
                    // `add: debounce(() => ...)`.
                    Expression::CallExpression(c) => c.arguments.iter().filter_map(|a| a.as_expression()).any(|a| func_of(a).is_some()),
                    e => func_of(e).is_some(),
                },
                _ => true,
            };
            out.members.push(Member { path, line: self.line(span.start), spans, action });
        }
    }

    /// The function an identifier names in this file: where it is written, and whether that is inside a declaration.
    fn function_named(&self, id: &IdentifierReference<'a>) -> Option<(Span, bool)> {
        let sym = self.scoping.get_reference(id.reference_id()).symbol_id()?;
        let at = self.scoping.symbol_declaration(sym);
        let local = self.scoping.symbol_scope_id(sym) != self.scoping.root_scope_id();
        match self.nodes.kind(at) {
            AstKind::Function(f) => Some((f.span, local)),
            AstKind::VariableDeclarator(d) if d.init.as_ref().is_some_and(|e| func_of(e).is_some()) => Some((d.span, local)),
            _ => None,
        }
    }

    pub(super) fn function_at(&self, id: &IdentifierReference<'a>) -> Option<Func<'a, 'b>> {
        let sym = self.scoping.get_reference(id.reference_id()).symbol_id()?;
        match self.nodes.kind(self.scoping.symbol_declaration(sym)) {
            AstKind::Function(f) => Some((&f.params, f.node_id.get())),
            AstKind::VariableDeclarator(d) => func_of(d.init.as_ref()?),
            _ => None,
        }
    }

    /// The function a top-level declaration is, also inside a call: `debounce((rows) => ...)`.
    pub(super) fn function_of(&self, name: &str) -> Option<Func<'a, 'b>> {
        match self.top(name)? {
            Top::Func(f) => Some((&f.params, f.node_id.get())),
            Top::Expr(e) => {
                let mut e = e.get_inner_expression();
                while let Expression::CallExpression(c) = e {
                    e = c.arguments.first()?.as_expression()?.get_inner_expression();
                }
                func_of(e)
            }
        }
    }

    /// The top-level declaration a node is in, by its name in the graph.
    pub(super) fn decl_of(&self, at: NodeId) -> String {
        let mut name = None;
        for a in self.nodes.ancestor_ids(at) {
            match self.nodes.kind(a) {
                AstKind::VariableDeclarator(d) => name = d.id.get_binding_identifiers().first().map(|i| i.name.to_string()),
                AstKind::Function(f) if f.is_declaration() => name = f.id.as_ref().map(|i| i.name.to_string()),
                AstKind::Class(c) if c.is_declaration() => name = c.id.as_ref().map(|i| i.name.to_string()),
                AstKind::ExportDefaultDeclaration(_) => return name.unwrap_or_else(|| "default".into()),
                _ => {}
            }
        }
        name.unwrap_or_else(|| INIT.into())
    }

    /// The function a declaration at the top level is: `f` is not inside another function.
    fn is_top_function(&self, f: NodeId) -> bool {
        !self.nodes.ancestor_kinds(f).any(|k| matches!(k, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) | AstKind::ObjectExpression(_) | AstKind::Class(_)))
    }

    /// `[add]` as the dependencies of a hook.
    pub(super) fn is_deps(&self, array: NodeId) -> bool {
        let span = self.nodes.kind(array).span();
        matches!(self.nodes.parent_kind(array), AstKind::CallExpression(c)
            if c.callee_name().is_some_and(|n| n.starts_with("use")) && c.arguments.iter().skip(1).any(|a| a.span() == span))
    }
}

impl<'a, 'b> Read<'a, 'b> {
    fn join(&mut self, o: Read<'a, 'b>) {
        self.objects.extend(o.objects);
        self.parts.extend(o.parts);
        self.set.extend(o.set);
        self.get.extend(o.get);
        self.api.extend(o.api);
    }
}

/// A value on its way: the node that holds it, the keys still to read before it is the action, and, inside a selector,
/// the selector and the call that returns its result.
#[derive(Clone)]
struct Value {
    node: NodeId,
    rest: Keys,
    /// The action itself was read at some point: what is passed on now is the action, not the whole state.
    picked: bool,
    selector: Option<(NodeId, NodeId)>,
}

struct Follow<'a, 'b, 'o> {
    f: &'o File<'a, 'b>,
    path: usize,
    keys: &'o Keys,
    out: &'o mut Found,
    /// Values already followed: a cycle ends.
    done: HashSet<(NodeId, Keys, Option<NodeId>)>,
}

impl<'a, 'b> Follow<'a, 'b, '_> {
    fn place<T>(&self, at: NodeId, what: T) -> Place<T> {
        let pos = self.f.nodes.kind(at).span().start;
        Place { decl: self.f.decl_of(at), pos, line: self.f.line(pos), what }
    }

    fn found(&mut self, at: NodeId, how: How) {
        let p = self.place(at, how);
        self.out.uses.push((self.path, p));
    }

    fn lost(&mut self, at: NodeId, why: impl Into<String>) {
        let p = self.place(at, why.into());
        self.out.lost.push((self.path, p));
    }

    fn refs(&self, sym: SymbolId) -> Vec<NodeId> {
        self.f.refs(sym)
    }

    fn file(&mut self, ask: &Ask, named: &[Named]) {
        for n in named {
            for r in self.refs(n.sym) {
                self.out.seen.insert(self.f.decl_of(r));
                let Some(names) = &n.module else {
                    self.source(r, &ask.source);
                    continue;
                };
                // `import * as bag`: `bag.useBag`.
                match self.f.nodes.parent_kind(r) {
                    AstKind::StaticMemberExpression(m) => {
                        if names.iter().any(|n| *n == m.property.name.as_str()) {
                            self.source(m.node_id.get(), &ask.source);
                        }
                    }
                    _ => self.lost(r, "passes the whole module on"),
                }
            }
        }
        // `get().add()` in the store itself.
        for part in ask.parts {
            let Some(read) = self.f.creator(part) else { continue };
            for sym in read.get {
                for r in self.refs(sym) {
                    self.call_result(r, "hands the store's `get` on");
                }
            }
            for sym in read.api {
                for r in self.refs(sym) {
                    self.store(r);
                }
            }
        }
    }

    fn source(&mut self, r: NodeId, s: &Source) {
        match s {
            Source::Store => self.store(r),
            Source::Result => self.call_result(r, "hands on a function that returns the action"),
        }
    }

    /// Out of parentheses, casts and `?.`: the outermost node with the same value.
    fn outer(&self, mut n: NodeId) -> NodeId {
        loop {
            let p = self.f.nodes.parent_id(n);
            match self.f.nodes.kind(p) {
                AstKind::ParenthesizedExpression(_)
                | AstKind::TSAsExpression(_)
                | AstKind::TSSatisfiesExpression(_)
                | AstKind::TSNonNullExpression(_)
                | AstKind::TSTypeAssertion(_)
                | AstKind::TSInstantiationExpression(_)
                | AstKind::ChainExpression(_)
                | AstKind::AwaitExpression(_) => n = p,
                _ => return n,
            }
        }
    }

    /// Whether a node is only named here, not used: exported, or listed as a hook's dependency.
    fn only_named(&self, n: NodeId) -> bool {
        let p = self.f.nodes.parent_id(n);
        match self.f.nodes.kind(p) {
            AstKind::ExportSpecifier(_) | AstKind::ExportDefaultDeclaration(_) | AstKind::ExpressionStatement(_) => true,
            AstKind::ArrayExpression(_) => self.f.is_deps(p),
            _ => false,
        }
    }

    /// `f()`, where the result holds the state or the action.
    fn call_result(&mut self, r: NodeId, why: &str) {
        let n = self.outer(r);
        let p = self.f.nodes.parent_id(n);
        match self.f.nodes.kind(p) {
            AstKind::CallExpression(c) if c.callee.span() == self.f.nodes.kind(n).span() => self.start(p),
            // `const get = useBag.getState`
            AstKind::VariableDeclarator(d) if !self.is_exported(p) && identifier(&d.id).is_some() => {
                for r in identifier(&d.id).map_or(Vec::new(), |sym| self.refs(sym)) {
                    self.call_result(r, why);
                }
            }
            _ if self.only_named(n) => {}
            _ => self.lost(r, why),
        }
    }

    /// `export const x = ...`
    fn is_exported(&self, declarator: NodeId) -> bool {
        let nodes = self.f.nodes;
        matches!(nodes.parent_kind(nodes.parent_id(declarator)), AstKind::ExportDeclaration(_))
    }

    fn start(&mut self, node: NodeId) {
        self.value(Value { node, rest: self.keys.clone(), picked: false, selector: None });
    }

    /// A reference to the store.
    fn store(&mut self, r: NodeId) {
        let nodes = self.f.nodes;
        let n = self.outer(r);
        let span = nodes.kind(n).span();
        let p = nodes.parent_id(n);
        match nodes.kind(p) {
            // `useBag(selector)`
            AstKind::CallExpression(c) if c.callee.span() == span => self.hook(p, c.arguments.first()),
            // `useStore(bag, selector)`
            AstKind::CallExpression(c)
                if matches!(c.callee_name(), Some("useStore" | "useStoreWithEqualityFn"))
                    && c.arguments.first().is_some_and(|a| a.span() == span) =>
            {
                self.hook(p, c.arguments.get(1))
            }
            AstKind::StaticMemberExpression(m) => match m.property.name.as_str() {
                "getState" | "getInitialState" => self.call_result(p, "hands the store's `getState` on"),
                "subscribe" => {
                    if let AstKind::CallExpression(c) = nodes.parent_kind(p)
                        && let Some((params, _)) = c.arguments.first().and_then(|a| a.as_expression()).and_then(func_of)
                    {
                        for q in params.items.iter().take(2) {
                            self.pattern(&q.pattern, self.keys.clone(), false, None);
                        }
                    }
                }
                "setState" | "destroy" | "persist" | "temporal" | "devtools" => {}
                other => self.lost(r, format!("reads `{other}` of the store")),
            },
            AstKind::VariableDeclarator(d) => match identifier(&d.id) {
                Some(sym) if self.f.scoping.symbol_scope_id(sym) != self.f.scoping.root_scope_id() => {
                    for r in self.refs(sym) {
                        self.store(r);
                    }
                }
                _ => self.lost(r, "gives the store another name"),
            },
            _ if self.only_named(n) => {}
            AstKind::CallExpression(c) => {
                let to = c.callee_name().unwrap_or("a function");
                self.lost(r, format!("hands the store to {to}"))
            }
            _ => self.lost(r, "hands the store on"),
        }
    }

    /// A call that returns what a selector picks from the state: all of it with no selector.
    fn hook(&mut self, call: NodeId, selector: Option<&'b Argument<'a>>) {
        let Some(arg) = selector else { return self.start(call) };
        let Some(e) = arg.as_expression().map(|e| e.get_inner_expression()) else {
            return self.lost(call, "uses a selector that cannot be read");
        };
        // `useShallow(selector)`
        let e = match e {
            Expression::CallExpression(c) => match c.arguments.first().and_then(|a| a.as_expression()) {
                Some(e) => e.get_inner_expression(),
                None => e,
            },
            e => e,
        };
        let func = match e {
            Expression::Identifier(id) => self.f.function_at(id),
            e => func_of(e),
        };
        let Some((params, node)) = func else {
            return self.lost(call, "uses a selector that cannot be read");
        };
        if let Some(first) = params.items.first() {
            self.pattern(&first.pattern, self.keys.clone(), false, Some((node, call)));
        }
    }

    /// The names a value is bound to.
    fn pattern(&mut self, p: &BindingPattern<'a>, rest: Keys, picked: bool, selector: Option<(NodeId, NodeId)>) {
        let picked = picked || rest.is_empty();
        match p {
            BindingPattern::BindingIdentifier(id) => {
                for node in self.refs(id.symbol_id()) {
                    self.value(Value { node, rest: rest.clone(), picked, selector });
                }
            }
            BindingPattern::AssignmentPattern(a) => self.pattern(&a.left, rest, picked, selector),
            BindingPattern::ObjectPattern(o) => {
                let Some((first, inner)) = rest.split_first() else { return };
                let mut named = false;
                for bp in &o.properties {
                    match key_of(&bp.key) {
                        Some(k) if k == *first => {
                            named = true;
                            self.pattern(&bp.value, inner.to_vec(), picked, selector);
                        }
                        Some(_) => {}
                        None => self.lost(bp.node_id.get(), "reads a key that is only known when it runs"),
                    }
                }
                if let Some(r) = o.rest.as_ref().filter(|_| !named) {
                    self.pattern(&r.argument, rest, picked, selector);
                }
            }
            BindingPattern::ArrayPattern(a) => {
                let Some((first, inner)) = rest.split_first() else { return };
                let at = first.parse::<usize>().ok().and_then(|i| a.elements.get(i));
                if let Some(bp) = at.and_then(|e| e.as_binding_pattern()) {
                    self.pattern(bp, inner.to_vec(), picked, selector);
                }
            }
        }
    }

    /// Follow a value outwards to where it is called, handed over or lost.
    fn value(&mut self, mut v: Value) {
        let nodes = self.f.nodes;
        let from = v.node;
        loop {
            v.node = self.outer(v.node);
            v.picked |= v.rest.is_empty();
            if !self.done.insert((v.node, v.rest.clone(), v.selector.map(|s| s.1))) {
                return;
            }
            let span = nodes.kind(v.node).span();
            let p = nodes.parent_id(v.node);
            match nodes.kind(p) {
                AstKind::StaticMemberExpression(m) => {
                    if v.rest.is_empty() {
                        return self.end(v.node, &v); // `add.bind(...)`
                    }
                    if v.rest[0] != m.property.name.as_str() {
                        return;
                    }
                    v.rest.remove(0);
                    v.node = p;
                }
                AstKind::ComputedMemberExpression(m) => {
                    if m.object.span() != span {
                        return;
                    }
                    let key = match m.expression.get_inner_expression() {
                        Expression::NumericLiteral(n) => Some(n.value.to_string()),
                        e => static_string(e),
                    };
                    match key {
                        None if v.rest.is_empty() => return self.end(v.node, &v),
                        None => return self.lost(v.node, "reads a key that is only known when it runs"),
                        Some(k) if v.rest.first() == Some(&k) => {
                            v.rest.remove(0);
                            v.node = p;
                        }
                        Some(_) => return,
                    }
                }
                AstKind::CallExpression(c) if c.callee.span() == span => {
                    if v.rest.is_empty() {
                        self.found(p, How::Call);
                    }
                    return;
                }
                AstKind::CallExpression(c) => {
                    let name = c.callee_name().unwrap_or_default();
                    if v.rest.is_empty() && name == "useCallback" {
                        v.node = p;
                        continue;
                    }
                    if v.rest.is_empty() && LATER_CALLS.contains(&name) {
                        return self.found(from, How::Handler(name.to_string()));
                    }
                    return self.end(v.node, &v);
                }
                AstKind::ArrayExpression(a) => {
                    if self.f.is_deps(p) {
                        return;
                    }
                    let Some(i) = a.elements.iter().position(|e| e.span() == span) else { return self.end(v.node, &v) };
                    v.rest.insert(0, i.to_string());
                    v.node = p;
                }
                AstKind::ObjectProperty(o) => {
                    let Some(k) = key_of(&o.key) else { return self.end(v.node, &v) };
                    if v.rest.is_empty() && is_handler_name(&k) {
                        return self.found(from, How::Handler(k));
                    }
                    v.rest.insert(0, k);
                    v.node = nodes.parent_id(p);
                }
                AstKind::SpreadElement(_) if matches!(nodes.parent_kind(p), AstKind::ObjectExpression(_)) => v.node = nodes.parent_id(p),
                AstKind::ConditionalExpression(c) if c.test.span() == span => return,
                AstKind::ConditionalExpression(_) => v.node = p,
                AstKind::LogicalExpression(l) if l.operator == LogicalOperator::And && l.left.span() == span => return,
                AstKind::LogicalExpression(_) => v.node = p,
                AstKind::UnaryExpression(_) | AstKind::BinaryExpression(_) | AstKind::IfStatement(_) | AstKind::ExpressionStatement(_) => return,
                AstKind::VariableDeclarator(d) => {
                    if self.is_exported(p) {
                        self.lost(from, "exports it under another name");
                    }
                    return self.pattern(&d.id, v.rest, v.picked, v.selector);
                }
                AstKind::ArrowFunctionExpression(_) => match self.returned(p, &v) {
                    Some(next) => v = next,
                    None => return,
                },
                AstKind::ReturnStatement(_) => {
                    let func = nodes
                        .ancestor_ids(p)
                        .find(|&a| matches!(nodes.kind(a), AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)));
                    match func.and_then(|f| self.returned(f, &v)) {
                        Some(next) => v = next,
                        None => return,
                    }
                }
                AstKind::JSXExpressionContainer(_) => {
                    if let AstKind::JSXAttribute(a) = nodes.parent_kind(p)
                        && let JSXAttributeName::Identifier(prop) = &a.name
                    {
                        if v.rest.is_empty() && is_handler_name(&prop.name) {
                            return self.found(from, How::Handler(prop.name.to_string()));
                        }
                        return self.end(v.node, &v);
                    }
                    return;
                }
                _ => return self.end(v.node, &v),
            }
        }
    }

    /// A value a function returns: a selector's goes on from its call, a top-level function's to that function's callers.
    fn returned(&mut self, func: NodeId, v: &Value) -> Option<Value> {
        if let Some((selector, call)) = v.selector
            && selector == func
        {
            return Some(Value { node: call, rest: v.rest.clone(), picked: v.picked, selector: None });
        }
        // `useMemo(() => ({ add }), [add])`
        let call = self.f.nodes.parent_id(func);
        if matches!(self.f.nodes.kind(call), AstKind::CallExpression(c) if c.callee_name() == Some("useMemo")) {
            return Some(Value { node: call, ..v.clone() });
        }
        if self.f.is_top_function(func) {
            self.found(v.node, How::Returned(v.rest.clone()));
        } else {
            self.end(v.node, v);
        }
        None
    }

    /// The value goes where it cannot be followed.
    fn end(&mut self, at: NodeId, v: &Value) {
        self.lost(at, if v.picked { ACTION_ON } else { "hands the whole state on" });
    }
}
