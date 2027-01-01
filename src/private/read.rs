//! What a file gives to the calls that let data out (`outs`), as far as a value can be followed inside one declaration:
//! through local names, objects, lists, texts and callbacks. The answer is a small tree (`Ex`) that says which keys a
//! value has, so that one reading of a file answers for every field.

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, SymbolId};
use oxc_span::{GetSpan, Span};
use rustc_hash::FxHashMap as HashMap;

use super::outs::{self, Around, Kind, Out};
use crate::actions::read::{File, key_of, with_file};
use crate::parse::{js_text, static_string};
use crate::test_plan::is_sql_template;

/// A value, by what it is made of.
#[derive(Debug, Clone, PartialEq)]
pub enum Ex {
    /// Nothing of a field: `true`, `a > b`.
    No,
    /// It could not be followed.
    Unknown,
    /// A local name, by its place in `Read::locals`.
    Local(usize),
    Member(Box<Ex>, String),
    /// The keys in their order; None for a spread.
    Object(Vec<(Option<String>, Ex)>),
    /// One of these, or all of them: a choice, a list.
    Any(Vec<Ex>),
    /// Without these keys: `const { giftNote, ...rest } = order`.
    Without(Box<Ex>, Vec<String>),
    /// With these keys alone.
    Only(Box<Ex>, Vec<String>),
    /// A text made of it. An object in a text says nothing.
    Text(Box<Ex>),
}

pub struct Local {
    pub name: String,
    pub from: Ex,
}

/// One call that lets data out.
pub struct Call {
    pub decl: String,
    pub line: u32,
    pub out: Out,
    pub given: Ex,
}

#[derive(Default)]
pub struct Read {
    pub locals: Vec<Local>,
    pub calls: Vec<Call>,
}

pub type Wrapper<'w> = &'w dyn Fn(Option<&str>, &str, &str) -> Option<Kind>;

/// `wrapper`: the kind that the config gives to a function, by the file it is from (None: this one), its name there, and its
/// name with what is called on it.
pub fn read(path: &str, text: &str, wrapper: Wrapper) -> Option<Read> {
    with_file(path, text, |f| {
        let mut l = Lower { f, imports: imports(f), known: HashMap::default(), returns: returns(f), out: Read::default() };
        for n in f.nodes.iter() {
            let found = match n.kind() {
                AstKind::CallExpression(c) => {
                    let import = |name: &str| l.imports.get(name).cloned();
                    let wrapper = |root: &str, whole: &str| {
                        let from = l.imports.get(root);
                        wrapper(from.map(|i| i.0.as_str()), from.map_or(root, |i| i.1.as_str()), whole)
                    };
                    outs::of(c, &Around { import: &import, wrapper: &wrapper }).map(|out| {
                        let given = Ex::Any(c.arguments.iter().skip(out.skip).map(|a| l.argument(a)).collect());
                        (c.callee.span().end.saturating_sub(1), out, given)
                    })
                }
                // db`insert into orders values (${note})`
                AstKind::TaggedTemplateExpression(t) if is_sql_template(&t.quasi) => {
                    let out = Out { kind: Kind::Database, to: outs::sql_table(&t.quasi).unwrap_or_default(), skip: 0 };
                    Some((t.span.start, out, Ex::Any(t.quasi.expressions.iter().map(|e| l.ex(e)).collect())))
                }
                _ => None,
            };
            if let Some((pos, out, given)) = found {
                l.out.calls.push(Call { decl: f.decl_of(n.id()), line: f.line(pos), out, given });
            }
        }
        l.out
    })
}

fn imports(f: &File) -> HashMap<String, (String, String)> {
    let mut out = HashMap::default();
    for d in f.program.body.iter().filter_map(|s| if let Statement::ImportDeclaration(d) = s { Some(d) } else { None }) {
        for s in d.specifiers.iter().flatten() {
            let (local, name) = match s {
                ImportDeclarationSpecifier::ImportSpecifier(s) => (&s.local, s.imported.name().to_string()),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (&s.local, "default".to_string()),
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (&s.local, "*".to_string()),
            };
            out.insert(local.name.to_string(), (js_text(d.source.value), name));
        }
    }
    out
}

/// The `return`s of each function.
fn returns(f: &File) -> HashMap<NodeId, Vec<NodeId>> {
    let mut out: HashMap<NodeId, Vec<NodeId>> = HashMap::default();
    for n in f.nodes.iter().filter(|n| matches!(n.kind(), AstKind::ReturnStatement(_))) {
        if let Some(of) = f.nodes.ancestor_ids(n.id()).find(|&a| is_function(f.nodes.kind(a))) {
            out.entry(of).or_default().push(n.id());
        }
    }
    out
}

fn is_function(k: AstKind) -> bool {
    matches!(k, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_))
}

/// Methods that give back what they are called on, or a part of it.
const SAME: [&str; 23] = ["filter", "find", "findLast", "slice", "sort", "toSorted", "reverse", "toReversed", "flat", "at", "values", "pop", "shift", "splice", "catch", "finally", "get", "trim", "toString", "toLowerCase", "toUpperCase", "normalize", "select"];
/// Methods that run a function on it, and give back what that gives.
const RUNS: [&str; 3] = ["map", "flatMap", "then"];
/// Methods that only answer yes, no or where.
const ASKS: [&str; 16] = ["includes", "startsWith", "endsWith", "some", "every", "has", "test", "indexOf", "lastIndexOf", "findIndex", "search", "localeCompare", "charCodeAt", "push", "unshift", "forEach"];
/// Words in the name of a function whose answer hides what it was given.
const HIDES: [&str; 7] = ["hash", "encrypt", "redact", "mask", "anonym", "pseudonym", "hmac"];

struct Lower<'f, 'a, 'b> {
    f: &'f File<'a, 'b>,
    imports: HashMap<String, (String, String)>,
    known: HashMap<SymbolId, usize>,
    returns: HashMap<NodeId, Vec<NodeId>>,
    out: Read,
}

impl<'f, 'a, 'b> Lower<'f, 'a, 'b> {
    fn argument(&mut self, a: &Argument<'a>) -> Ex {
        match a {
            Argument::SpreadElement(s) => self.ex(&s.argument),
            a => a.as_expression().map_or(Ex::No, |e| self.ex(e)),
        }
    }

    fn any<'x>(&mut self, list: impl IntoIterator<Item = &'x Expression<'a>>) -> Ex
    where
        'a: 'x,
    {
        Ex::Any(list.into_iter().map(|e| self.ex(e)).collect())
    }

    fn ex(&mut self, e: &Expression<'a>) -> Ex {
        match e.get_inner_expression() {
            Expression::Identifier(id) if id.name == "undefined" => Ex::No,
            Expression::Identifier(id) => self.name(id),
            Expression::ObjectExpression(o) => self.object(o),
            Expression::ArrayExpression(a) => Ex::Any(
                a.elements
                    .iter()
                    .map(|x| match x {
                        ArrayExpressionElement::SpreadElement(s) => self.ex(&s.argument),
                        x => x.as_expression().map_or(Ex::No, |e| self.ex(e)),
                    })
                    .collect(),
            ),
            Expression::TemplateLiteral(t) => Ex::Text(Box::new(self.any(&t.expressions))),
            Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => Ex::Text(Box::new(self.any([&b.left, &b.right]))),
            Expression::ConditionalExpression(c) => self.any([&c.consequent, &c.alternate]),
            Expression::LogicalExpression(l) if l.operator.is_and() => self.ex(&l.right),
            Expression::LogicalExpression(l) => self.any([&l.left, &l.right]),
            Expression::SequenceExpression(s) => s.expressions.last().map_or(Ex::No, |e| self.ex(e)),
            Expression::AssignmentExpression(a) => self.ex(&a.right),
            // What comes back from a call that is waited for is its answer.
            Expression::AwaitExpression(a) => match a.argument.get_inner_expression() {
                Expression::CallExpression(c) => self.call(c, true),
                e => self.ex(e),
            },
            Expression::CallExpression(c) => self.call(c, false),
            Expression::ChainExpression(c) => match &c.expression {
                ChainElement::CallExpression(c) => self.call(c, false),
                ChainElement::TSNonNullExpression(e) => self.ex(&e.expression),
                e => e.as_member_expression().map_or(Ex::Unknown, |m| self.member(m)),
            },
            Expression::NewExpression(n) => {
                let given = Ex::Any(n.arguments.iter().map(|a| self.argument(a)).collect());
                // `new Error(text)` holds the text; `new Map(rows)` the rows.
                if matches!(&n.callee, Expression::Identifier(i) if i.name == "Date") { Ex::Text(Box::new(given)) } else { given }
            }
            e if e.as_member_expression().is_some() => e.as_member_expression().map_or(Ex::Unknown, |m| self.member(m)),
            Expression::TaggedTemplateExpression(_) | Expression::ThisExpression(_) | Expression::YieldExpression(_) => Ex::Unknown,
            _ => Ex::No,
        }
    }

    fn object(&mut self, o: &ObjectExpression<'a>) -> Ex {
        let of = |me: &mut Self, p: &ObjectPropertyKind<'a>| match p {
            ObjectPropertyKind::ObjectProperty(p) => Some((Some(key_of(&p.key).unwrap_or_default()), me.ex(&p.value))),
            ObjectPropertyKind::SpreadProperty(s) => Some((None, me.ex(&s.argument))),
            ObjectPropertyKind::MethodProperty(_) => None,
        };
        Ex::Object(o.properties.iter().filter_map(|p| of(self, p)).collect())
    }

    fn member(&mut self, m: &MemberExpression<'a>) -> Ex {
        let of = self.ex(m.object());
        match m.static_property_name().and_then(|n| n.as_str().map(String::from)) {
            Some(k) => Ex::Member(Box::new(of), k),
            None => of,
        }
    }

    fn call(&mut self, c: &CallExpression<'a>, waited: bool) -> Ex {
        let Some(name) = c.callee_name() else { return Ex::Unknown };
        let arg = |i: usize| c.arguments.get(i).and_then(|a| a.as_expression());
        let hidden = { let n = name.to_ascii_lowercase(); HIDES.iter().any(|h| n.contains(h)) };
        if hidden {
            return Ex::No;
        }
        if matches!(name, "omit" | "pick") && c.arguments.len() > 1 {
            let keys: Vec<String> = c.arguments.iter().skip(1).filter_map(|a| a.as_expression()).flat_map(texts).collect();
            let of = Box::new(arg(0).map_or(Ex::Unknown, |e| self.ex(e)));
            return if name == "omit" { Ex::Without(of, keys) } else { Ex::Only(of, keys) };
        }
        let on = match c.callee.get_inner_expression() {
            Expression::StaticMemberExpression(m) => Some(&m.object),
            Expression::Identifier(_) if matches!(name, "structuredClone" | "String") => return arg(0).map_or(Ex::No, |e| self.ex(e)),
            Expression::Identifier(_) if matches!(name, "Boolean" | "Number" | "parseInt" | "parseFloat") => return Ex::No,
            _ => None,
        };
        if let Some(on) = on {
            let of = if let Expression::Identifier(i) = on.get_inner_expression() { i.name.as_str() } else { "" };
            match (of, name) {
                ("JSON", "stringify" | "parse") | ("Object", "values" | "entries" | "fromEntries" | "freeze") | ("Array", "from") | ("Promise", "resolve" | "all") => {
                    return arg(0).map_or(Ex::No, |e| self.ex(e));
                }
                ("Object", "keys") => return Ex::No,
                ("Object", "assign") => return Ex::Object(c.arguments.iter().map(|a| (None, self.argument(a))).collect()),
                _ if ASKS.contains(&name) => return Ex::No,
                _ if SAME.contains(&name) => return self.ex(on),
                _ if RUNS.contains(&name) => {
                    return match arg(0) {
                        Some(f) if self.is_given(f) => self.answer(f),
                        _ => Ex::Unknown,
                    };
                }
                ("", "concat" | "join" | "replace" | "replaceAll" | "split" | "padEnd" | "padStart" | "substring") | (_, "concat" | "join" | "replace" | "replaceAll" | "split" | "padEnd" | "padStart" | "substring") => {
                    let all = Ex::Any(std::iter::once(self.ex(on)).chain(c.arguments.iter().map(|a| self.argument(a)).collect::<Vec<_>>()).collect());
                    return if name == "concat" { all } else { Ex::Text(Box::new(all)) };
                }
                _ => {}
            }
        }
        if waited {
            return Ex::Unknown;
        }
        // `short(user.birthday)`: most likely made of it. What it does with an object is not known here.
        Ex::Any(vec![Ex::Unknown, Ex::Text(Box::new(Ex::Any(c.arguments.iter().map(|a| self.argument(a)).collect())))])
    }

    /// Whether it is a function that is written there.
    fn is_given(&self, e: &Expression<'a>) -> bool {
        matches!(e.get_inner_expression(), Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_))
    }

    /// What a function that is written there gives back.
    fn answer(&mut self, f: &Expression<'a>) -> Ex {
        let id = match f.get_inner_expression() {
            Expression::ArrowFunctionExpression(a) => match a.body.as_expression() {
                Some(e) => return self.ex(e),
                None => a.node_id.get(),
            },
            Expression::FunctionExpression(f) => f.node_id.get(),
            _ => return Ex::Unknown,
        };
        let nodes = self.f.nodes;
        let list = self.returns.get(&id).cloned().unwrap_or_default();
        Ex::Any(list.into_iter().filter_map(|r| if let AstKind::ReturnStatement(r) = nodes.kind(r) { r.argument.as_ref() } else { None }).map(|e| self.ex(e)).collect())
    }

    /// A name that is read: where a key was taken out of it before, without that key.
    fn name(&mut self, id: &IdentifierReference<'a>) -> Ex {
        let Some(sym) = self.f.scoping.get_reference(id.reference_id()).symbol_id() else { return Ex::Unknown };
        let local = Ex::Local(self.local(sym));
        let gone = self.taken_out(sym, id.span);
        if gone.is_empty() { local } else { Ex::Without(Box::new(local), gone) }
    }

    /// The keys that `delete x.key` or `x.key = undefined` took out on every way to `at`.
    fn taken_out(&self, sym: SymbolId, at: Span) -> Vec<String> {
        let (f, nodes) = (self.f, self.f.nodes);
        let mut out = Vec::new();
        for n in f.refs(sym) {
            if nodes.kind(n).span().start >= at.start {
                continue;
            }
            let member = nodes.parent_id(n);
            let AstKind::StaticMemberExpression(m) = nodes.kind(member) else { continue };
            let gone = match nodes.parent_kind(member) {
                AstKind::UnaryExpression(u) => u.operator == UnaryOperator::Delete,
                AstKind::AssignmentExpression(a) => a.left.span() == m.span && is_nothing(&a.right),
                _ => false,
            };
            let statement = nodes.parent_id(nodes.parent_id(member));
            let around = nodes.parent_kind(statement);
            let always = matches!(nodes.kind(statement), AstKind::ExpressionStatement(_)) && matches!(around, AstKind::BlockStatement(_) | AstKind::FunctionBody(_));
            if gone && always && around.span().contains_inclusive(at) {
                out.push(m.property.name.to_string());
            }
        }
        out
    }

    fn local(&mut self, sym: SymbolId) -> usize {
        if let Some(&i) = self.known.get(&sym) {
            return i;
        }
        let i = self.out.locals.len();
        self.known.insert(sym, i);
        self.out.locals.push(Local { name: self.f.scoping.symbol_name(sym).to_string(), from: Ex::Unknown });
        let from = self.origins(sym);
        self.out.locals[i].from = from;
        i
    }

    /// What gives a name its value, in any place of its scope.
    fn origins(&mut self, sym: SymbolId) -> Ex {
        let (f, nodes) = (self.f, self.f.nodes);
        let decl = f.scoping.symbol_declaration(sym);
        let mut out = Vec::new();
        match nodes.kind(decl) {
            AstKind::VariableDeclarator(d) => match (&d.init, nodes.parent_kind(nodes.parent_id(decl))) {
                (Some(init), _) => {
                    let from = self.ex(init);
                    out.push(taken(&d.id, sym, from).unwrap_or(Ex::Unknown));
                }
                (None, AstKind::ForOfStatement(s)) => {
                    let from = self.ex(&s.right);
                    out.push(taken(&d.id, sym, from).unwrap_or(Ex::Unknown));
                }
                _ => {}
            },
            AstKind::FormalParameter(p) => {
                let from = self.handed(decl);
                out.push(taken(&p.pattern, sym, from).unwrap_or(Ex::Unknown));
            }
            _ => out.push(Ex::Unknown),
        }
        for &r in f.scoping.get_resolved_reference_ids(sym) {
            let r = f.scoping.get_reference(r);
            if r.is_write() {
                let set = nodes.ancestor_kinds(r.node_id()).take(6).find_map(|k| if let AstKind::AssignmentExpression(a) = k { Some(a) } else { None });
                match set {
                    Some(a) if a.left.get_identifier_name().is_some() => out.push(self.ex(&a.right)),
                    _ => out.push(Ex::Unknown),
                }
            } else {
                self.put(r.node_id(), &mut out);
            }
        }
        if out.len() == 1 { out.remove(0) } else { Ex::Any(out) }
    }

    /// What the function around a parameter is called with, when it is written in the call: `rows.map((row) => ...)`.
    fn handed(&mut self, param: NodeId) -> Ex {
        let nodes = self.f.nodes;
        let Some(f) = nodes.ancestor_ids(param).find(|&a| is_function(nodes.kind(a))) else { return Ex::Unknown };
        let (span, at) = (nodes.kind(f).span(), nodes.kind(param).span());
        let first = match nodes.kind(f) {
            AstKind::Function(f) => f.params.items.first().map(|p| p.span),
            AstKind::ArrowFunctionExpression(f) => f.params.items.first().map(|p| p.span),
            _ => None,
        };
        if let AstKind::CallExpression(c) = nodes.parent_kind(f)
            && let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression()
            && c.arguments.first().is_some_and(|a| a.span() == span)
        {
            let name = m.property.name.as_str();
            if name == "reduce" || first == Some(at) && (RUNS.contains(&name) || SAME.contains(&name) && name != "catch" || matches!(name, "forEach" | "some" | "every")) {
                return self.ex(&m.object);
            }
        }
        Ex::Unknown
    }

    /// What is put in an object or a list where `of` reads it: `row.note = x`, `rows.push(x)`, `form.append('note', x)`.
    fn put(&mut self, of: NodeId, out: &mut Vec<Ex>) {
        let nodes = self.f.nodes;
        let at = nodes.kind(of).span();
        let member = nodes.parent_id(of);
        match (nodes.kind(member), nodes.parent_kind(member)) {
            (AstKind::StaticMemberExpression(m), AstKind::AssignmentExpression(a)) if m.object.span() == at && a.left.span() == m.span => {
                let to = self.ex(&a.right);
                out.push(Ex::Object(vec![(Some(m.property.name.to_string()), to)]));
            }
            (AstKind::ComputedMemberExpression(m), AstKind::AssignmentExpression(a)) if m.object.span() == at && a.left.span() == m.span => {
                let to = self.ex(&a.right);
                out.push(match static_string(&m.expression) {
                    Some(k) => Ex::Object(vec![(Some(k), to)]),
                    None => to,
                });
            }
            (AstKind::StaticMemberExpression(m), AstKind::CallExpression(c)) if c.callee.span() == m.span => match m.property.name.as_str() {
                "push" | "unshift" | "add" => out.extend(c.arguments.iter().map(|a| self.argument(a)).collect::<Vec<_>>()),
                "splice" => out.extend(c.arguments.iter().skip(2).map(|a| self.argument(a)).collect::<Vec<_>>()),
                "append" | "set" if c.arguments.len() > 1 => {
                    let key = c.arguments[0].as_expression().and_then(static_string);
                    let to = self.argument(&c.arguments[1]);
                    out.push(if key.is_some() { Ex::Object(vec![(key, to)]) } else { to });
                }
                _ => {}
            },
            _ => {}
        }
    }
}

fn is_nothing(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::NullLiteral(_) => true,
        Expression::Identifier(i) => i.name == "undefined",
        Expression::UnaryExpression(u) => u.operator == UnaryOperator::Void,
        e => static_string(e).is_some_and(|s| s.is_empty()),
    }
}

/// The texts of `'a'` and `['a', 'b']`.
fn texts(e: &Expression) -> Vec<String> {
    match e.get_inner_expression() {
        Expression::ArrayExpression(a) => a.elements.iter().filter_map(|x| x.as_expression().and_then(static_string)).collect(),
        e => static_string(e).into_iter().collect(),
    }
}

/// What a name gets of `from` in a pattern: `a.b` for `{ a: { b } }`.
fn taken(p: &BindingPattern, sym: SymbolId, from: Ex) -> Option<Ex> {
    match p {
        BindingPattern::BindingIdentifier(i) => (i.symbol_id() == sym).then_some(from),
        BindingPattern::AssignmentPattern(a) => taken(&a.left, sym, from),
        BindingPattern::ArrayPattern(a) => {
            let rest = a.rest.iter().map(|r| &r.argument);
            let p = a.elements.iter().filter_map(|e| e.as_binding_pattern()).chain(rest).find(|p| has(p, sym))?;
            taken(p, sym, from)
        }
        BindingPattern::ObjectPattern(o) => {
            if let Some(p) = o.properties.iter().find(|p| has(&p.value, sym)) {
                let from = match key_of(&p.key) {
                    Some(k) => Ex::Member(Box::new(from), k),
                    None => from,
                };
                return taken(&p.value, sym, from);
            }
            let r = o.rest.as_ref().filter(|r| has(&r.argument, sym))?;
            taken(&r.argument, sym, Ex::Without(Box::new(from), o.properties.iter().filter_map(|p| key_of(&p.key)).collect()))
        }
    }
}

fn has(p: &BindingPattern, sym: SymbolId) -> bool {
    p.get_binding_identifiers().iter().any(|i| i.symbol_id() == sym)
}
