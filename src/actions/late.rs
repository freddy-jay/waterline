//! Reads one source file for `results::late`: where a function asks for something with a value of a store, waits, and
//! then puts the answer into the same store, although the value may be another one by then.
//!
//! The order is that of the text, without the ways that end before the save. In doubt there is no line: when the value,
//! or something else that tells an old answer from a new one, is looked at between the last wait and the save, and when
//! the save names the value it asked for (`{ [id]: rows }`, `setRows(id, rows)`), so that the answer stays with it.

use rustc_hash::FxHashSet as HashSet;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, SymbolId};
use oxc_span::{GetSpan, Span};

use super::read::{File, Keys, Member, func_of, identifier, key_of};
use super::state::{self, StateKeys};
use crate::parse::js_text;

/// What a file is asked about one store.
pub struct Ask<'q> {
    /// The store's own name, when it is declared in this file.
    pub own: Option<&'q str>,
    /// Whether an import is the store: (specifier, imported name).
    pub import: &'q dyn Fn(&str, &str) -> bool,
    /// Declarations here that are the store or a part of it: their `set` and `get` are the store's.
    pub parts: &'q [String],
    /// Its actions.
    pub actions: &'q [Keys],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Save {
    /// `useBag.setState(...)`, `set(...)`.
    Own(StateKeys),
    /// By an action of the store.
    Action(Keys),
}

/// One value that is asked with, and one save of the answer.
#[derive(Debug, Clone)]
pub struct Late {
    /// The declaration it is in, and its place in the file.
    pub decl: String,
    pub pos: u32,
    pub key: String,
    /// The lines of the read, of the wait and of the save.
    pub read: u32,
    pub wait: u32,
    pub save: u32,
    /// The lines of the function.
    pub around: (u32, u32),
    pub by: Save,
    /// The save names the value that was asked with.
    pub names: bool,
}

/// How often a value may get another name.
const NAMES: usize = 64;

/// A value of the store, or an action of it that is called.
struct Value {
    /// The call that reads the state, None for a hook.
    from: Option<NodeId>,
    node: NodeId,
    path: Keys,
}

struct Wait {
    /// The `await`, or the call of `then`.
    node: NodeId,
    /// What is waited for.
    asks: Span,
    /// The function that goes on after it.
    inside: NodeId,
    /// The names of the answer, for `then`.
    gives: Vec<SymbolId>,
}

struct Call {
    node: NodeId,
    args: Span,
    by: Save,
    /// The names of the state in its updater.
    updater: Option<Span>,
}

struct Reader<'f, 'a, 'b> {
    f: &'f File<'a, 'b>,
}

fn holds(a: Span, b: Span) -> bool {
    a.start <= b.start && b.end <= a.end
}

fn is_function(k: AstKind) -> bool {
    matches!(k, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_))
}

/// A name of what tells whether the answer still counts: `cancelled`, `isStale()`, `latestRequest`.
fn is_guard(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["cancel", "abort", "stale", "latest", "mounted", "generation", "requestid", "iscurrent", "stillcurrent", "isactive", "disposed", "destroyed", "outdated", "superseded"].iter().any(|w| n.contains(w))
}

impl<'a> Reader<'_, 'a, '_> {
    fn span(&self, n: NodeId) -> Span {
        self.f.nodes.kind(n).span()
    }

    fn function(&self, n: NodeId) -> Option<NodeId> {
        self.f.nodes.ancestor_ids(n).find(|&a| is_function(self.f.nodes.kind(a)))
    }

    /// Out of parentheses, casts and `?.`.
    fn outer(&self, mut n: NodeId) -> NodeId {
        loop {
            let p = self.f.nodes.parent_id(n);
            match self.f.nodes.kind(p) {
                AstKind::ParenthesizedExpression(_) | AstKind::TSAsExpression(_) | AstKind::TSNonNullExpression(_) | AstKind::TSSatisfiesExpression(_) | AstKind::ChainExpression(_) => n = p,
                _ => return n,
            }
        }
    }

    /// Where the value at `n`, a part of the state, goes by its own name or another one.
    fn follow(&self, from: Option<NodeId>, n: NodeId, mut path: Keys, out: &mut Vec<Value>, left: usize) {
        let mut n = self.outer(n);
        while let AstKind::StaticMemberExpression(m) = self.f.nodes.parent_kind(n) {
            path.push(m.property.name.to_string());
            n = self.outer(self.f.nodes.parent_id(n));
        }
        if let AstKind::VariableDeclarator(d) = self.f.nodes.parent_kind(n)
            && left > 0
        {
            return self.pattern(from, &d.id, path, out, left - 1);
        }
        out.push(Value { from, node: n, path });
    }

    fn pattern(&self, from: Option<NodeId>, p: &BindingPattern<'a>, path: Keys, out: &mut Vec<Value>, left: usize) {
        match p {
            BindingPattern::BindingIdentifier(i) => {
                let s = i.symbol_id();
                if !self.f.scoping.symbol_is_mutated(s) {
                    self.f.refs(s).into_iter().for_each(|r| self.follow(from, r, path.clone(), out, left));
                }
            }
            BindingPattern::ObjectPattern(o) => {
                for bp in &o.properties {
                    if let Some(k) = key_of(&bp.key) {
                        let path = path.iter().cloned().chain([k]).collect();
                        self.pattern(from, &bp.value, path, out, left);
                    }
                }
            }
            BindingPattern::AssignmentPattern(a) => self.pattern(from, &a.left, path, out, left),
            BindingPattern::ArrayPattern(_) => {}
        }
    }

    fn called(&self, n: NodeId) -> Option<(NodeId, &CallExpression<'a>)> {
        let p = self.f.nodes.parent_id(n);
        match self.f.nodes.kind(p) {
            AstKind::CallExpression(c) if c.callee.span() == self.span(n) => Some((p, c)),
            _ => None,
        }
    }

    /// Every place that has a value made of `from`. A wait ends it: what it gives is the answer.
    fn made_of(&self, from: Vec<NodeId>, names: &[SymbolId], answer: bool) -> Vec<Span> {
        let nodes = self.f.nodes;
        let mut todo = from;
        let mut seen: HashSet<SymbolId> = names.iter().copied().collect();
        todo.extend(names.iter().flat_map(|&s| self.f.refs(s)));
        let mut out = Vec::new();
        while let Some(start) = todo.pop() {
            out.push(self.span(start));
            let mut at = start;
            let mut named: Vec<SymbolId> = Vec::new();
            loop {
                let (span, p) = (self.span(at), nodes.parent_id(at));
                match nodes.kind(p) {
                    AstKind::VariableDeclarator(d) => {
                        // Whether it worked is not the answer.
                        let error = |k: &PropertyKey| answer && key_of(k).is_some_and(|k| k.to_ascii_lowercase().contains("error"));
                        match &d.id {
                            BindingPattern::ObjectPattern(o) => {
                                named.extend(o.properties.iter().filter(|b| !error(&b.key)).flat_map(|b| b.value.get_binding_identifiers()).map(|i| i.symbol_id()));
                                named.extend(o.rest.iter().flat_map(|r| r.argument.get_binding_identifiers()).map(|i| i.symbol_id()));
                            }
                            id => named.extend(id.get_binding_identifiers().into_iter().map(|i| i.symbol_id())),
                        }
                        break;
                    }
                    AstKind::AssignmentExpression(a) if a.right.span() == span => {
                        if let AssignmentTarget::AssignmentTargetIdentifier(i) = &a.left {
                            named.extend(self.f.scoping.get_reference(i.reference_id()).symbol_id());
                        }
                        break;
                    }
                    AstKind::ForOfStatement(f) if f.right.span() == span => {
                        if let ForStatementLeft::VariableDeclaration(d) = &f.left {
                            named.extend(d.declarations.iter().flat_map(|d| d.id.get_binding_identifiers()).map(|i| i.symbol_id()));
                        }
                        break;
                    }
                    AstKind::AwaitExpression(_) if !answer => break,
                    AstKind::StaticMemberExpression(m) if !answer && matches!(m.property.name.as_str(), "then" | "finally") => break,
                    // `data.forEach((row) => ...)`, and `rows.push(data)`.
                    AstKind::CallExpression(c) => {
                        if c.callee.span() == span && answer {
                            for (params, _) in c.arguments.iter().filter_map(|a| a.as_expression()).filter_map(func_of) {
                                named.extend(params.items.iter().flat_map(|p| p.pattern.get_binding_identifiers()).map(|i| i.symbol_id()));
                            }
                        } else if let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression()
                            && matches!(m.property.name.as_str(), "push" | "unshift" | "set" | "add" | "append")
                            && let Expression::Identifier(i) = m.object.get_inner_expression()
                        {
                            named.extend(self.f.scoping.get_reference(i.reference_id()).symbol_id());
                        }
                    }
                    // The test of a condition is no part of its value.
                    AstKind::ConditionalExpression(c) if c.test.span() == span => break,
                    k if k.is_statement() || matches!(k, AstKind::FunctionBody(_) | AstKind::Program(_)) => break,
                    _ => {}
                }
                at = p;
            }
            for s in named {
                if seen.len() < NAMES && seen.insert(s) {
                    todo.extend(self.f.refs(s));
                }
            }
        }
        out
    }

    /// Whether the code at `b` may run after that at `a`, which stands before it.
    fn leads(&self, a: NodeId, b: NodeId) -> bool {
        let nodes = self.f.nodes;
        let to = self.span(b);
        let ends = |s: Option<&Statement>| matches!(s, Some(Statement::ReturnStatement(_) | Statement::ThrowStatement(_) | Statement::ContinueStatement(_) | Statement::BreakStatement(_)));
        let mut from = a;
        for up in nodes.ancestor_ids(a) {
            let (kind, span) = (nodes.kind(up), nodes.kind(up).span());
            if holds(span, to) {
                return match kind {
                    AstKind::IfStatement(i) => !(holds(i.consequent.span(), self.span(from)) && i.alternate.as_ref().is_some_and(|e| holds(e.span(), to))),
                    AstKind::ConditionalExpression(c) => !(holds(c.consequent.span(), self.span(from)) && holds(c.alternate.span(), to)),
                    _ => true,
                };
            }
            match kind {
                AstKind::BlockStatement(s) if ends(s.body.last()) => return false,
                AstKind::ReturnStatement(_) | AstKind::ThrowStatement(_) => return false,
                _ => {}
            }
            from = up;
        }
        true
    }

    fn waits(&self) -> Vec<Wait> {
        let mut out = Vec::new();
        for n in self.f.nodes.iter() {
            match n.kind() {
                AstKind::AwaitExpression(a) => {
                    if let Some(inside) = self.function(n.id()) {
                        out.push(Wait { node: n.id(), asks: a.argument.span(), inside, gives: Vec::new() });
                    }
                }
                AstKind::CallExpression(c) => {
                    if let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression()
                        && m.property.name == "then"
                        && let Some((params, inside)) = c.arguments.first().and_then(|a| a.as_expression()).and_then(func_of)
                    {
                        let gives = params.items.iter().flat_map(|p| p.pattern.get_binding_identifiers()).map(|i| i.symbol_id()).collect();
                        out.push(Wait { node: n.id(), asks: m.object.span(), inside, gives });
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Whether the function in `body` looks at the value again, or asks if the answer still counts, in the code `inside`.
    fn is_guarded(&self, inside: Span, body: Span, asked: &[Span], answer: &[Span], key: &str) -> bool {
        self.f.nodes.iter().filter(|n| holds(inside, n.kind().span())).any(|n| match n.kind() {
            AstKind::IdentifierReference(i) => {
                let Some(s) = self.f.scoping.get_reference(i.reference_id()).symbol_id() else { return is_guard(&i.name) };
                let at = self.span(self.f.scoping.symbol_declaration(s));
                // A counter outside of the function: `if (run !== latest) return`.
                let counter = self.f.scoping.symbol_is_mutated(s) && !holds(body, at);
                // `if (!stillOpen()) return`, a function made here, or one that looks at the value.
                let asks = self.called(n.id()).is_some_and(|(_, c)| {
                    c.arguments.is_empty() && holds(body, at)
                        || self.f.function_at(i).is_some_and(|(_, f)| {
                            let code = self.span(f);
                            self.f.nodes.iter().any(|m| matches!(m.kind(), AstKind::StaticMemberExpression(m) if m.property.name == key && holds(code, m.span)))
                        })
                });
                counter || asks || is_guard(&i.name)
            }
            AstKind::StaticMemberExpression(m) => m.property.name == "current" || is_guard(&m.property.name),
            // `if (!isOpen(cartId)) return`
            AstKind::CallExpression(c) => c.arguments.iter().any(|a| asked.iter().any(|s| holds(a.span(), *s))),
            AstKind::BinaryExpression(b) if b.operator.is_equality() => {
                let (l, r) = (b.left.span(), b.right.span());
                let has = |x: Span, list: &[Span]| list.iter().any(|s| holds(x, *s));
                let fixed = |e: &Expression| e.is_literal() || e.is_undefined();
                (has(l, asked) && !has(r, answer) && !fixed(&b.right)) || (has(r, asked) && !has(l, answer) && !fixed(&b.left))
            }
            _ => false,
        })
    }

    /// `assertOpen()`, `signal.throwIfAborted()`: a call that ends the function when the answer no longer counts.
    fn asserts(&self, c: &CallExpression) -> bool {
        c.callee_name().is_some_and(|n| ["assert", "ensure", "throwIf"].iter().any(|w| n.starts_with(w)))
    }

    /// Whether the value is only what does the asking: `client` in `client.list()`, not `rows` in `rows.map(...)`.
    fn is_tool(&self, value: Span) -> bool {
        const OF_DATA: [&str; 24] = ["map", "filter", "find", "flatMap", "slice", "join", "some", "every", "reduce", "concat", "at", "get", "has", "keys", "values", "entries", "includes", "trim", "split", "replace", "toString", "toLowerCase", "toUpperCase", "toISOString"];
        self.f.nodes.iter().any(|n| match n.kind() {
            AstKind::CallExpression(c) => c.callee.span().start == value.start && holds(c.callee.span(), value) && c.callee.get_inner_expression().is_member_expression() && !c.callee_name().is_some_and(|n| OF_DATA.contains(&n)),
            _ => false,
        })
    }

    /// Whether the save holds the answer. One that only changes the items that are there brings nothing back:
    /// `set((s) => ({ rows: s.rows.map((r) => (r.id === id ? answer : r)) }))`.
    fn puts(&self, s: &Call, answer: &[Span]) -> bool {
        let inside = |within: Span| answer.iter().copied().filter(move |a| holds(within, *a));
        let maps: Vec<Span> = self.f.nodes.iter().filter_map(|n| match n.kind() {
            AstKind::CallExpression(c) if holds(s.args, c.span) => match c.callee.get_inner_expression() {
                Expression::StaticMemberExpression(m) if m.property.name == "map" && inside(m.object.span()).next().is_none() => Some(Span::new(m.span.end, c.span.end)),
                _ => None,
            },
            _ => None,
        }).collect();
        inside(s.args).any(|a| !maps.iter().any(|m| holds(*m, a)))
    }

    /// A request that can be called off: `fetch(url, { signal })`.
    fn is_cancelled(&self, asks: Span) -> bool {
        self.f.nodes.iter().any(|n| match n.kind() {
            AstKind::ObjectProperty(p) => holds(asks, p.span) && key_of(&p.key).as_deref() == Some("signal"),
            AstKind::IdentifierReference(i) => i.name == "signal" && holds(asks, i.span),
            _ => false,
        })
    }
}

/// The names that the store goes by.
fn symbols(f: &File, ask: &Ask) -> Vec<SymbolId> {
    let mut out: Vec<SymbolId> = ask.own.and_then(|n| f.scoping.get_root_binding(n.into())).into_iter().collect();
    for st in &f.program.body {
        let Statement::ImportDeclaration(d) = st else { continue };
        for s in d.specifiers.iter().flatten() {
            let (sym, imported) = match s {
                ImportDeclarationSpecifier::ImportSpecifier(s) => (s.local.symbol_id(), s.imported.name().to_string()),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (s.local.symbol_id(), "default".to_string()),
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => continue,
            };
            if (ask.import)(&js_text(d.source.value), &imported) {
                out.push(sym);
            }
        }
    }
    out
}

/// What `ask` finds in a file.
pub fn read(f: &File, ask: &Ask) -> Vec<Late> {
    let r = Reader { f };
    let nodes = f.nodes;
    let mut values: Vec<Value> = Vec::new();
    let mut saves: Vec<Call> = Vec::new();
    let save = |node: NodeId, c: &CallExpression| {
        let updater = c.arguments.first().and_then(|a| a.as_expression()).filter(|e| func_of(e).is_some()).map(|e| e.span());
        Call { node, args: c.span, by: Save::Own(state::given(f, c)), updater }
    };
    let start = |n: NodeId, values: &mut Vec<Value>| r.follow(Some(n), n, Vec::new(), values, 4);
    let mut names = symbols(f, ask);
    for part in ask.parts {
        let Some(made) = f.creator(part) else { continue };
        for n in made.get.iter().flat_map(|&s| f.refs(s)) {
            if let Some((call, _)) = r.called(n) {
                start(call, &mut values);
            }
        }
        for n in made.set.iter().flat_map(|&s| f.refs(s)) {
            if let Some((call, c)) = r.called(n) {
                saves.push(save(call, c));
            }
        }
        names.extend(made.api);
    }
    for n in names.iter().flat_map(|&s| f.refs(s)) {
        let p = nodes.parent_id(n);
        match nodes.kind(p) {
            AstKind::StaticMemberExpression(m) => match (m.property.name.as_str(), r.called(p)) {
                ("getState", Some((call, _))) => start(call, &mut values),
                ("setState", Some((call, c))) => saves.push(save(call, c)),
                _ => {}
            },
            // `const setGuests = useCart((s) => s.setGuests)`
            AstKind::CallExpression(c) if c.callee.span() == r.span(n) => {
                let Some(d) = (match nodes.parent_kind(p) {
                    AstKind::VariableDeclarator(d) => Some(d),
                    _ => None,
                }) else { continue };
                let path = match c.arguments.first().and_then(|a| a.as_expression()).map(|e| e.get_inner_expression()) {
                    None => Vec::new(),
                    Some(Expression::ArrowFunctionExpression(a)) => match a.body.as_expression().and_then(|e| path_of(f, e, a.params.items.first().and_then(|p| identifier(&p.pattern)))) {
                        Some(p) => p,
                        None => continue,
                    },
                    _ => continue,
                };
                r.pattern(None, &d.id, path, &mut values, 2);
            }
            _ => {}
        }
    }
    for v in &values {
        if ask.actions.contains(&v.path)
            && let Some((call, c)) = r.called(v.node)
        {
            saves.push(Call { node: call, args: Span::new(c.callee.span().end, c.span.end), by: Save::Action(v.path.clone()), updater: None });
        }
    }
    let of_state = |v: &&Value| !v.path.is_empty() && !ask.actions.iter().any(|a| a.starts_with(&v.path) || v.path.starts_with(a));
    if saves.is_empty() || !values.iter().any(|v| v.from.is_some() && of_state(&v)) {
        return Vec::new();
    }
    let waits = r.waits();
    let mut asked: Vec<(NodeId, String, Vec<NodeId>)> = Vec::new();
    for v in values.iter().filter(of_state) {
        let Some(from) = v.from else { continue };
        match asked.iter_mut().find(|a| a.0 == from && a.1 == v.path[0]) {
            Some(a) => a.2.push(v.node),
            None => asked.push((from, v.path[0].clone(), vec![v.node])),
        }
    }
    let mut out = Vec::new();
    for (from, key, at) in asked {
        let Some(func) = r.function(from) else { continue };
        let body = r.span(func);
        let uses = r.made_of(at, &[], false);
        for w in &waits {
            let wait = r.span(w.node);
            let first = r.span(from);
            if !holds(body, wait) || first.start >= w.asks.end || !uses.iter().any(|u| holds(w.asks, *u) && !r.is_tool(*u)) || !r.leads(from, w.node) {
                continue;
            }
            let answer = r.made_of(if w.gives.is_empty() { vec![w.node] } else { Vec::new() }, &w.gives, true);
            for s in &saves {
                let span = r.span(s.node);
                let after = span.start >= w.asks.end || holds(span, wait);
                if !after || !nodes.ancestor_ids(s.node).any(|a| a == w.inside) || !r.puts(s, &answer) || !r.leads(w.node, s.node) {
                    continue;
                }
                // The last wait before the save.
                let last = waits.iter().filter(|l| nodes.ancestor_ids(s.node).any(|a| a == l.inside)).filter(|l| l.asks.end <= span.start && l.asks.end >= w.asks.end && r.leads(l.node, s.node)).max_by_key(|l| l.asks.end).unwrap_or(w);
                let since = |p: Span| p.start >= last.asks.end && p.start < span.end;
                let again = |v: &&Value| v.from.is_some_and(|f| since(r.span(f)) && f != from) && v.path.first() == Some(&key);
                if values.iter().any(|v| again(&v)) {
                    continue;
                }
                // `setState((s) => (s.cartId === cartId ? { guests } : s))`
                if s.updater.is_some_and(|u| reads_state(f, u, &key)) {
                    continue;
                }
                let tests = nodes.iter().filter_map(|n| match n.kind() {
                    AstKind::IfStatement(i) => Some(i.test.span()),
                    AstKind::ConditionalExpression(c) => Some(c.test.span()),
                    // `isOpen() && set({ guests })`
                    AstKind::LogicalExpression(l) if holds(l.right.span(), span) => Some(l.left.span()),
                    _ => None,
                });
                let asserted = || nodes.iter().any(|n| matches!(n.kind(), AstKind::CallExpression(c) if since(c.span) && r.asserts(c)));
                let fresh: Vec<Span> = values.iter().filter(|v| v.from.is_some_and(|f| since(r.span(f)))).map(|v| r.span(v.node)).collect();
                let compared = |t: Span| nodes.iter().any(|n| matches!(n.kind(), AstKind::BinaryExpression(b) if b.operator.is_equality() && holds(t, b.span) && fresh.iter().any(|v| holds(b.span, *v))));
                if tests.filter(|t| since(*t)).any(|t| r.is_guarded(t, body, &uses, &answer, &key) || compared(t)) || asserted() || r.is_cancelled(w.asks) {
                    continue;
                }
                let waited_again = values.iter().any(|v| v.from.is_some_and(|f| r.span(f).start >= w.asks.end && r.span(f).start < last.asks.end) && v.path.first() == Some(&key));
                let shown = if waited_again { last } else { w };
                let named = uses.iter().any(|u| holds(s.args, *u));
                out.push(Late { decl: f.decl_of(from), pos: first.start, key: key.clone(), read: f.line(first.start), wait: f.line(line_at(f, shown)), save: f.line(at_name(f, s.node)), around: (f.line(body.start), f.line(body.end)), by: s.by.clone(), names: named });
            }
        }
    }
    out.sort_by_key(|l| (l.pos, l.key.clone(), l.wait, l.save));
    out
}

fn line_at(f: &File, w: &Wait) -> u32 {
    f.nodes.kind(w.node).span().start
}

/// Where the name of the function that a call runs stands: a chain may start lines before it.
fn at_name(f: &File, call: NodeId) -> u32 {
    match f.nodes.kind(call) {
        AstKind::CallExpression(c) => match c.callee.get_inner_expression() {
            Expression::StaticMemberExpression(m) => m.property.span.start,
            e => e.span().start,
        },
        k => k.span().start,
    }
}

/// `s.actions.add`, for the state `s`.
fn path_of(f: &File, e: &Expression, state: Option<SymbolId>) -> Option<Keys> {
    let mut path = Vec::new();
    let mut e = e.get_inner_expression();
    while let Expression::StaticMemberExpression(m) = e {
        path.insert(0, m.property.name.to_string());
        e = m.object.get_inner_expression();
    }
    match e {
        Expression::Identifier(i) if state.is_some() && f.scoping.get_reference(i.reference_id()).symbol_id() == state => Some(path),
        _ => None,
    }
}

/// Whether code of the store reads `key` of the state it is given: `(s) => s.cartId`, `({ cartId }) => ...`.
fn reads_state(f: &File, inside: Span, key: &str) -> bool {
    f.nodes.iter().filter(|n| holds(inside, n.kind().span())).any(|n| {
        let params = match n.kind() {
            AstKind::ArrowFunctionExpression(a) => &a.params,
            AstKind::Function(x) => &x.params,
            _ => return false,
        };
        let Some(first) = params.items.first() else { return false };
        match &first.pattern {
            BindingPattern::ObjectPattern(o) => o.properties.iter().any(|p| key_of(&p.key).as_deref() == Some(key)),
            BindingPattern::BindingIdentifier(i) => f.refs(i.symbol_id()).into_iter().any(|r| matches!(f.nodes.parent_kind(r), AstKind::StaticMemberExpression(m) if m.property.name == key)),
            _ => false,
        }
    })
}

/// What an action does with a key of the state.
#[derive(Debug, Clone, Copy, Default)]
pub struct About {
    /// It looks at it, by `get()` or in an updater.
    pub reads: bool,
    /// It sets it to nothing, or to what it was at the start.
    pub clears: bool,
}

fn is_nothing(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::NullLiteral(_) => true,
        Expression::StringLiteral(s) => s.value.is_empty(),
        Expression::ArrayExpression(a) => a.elements.is_empty(),
        Expression::ObjectExpression(o) => o.properties.is_empty(),
        e => e.is_undefined() || names_start(e),
    }
}

/// `initialState`, `INITIAL.cart`, `useCart.getInitialState()`, `{ ...emptyCart }`.
fn names_start(e: &Expression) -> bool {
    let is = |n: &str| {
        let n = n.to_ascii_lowercase();
        ["initial", "default", "empty", "getinitial"].iter().any(|w| n.starts_with(w)) || n.contains("initialstate") || n.contains("defaultstate")
    };
    match e.get_inner_expression() {
        Expression::Identifier(i) => is(&i.name),
        Expression::StaticMemberExpression(m) => is(&m.property.name) || names_start(&m.object),
        Expression::CallExpression(c) => names_start(&c.callee),
        _ => false,
    }
}

/// Whether the call `c` of `set(...)` or `setState(...)` clears `key` of a store.
fn clears(f: &File, c: &CallExpression, key: &str) -> bool {
    let Some(arg) = c.arguments.first().and_then(|a| a.as_expression()) else { return false };
    // Of the state itself, not of something in it: `set({ tabs: { cart: null } })`.
    let own = |n: NodeId| !f.nodes.ancestor_kinds(n).take_while(|k| k.span() != arg.span()).any(|k| matches!(k, AstKind::ObjectProperty(_)));
    names_start(arg)
        || f.nodes.iter().filter(|o| holds(arg.span(), o.kind().span())).any(|o| match o.kind() {
            AstKind::ObjectProperty(p) => key_of(&p.key).as_deref() == Some(key) && is_nothing(&p.value) && own(o.id()),
            AstKind::SpreadElement(s) => names_start(&s.argument) && own(o.id()),
            AstKind::AssignmentExpression(a) => is_nothing(&a.right) && matches!(&a.left, AssignmentTarget::StaticMemberExpression(m) if m.property.name == key),
            _ => false,
        })
}

/// The calls of `set(...)` and `setState(...)` in a file.
fn sets<'b>(f: &File<'_, 'b>) -> Vec<&'b CallExpression<'b>> {
    let call = |k: AstKind<'b>| match k {
        AstKind::CallExpression(c) if matches!(c.callee_name(), Some("set" | "setState")) => Some(c),
        _ => None,
    };
    f.nodes.iter().filter_map(|n| call(n.kind())).collect()
}

/// What each of `actions` of the store or slice `name` does with `key`.
pub fn about(f: &File, name: &str, actions: &[&Member], key: &str) -> Vec<About> {
    let Some(made) = f.creator(name) else { return vec![About::default(); actions.len()] };
    let r = Reader { f };
    let mut values = Vec::new();
    for n in made.get.iter().flat_map(|&s| f.refs(s)) {
        if let Some((call, _)) = r.called(n) {
            r.follow(Some(call), call, Vec::new(), &mut values, 4);
        }
    }
    let asks: Vec<Span> = values.iter().filter(|v| v.path.first().is_some_and(|k| k == key)).filter_map(|v| v.from).map(|n| r.span(n)).collect();
    let sets = sets(f);
    let one = |m: &&Member| {
        let inside = |s: Span| m.spans.iter().any(|&(a, b)| a <= s.start && s.end <= b);
        let own = || sets.iter().filter(|c| inside(c.span));
        About { reads: asks.iter().any(|s| inside(*s)) || own().any(|c| reads_state(f, c.span, key)), clears: own().any(|c| clears(f, c, key)) }
    };
    actions.iter().map(one).collect()
}

/// Whether a declaration outside the store clears `key`.
pub fn clears_in(f: &File, decl: &str, key: &str) -> bool {
    f.function_of(decl).is_some_and(|(_, n)| sets(f).into_iter().any(|c| holds(f.nodes.kind(n).span(), c.span) && clears(f, c, key)))
}
