//! What an expression in the code stands for: a name is followed to its constant, a member into its object, a call into
//! what the function returns, across files. `[KEYS.orders, id]` is a list of `'orders'` and something unknown.
//!
//! Only what the source says is followed: a value that depends on what happens at runtime is unknown, never guessed.
//! A choice (`a ? b : c`, a function with two returns, a loop over a list) gives every value it can have.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, Scoping, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType};

use crate::config::Config;
use crate::parse::{cooked, js_text};
use crate::resolve::Resolver;

/// How many steps one value is followed for, and how many values a choice can have.
const STEPS: u8 = 24;
const CHOICES: usize = 32;
/// How deep an expression is read: a longer one is unknown from there on.
const DEPTH: u8 = 12;
/// The storages of the browser, and what holds them.
const GLOBALS: [&str; 4] = ["window", "globalThis", "localStorage", "sessionStorage"];
/// Package functions that give back what they are given.
const SAME: [&str; 4] = ["queryOptions", "infiniteQueryOptions", "mutationOptions", "freeze"];

/// An expression, without its source.
#[derive(Debug, Clone)]
pub enum Expr {
    Text(String),
    /// `null` or `undefined`.
    Nothing,
    /// `` `/orders/${id}` ``, `'/orders/' + id`.
    Join(Arc<[Expr]>),
    /// The items; true: a spread one.
    List(Arc<[(bool, Expr)]>),
    /// The properties in order; None: a spread one.
    Object(Arc<[(Option<String>, Expr)]>),
    /// A name at the top level of its file: a declaration or an import.
    Name(String),
    /// What a function is given, or part of it.
    Param(u32),
    Member(Arc<Expr>, String),
    /// Any item of a list or an object: `o[key]` with a key the source does not tell, `x` in `for (const x of o)`.
    Any(Arc<Expr>),
    Call(Arc<Expr>, Arc<[Expr]>),
    Func(Arc<(Vec<Param>, Expr)>),
    Either(Arc<[Expr]>),
    /// Everything a file exports: `import * as keys`.
    File(String),
    /// Something a package exports: (package, name).
    Package(String, String),
    /// `localStorage`, `window.sessionStorage`: a storage of the browser, or what holds it.
    Global(String),
    Unknown,
}

impl Expr {
    /// Every parameter named in it.
    fn params(&self, on: &mut impl FnMut(u32)) {
        match self {
            Expr::Param(p) => on(*p),
            Expr::Join(l) | Expr::Either(l) => l.iter().for_each(|e| e.params(on)),
            Expr::List(l) => l.iter().for_each(|e| e.1.params(on)),
            Expr::Object(l) => l.iter().for_each(|e| e.1.params(on)),
            Expr::Member(e, _) | Expr::Any(e) => e.params(on),
            Expr::Call(f, args) => {
                f.params(on);
                args.iter().for_each(|e| e.params(on));
            }
            Expr::Func(f) => f.1.params(on),
            Expr::Text(_) | Expr::Nothing | Expr::Name(_) | Expr::File(_) | Expr::Package(..) | Expr::Global(_) | Expr::Unknown => {}
        }
    }
}

/// A parameter: its name's number, or the fields taken from it.
#[derive(Debug, Clone)]
pub enum Param {
    Whole(u32),
    Fields(Vec<(String, u32)>),
    Other,
}

/// Text with a part that is not known: what it starts and ends with.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Text {
    pub head: String,
    pub tail: String,
    /// All of it is known, and is in `head`.
    pub whole: bool,
}

impl Text {
    pub fn of(s: &str) -> Text {
        Text { head: s.into(), tail: String::new(), whole: true }
    }

    pub fn any() -> Text {
        Text { head: String::new(), tail: String::new(), whole: false }
    }

    /// Nothing of it is known.
    pub fn is_any(&self) -> bool {
        !self.whole && self.head.is_empty() && self.tail.is_empty()
    }

    fn then(mut self, o: Text) -> Text {
        match (self.whole, o.whole) {
            (true, _) => Text { head: self.head + &o.head, tail: o.tail, whole: o.whole },
            (false, true) => {
                self.tail += &o.head;
                self
            }
            (false, false) => Text { tail: o.tail, ..self },
        }
    }

    /// Whether the two can be the same text; Some(true): they are.
    pub fn same(&self, o: &Text) -> Option<bool> {
        let fits = |t: &str, p: &Text| t.len() >= p.head.len() + p.tail.len() && t.starts_with(&p.head) && t.ends_with(&p.tail);
        match (self.whole, o.whole) {
            (true, true) => (self.head == o.head).then_some(true),
            (true, false) => fits(&self.head, o).then_some(false),
            (false, true) => fits(&o.head, self).then_some(false),
            (false, false) => {
                let starts = self.head.starts_with(&o.head) || o.head.starts_with(&self.head);
                (starts && (self.tail.ends_with(&o.tail) || o.tail.ends_with(&self.tail))).then_some(false)
            }
        }
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.whole { write!(f, "'{}'", self.head) } else if self.is_any() { write!(f, "*") } else { write!(f, "'{}*{}'", self.head, self.tail) }
    }
}

/// Turns the expressions of a file into `Expr`.
pub struct Lower<'a, 'b> {
    pub nodes: &'b AstNodes<'a>,
    pub scoping: &'b Scoping,
}

struct Returns<'v, 'a, 'b> {
    lower: &'v Lower<'a, 'b>,
    depth: u8,
    out: Vec<Expr>,
}

impl<'a> Visit<'a> for Returns<'_, 'a, '_> {
    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        if let Some(e) = &it.argument {
            self.out.push(self.lower.at(e, self.depth));
        }
    }

    fn visit_function(&mut self, _: &Function<'a>, _: oxc_semantic::ScopeFlags) {}

    fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}

    fn visit_expression(&mut self, _: &Expression<'a>) {}
}

/// What the pattern `p` gives the name `sym`, when it takes apart `from`.
fn taken(p: &BindingPattern, sym: SymbolId, from: Expr) -> Expr {
    match p {
        BindingPattern::BindingIdentifier(_) => from,
        p => match fields(p).into_iter().find(|f| f.1 == number(sym)) {
            Some((k, _)) => Expr::Member(Arc::new(from), k),
            None => Expr::Unknown,
        },
    }
}

fn number(sym: SymbolId) -> u32 {
    sym.index() as u32
}

impl<'a> Lower<'a, '_> {
    pub fn expr(&self, e: &Expression<'a>) -> Expr {
        self.at(e, 0)
    }

    fn either(mut list: Vec<Expr>) -> Expr {
        match list.len() {
            0 => Expr::Unknown,
            1 => list.remove(0),
            _ => Expr::Either(list.into()),
        }
    }

    fn at(&self, e: &Expression<'a>, depth: u8) -> Expr {
        if depth > DEPTH {
            return Expr::Unknown;
        }
        let of = |e: &Expression<'a>| self.at(e, depth + 1);
        match e.get_inner_expression() {
            Expression::StringLiteral(s) => Expr::Text(js_text(s.value)),
            Expression::NumericLiteral(n) => Expr::Text(n.value.to_string()),
            Expression::BooleanLiteral(b) => Expr::Text(b.value.to_string()),
            Expression::NullLiteral(_) => Expr::Nothing,
            Expression::TemplateLiteral(t) => {
                let mut parts = Vec::new();
                for (i, q) in t.quasis.iter().enumerate() {
                    parts.push(Expr::Text(cooked(q)));
                    parts.extend(t.expressions.get(i).map(of));
                }
                if parts.len() == 1 { parts.remove(0) } else { Expr::Join(parts.into()) }
            }
            Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => Expr::Join([of(&b.left), of(&b.right)].into()),
            Expression::ArrayExpression(a) => Expr::List(
                a.elements
                    .iter()
                    .map(|x| match x {
                        ArrayExpressionElement::SpreadElement(s) => (true, of(&s.argument)),
                        x => (false, x.as_expression().map_or(Expr::Nothing, of)),
                    })
                    .collect(),
            ),
            Expression::ObjectExpression(o) => Expr::Object(
                o.properties
                    .iter()
                    .map(|p| match p {
                        ObjectPropertyKind::ObjectProperty(p) => (Some(name_of(&p.key).unwrap_or_else(|| "[computed]".into())), of(&p.value)),
                        ObjectPropertyKind::MethodProperty(p) => (Some(name_of(&p.key).unwrap_or_else(|| "[computed]".into())), self.function(&p.value, depth + 1)),
                        ObjectPropertyKind::SpreadProperty(s) => (None, of(&s.argument)),
                    })
                    .collect(),
            ),
            Expression::Identifier(id) => self.name(id, depth),
            Expression::StaticMemberExpression(m) => Expr::Member(Arc::new(of(&m.object)), m.property.name.to_string()),
            Expression::ComputedMemberExpression(m) => match of(&m.expression) {
                Expr::Text(k) => Expr::Member(Arc::new(of(&m.object)), k),
                _ => Expr::Any(Arc::new(of(&m.object))),
            },
            Expression::ChainExpression(c) => match &c.expression {
                ChainElement::StaticMemberExpression(m) => Expr::Member(Arc::new(of(&m.object)), m.property.name.to_string()),
                ChainElement::CallExpression(c) => self.call(c, depth),
                _ => Expr::Unknown,
            },
            Expression::CallExpression(c) => self.call(c, depth),
            Expression::ArrowFunctionExpression(a) => {
                let body = match &a.body {
                    ArrowFunctionBody::FunctionBody(b) => self.returned(b, depth + 1),
                    b => b.as_expression().map_or(Expr::Unknown, of),
                };
                Expr::Func(Arc::new((params(&a.params), body)))
            }
            Expression::FunctionExpression(f) => self.function(f, depth),
            Expression::ConditionalExpression(c) => Expr::Either([of(&c.consequent), of(&c.alternate)].into()),
            Expression::LogicalExpression(l) if l.operator == LogicalOperator::And => of(&l.right),
            Expression::LogicalExpression(l) => Expr::Either([of(&l.left), of(&l.right)].into()),
            Expression::AwaitExpression(a) => of(&a.argument),
            _ => Expr::Unknown,
        }
    }

    /// A call, as `Values::enter` takes it.
    pub fn called(&self, c: &CallExpression<'a>) -> Expr {
        self.call(c, 0)
    }

    fn call(&self, c: &CallExpression<'a>, depth: u8) -> Expr {
        let args = c.arguments.iter().map(|a| a.as_expression().map_or(Expr::Unknown, |e| self.at(e, depth + 1)));
        Expr::Call(Arc::new(self.at(&c.callee, depth + 1)), args.collect())
    }

    fn returned(&self, b: &FunctionBody<'a>, depth: u8) -> Expr {
        let mut r = Returns { lower: self, depth, out: Vec::new() };
        r.visit_function_body(b);
        Self::either(r.out)
    }

    fn function(&self, f: &Function<'a>, depth: u8) -> Expr {
        let body = f.body.as_ref().map_or(Expr::Unknown, |b| self.returned(b, depth + 1));
        Expr::Func(Arc::new((params(&f.params), body)))
    }

    fn name(&self, id: &IdentifierReference, depth: u8) -> Expr {
        if id.name == "undefined" {
            return Expr::Nothing;
        }
        let Some(sym) = self.scoping.get_reference(id.reference_id()).symbol_id() else {
            let name = id.name.to_string();
            return if GLOBALS.contains(&name.as_str()) { Expr::Global(name) } else { Expr::Name(name) };
        };
        if self.scoping.symbol_scope_id(sym) == self.scoping.root_scope_id() {
            return Expr::Name(id.name.to_string());
        }
        match self.nodes.kind(self.scoping.symbol_declaration(sym)) {
            _ if self.scoping.symbol_is_mutated(sym) => Expr::Unknown,
            AstKind::VariableDeclarator(d) => {
                let from = match &d.init {
                    Some(init) => self.at(init, depth + 1),
                    None => match self.looped(self.scoping.symbol_declaration(sym)) {
                        Some(list) => Expr::Any(Arc::new(self.at(list, depth + 1))),
                        None => return Expr::Unknown,
                    },
                };
                taken(&d.id, sym, from)
            }
            AstKind::Function(f) => self.function(f, depth + 1),
            AstKind::FormalParameter(p) => match self.visited(self.scoping.symbol_declaration(sym)) {
                Some(list) => taken(&p.pattern, sym, Expr::Any(Arc::new(self.at(list, depth + 1)))),
                None => Expr::Param(number(sym)),
            },
            _ => Expr::Unknown,
        }
    }

    /// The list of `for (const x of list)`, for the declaration of `x`.
    fn looped(&self, declarator: NodeId) -> Option<&Expression<'a>> {
        match self.nodes.parent_kind(self.nodes.parent_id(declarator)) {
            AstKind::ForOfStatement(f) => Some(&f.right),
            _ => None,
        }
    }

    /// The list of `list.map((x) => ...)`, for the parameter `x`.
    fn visited(&self, param: NodeId) -> Option<&Expression<'a>> {
        let params = self.nodes.parent_id(param);
        let AstKind::FormalParameters(all) = self.nodes.kind(params) else { return None };
        if all.items.first()?.span != self.nodes.kind(param).span() {
            return None;
        }
        let AstKind::CallExpression(c) = self.nodes.parent_kind(self.nodes.parent_id(params)) else { return None };
        match c.callee.get_inner_expression() {
            Expression::StaticMemberExpression(m) if matches!(m.property.name.as_str(), "map" | "flatMap" | "forEach") => Some(&m.object),
            _ => None,
        }
    }

    /// The names a declaration makes, with what each stands for.
    fn declared(&self, d: &Declaration<'a>, out: &mut HashMap<String, Expr>) {
        match d {
            Declaration::VariableDeclaration(v) => {
                for d in v.declarations.iter() {
                    let Some(init) = &d.init else { continue };
                    if d.id.get_binding_identifier().is_some_and(|i| !self.scoping.symbol_is_mutated(i.symbol_id())) {
                        out.insert(d.id.get_binding_identifier().unwrap().name.to_string(), self.expr(init));
                    } else if let BindingPattern::ObjectPattern(o) = &d.id {
                        let init = Arc::new(self.expr(init));
                        for p in &o.properties {
                            if let (Some(k), Some(id)) = (name_of(&p.key), p.value.get_binding_identifier()) {
                                out.insert(id.name.to_string(), Expr::Member(init.clone(), k));
                            }
                        }
                    }
                }
            }
            Declaration::FunctionDeclaration(f) => {
                if let Some(id) = &f.id {
                    out.insert(id.name.to_string(), self.function(f, 0));
                }
            }
            Declaration::TSEnumDeclaration(e) => {
                let members = e.body.members.iter().map(|m| {
                    (Some(js_text(m.id.static_name())), m.initializer.as_ref().map_or(Expr::Unknown, |e| self.expr(e)))
                });
                out.insert(e.id.name.to_string(), Expr::Object(members.collect()));
            }
            _ => {}
        }
    }
}

pub fn name_of(k: &PropertyKey) -> Option<String> {
    k.static_name().and_then(|n| n.as_str().map(String::from))
}

/// `{ id, status: s }`: the fields and the numbers of the names they get.
fn fields(p: &BindingPattern) -> Vec<(String, u32)> {
    let BindingPattern::ObjectPattern(o) = p else { return Vec::new() };
    let one = |p: &BindingProperty| Some((name_of(&p.key)?, number(p.value.get_binding_identifier()?.symbol_id())));
    o.properties.iter().filter_map(one).collect()
}

fn params(p: &FormalParameters) -> Vec<Param> {
    p.items
        .iter()
        .map(|p| match &p.pattern {
            BindingPattern::BindingIdentifier(id) => Param::Whole(number(id.symbol_id())),
            p @ BindingPattern::ObjectPattern(_) => Param::Fields(fields(p)),
            _ => Param::Other,
        })
        .collect()
}

/// The top level of a file.
#[derive(Default)]
struct Module {
    values: HashMap<String, Expr>,
    /// Local name: (specifier, imported name, `*` for all of it).
    imports: HashMap<String, (String, String)>,
    /// Exported name: the local one.
    exports: HashMap<String, String>,
    /// `export { a as b } from './c'`: (b, './c', a); with `*` for both names, everything.
    from: Vec<(String, String, String)>,
}

impl Module {
    fn read(path: &str, text: &str) -> Module {
        let alloc = Allocator::default();
        let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
        let mut out = Module::default();
        if ret.fatal_error {
            return out;
        }
        let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
        let lower = Lower { nodes: sem.nodes(), scoping: sem.scoping() };
        for st in &ret.program.body {
            match st {
                Statement::ImportDeclaration(d) => {
                    for s in d.specifiers.iter().flatten() {
                        let (local, name) = match s {
                            ImportDeclarationSpecifier::ImportSpecifier(s) => (&s.local, s.imported.name().to_string()),
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (&s.local, "default".into()),
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (&s.local, "*".into()),
                        };
                        out.imports.insert(local.name.to_string(), (js_text(d.source.value), name));
                    }
                }
                Statement::ExportDeclaration(d) => {
                    let mut made = HashMap::default();
                    lower.declared(&d.declaration, &mut made);
                    out.exports.extend(made.keys().map(|k| (k.clone(), k.clone())));
                    out.values.extend(made);
                }
                Statement::ExportDefaultDeclaration(d) => {
                    let e = match &d.declaration {
                        ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                            let e = lower.function(f, 0);
                            if let Some(id) = &f.id {
                                out.values.insert(id.name.to_string(), e.clone());
                            }
                            e
                        }
                        d => d.as_expression().map_or(Expr::Unknown, |e| lower.expr(e)),
                    };
                    out.values.insert("default".into(), e);
                    out.exports.insert("default".into(), "default".into());
                }
                Statement::ExportNamedDeclaration(d) => {
                    for s in &d.specifiers {
                        out.exports.insert(s.exported.name().to_string(), s.local.name().to_string());
                    }
                }
                Statement::ExportFromDeclaration(d) => {
                    let from = js_text(d.source.value);
                    out.from.extend(d.specifiers.iter().map(|s| (s.exported.name().to_string(), from.clone(), s.local.name().to_string())));
                }
                Statement::ExportAllDeclaration(d) => {
                    let name = d.exported.as_ref().map_or("*".into(), |n| n.name().to_string());
                    out.from.push((name, js_text(d.source.value), "*".into()));
                }
                st => {
                    if let Some(d) = st.as_declaration() {
                        lower.declared(d, &mut out.values);
                    }
                }
            }
        }
        out
    }
}

type Given = Arc<HashMap<u32, Value>>;

/// An expression in its place: the file its names are in, and what the functions around it were given.
#[derive(Debug, Clone)]
pub struct Value {
    pub expr: Expr,
    pub file: Arc<str>,
    given: Given,
}

impl Value {
    pub fn new(expr: Expr, file: &str) -> Value {
        Value { expr, file: file.into(), given: Given::default() }
    }

    /// Another expression in the same place.
    pub fn with(&self, expr: Expr) -> Value {
        Value { expr, ..self.clone() }
    }

    /// Every item of it, as one value with several choices.
    pub fn any(&self) -> Value {
        self.with(Expr::Any(Arc::new(self.expr.clone())))
    }

    /// The same place, one step into it: `value.member("queryKey")`.
    pub fn member(&self, name: &str) -> Value {
        self.with(Expr::Member(Arc::new(self.expr.clone()), name.into()))
    }

    /// The items of a list: (spread, item). None when it is no list.
    pub fn items(&self) -> Option<Vec<(bool, Value)>> {
        let Expr::List(l) = &self.expr else { return None };
        Some(l.iter().map(|(s, e)| (*s, self.with(e.clone()))).collect())
    }

    /// What the function `func`, found at `h`, returns when this call gives it `args`.
    fn give(&self, h: &Value, func: &(Vec<Param>, Expr), args: &[Expr]) -> Value {
        let mut given = (*h.given).clone();
        for (i, p) in func.0.iter().enumerate() {
            let arg = args.get(i).map_or(self.with(Expr::Nothing), |a| self.with(a.clone()));
            match p {
                Param::Whole(s) => drop(given.insert(*s, arg)),
                Param::Fields(fs) => given.extend(fs.iter().map(|(k, s)| (*s, arg.member(k)))),
                Param::Other => {}
            }
        }
        Value { expr: func.1.clone(), file: h.file.clone(), given: Arc::new(given) }
    }

    /// The parameters it depends on whose functions nobody has called yet: (file, number).
    pub fn open(&self) -> Vec<(Arc<str>, u32)> {
        let mut out = Vec::new();
        self.expr.params(&mut |p| match self.given.get(&p) {
            Some(v) => out.extend(v.open()),
            None => out.push((self.file.clone(), p)),
        });
        out.sort();
        out.dedup();
        out
    }

    /// The same value inside the call `entered` (see `Values::enter`): its open parameters get what the call gives them.
    pub fn inside(&self, entered: &Value) -> Value {
        let mut given: HashMap<u32, Value> = self.given.iter().map(|(p, v)| (*p, v.inside(entered))).collect();
        if self.file == entered.file {
            for (p, v) in entered.given.iter() {
                given.entry(*p).or_insert_with(|| v.clone());
            }
        }
        Value { given: Arc::new(given), ..self.clone() }
    }

    /// Whether this call (see `Values::enter`) gives the parameter something.
    pub fn gives(&self, p: &(Arc<str>, u32)) -> bool {
        self.file == p.0 && self.given.contains_key(&p.1)
    }

    /// What `x.map(f)` gives for each item, when this is such a call; true: `flatMap`, so each is a list itself.
    fn mapped(&self) -> Option<(bool, Value)> {
        let Expr::Call(f, args) = &self.expr else { return None };
        match (&**f, args.first()) {
            (Expr::Member(_, m), Some(Expr::Func(f))) if m == "map" || m == "flatMap" => Some((m == "flatMap", self.with(f.1.clone()))),
            _ => None,
        }
    }
}

/// Follows values through the files of a repo. A file is read once, when something in it is needed.
pub struct Values<'r> {
    root: &'r Path,
    resolver: Resolver<'r>,
    modules: Mutex<HashMap<String, Arc<Module>>>,
}

impl<'r> Values<'r> {
    pub fn new(cfg: &'r Config, files: &'r HashSet<String>) -> Values<'r> {
        Values { root: &cfg.root, resolver: Resolver::new(cfg, files), modules: Mutex::default() }
    }

    fn module(&self, file: &str) -> Arc<Module> {
        if let Some(m) = self.modules.lock().unwrap().get(file) {
            return m.clone();
        }
        let m = Arc::new(std::fs::read_to_string(self.root.join(file)).map(|t| Module::read(file, &t)).unwrap_or_default());
        self.modules.lock().unwrap().entry(file.to_string()).or_insert(m).clone()
    }

    /// What `v` stands for: a text, a list, an object, a function, or unknown. More than one when it is a choice.
    pub fn follow(&self, v: &Value) -> Vec<Value> {
        let mut out = Vec::new();
        self.step(v, STEPS, &mut out);
        out
    }

    fn step(&self, v: &Value, left: u8, out: &mut Vec<Value>) {
        if out.len() >= CHOICES {
            return;
        }
        if left == 0 {
            return out.push(v.with(Expr::Unknown));
        }
        let heads = |e: &Expr| {
            let mut h = Vec::new();
            self.step(&v.with(e.clone()), left - 1, &mut h);
            h
        };
        match &v.expr {
            Expr::Name(n) => match self.named(&v.file, n, left) {
                Some(x) => self.step(&x, left - 1, out),
                None => out.push(v.with(Expr::Unknown)),
            },
            Expr::Param(p) => match v.given.get(p) {
                Some(x) => self.step(&x.clone(), left - 1, out),
                None => out.push(v.with(Expr::Unknown)),
            },
            Expr::Either(list) => list.iter().for_each(|e| self.step(&v.with(e.clone()), left - 1, out)),
            Expr::Member(o, k) => {
                for h in heads(o) {
                    match self.field(&h, k, left - 1) {
                        Some(x) => self.step(&x, left - 1, out),
                        None => out.push(v.with(Expr::Unknown)),
                    }
                }
            }
            Expr::Any(o) => {
                for h in heads(o) {
                    match &h.expr {
                        Expr::Object(ps) => ps.iter().filter(|p| p.0.is_some()).for_each(|p| self.step(&h.with(p.1.clone()), left - 1, out)),
                        Expr::List(l) => {
                            for (spread, x) in l.iter() {
                                let x = if *spread { Expr::Any(Arc::new(x.clone())) } else { x.clone() };
                                self.step(&h.with(x), left - 1, out);
                            }
                        }
                        _ => match h.mapped() {
                            Some((false, one)) => self.step(&one, left - 1, out),
                            Some((true, list)) => self.step(&list.any(), left - 1, out),
                            None => out.push(v.with(Expr::Unknown)),
                        },
                    }
                }
            }
            // `list.map(f)` stays as it is: how many items it gives is not known.
            Expr::Call(..) if v.mapped().is_some() => out.push(v.clone()),
            Expr::Call(f, args) => {
                // `Object.freeze(x)`: a name of the language, not of the file.
                let same = |n: &str| SAME.contains(&n);
                for h in heads(f) {
                    match (&h.expr, args.first()) {
                        (Expr::Func(func), _) => self.step(&v.give(&h, func, args), left - 1, out),
                        (Expr::Package(_, n), Some(a)) if same(n) => self.step(&v.with(a.clone()), left - 1, out),
                        (Expr::Package(_, n), Some(Expr::Func(memo))) if n == "useMemo" => self.step(&v.with(memo.1.clone()), left - 1, out),
                        // `createJSONStorage(() => AsyncStorage)`: the storage that the function gives.
                        (Expr::Package(_, n), Some(a)) if n == "createJSONStorage" => self.step(&v.with(Expr::Call(Arc::new(a.clone()), Arc::new([]))), left - 1, out),
                        (_, Some(a)) if matches!(&**f, Expr::Member(_, m) if same(m)) => self.step(&v.with(a.clone()), left - 1, out),
                        _ => out.push(v.with(Expr::Unknown)),
                    }
                }
            }
            _ => out.push(v.clone()),
        }
    }

    /// What a name or a parameter stands for, as it is written there: `follow` runs its calls too.
    pub fn written(&self, v: &Value) -> Option<Value> {
        match &v.expr {
            Expr::Name(n) => self.named(&v.file, n, STEPS),
            Expr::Param(p) => v.given.get(p).cloned(),
            _ => None,
        }
    }

    /// Whether the object `v` has the property `k`. None when a part of it is not known.
    pub fn has(&self, v: &Value, k: &str) -> Option<bool> {
        self.has_in(v, k, STEPS)
    }

    fn has_in(&self, v: &Value, k: &str, left: u8) -> Option<bool> {
        let Expr::Object(ps) = &v.expr else { return matches!(v.expr, Expr::Nothing).then_some(false) };
        if ps.iter().any(|p| p.0.as_deref() == Some(k)) {
            return Some(true);
        }
        let left = left.checked_sub(1)?;
        let mut found = Some(false);
        for (_, e) in ps.iter().filter(|p| p.0.is_none()) {
            for h in self.follow(&v.with(e.clone())) {
                match self.has_in(&h, k, left) {
                    Some(true) => return Some(true),
                    None => found = None,
                    Some(false) => {}
                }
            }
        }
        found
    }

    /// Inside the functions a call runs: what each returns, with its parameters given.
    pub fn enter(&self, call: &Value) -> Vec<Value> {
        let Expr::Call(f, args) = &call.expr else { return Vec::new() };
        let heads = self.follow(&call.with((**f).clone()));
        heads.iter().filter_map(|h| if let Expr::Func(func) = &h.expr { Some(call.give(h, func, args)) } else { None }).collect()
    }

    /// The property `k` of an object, or the export `k` of a file.
    fn field(&self, o: &Value, k: &str, left: u8) -> Option<Value> {
        match &o.expr {
            Expr::File(f) => self.exported(f, k, left),
            Expr::Package(spec, _) => Some(o.with(Expr::Package(spec.clone(), k.into()))),
            Expr::Global(g) if matches!(g.as_str(), "window" | "globalThis") && GLOBALS.contains(&k) => Some(o.with(Expr::Global(k.into()))),
            Expr::Object(ps) => {
                // The last one written wins. A spread that is not known may hold it too.
                for (name, e) in ps.iter().rev() {
                    match name {
                        Some(n) if n == k => return Some(o.with(e.clone())),
                        Some(_) => {}
                        None => {
                            let mut h = Vec::new();
                            self.step(&o.with(e.clone()), left.saturating_sub(1), &mut h);
                            for h in &h {
                                match h.expr {
                                    Expr::Object(_) if left > 0 => {
                                        if let Some(x) = self.field(h, k, left - 1) {
                                            return Some(x);
                                        }
                                    }
                                    Expr::Nothing => {}
                                    _ => return None,
                                }
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// What a name at the top level of a file stands for.
    fn named(&self, file: &str, name: &str, left: u8) -> Option<Value> {
        let m = self.module(file);
        if let Some(e) = m.values.get(name) {
            return Some(Value::new(e.clone(), file));
        }
        let (spec, imported) = m.imports.get(name)?;
        self.from(file, spec, imported, left).or_else(|| (!self.resolver.is_local(spec)).then(|| Value::new(Expr::Package(spec.clone(), imported.clone()), file)))
    }

    fn from(&self, file: &str, spec: &str, name: &str, left: u8) -> Option<Value> {
        self.resolver.resolve(file, spec).iter().find_map(|f| if name == "*" { Some(Value::new(Expr::File(f.clone()), f)) } else { self.exported(f, name, left) })
    }

    fn exported(&self, file: &str, name: &str, left: u8) -> Option<Value> {
        if left == 0 {
            return None;
        }
        let m = self.module(file);
        if let Some(local) = m.exports.get(name) {
            return self.named(file, local, left - 1);
        }
        let (named, all): (Vec<_>, Vec<_>) = m.from.iter().partition(|f| f.0 != "*");
        match named.into_iter().find(|f| f.0 == name) {
            Some((_, spec, n)) => self.from(file, spec, n, left - 1),
            None => all.into_iter().find_map(|(_, spec, _)| self.from(file, spec, name, left - 1)),
        }
    }

    /// The texts a value can be. Unknown parts are left open, so there is always one.
    pub fn texts(&self, v: &Value) -> Vec<Text> {
        self.texts_in(v, STEPS)
    }

    fn texts_in(&self, v: &Value, left: u8) -> Vec<Text> {
        let mut all = Vec::new();
        self.step(v, left, &mut all);
        let mut out: Vec<Text> = Vec::new();
        for one in &all {
            let texts = match &one.expr {
                Expr::Text(t) => vec![Text::of(t)],
                Expr::Nothing => vec![Text::of("null")],
                Expr::Join(ps) if left > 0 => {
                    ps.iter().fold(vec![Text::of("")], |so_far, p| each(so_far, &self.texts_in(&one.with(p.clone()), left / 2), |a, b| a.then(b), Text::any))
                }
                _ => vec![Text::any()],
            };
            for t in texts {
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        out
    }
}

/// Every way to follow one of `a` with one of `b`. More than `CHOICES` ways: `b` counts as `any`.
pub fn each<A: Clone, B: Clone>(a: Vec<A>, b: &[B], join: impl Fn(A, B) -> A, any: impl Fn() -> B) -> Vec<A> {
    if a.len() * b.len() > CHOICES {
        return a.into_iter().map(|a| join(a, any())).collect();
    }
    a.iter().flat_map(|a| b.iter().map(|b| join(a.clone(), b.clone()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value of `x` in `a.ts`, next to `b.ts`.
    fn text_of(a: &str, b: &str) -> String {
        let dir = std::env::temp_dir().join(format!("waterline-values-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ts"), a).unwrap();
        std::fs::write(dir.join("b.ts"), b).unwrap();
        std::fs::write(dir.join("package.json"), "{}").unwrap();
        let cfg = Config::load(&dir, None).unwrap();
        let files = HashSet::from_iter(["a.ts".to_string(), "b.ts".to_string()]);
        let values = Values::new(&cfg, &files);
        let out = values.texts(&Value::new(Expr::Name("x".into()), "a.ts")).iter().map(Text::to_string).collect::<Vec<_>>().join(" or ");
        std::fs::remove_dir_all(&dir).unwrap();
        out
    }

    #[test]
    fn a_text_is_followed_to_where_it_is_written() {
        let b = "export const A = 'a'\nexport const T = { one: 'p', two: { three: 'q' } } as const\nexport enum E { X = 'x' }\n\
            export const f = (n: string) => `/${n}/f`\nexport function g({ id }) { return id }\nconst inner = 'i'\nexport { inner as out }\nexport default 'd'\n";
        let cases = [
            ("const x = 'here'", "'here'"),
            ("import { A } from './b'\nconst x = A", "'a'"),
            ("import { A as Z } from './b'\nconst x = `${Z}/1`", "'a/1'"),
            ("import { T } from './b'\nconst x = T.two['three']", "'q'"),
            ("import * as all from './b'\nconst x = all.T.one", "'p'"),
            ("import { E } from './b'\nconst x = E.X", "'x'"),
            ("import { f } from './b'\nconst x = f('k')", "'/k/f'"),
            ("import { g } from './b'\nconst x = g({ id: 'k' })", "'k'"),
            ("import { out } from './b'\nconst x = out", "'i'"),
            ("import d from './b'\nconst x = d", "'d'"),
            ("import { T } from './b'\nconst { one } = T\nconst x = one", "'p'"),
            ("import { T } from './b'\nconst U = { ...T, two: 'r' }\nconst x = U.one + U.two", "'pr'"),
            ("const x = Object.freeze('z')", "'z'"),
            // One of several.
            ("const x = Math.random() > 1 ? 'a' : 'b'", "'a' or 'b'"),
            ("import { T } from './b'\nconst x = `${{ a: 'a', b: T.one }[key]}/1`", "'a/1' or 'p/1'"),
            ("const f = () => { const L = [...['a'], 'b']; for (const k of L) return k }\nconst x = f()", "'a' or 'b'"),
            ("const f = () => { for (const { id } of [{ id: 'a' }]) return id }\nconst x = f()", "'a'"),
            ("const f = () => { for (const k of ['a', 'b'].map((n) => `/${n}`)) return k }\nconst x = f()", "'/a' or '/b'"),
            // Known in part.
            ("const x = `/orders/${id()}`", "'/orders/*'"),
            ("const f = (n) => `/${n}/f`\nconst x = f(Math.random())", "'/*/f'"),
            // Known only at runtime.
            ("const x = read()", "*"),
            ("let x = 'a'\nx = 'b'", "*"),
            ("const U = { ...read() }\nconst x = U.a", "*"),
            ("const x = x", "*"),
            ("const f = () => f()\nconst x = f()", "*"),
        ];
        for (a, want) in cases {
            assert_eq!(text_of(a, b), want, "{a}");
        }
    }

    #[test]
    fn text_known_in_part_can_be_the_same() {
        let part = |h: &str, t: &str| Text { head: h.into(), tail: t.into(), whole: false };
        assert_eq!(Text::of("a").same(&Text::of("a")), Some(true));
        assert_eq!(Text::of("a").same(&Text::of("b")), None);
        assert_eq!(Text::of("/a/1").same(&part("/a/", "")), Some(false));
        assert_eq!(Text::of("/b/1").same(&part("/a/", "")), None);
        assert_eq!(Text::of("/a").same(&part("/a", "/a")), None);
        assert_eq!(part("/a/", "").same(&part("/a/b/", "")), Some(false));
        assert_eq!(part("/a/", "").same(&part("/b/", "")), None);
        assert_eq!(Text::any().same(&Text::of("a")), Some(false));
    }
}
