//! Where the data that a function loads goes: into the keys of a store, into a function that is called with it, or back
//! to the caller. `const rows = await loadOrders(); useBag.setState({ orders: rows })` carries `loadOrders` to `orders`;
//! `await loadOrders(); useBag.setState({ ready: true })` carries it nowhere.
//!
//! A value is followed back through local names: what made them, what they are assigned, what is put in them as a list
//! (`pages[i] = rows`, `all.push(...rows)`), and the call that hands a callback its argument (`load().then((rows) => ...)`). The condition of an `if` carries nothing.
//!
//! A function of the code that is called with it is read next, from the parameter that gets it (`Word::Given`). What a
//! load says went wrong (`const { data, error } = await load()`) is not handed on: `report(error)` keeps no data.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, SymbolId};
use oxc_span::{GetSpan, Span};
use rustc_hash::FxHashSet;

use super::read::{File, Member, key_of, with_file, with_part};
use super::state::StateKeys;
use crate::parse::js_text;
use crate::test_plan::{How, is_id, saving};

/// What stands for the data in the source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Word {
    /// A function or a constant of the code.
    Name(String),
    /// The same, of an async function: `withTimeout(load())` is given a promise, and what comes back is what it gives.
    Promise(String),
    /// The same, and what a function of this name hands to a function it is given: `eachWaiting((order) => send(order))`.
    Caller(String),
    /// A table or a function of the database: a text that has it, or, when no text does, any call to the database.
    Text(String),
    /// What the function of this name is called with.
    Given(String, Arg),
    /// The word, but not through the result of these calls: what they are given only decides what they give back.
    Past(Box<Word>, Vec<(String, Arg)>),
}

impl Word {
    pub fn is_given(&self) -> bool {
        matches!(self, Word::Given(..)) || matches!(self, Word::Past(w, _) if w.is_given())
    }

    fn is_text(&self) -> bool {
        matches!(self, Word::Text(_)) || matches!(self, Word::Past(w, _) if w.is_text())
    }
}

/// One argument of a call.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Arg {
    at: usize,
    /// Only this key of it: `keep({ rows, at: 1 })`.
    key: Option<String>,
}

#[derive(Debug, Default)]
pub struct Carried {
    /// `useBag.setState({ orders: rows })`: the store, by the name its own file has for it, and the keys. Of an action:
    /// the creator's `set`, with no name.
    pub sets: Vec<(Option<String>, StateKeys)>,
    /// The last names of the functions called with it: `useBag.getState().setOrders(rows)`.
    pub given: BTreeSet<String>,
    /// Of `sets` and `given`: the names that get the value itself, not only what it decides.
    /// Each with whether it gets more than an id of it.
    pub itself: BTreeMap<String, bool>,
    /// The functions of the code called with it, by the name their file or import has, and the argument that has it.
    pub handed: BTreeSet<(String, Arg)>,
    /// Those of `handed` that get only an id of it: `keep(order.id)`.
    pub handed_ids: BTreeSet<(String, Arg)>,
    /// The declaration gives it back, or what it chooses.
    pub returned: bool,
    /// The functions of the code that it may go through on the way: `keep(sorted(rows))`.
    pub through: BTreeSet<(String, Arg)>,
    /// Of `Word::Given`: all it does with it is to decide, `all.find((o) => o.id === given.id)`, or to send it.
    pub decides: bool,
    /// The declaration gives the data itself back: not only `load() ? 1 : 2`.
    pub gives: bool,
    /// Only an id of it.
    pub returned_id: bool,
    /// The calls that save or send it, by line, and whether they get more than an id: `db.from('orders').upsert(rows)`.
    pub saved: Vec<(How, u32, bool)>,
}

impl Carried {
    /// Takes in one value at `span` that the declaration gives back.
    fn gives_back(&mut self, c: &Carry, span: Span) {
        self.returned = true;
        if c.hands(span) {
            self.returned_id = c.is_id(span) && (self.returned_id || !self.gives);
            self.gives = true;
        }
    }
}

/// What of the data has to be in a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    /// Also when it is only the error of it, when it only chooses (`same(a, b) ? a : b`), or when a function that is
    /// written there uses it.
    Any,
    /// The data, or a part of it.
    Itself,
    /// The same, and more than an id: not `row.id`.
    More,
}

/// What a load calls the part that says what went wrong.
const ERROR: &str = "error";

/// `onEnd`: what is in it is used when something happens.
fn runs_later(key: &str) -> bool {
    key.strip_prefix("on").is_some_and(|k| k.starts_with(char::is_uppercase))
}

/// Whether what a call is given only says which of a list, or in what order: `rows.filter(isOpen)`.
fn chooses(c: &CallExpression) -> bool {
    const BY: [&str; 9] = ["filter", "find", "findIndex", "findLast", "findLastIndex", "some", "every", "sort", "toSorted"];
    matches!(c.callee.get_inner_expression(), Expression::StaticMemberExpression(m) if BY.contains(&m.property.name.as_str()))
}

/// Whether a call saves in a database or sends what it is given.
fn sends(c: &CallExpression) -> bool {
    saving(c).is_some_and(|(how, _)| how != How::Device)
}

struct Carry<'f, 'a, 'b> {
    f: &'f File<'a, 'b>,
    /// The word hands on what it holds to the functions that it is called with (`Word::Caller`).
    calls: bool,
    /// The word is a function that gives a promise (`Word::Promise`).
    promise: bool,
    /// The calls it is not followed through (`Word::Past`), and those that it was.
    past: &'f [(String, Arg)],
    through: RefCell<BTreeSet<(String, Arg)>>,
    own: &'f HashMap<&'a str, String>,
    /// Where the word is.
    from: Vec<(u32, NodeId)>,
    /// The local names, where they are read.
    names: Vec<(u32, SymbolId, NodeId)>,
}

/// What to read: what the declaration `decl`, or an action of the store `decl`, does with `word`.
pub struct Ask<'q> {
    pub decl: &'q str,
    pub action: Option<&'q Member>,
    pub word: &'q Word,
}

/// The answer to each of `asks` about one file, which is parsed once. None when it cannot be read.
pub fn read(path: &str, text: &str, asks: &[Ask]) -> Option<Vec<Carried>> {
    with_file(path, text, |f| answers(f, asks))
}

/// The same, where only the declarations that are asked for are parsed. `ranges`: the lines of each in the file. Not for the
/// actions of a store, which may use the whole file. All of it is read for a text of the database too: code without the text
/// counts only when nothing in the file has it.
pub fn read_part(path: &str, text: &str, ranges: &[(String, u32, u32)], asks: &[Ask]) -> Option<Vec<Carried>> {
    if asks.iter().any(|a| a.word.is_text()) {
        return read(path, text, asks);
    }
    let keep: Vec<&str> = asks.iter().map(|a| a.decl).collect();
    let part = with_part(path, text, ranges, &keep, |f| answers(f, asks));
    debug_assert_eq!(format!("{part:?}"), format!("{:?}", read(path, text, asks)), "a part of {path} says something else than all of it");
    part
}

fn answers(f: &File, asks: &[Ask]) -> Vec<Carried> {
    let mut own: HashMap<&str, String> = HashMap::default();
    for s in f.program.body.iter().filter_map(|s| if let Statement::ImportDeclaration(d) = s { Some(d) } else { None }).flat_map(|d| d.specifiers.iter().flatten()) {
        if let ImportDeclarationSpecifier::ImportSpecifier(s) = s {
            own.insert(s.local.name.as_str(), s.imported.name().to_string());
        }
    }
    let mut words: HashMap<&Word, Carry> = HashMap::default();
    asks.iter().map(|a| words.entry(a.word).or_insert_with(|| Carry::new(f, a.word, &own)).read(a, &own)).collect()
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
    fn new(f: &'f File<'a, 'b>, word: &'f Word, own: &'f HashMap<&'a str, String>) -> Self {
        let (word, past) = if let Word::Past(w, calls) = word { (&**w, &calls[..]) } else { (word, &[][..]) };
        let (mut from, mut names, mut calls) = (Vec::new(), Vec::new(), Vec::new());
        let part = |c: char| c.is_alphanumeric() || c == '_';
        let has = |text: &str, w: &str| text.match_indices(w).any(|(i, _)| !text[..i].ends_with(part) && !text[i + w.len()..].starts_with(part));
        if let Word::Given(decl, arg) = word {
            from = f.given(decl, arg);
        }
        for n in f.nodes.iter() {
            let at = n.kind().span().start;
            match (n.kind(), word) {
                (AstKind::IdentifierReference(id), w) => {
                    let sym = f.scoping.get_reference(id.reference_id()).symbol_id();
                    if let Some(s) = sym.filter(|&s| f.scoping.symbol_scope_id(s) != f.scoping.root_scope_id()) {
                        names.push((at, s, n.id()));
                    } else if matches!(w, Word::Name(w) | Word::Promise(w) | Word::Caller(w) if own.get(id.name.as_str()).map_or(id.name.as_str(), String::as_str) == w) {
                        from.push((at, n.id()));
                    }
                }
                (AstKind::StaticMemberExpression(m), Word::Name(w) | Word::Promise(w) | Word::Caller(w)) if m.property.name == w.as_str() => from.push((m.property.span.start, n.id())),
                (AstKind::StaticMemberExpression(m), Word::Text(_)) if matches!(m.property.name.as_str(), "from" | "rpc") => {
                    if matches!(f.nodes.parent_kind(n.id()), AstKind::CallExpression(c) if c.callee.span() == m.span) {
                        calls.push((m.property.span.start, n.id()));
                    }
                }
                (AstKind::StringLiteral(s), Word::Text(w)) if has(&js_text(s.value), w) => from.push((at, n.id())),
                _ => {}
            }
        }
        if from.is_empty() {
            from = calls;
        }
        from.sort_unstable_by_key(|n| n.0);
        names.sort_unstable_by_key(|n| n.0);
        Carry { f, calls: matches!(word, Word::Caller(_)), promise: matches!(word, Word::Promise(_)), past, through: RefCell::default(), own, from, names }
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
        // What gets more than an id of it.
        let mut whole: BTreeSet<(String, Arg)> = BTreeSet::new();
        for n in f.nodes.iter() {
            let at = n.kind().span();
            let inside = || match action {
                Some(a) => a.spans.iter().any(|&(x, y)| at.start >= x && at.start < y),
                None => f.decl_of(n.id()) == decl,
            };
            // Cheap for an action, and most of the store is outside it. What other code does with the word is not told.
            if (action.is_some() || matches!(n.kind(), AstKind::CallExpression(_))) && !inside() {
                continue;
            }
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
                    // `eachWaiting(send)`.
                    if c.calls && matches!(call.callee.get_inner_expression(), Expression::Identifier(_)) && c.carries(call.callee.span()) {
                        out.given.extend(call.arguments.iter().filter_map(|a| if let Argument::Identifier(i) = a { Some(i.name.to_string()) } else { None }));
                    }
                    let then = c.then(call);
                    if then.is_none() && args().next().is_none() {
                        continue;
                    }
                    if let Some(name) = then.and_then(|e| c.function(e, own)) {
                        whole.insert((name.clone(), Arg { at: 0, key: None }));
                        out.handed.insert((name, Arg { at: 0, key: None }));
                    }
                    if let Some(name) = c.function(&call.callee, own) {
                        for (at, a) in call.arguments.iter().enumerate() {
                            let keys = c.handed(a, Need::Itself);
                            if !keys.is_empty() {
                                whole.extend(c.handed(a, Need::More).into_iter().map(|key| (name.clone(), Arg { at, key })));
                            }
                            out.handed.extend(keys.into_iter().map(|key| (name.clone(), Arg { at, key })));
                        }
                    }
                    if args().next().is_none() {
                        continue;
                    }
                    if let Some((how, more)) = c.saves(call) {
                        out.saved.push((how, f.line(call.callee.span().end.saturating_sub(1)), more));
                    }
                    match (store, call.arguments.first()) {
                        (Some(store), Some(a)) => {
                            let keys = c.keys(a.span(), Need::Any);
                            if !keys.is_empty() {
                                if !c.keys(a.span(), Need::Itself).is_empty() {
                                    *out.itself.entry(store.clone().unwrap_or_default()).or_default() |= !c.keys(a.span(), Need::More).is_empty();
                                }
                                out.sets.push((store, keys));
                            }
                        }
                        _ => {
                            if args().any(|a| c.hands(a.span())) {
                                let more = args().any(|a| c.made(a.span(), Need::More));
                                call.callee_name().into_iter().for_each(|n| *out.itself.entry(n.to_string()).or_default() |= more);
                            }
                            out.given.extend(call.callee_name().map(String::from));
                        }
                    }
                }
                AstKind::ReturnStatement(r) if action.is_none() && !(out.gives && !out.returned_id) => {
                    if let Some(a) = r.argument.as_ref().filter(|a| functions(n.id()) == 1 && c.carries(a.span()) && inside()) {
                        out.gives_back(c, a.span());
                    }
                }
                // `(id) => load(id)`, and a value that is no function: all of it.
                AstKind::VariableDeclarator(d) if action.is_none() && !out.returned && d.id.get_binding_identifier().is_some_and(|i| i.name == decl) && functions(n.id()) == 0 => {
                    let value = d.init.as_ref().and_then(|e| match e.get_inner_expression() {
                        Expression::ArrowFunctionExpression(a) => a.body.as_expression().map(|e| e.span()),
                        Expression::FunctionExpression(_) => None,
                        e => Some(e.span()),
                    });
                    if let Some(s) = value.filter(|&s| c.carries(s)) {
                        out.gives_back(c, s);
                    }
                }
                _ => {}
            }
        }
        out.handed_ids = out.handed.difference(&whole).cloned().collect();
        out.through = c.through.take();
        out.decides = ask.word.is_given() && c.from.iter().all(|n| c.decides(n.1));
        out
    }

    /// The function that `load().then(keep)` or `rows.forEach(keep)` calls with it.
    fn then(&self, call: &'b CallExpression<'a>) -> Option<&'b Expression<'a>> {
        let Expression::StaticMemberExpression(m) = call.callee.get_inner_expression() else { return None };
        let e = call.arguments.first()?.as_expression()?;
        let named = matches!(e.get_inner_expression(), Expression::Identifier(_) | Expression::StaticMemberExpression(_));
        (named && matches!(m.property.name.as_str(), "then" | "forEach" | "map" | "flatMap") && self.hands(m.object.span())).then_some(e)
    }

    /// How a call saves or sends it. Not when it only says where, or which: `db.from('orders').delete().eq('id', row.id)`.
    /// And whether it gets more than an id of it.
    fn saves(&self, call: &CallExpression) -> Option<(How, bool)> {
        let (how, skip) = saving(call)?;
        let says = |k: &Option<String>| matches!(k.as_deref(), Some("where" | "method" | "headers" | "signal" | "select" | "onConflict"));
        let gets = |need| call.arguments.iter().skip(skip).any(|a| self.handed(a, need).iter().any(|k| !says(k)));
        gets(Need::Itself).then(|| (how, gets(Need::More)))
    }

    /// The name of a function at the top level of this file or another: `keep`, or `orders.keep` of `import * as orders`.
    fn function(&self, e: &Expression, own: &HashMap<&str, String>) -> Option<String> {
        let f = self.f;
        let symbol = |id: &IdentifierReference| f.scoping.get_reference(id.reference_id()).symbol_id();
        match e.get_inner_expression() {
            Expression::Identifier(id) => {
                let top = symbol(id).is_some_and(|s| f.scoping.symbol_scope_id(s) == f.scoping.root_scope_id());
                top.then(|| own.get(id.name.as_str()).cloned().unwrap_or_else(|| id.name.to_string()))
            }
            Expression::StaticMemberExpression(m) => match m.object.get_inner_expression() {
                Expression::Identifier(id) if symbol(id).is_some_and(|s| matches!(f.nodes.kind(f.scoping.symbol_declaration(s)), AstKind::ImportNamespaceSpecifier(_))) => Some(m.property.name.to_string()),
                _ => None,
            },
            _ => None,
        }
    }

    /// What of an argument is made from the word: some keys of an object, or all of it (None).
    fn handed(&self, a: &Argument, need: Need) -> Vec<Option<String>> {
        match a.as_expression().map(|e| e.get_inner_expression()) {
            Some(Expression::ObjectExpression(o)) => {
                let part = |p: &ObjectPropertyKind| match p {
                    ObjectPropertyKind::ObjectProperty(p) => self.made(p.value.span(), need).then(|| key_of(&p.key)),
                    ObjectPropertyKind::SpreadProperty(s) => self.made(s.argument.span(), need).then_some(None),
                    ObjectPropertyKind::MethodProperty(_) => None,
                };
                o.properties.iter().filter_map(part).collect()
            }
            // A function it is not called with: `later(() => keep(rows))`.
            Some(Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)) => Vec::new(),
            _ if self.made(a.span(), need) => vec![None],
            _ => Vec::new(),
        }
    }

    /// Whether what is written at `span` is made from the word.
    fn carries(&self, span: Span) -> bool {
        self.made(span, Need::Any)
    }

    /// The same, to be handed on: it is in the value itself, and more than what went wrong.
    fn hands(&self, span: Span) -> bool {
        self.made(span, Need::Itself)
    }

    /// Whether it is only an id of the word that is there.
    fn is_id(&self, span: Span) -> bool {
        self.made(span, Need::Itself) && !self.made(span, Need::More)
    }

    /// Whether what is written at `span` is made from the word.
    fn made(&self, span: Span, need: Need) -> bool {
        let (all, more) = (need == Need::Any, need == Need::More);
        let (mut seen, mut todo) = (FxHashSet::default(), vec![(span, None)]);
        let mut from = Vec::new();
        // `new_id`: the span gives a name its value that says it is an id. Whether it is known to be waited for.
        while let Some((s, new_id)) = todo.pop() {
            let first = self.from.partition_point(|p| p.0 < s.start);
            if self.from[first..].iter().take_while(|p| p.0 < s.end).any(|p| all || self.gives(p.1, s) && !self.is_past(p.1, s) && !(new_id.is_some_and(|w| self.is_sent(p.1, s, w))) && !(more && self.takes_id(p.1))) {
                return true;
            }
            let first = self.names.partition_point(|n| n.0 < s.start);
            for &(_, sym, n) in self.names[first..].iter().take_while(|n| n.0 < s.end) {
                if seen.contains(&sym) || (!all && (self.is_error(n, sym) || !self.gives(n, s) || self.is_past(n, s) || new_id.is_some_and(|w| self.is_sent(n, s, w)) || more && (self.takes_id(n) || self.named(sym).is_some_and(|k| is_id(&k))))) {
                    continue;
                }
                if seen.insert(sym) {
                    self.origins(sym, &mut from);
                    let id = !from.is_empty() && !all && (is_id(self.f.scoping.symbol_name(sym)) || self.named(sym).is_some_and(|k| is_id(&k)));
                    // `find(order).then((x) => x)`: what `x` is, was waited for.
                    let answer = new_id.is_some() && matches!(self.f.nodes.kind(self.f.scoping.symbol_declaration(sym)), AstKind::FormalParameter(_));
                    todo.extend(from.drain(..).map(|s| (s, (id || answer).then_some(answer))));
                }
            }
        }
        false
    }

    /// Whether what is read at `n` may be in the value of the code at `span` around it. Not when it is only used while a
    /// function in there runs: `useSync({ onEnd: () => log(rows) })`, `useCallback(() => { log(rows); return 1; })`. Nor
    /// when it only chooses: `rows.length ? 1 : 2`, `all.filter((a) => same(a, rows[0]))`,
    /// `useQuery({ queryKey: keys.of(rows[0].id) })`.
    fn gives(&self, n: NodeId, span: Span) -> bool {
        let nodes = self.f.nodes;
        let mut returned = false;
        for a in nodes.ancestor_ids(n) {
            let kind = nodes.kind(a);
            let at = kind.span();
            if at.start < span.start || at.end > span.end {
                break;
            }
            match kind {
                AstKind::ReturnStatement(_) => returned = true,
                AstKind::ConditionalExpression(c) if nodes.kind(n).span().start < c.test.span().end => return false,
                // `{ ...(rows[0] && { some: true }) }`.
                AstKind::LogicalExpression(l) if l.operator.is_and() && nodes.kind(n).span().start < l.left.span().end && self.is_spread(a) => return false,
                AstKind::CallExpression(c) if chooses(c) && nodes.kind(n).span().start >= c.callee.span().end => return false,
                AstKind::ArrowFunctionExpression(f) if !std::mem::take(&mut returned) && f.body.as_expression().is_none() => return false,
                AstKind::Function(_) if !std::mem::take(&mut returned) => return false,
                AstKind::ObjectProperty(p) if key_of(&p.key).is_some_and(|k| runs_later(&k) || matches!(k.as_str(), "queryKey" | "mutationKey")) => return false,
                _ => {}
            }
        }
        true
    }

    /// Whether the code of `n` is what an object spreads: `{ ...(n) }`.
    fn is_spread(&self, n: NodeId) -> bool {
        self.f.nodes.ancestor_kinds(n).find(|k| !matches!(k, AstKind::ParenthesizedExpression(_))).is_some_and(|k| matches!(k, AstKind::SpreadElement(_)))
    }

    /// Whether what is read at `n` is in the code at `span` only as an argument of a call that gives nothing of it back: one
    /// that saves or sends it, or one of `past`.
    fn is_past(&self, n: NodeId, span: Span) -> bool {
        let nodes = self.f.nodes;
        let at = nodes.kind(n).span();
        let within = |s: Span| at.start >= s.start && at.end <= s.end;
        for a in nodes.ancestor_kinds(n).take_while(|k| k.span().start >= span.start && k.span().end <= span.end) {
            let AstKind::CallExpression(c) = a else { continue };
            let Some((i, arg)) = c.arguments.iter().enumerate().find(|(_, a)| within(a.span())) else { continue };
            // What a server answers is not what it was sent: `const { data } = await db.rpc('save', { order })`.
            if sends(c) {
                return true;
            }
            let Some(name) = self.function(&c.callee, self.own) else { continue };
            let key = match arg.as_expression().map(|e| e.get_inner_expression()) {
                Some(Expression::ObjectExpression(o)) => o.properties.iter().find_map(|p| if let ObjectPropertyKind::ObjectProperty(p) = p && within(p.span) { key_of(&p.key) } else { None }),
                _ => None,
            };
            let call = (name, Arg { at: i, key });
            if self.past.contains(&call) {
                return true;
            }
            self.through.borrow_mut().insert(call);
        }
        false
    }

    /// Whether what is read at `n` only decides something, `if (n)`, `n ? 1 : 2`, `rows.find((r) => r.id === n)`, or is only
    /// sent: `await db.from('orders').insert(n)`.
    fn decides(&self, n: NodeId) -> bool {
        let nodes = self.f.nodes;
        let at = nodes.kind(n).span();
        let within = |s: Span| at.start >= s.start && at.end <= s.end;
        nodes.ancestor_kinds(n).any(|k| match k {
            AstKind::ConditionalExpression(c) => within(c.test.span()),
            AstKind::IfStatement(i) => within(i.test.span()),
            AstKind::CallExpression(c) => (chooses(c) || sends(c)) && c.arguments.iter().any(|a| within(a.span())),
            _ => false,
        })
    }

    /// Whether what is read at `n` is an argument of a call that the code at `span` waits for: `await post(order)`. The id
    /// that comes back is a new one, not one of the data. `waited`: the whole code is waited for.
    fn is_sent(&self, n: NodeId, span: Span, waited: bool) -> bool {
        let nodes = self.f.nodes;
        let at = nodes.kind(n).span().start;
        // A promise is not sent: what is given it waits for it.
        if self.promise && matches!(nodes.kind(n), AstKind::IdentifierReference(_)) && self.from.iter().any(|f| f.1 == n)
            && matches!(nodes.parent_kind(n), AstKind::CallExpression(c) if c.callee.span().start == at)
            && !matches!(nodes.parent_kind(nodes.parent_id(n)), AstKind::AwaitExpression(_))
        {
            return false;
        }
        let mut sent = false;
        for a in nodes.ancestor_kinds(n).take_while(|k| k.span().start >= span.start && k.span().end <= span.end) {
            match a {
                AstKind::CallExpression(c) if at >= c.callee.span().end => {
                    // `await Promise.all([newId(), newId()])`, `await find(order).then((id) => id ?? newId())`.
                    let same = matches!(c.callee.get_inner_expression(), Expression::StaticMemberExpression(m)
                        if matches!(m.property.name.as_str(), "then" | "catch" | "finally") || matches!(&m.object, Expression::Identifier(o) if o.name == "Promise"));
                    sent |= !same;
                }
                AstKind::AwaitExpression(_) if sent => return true,
                _ => {}
            }
        }
        waited && sent
    }

    /// Whether only an id is taken from what is read at `n`: `order.id`, `(await load()).data.id`, `rows.map((r) => r.id)`.
    fn takes_id(&self, n: NodeId) -> bool {
        let nodes = self.f.nodes;
        let mut at = nodes.kind(n).span();
        for a in nodes.ancestor_ids(n) {
            match nodes.kind(a) {
                AstKind::StaticMemberExpression(m) if m.object.span() == at => {
                    if is_id(m.property.name.as_str()) {
                        return true;
                    }
                    if matches!(m.property.name.as_str(), "map" | "flatMap")
                        && let AstKind::CallExpression(c) = nodes.parent_kind(a)
                        && let Some(Expression::ArrowFunctionExpression(f)) = c.arguments.first().and_then(|a| a.as_expression()).map(|e| e.get_inner_expression())
                        && let Some(Expression::StaticMemberExpression(m)) = f.body.as_expression().map(|e| e.get_inner_expression())
                    {
                        return is_id(m.property.name.as_str());
                    }
                }
                AstKind::ComputedMemberExpression(m) if m.object.span() == at => {}
                AstKind::CallExpression(c) if c.callee.span() == at => {}
                AstKind::AwaitExpression(_) | AstKind::ParenthesizedExpression(_) | AstKind::ChainExpression(_) | AstKind::TSNonNullExpression(_) | AstKind::TSAsExpression(_) => {}
                _ => return false,
            }
            at = nodes.kind(a).span();
        }
        false
    }

    /// The key that a local name takes: `id` for `const { id: own } = await load()`.
    fn named(&self, sym: SymbolId) -> Option<String> {
        let o = match self.f.nodes.kind(self.f.scoping.symbol_declaration(sym)) {
            AstKind::VariableDeclarator(d) => &d.id,
            AstKind::FormalParameter(p) => &p.pattern,
            _ => return None,
        };
        let BindingPattern::ObjectPattern(o) = o else { return None };
        o.properties.iter().find(|p| p.value.get_binding_identifiers().iter().any(|i| i.symbol_id() == sym)).and_then(|p| key_of(&p.key))
    }

    /// `result.error`, `const { error } = await load()`.
    fn is_error(&self, n: NodeId, sym: SymbolId) -> bool {
        if matches!(self.f.nodes.parent_kind(n), AstKind::StaticMemberExpression(m) if m.property.name == ERROR) {
            return true;
        }
        let AstKind::VariableDeclarator(d) = self.f.nodes.kind(self.f.scoping.symbol_declaration(sym)) else { return false };
        let BindingPattern::ObjectPattern(o) = &d.id else { return false };
        o.properties.iter().any(|p| key_of(&p.key).as_deref() == Some(ERROR) && p.value.get_binding_identifiers().iter().any(|i| i.symbol_id() == sym))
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
                {
                    match c.callee.get_inner_expression() {
                        Expression::StaticMemberExpression(m) => out.push(m.object.span()),
                        e if self.calls => out.push(e.span()),
                        _ => {}
                    }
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
            } else {
                self.put(r.node_id(), out);
            }
        }
    }

    /// What is put in a list, or in an object by id, where `list` is read: `list[i] = rows`, `list.push(...rows)`.
    fn put(&self, list: NodeId, out: &mut Vec<Span>) {
        let nodes = self.f.nodes;
        let at = nodes.kind(list).span();
        let member = nodes.parent_id(list);
        match (nodes.kind(member), nodes.parent_kind(member)) {
            (AstKind::ComputedMemberExpression(m), AstKind::AssignmentExpression(a)) if m.object.span() == at && a.left.span() == m.span => out.push(a.right.span()),
            (AstKind::StaticMemberExpression(m), AstKind::CallExpression(c)) if c.callee.span() == m.span => {
                // Of `splice(at, count, ...rows)`, the first two say where.
                let skip = match m.property.name.as_str() {
                    "push" | "unshift" => 0,
                    "splice" => 2,
                    _ => return,
                };
                out.extend(c.arguments.iter().skip(skip).map(|a| a.span()));
            }
            _ => {}
        }
    }

    /// The keys of the state in `setState(...)`'s first argument that are made from the word.
    fn keys(&self, arg: Span, need: Need) -> StateKeys {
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
                            ObjectPropertyKind::ObjectProperty(p) if self.made(p.value.span(), need) => add(&mut keys, key_of(&p.key)),
                            ObjectPropertyKind::SpreadProperty(s) if self.made(s.argument.span(), need) => keys.any = true,
                            _ => {}
                        }
                    }
                }
                // Immer: `s.orders = rows`.
                AstKind::AssignmentExpression(a) if self.made(a.right.span(), need) => {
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
        keys.any |= objects.is_empty() && keys.is_empty() && self.made(arg, need);
        keys
    }
}

impl<'a, 'b> File<'a, 'b> {
    /// Where the function `decl` reads what an argument of its call gives, in the order of the source.
    fn given(&self, decl: &str, arg: &Arg) -> Vec<(u32, NodeId)> {
        let Some((params, _)) = self.function_of(decl) else { return Vec::new() };
        let Some(p) = params.items.get(arg.at).map(|p| &p.pattern).or(params.rest.as_ref().map(|r| &r.rest.argument)) else { return Vec::new() };
        let mut nodes: Vec<NodeId> = Vec::new();
        let all = |p: &BindingPattern| p.get_binding_identifiers().iter().flat_map(|i| self.refs(i.symbol_id())).collect::<Vec<_>>();
        // The names a pattern gives to the key.
        let named = |o: &ObjectPattern, key: &str| -> Vec<NodeId> {
            let of = o.properties.iter().filter(|p| key_of(&p.key).is_none_or(|k| k == key)).map(|p| &p.value).flat_map(&all);
            of.chain(o.rest.iter().flat_map(|r| all(&r.argument))).collect()
        };
        match (p, &arg.key) {
            (BindingPattern::ObjectPattern(o), Some(key)) => nodes.extend(named(o, key)),
            (BindingPattern::BindingIdentifier(i), Some(key)) => {
                for r in self.refs(i.symbol_id()) {
                    match self.nodes.parent_kind(r) {
                        AstKind::StaticMemberExpression(m) if m.property.name != key.as_str() => {}
                        AstKind::VariableDeclarator(d) if let BindingPattern::ObjectPattern(o) = &d.id => nodes.extend(named(o, key)),
                        _ => nodes.push(r),
                    }
                }
            }
            _ => nodes.extend(all(p)),
        }
        nodes.into_iter().map(|n| (self.nodes.kind(n).span().start, n)).collect()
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
            ("const pages = []; for (const i of given) pages[i] = await load(i); useBag.setState({ orders: pages.flat() });", "useBag.orders"),
            ("const all = []; const { data } = await load(); all.push(...data); return all;", "back"),
            ("return load(given);", "back"),
            ("const { data } = await load(); return data.map((x) => x.id);", "back"),
            // It chooses what is kept, itself or through a list.
            ("const best = load(given, 1) ? given : 1; useBag.setState({ orders: best });", "useBag.orders"),
            ("const out = {}; for (const k of given) { const best = load(k, 1) ? k : 1; out[k] = best; } useBag.setState({ orders: out });", "useBag.orders"),
            // Nothing of it is kept.
            ("const all = []; all[(await load()).length] = 1; useBag.setState({ orders: all });", ""),
            ("const all = [1]; all.splice(await load(), 1); useBag.setState({ orders: all });", ""),
            ("const all = [], rest = []; all.push(await load()); useBag.setState({ orders: rest });", ""),
            ("await load(); useBag.setState({ ready: true });", ""),
            ("if (await load()) useBag.setState({ ready: true });", ""),
            ("await load(); return true;", ""),
            ("const rows = await other(); useBag.setState({ orders: rows });", ""),
        ] {
            assert_eq!(read_of(body, Word::Name("load".into())), want, "{body}");
        }
    }

    #[test]
    fn a_part_of_a_file_says_the_same_as_all_of_it() {
        let src = "import { db } from './db';\nconst TABLE = 'orders';\nasync function pull(run) {\n  const rows = await run(db.from('people'));\n  useBag.setState({ people: rows });\n}\nasync function load() {\n  const rows = await db.from('orders').select();\n  return sorted(rows);\n}\nfunction same(all, row) {\n  return all.find((r) => r.id === row.id);\n}\nasync function keep(rows) {\n  const old = same(rows, await load());\n  await db.from('orders').upsert(rows);\n  return old;\n}\n";
        let ranges = [("TABLE", 2, 2), ("pull", 3, 6), ("load", 7, 10), ("same", 11, 13), ("keep", 14, 18)].map(|(n, a, b)| (n.to_string(), a, b));
        let given = |f: &str, at| Word::Given(f.into(), Arg { at, key: None });
        // `pull` names another table, and the file names `orders` elsewhere.
        let words = [Word::Text("orders".into()), Word::Text("bills".into()), Word::Name("load".into()), Word::Name("same".into()), given("same", 1), given("keep", 0)];
        for word in &words {
            // What a function is called with is asked of itself only.
            for (decl, _, _) in ranges.iter().filter(|r| !matches!(word, Word::Given(f, _) if *f != r.0)) {
                let ask = [Ask { decl, action: None, word }];
                assert_eq!(format!("{:?}", read_part("a.ts", src, &ranges, &ask)), format!("{:?}", read("a.ts", src, &ask)), "{decl} {word:?}");
            }
        }
        let sets = |word: Word| !read_part("a.ts", src, &ranges, &[Ask { decl: "pull", action: None, word: &word }]).unwrap()[0].sets.is_empty();
        assert!(!sets(Word::Text("orders".into())));
        assert!(sets(Word::Text("bills".into())));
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
    fn tells_what_it_gives_back_from_what_it_chooses() {
        let gives = |src: &str| {
            let c = read("a.ts", src, &[Ask { decl: "f", action: None, word: &Word::Name("load".into()) }]).unwrap().remove(0);
            (c.returned, c.gives, c.returned_id)
        };
        assert_eq!(gives("export const f = () => load() ? 1 : 2;"), (true, false, false));
        assert_eq!(gives("export function f(rows) { return rows.find((r) => load(r)); }"), (true, false, false));
        assert_eq!(gives("export function f() { if (load()) return 1; return 2; }"), (false, false, false));
        assert_eq!(gives("export function f(on) { if (on) return load() ? 1 : 2; return load(); }"), (true, true, false));
        assert_eq!(gives("export function f(on) { if (on) return load().id; return load(); }"), (true, true, false));
        assert_eq!(gives("export function f(on) { if (on) return load(); return load().id; }"), (true, true, false));
        assert_eq!(gives("export const f = () => load().id;"), (true, true, true));
        // The key of a query only says which.
        assert_eq!(gives("export const f = (id) => useQuery({ queryKey: load(id), queryFn: () => get(id) });"), (true, false, false));
        assert_eq!(gives("export const f = (id) => useQuery({ queryKey: ['a', id], queryFn: () => load(id) });"), (true, true, false));
    }

    #[test]
    fn tells_an_id_from_the_rest() {
        for (body, more) in [
            ("const row = await load(); other(row.id);", false),
            ("const { id: own } = await load(); other(own);", false),
            ("const { data } = await load(); other(data.owner.userId);", false),
            ("const rows = await load(); other(rows.filter((r) => r.on).map((r) => r.id));", false),
            ("const id = (await load()).id; other({ rowId: id });", false),
            ("other(`row:${(await load())[0].id}`);", false),
            ("const row = await load(); other(row);", true),
            ("const row = await load(); other({ id: row.id, total: row.total });", true),
            ("const rows = await load(); other(rows.map((r) => r.total));", true),
            ("const rows = await load(); other(rows.map((r) => ({ id: r.id, total: r.total })));", true),
            ("const { id, ...rest } = await load(); other({ ...rest, id });", true),
        ] {
            let src = format!("import {{ load, other }} from './x';\nexport async function f() {{ {body} }}\n");
            let c = read("a.ts", &src, &[Ask { decl: "f", action: None, word: &Word::Name("load".into()) }]).unwrap().remove(0);
            assert_eq!(c.itself.get("other"), Some(&more), "{body}");
            assert_eq!(c.handed.iter().any(|h| !c.handed_ids.contains(h)), more, "{body}");
        }
    }

    #[test]
    fn leaves_out_what_only_comes_from_it() {
        for (body, gets) in [
            // The id that a save gives back is a new one.
            ("const row = await load(); const serverId = await post(row); other(serverId);", false),
            ("const row = await load(); const { id: own } = await post({ row }); other(own);", false),
            ("const row = await load(); const { data } = await db.from('orders').insert(row).select('id'); other(data);", false),
            ("const row = await load(); const saved = await post(row); other(saved);", true),
            ("const rowId = await load(); other(rowId);", true),
            ("const id = await find(given).then((x) => x ?? load(given)); other(id);", true),
            ("const row = await load(); const id = await find(row).then((x) => x ?? post(row)); other(id);", false),
            ("other({ ...(load(given) && { n: 0 }) });", false),
            ("other({ ...(given && load(given)) });", true),
            ("const [aId, bId] = await Promise.all([load(), load()]); other(aId);", true),
            ("const row = await load(); const key = keyOf(row); other(key);", true),
            // It says which, or in what order.
            ("const rest = given.filter((a) => !load(a)); other(rest);", false),
            ("const rest = given.filter(load); other(rest);", false),
            ("const at = given.findIndex((a) => { return load(a); }); other({ at });", false),
            ("const list = [...given].sort((a, b) => load(a) - load(b)); other(list);", false),
            ("const rows = await load(); other(rows.filter((r) => r.on));", true),
            ("const rows = given.map((a) => load(a)); other(rows);", true),
            ("other(load(given) && given);", true),
        ] {
            let src = format!("import {{ load, other, post, db }} from './x';\nexport async function f(given) {{ {body} }}\n");
            let c = read("a.ts", &src, &[Ask { decl: "f", action: None, word: &Word::Name("load".into()) }]).unwrap().remove(0);
            assert_eq!((c.itself.contains_key("other"), c.handed.iter().any(|h| h.0 == "other")), (gets, gets), "{body}");
        }
    }

    #[test]
    fn a_promise_is_not_sent() {
        let gets = |word: Word, body: &str| {
            let src = format!("import {{ load, other, send }} from './x';\nexport async function f() {{ {body} }}\n");
            read("a.ts", &src, &[Ask { decl: "f", action: None, word: &word }]).unwrap()[0].itself.contains_key("other")
        };
        let (name, promise) = (|| Word::Name("load".into()), || Word::Promise("load".into()));
        assert!(gets(promise(), "const id = await send(load()); other(id);"));
        assert!(!gets(name(), "const id = await send(load()); other(id);"));
        assert!(!gets(promise(), "const id = await send(await load()); other(id);"));
        assert!(!gets(promise(), "const row = await load(); const id = await send(row); other(id);"));
    }

    #[test]
    fn knows_a_function_that_only_decides_with_it() {
        let decides = |src: &str| {
            let word = Word::Given("f".into(), Arg { at: 0, key: None });
            read("a.ts", src, &[Ask { decl: "f", action: None, word: &word }]).unwrap()[0].decides
        };
        assert!(decides("export const f = (a, all) => all.find((x) => x.id === a.id);"));
        assert!(decides("export function f(a) { if (!a.on) return 1; return a.total > 3 ? 2 : 3; }"));
        assert!(decides("export async function f(a) { const { data } = await db.from('orders').insert(a).select('id'); return data.id; }"));
        assert!(!decides("export async function f(a) { await db.from('orders').insert(a); return a; }"));
        assert!(!decides("export function f(a) { const out = {}; if (a.on) out.on = a.on; return out; }"));
        assert!(!decides("export const f = (a) => a.on;"));
        // Not known.
        assert!(!decides("export const f = later((a) => a.on);"));
        assert!(!decides("export const f = other;"));
    }

    #[test]
    fn is_not_followed_through_a_call_that_only_decides() {
        let src = "import { load, pick, keep } from './x';\nexport async function f(all) { const row = await load(); keep(pick(row, all)); }\n";
        let kept = |word: &Word| read("a.ts", src, &[Ask { decl: "f", action: None, word }]).unwrap().remove(0);
        let load = Word::Name("load".into());
        let c = kept(&load);
        assert!(c.itself.contains_key("keep"));
        let pick = ("pick".to_string(), Arg { at: 0, key: None });
        assert!(c.through.contains(&pick));
        assert!(!kept(&Word::Past(Box::new(load), vec![pick])).itself.contains_key("keep"));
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
