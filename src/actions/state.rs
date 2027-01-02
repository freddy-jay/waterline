//! Reads one source file for `results`: which keys of a Zustand store a declaration writes, and which it reads while
//! it draws. What cannot be read counts as any key.

use std::collections::BTreeSet;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, SymbolId};
use oxc_span::GetSpan;

use super::drawn::{may_draw, name_may_draw};
use super::read::{File, Func, Member, func_of, identifier, key_of, with_file};
use crate::parse::js_text;

/// After a key that is read by calling it: `s.open()`.
pub const CALLED: &str = "()";

/// Some keys of a store's state, or any of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateKeys {
    pub named: BTreeSet<String>,
    pub any: bool,
    /// Those of `named` whose value may be drawn (see `drawn`). Only for keys that are read.
    pub drawn: BTreeSet<String>,
}

impl StateKeys {
    pub fn is_empty(&self) -> bool {
        !self.any && self.named.is_empty()
    }

    pub fn add(&mut self, o: &StateKeys) {
        self.any |= o.any;
        self.named.extend(o.named.iter().cloned());
        self.drawn.extend(o.drawn.iter().cloned());
    }

    fn key(&mut self, k: Option<String>) {
        match k {
            Some(k) => {
                self.named.insert(k);
            }
            None => self.any = true,
        }
    }

    /// A key that is read. `drawn`: its value may be drawn.
    fn read(&mut self, k: Option<String>, drawn: bool) {
        self.drawn.extend(k.clone().filter(|_| drawn));
        self.key(k);
    }
}

/// What a file does with a store: (declaration, keys).
#[derive(Debug, Default)]
pub struct Touches {
    /// `useBag.setState({ count: 0 })`.
    pub writes: Vec<(String, StateKeys)>,
    /// `useBag((s) => s.count)`: read by a hook, so the component draws again with the new value.
    pub reads: Vec<(String, StateKeys)>,
    /// `useBag.getState().count`: read once, when the code runs.
    pub asks: Vec<(String, StateKeys)>,
}

/// What a file does with the store that `own` (its name here) or `import` (specifier, imported name) stands for.
pub(super) fn touches(f: &File, own: Option<&str>, import: &dyn Fn(&str, &str) -> bool) -> Touches {
    let mut out = Touches::default();
    let mut stores: Vec<SymbolId> = own.and_then(|n| f.scoping.get_root_binding(n.into())).into_iter().collect();
    for st in &f.program.body {
        let Statement::ImportDeclaration(d) = st else { continue };
        let spec = js_text(d.source.value);
        for s in d.specifiers.iter().flatten() {
            let (sym, imported) = match s {
                ImportDeclarationSpecifier::ImportSpecifier(s) => (s.local.symbol_id(), s.imported.name().to_string()),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (s.local.symbol_id(), "default".to_string()),
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => continue,
            };
            if import(&spec, &imported) {
                stores.push(sym);
            }
        }
    }
    for r in stores.into_iter().flat_map(|s| f.refs(s)) {
        store(f, r, &mut out);
    }
    out
}

/// The keys an action writes, and the other actions of the store it runs. `name`: the store or slice that holds it.
pub fn action_writes(path: &str, text: &str, name: &str, action: &Member) -> Option<(StateKeys, Vec<Vec<String>>)> {
    with_file(path, text, |f| {
        let read = f.creator(name)?;
        let inside = |n: NodeId| {
            let at = f.nodes.kind(n).span().start;
            action.spans.iter().any(|&(a, b)| at >= a && at < b)
        };
        let mut keys = StateKeys::default();
        let mut runs = Vec::new();
        for r in read.set.iter().flat_map(|&s| f.refs(s)).filter(|&r| inside(r)) {
            match f.nodes.parent_kind(r) {
                AstKind::CallExpression(c) if c.callee.span() == f.nodes.kind(r).span() => written(f, c.arguments.first(), &mut keys),
                _ => keys.any = true,
            }
        }
        // `api.setState(...)`, and the store by its own name.
        let own = f.scoping.get_root_binding(name.into());
        for r in read.api.iter().copied().chain(own).flat_map(|s| f.refs(s)).filter(|&r| inside(r)) {
            if let Some(c) = member_call(f, r, "setState") {
                written(f, c.arguments.first(), &mut keys);
            }
        }
        // `get().add()`
        for r in read.get.iter().flat_map(|&s| f.refs(s)).filter(|&r| inside(r)) {
            let mut n = f.nodes.parent_id(r);
            let mut path = Vec::new();
            loop {
                n = f.nodes.parent_id(n);
                match f.nodes.kind(n) {
                    AstKind::StaticMemberExpression(m) => path.push(m.property.name.to_string()),
                    AstKind::CallExpression(_) if !path.is_empty() => {
                        runs.push(path);
                        break;
                    }
                    _ => break,
                }
            }
        }
        Some((keys, runs))
    })?
}

/// The keys a function of the store reads to give its value: `open: () => get().orders.filter(...)`. `name`: the store
/// or slice that holds it.
pub fn action_reads(path: &str, text: &str, name: &str, action: &Member) -> StateKeys {
    let read = |f: &File| {
        let mut keys = StateKeys::default();
        for r in f.creator(name).iter().flat_map(|c| &c.get).flat_map(|&s| f.refs(s)) {
            let at = f.nodes.kind(r).span();
            let call = f.nodes.parent_id(r);
            let inside = action.spans.iter().any(|&(a, b)| at.start >= a && at.start < b);
            if inside && matches!(f.nodes.kind(call), AstKind::CallExpression(c) if c.callee.span() == at) {
                value(f, call, &mut keys);
            }
        }
        keys
    };
    with_file(path, text, read).unwrap_or_default()
}

/// `x.name(...)`, for a reference to `x`.
fn member_call<'a, 'b>(f: &File<'a, 'b>, r: NodeId, name: &str) -> Option<&'b CallExpression<'a>> {
    let m = f.nodes.parent_id(r);
    match (f.nodes.kind(m), f.nodes.parent_kind(m)) {
        (AstKind::StaticMemberExpression(s), AstKind::CallExpression(c)) if s.property.name == name && c.callee.span() == s.span => Some(c),
        _ => None,
    }
}

fn store(f: &File, r: NodeId, out: &mut Touches) {
    let span = f.nodes.kind(r).span();
    let p = f.nodes.parent_id(r);
    let mut keys = StateKeys::default();
    if let Some(c) = member_call(f, r, "setState") {
        written(f, c.arguments.first(), &mut keys);
        out.writes.push((f.decl_of(r), keys));
        return;
    }
    if member_call(f, r, "getState").is_some() {
        value(f, f.nodes.parent_id(p), &mut keys);
        if !keys.is_empty() {
            out.asks.push((f.decl_of(r), keys));
        }
        return;
    }
    // `const bag = useBag.getState`, and then `bag().count`.
    if let (AstKind::StaticMemberExpression(m), AstKind::VariableDeclarator(d)) = (f.nodes.kind(p), f.nodes.parent_kind(p))
        && m.property.name == "getState"
        && let BindingPattern::BindingIdentifier(id) = &d.id
    {
        for call in f.refs(id.symbol_id()).into_iter().map(|n| (f.nodes.kind(n).span(), f.nodes.parent_id(n))) {
            let mut keys = StateKeys::default();
            if matches!(f.nodes.kind(call.1), AstKind::CallExpression(c) if c.callee.span() == call.0) {
                value(f, call.1, &mut keys);
            }
            if !keys.is_empty() {
                out.asks.push((f.decl_of(call.1), keys));
            }
        }
        return;
    }
    let AstKind::CallExpression(c) = f.nodes.kind(p) else { return };
    let selector = if c.callee.span() == span {
        c.arguments.first()
    } else if c.arguments.first().is_some_and(|a| a.span() == span) {
        // `useStore(bag, selector)`; another function given the store may read any of it. Only a hook draws again:
        // `await loaded(bag)` in a function asks once. Outside of functions the call may make a hook of the store.
        if !matches!(c.callee_name(), Some("useStore" | "useStoreWithEqualityFn")) {
            keys.any = true;
            let runs = f.nodes.ancestor_kinds(p).any(|k| matches!(k, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)));
            let hook = c.callee_name().is_some_and(|n| n.starts_with("use"));
            if runs && !hook { &mut out.asks } else { &mut out.reads }.push((f.decl_of(r), keys));
            return;
        }
        c.arguments.get(1)
    } else {
        return;
    };
    match selector {
        None => value(f, p, &mut keys),
        Some(a) => match a.as_expression().and_then(|e| selector_of(f, e)) {
            Some((params, _)) => {
                if let Some(first) = params.items.first() {
                    pattern(f, &first.pattern, &mut keys);
                }
            }
            None => keys.any = true,
        },
    }
    if !keys.is_empty() {
        out.reads.push((f.decl_of(r), keys));
    }
}

/// The function of `(s) => s.count`, `useShallow((s) => ...)`, or a name for one in this file.
fn selector_of<'a, 'b>(f: &File<'a, 'b>, e: &'b Expression<'a>) -> Option<Func<'a, 'b>> {
    match e.get_inner_expression() {
        Expression::CallExpression(c) => selector_of(f, c.arguments.first()?.as_expression()?),
        Expression::Identifier(id) => f.function_at(id),
        e => func_of(e),
    }
}

/// The first keys read of the names in a pattern that holds the state.
fn pattern(f: &File, p: &BindingPattern, keys: &mut StateKeys) {
    match p {
        BindingPattern::BindingIdentifier(id) => {
            for r in f.refs(id.symbol_id()) {
                value(f, r, keys);
            }
        }
        BindingPattern::ObjectPattern(o) => {
            for bp in &o.properties {
                keys.read(key_of(&bp.key), name_may_draw(f, &bp.value));
            }
            keys.any |= o.rest.is_some();
        }
        BindingPattern::AssignmentPattern(a) => pattern(f, &a.left, keys),
        BindingPattern::ArrayPattern(_) => keys.any = true,
    }
}

/// The first key read of a node that holds the whole state.
fn value(f: &File, n: NodeId, keys: &mut StateKeys) {
    let mut n = n;
    loop {
        let p = f.nodes.parent_id(n);
        match f.nodes.kind(p) {
            AstKind::ParenthesizedExpression(_) | AstKind::TSAsExpression(_) | AstKind::TSNonNullExpression(_) | AstKind::ChainExpression(_) => n = p,
            AstKind::StaticMemberExpression(m) => {
                // `s.open()` gives what the function reads.
                let called = matches!(f.nodes.parent_kind(p), AstKind::CallExpression(c) if c.callee.span() == m.span);
                let key = format!("{}{}", m.property.name, if called { CALLED } else { "" });
                return keys.read(Some(key), may_draw(f, p));
            }
            AstKind::VariableDeclarator(d) => return pattern(f, &d.id, keys),
            AstKind::ExpressionStatement(_) => return,
            _ => {
                keys.any = true;
                return;
            }
        }
    }
}

/// The keys that `set(arg)` writes.
fn written(f: &File, arg: Option<&Argument>, keys: &mut StateKeys) {
    match arg.and_then(|a| a.as_expression()) {
        Some(e) => partial(f, e, None, keys),
        None => keys.any = true,
    }
}

/// The keys that a call of `set` or `setState` writes.
pub(super) fn given(f: &File, c: &CallExpression) -> StateKeys {
    let mut keys = StateKeys::default();
    written(f, c.arguments.first(), &mut keys);
    keys
}

/// The keys of the object `e` gives; `state`: the updater's own parameter, which changes nothing when it is returned.
fn partial(f: &File, e: &Expression, state: Option<SymbolId>, keys: &mut StateKeys) {
    let is_state = |e: &Expression| {
        matches!(e.get_inner_expression(), Expression::Identifier(id)
            if state.is_some() && f.scoping.get_reference(id.reference_id()).symbol_id() == state)
    };
    match e.get_inner_expression() {
        Expression::ObjectExpression(o) => {
            for p in &o.properties {
                match p {
                    ObjectPropertyKind::ObjectProperty(p) => keys.key(key_of(&p.key)),
                    ObjectPropertyKind::MethodProperty(p) => keys.key(key_of(&p.key)),
                    ObjectPropertyKind::SpreadProperty(s) if is_state(&s.argument) => {}
                    ObjectPropertyKind::SpreadProperty(_) => keys.any = true,
                }
            }
        }
        Expression::ConditionalExpression(c) => {
            partial(f, &c.consequent, state, keys);
            partial(f, &c.alternate, state, keys);
        }
        e if is_state(e) => {}
        Expression::ArrowFunctionExpression(a) if a.body.as_expression().is_some() => {
            let state = a.params.items.first().and_then(|p| identifier(&p.pattern));
            if let Some(e) = a.body.as_expression() {
                partial(f, e, state, keys);
            }
        }
        // `produce((s) => { s.count++ })` is given the updater.
        Expression::CallExpression(c) if c.callee_name() == Some("produce") => match c.arguments.first().and_then(|a| a.as_expression()) {
            Some(e) => partial(f, e, None, keys),
            None => keys.any = true,
        },
        e => match func_of(e) {
            Some(func) => updater(f, func, keys),
            None => keys.any = true,
        },
    }
}

/// `(s) => { return { count: 0 } }`, or with immer `(s) => { s.count = 0 }`.
fn updater(f: &File, (params, node): Func, keys: &mut StateKeys) {
    let state = params.items.first().and_then(|p| identifier(&p.pattern));
    let own = |n: NodeId| {
        f.nodes.ancestor_ids(n).find(|&a| matches!(f.nodes.kind(a), AstKind::Function(_) | AstKind::ArrowFunctionExpression(_))) == Some(node)
    };
    let span = f.nodes.kind(node).span();
    for n in f.nodes.iter().filter(|n| matches!(n.kind(), AstKind::ReturnStatement(r) if r.span.start >= span.start && r.span.end <= span.end)) {
        if let AstKind::ReturnStatement(r) = n.kind()
            && own(n.id())
            && let Some(e) = &r.argument
        {
            partial(f, e, state, keys);
        }
    }
    for r in state.map_or(Vec::new(), |s| f.refs(s)) {
        // `s.rows[0].name = x`, `s.rows.push(x)`: the first key of a path that is assigned, deleted or called.
        let mut first = None;
        let mut n = r;
        loop {
            let (at, p) = (f.nodes.kind(n).span(), f.nodes.parent_id(n));
            match f.nodes.kind(p) {
                AstKind::StaticMemberExpression(m) => {
                    first.get_or_insert(Some(m.property.name.to_string()));
                }
                AstKind::ComputedMemberExpression(m) if m.object.span() == at => {
                    first.get_or_insert(None);
                }
                AstKind::TSNonNullExpression(_) | AstKind::ParenthesizedExpression(_) | AstKind::ChainExpression(_) => {}
                AstKind::AssignmentExpression(a) if a.left.span() == at => break,
                AstKind::UpdateExpression(_) => break,
                AstKind::UnaryExpression(u) if u.operator == UnaryOperator::Delete => break,
                AstKind::CallExpression(c) if c.callee.span() == at => {
                    let changes = ["push", "pop", "shift", "unshift", "splice", "sort", "reverse", "set", "add", "delete", "clear", "fill"];
                    if !c.callee_name().is_some_and(|n| changes.contains(&n)) {
                        first = None;
                    }
                    break;
                }
                _ => {
                    first = None;
                    break;
                }
            }
            n = p;
        }
        if let Some(k) = first {
            keys.key(k);
        }
    }
}
