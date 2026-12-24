//! Where the data that a function loads goes: into the keys of a store, into a function that is called with it, or back
//! to the caller. `const rows = await loadOrders(); useBag.setState({ orders: rows })` carries `loadOrders` to `orders`;
//! `await loadOrders(); useBag.setState({ ready: true })` carries it nowhere.
//!
//! A value is followed back through local names: what made them, what they are assigned, and the call that hands a
//! callback its argument (`load().then((rows) => ...)`). A condition carries nothing.

use std::collections::{BTreeSet, HashMap, HashSet};

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, SymbolId};
use oxc_span::{GetSpan, Span};
use rustc_hash::FxHashSet;

use super::read::{File, Member, key_of, with_file};
use super::state::StateKeys;
use crate::parse::js_text;

/// What stands for the data in the source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Word {
    /// A function or a constant of the code.
    Name(String),
    /// A table or a function of the database: a text that has it, or, when no text does, any call to the database.
    Text(String),
}

#[derive(Debug, Default)]
pub struct Carried {
    /// `useBag.setState({ orders: rows })`: the store, by the name its own file has for it, and the keys. Of an action:
    /// the creator's `set`, with no name.
    pub sets: Vec<(Option<String>, StateKeys)>,
    /// The last names of the functions called with it: `useBag.getState().setOrders(rows)`.
    pub given: BTreeSet<String>,
    /// The declaration gives it back.
    pub returned: bool,
}

struct Carry<'f, 'a, 'b> {
    f: &'f File<'a, 'b>,
    /// Where the word is.
    from: Vec<u32>,
    /// The local names, where they are read.
    names: Vec<(u32, SymbolId)>,
}

/// What to read: what the declaration `decl`, or an action of the store `decl`, does with `word`.
pub struct Ask<'q> {
    pub decl: &'q str,
    pub action: Option<&'q Member>,
    pub word: &'q Word,
}

/// The answer to each of `asks` about one file, which is parsed once. None when it cannot be read.
pub fn read(path: &str, text: &str, asks: &[Ask]) -> Option<Vec<Carried>> {
    with_file(path, text, |f| {
        let mut own: HashMap<&str, String> = HashMap::new();
        for s in f.program.body.iter().filter_map(|s| if let Statement::ImportDeclaration(d) = s { Some(d) } else { None }).flat_map(|d| d.specifiers.iter().flatten()) {
            if let ImportDeclarationSpecifier::ImportSpecifier(s) = s {
                own.insert(s.local.name.as_str(), s.imported.name().to_string());
            }
        }
        let mut words: HashMap<&Word, Carry> = HashMap::new();
        asks.iter().map(|a| words.entry(a.word).or_insert_with(|| Carry::new(f, a.word, &own)).read(a, &own)).collect()
    })
}

trait NodeOf {
    fn as_identifier_id(&self) -> Option<NodeId>;
}

impl NodeOf for Expression<'_> {
    fn as_identifier_id(&self) -> Option<NodeId> {
        if let Expression::Identifier(id) = self { Some(id.node_id.get()) } else { None }
    }
}

impl<'f, 'a, 'b> Carry<'f, 'a, 'b> {
    fn new(f: &'f File<'a, 'b>, word: &Word, own: &HashMap<&str, String>) -> Self {
        let (mut from, mut names, mut calls) = (Vec::new(), Vec::new(), Vec::new());
        let part = |c: char| c.is_alphanumeric() || c == '_';
        let has = |text: &str, w: &str| text.match_indices(w).any(|(i, _)| !text[..i].ends_with(part) && !text[i + w.len()..].starts_with(part));
        for n in f.nodes.iter() {
            let at = n.kind().span().start;
            match (n.kind(), word) {
                (AstKind::IdentifierReference(id), w) => {
                    let sym = f.scoping.get_reference(id.reference_id()).symbol_id();
                    if let Some(s) = sym.filter(|&s| f.scoping.symbol_scope_id(s) != f.scoping.root_scope_id()) {
                        names.push((at, s));
                    } else if matches!(w, Word::Name(w) if own.get(id.name.as_str()).map_or(id.name.as_str(), String::as_str) == w) {
                        from.push(at);
                    }
                }
                (AstKind::StaticMemberExpression(m), Word::Name(w)) if m.property.name == w.as_str() => from.push(m.property.span.start),
                (AstKind::StaticMemberExpression(m), Word::Text(_)) if matches!(m.property.name.as_str(), "from" | "rpc") => {
                    if matches!(f.nodes.parent_kind(n.id()), AstKind::CallExpression(c) if c.callee.span() == m.span) {
                        calls.push(m.property.span.start);
                    }
                }
                (AstKind::StringLiteral(s), Word::Text(w)) if has(&js_text(s.value), w) => from.push(at),
                _ => {}
            }
        }
        if from.is_empty() {
            from = calls;
        }
        from.sort_unstable();
        names.sort_unstable_by_key(|n| n.0);
        Carry { f, from, names }
    }

    /// What the declaration, or its action, does with the word.
    fn read(&self, ask: &Ask, own: &HashMap<&str, String>) -> Carried {
        let (c, f, &Ask { decl, action, .. }) = (self, self.f, ask);
        let mut out = Carried::default();
        if c.from.is_empty() {
            return out;
        }
        let functions = |n: NodeId| f.nodes.ancestor_kinds(n).filter(|k| matches!(k, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_))).count();
        let set: HashSet<NodeId> = action.and_then(|_| f.creator(decl)).iter().flat_map(|r| &r.set).flat_map(|&s| f.refs(s)).collect();
        for n in f.nodes.iter() {
            let at = n.kind().span();
            let inside = || match action {
                Some(a) => a.spans.iter().any(|&(x, y)| at.start >= x && at.start < y),
                None => f.decl_of(n.id()) == decl,
            };
            match n.kind() {
                AstKind::CallExpression(call) => {
                    let args = || call.arguments.iter().filter(|a| c.carries(a.span()));
                    let store = match call.callee.get_inner_expression() {
                        Expression::Identifier(_) => call.callee.get_inner_expression().as_identifier_id().filter(|id| set.contains(id)).map(|_| None),
                        Expression::StaticMemberExpression(m) if m.property.name == "setState" => match m.object.get_inner_expression() {
                            Expression::Identifier(o) => Some(Some(own.get(o.name.as_str()).cloned().unwrap_or_else(|| o.name.to_string()))),
                            _ => None,
                        },
                        _ => None,
                    };
                    if args().next().is_none() || !inside() {
                        continue;
                    }
                    match (store, call.arguments.first()) {
                        (Some(store), Some(a)) => {
                            let keys = c.keys(a.span());
                            if !keys.is_empty() {
                                out.sets.push((store, keys));
                            }
                        }
                        _ => out.given.extend(call.callee_name().map(String::from)),
                    }
                }
                AstKind::ReturnStatement(r) if action.is_none() && !out.returned => {
                    out.returned = functions(n.id()) == 1 && r.argument.as_ref().is_some_and(|a| c.carries(a.span())) && inside();
                }
                // `(id) => load(id)`, and a value that is no function: all of it.
                AstKind::VariableDeclarator(d) if action.is_none() && !out.returned && d.id.get_binding_identifier().is_some_and(|i| i.name == decl) && functions(n.id()) == 0 => {
                    let value = d.init.as_ref().and_then(|e| match e.get_inner_expression() {
                        Expression::ArrowFunctionExpression(a) => a.body.as_expression().map(|e| e.span()),
                        Expression::FunctionExpression(_) => None,
                        e => Some(e.span()),
                    });
                    out.returned = value.is_some_and(|s| c.carries(s));
                }
                _ => {}
            }
        }
        out
    }

    /// Whether what is written at `span` is made from the word.
    fn carries(&self, span: Span) -> bool {
        let (mut seen, mut todo) = (FxHashSet::default(), vec![span]);
        while let Some(s) = todo.pop() {
            let first = self.from.partition_point(|&p| p < s.start);
            if self.from.get(first).is_some_and(|&p| p < s.end) {
                return true;
            }
            let first = self.names.partition_point(|n| n.0 < s.start);
            for &(_, sym) in self.names[first..].iter().take_while(|n| n.0 < s.end) {
                if seen.insert(sym) {
                    self.origins(sym, &mut todo);
                }
            }
        }
        false
    }

    /// What gives a local name its value.
    fn origins(&self, sym: SymbolId, out: &mut Vec<Span>) {
        let nodes = self.f.nodes;
        let decl = self.f.scoping.symbol_declaration(sym);
        match nodes.kind(decl) {
            AstKind::VariableDeclarator(d) => match &d.init {
                Some(init) => out.push(one_of(&d.id, sym, init).unwrap_or_else(|| init.span())),
                None => {
                    if let AstKind::ForOfStatement(f) = nodes.parent_kind(nodes.parent_id(decl)) {
                        out.push(f.right.span());
                    }
                }
            },
            // `load().then((rows) => ...)`, `rows.map((r) => ...)`: what stands before the call.
            AstKind::FormalParameter(_) => {
                let function = nodes.ancestor_ids(decl).find(|&a| matches!(nodes.kind(a), AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)));
                if let Some(AstKind::CallExpression(c)) = function.map(|f| nodes.parent_kind(f))
                    && let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression()
                {
                    out.push(m.object.span());
                }
            }
            AstKind::Function(f) => out.push(f.span),
            _ => {}
        }
        for &r in self.f.scoping.get_resolved_reference_ids(sym) {
            let r = self.f.scoping.get_reference(r);
            if r.is_write() {
                let set = nodes.ancestor_kinds(r.node_id()).take(6).find_map(|k| if let AstKind::AssignmentExpression(a) = k { Some(a) } else { None });
                out.extend(set.map(|a| a.right.span()));
            }
        }
    }

    /// The keys of the state in `setState(...)`'s first argument that are made from the word.
    fn keys(&self, arg: Span) -> StateKeys {
        let nodes = self.f.nodes;
        let mut keys = StateKeys::default();
        let mut objects: Vec<Span> = Vec::new();
        let within = |s: Span, o: Span| s.start >= o.start && s.end <= o.end;
        for n in nodes.iter().filter(|n| within(n.kind().span(), arg)) {
            match n.kind() {
                // The outer objects: `{ ... }`, `(s) => ({ ... })`, `(s) => { return { ... } }`.
                AstKind::ObjectExpression(o) if !objects.iter().any(|&x| within(o.span, x)) => {
                    objects.push(o.span);
                    for p in &o.properties {
                        match p {
                            ObjectPropertyKind::ObjectProperty(p) if self.carries(p.value.span()) => add(&mut keys, key_of(&p.key)),
                            ObjectPropertyKind::SpreadProperty(s) if self.carries(s.argument.span()) => keys.any = true,
                            _ => {}
                        }
                    }
                }
                // Immer: `s.orders = rows`.
                AstKind::AssignmentExpression(a) if self.carries(a.right.span()) => {
                    if let Some(m) = a.left.as_member_expression() {
                        let mut path = Vec::new();
                        let mut m = Some(m);
                        while let Some(x) = m {
                            path.push(x.static_property_name().and_then(|n| n.as_str().map(String::from)));
                            m = x.object().get_inner_expression().as_member_expression();
                        }
                        add(&mut keys, path.pop().flatten());
                    }
                }
                _ => {}
            }
        }
        // `setState(rows)`.
        keys.any |= objects.is_empty() && keys.is_empty();
        keys
    }
}

fn add(keys: &mut StateKeys, k: Option<String>) {
    match k {
        Some(k) => drop(keys.named.insert(k)),
        None => keys.any = true,
    }
}

/// The part of `const [orders, people] = await Promise.all([loadOrders(), loadPeople()])` that a name gets.
fn one_of(p: &BindingPattern, sym: SymbolId, init: &Expression) -> Option<Span> {
    let BindingPattern::ArrayPattern(p) = p else { return None };
    let i = p.elements.iter().position(|e| e.as_binding_pattern().is_some_and(|e| e.get_binding_identifiers().iter().any(|i| i.symbol_id() == sym)))?;
    let e = if let Expression::AwaitExpression(a) = init.get_inner_expression() { a.argument.get_inner_expression() } else { init.get_inner_expression() };
    let Expression::CallExpression(c) = e else { return None };
    let Some(Expression::ArrayExpression(list)) = c.arguments.first().and_then(|a| a.as_expression()).map(|e| e.get_inner_expression()) else { return None };
    let all = matches!(c.callee_name(), Some("all" | "allSettled")) && !list.elements.iter().any(|e| e.is_spread());
    all.then(|| list.elements.get(i).map(|e| e.span()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_of(body: &str, word: Word) -> String {
        let src = format!("import {{ load, other, useBag, db }} from './x';\nexport async function f(given) {{ {body} }}\n");
        let c = read("a.ts", &src, &[Ask { decl: "f", action: None, word: &word }]).unwrap().remove(0);
        let mut out: Vec<String> = c.sets.iter().map(|(s, k)| format!("{}.{}", s.as_deref().unwrap_or(""), if k.any { "*".into() } else { k.named.iter().cloned().collect::<Vec<_>>().join(" ") })).collect();
        out.extend(c.given.iter().filter(|g| g.starts_with("set")).map(|g| format!("{g}()")));
        out.extend(c.returned.then(|| "back".to_string()));
        out.join(", ")
    }

    #[test]
    fn what_is_loaded_is_followed_to_a_key() {
        for (body, want) in [
            ("useBag.setState({ orders: await load(), at: 1 });", "useBag.orders"),
            ("const rows = await load(); useBag.setState({ orders: rows });", "useBag.orders"),
            ("const { data, error } = await load(); if (error) return; useBag.setState((s) => ({ orders: [...s.orders, ...data] }));", "useBag.orders"),
            ("let rows; rows = await load(); useBag.setState((s) => { s.orders.list = rows; });", "useBag.orders"),
            ("const [a, b] = await Promise.all([load(), other()]); useBag.setState({ orders: a, people: b });", "useBag.orders"),
            ("load().then((rows) => useBag.setState({ orders: rows }));", "useBag.orders"),
            ("const rows = await load(); useBag.getState().setOrders(rows);", "setOrders()"),
            ("const out = []; for (const r of await load()) useBag.setState({ last: r.id });", "useBag.last"),
            ("return load(given);", "back"),
            ("const { data } = await load(); return data.map((x) => x.id);", "back"),
            // Nothing of it is kept.
            ("await load(); useBag.setState({ ready: true });", ""),
            ("if (await load()) useBag.setState({ ready: true });", ""),
            ("await load(); return true;", ""),
            ("const rows = await other(); useBag.setState({ orders: rows });", ""),
        ] {
            assert_eq!(read_of(body, Word::Name("load".into())), want, "{body}");
        }
    }

    #[test]
    fn a_short_function_gives_it_back() {
        let back = |src: &str| read("a.ts", src, &[Ask { decl: "f", action: None, word: &Word::Name("load".into()) }]).unwrap()[0].returned;
        assert!(back("export const f = (id) => load(id);"));
        assert!(back("export const f = queryOptions({ queryFn: () => load() });"));
        assert!(back("export const f = async () => { const { data } = await load(); return data; };"));
        assert!(!back("export const f = () => other(); export const g = () => load();"));
    }

    #[test]
    fn a_table_is_a_text() {
        let table = || Word::Text("orders".into());
        assert_eq!(read_of("const { data } = await db.from('orders').select('id'); useBag.setState({ list: data });", table()), "useBag.list");
        assert_eq!(read_of("const { data } = await db.from('people').select('id, orders(total)'); return data;", table()), "back");
        assert_eq!(read_of("const { data } = await db.from(ORDERS).select('id'); return data;", table()), "back");
        assert_eq!(read_of("const a = await db.from('orders').select('id'); const b = await db.from('people').select('id'); return b;", table()), "");
    }
}
