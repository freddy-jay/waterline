//! What a file says of its values, for `flow`: what each call is given, what each function gives back, and the types that
//! are written down. A value is a small tree (`Ex`) that says which keys it has, so that one reading of a file answers for
//! every field.

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, SymbolId};
use oxc_span::{GetSpan, Span};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::asks::{Asks, Mask};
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
    /// Something that is not read here. No sign of a field, and no sign that there is none.
    Unread,
    /// A part of it, which one is not known: `order[key]`.
    Part(Box<Ex>),
    /// `omit(order, ['giftNote'])`: what the known function of that name makes, or the call when the app has its own. `whole`:
    /// every key is written there.
    Helper { call: usize, keys: Box<Ex>, whole: bool },
    /// A local name, by its place in `Read::locals`.
    Local(usize),
    /// What a function of this file (by its place in `Read::funs`) is called with, and at which place.
    Param(usize, usize),
    /// A name at the top of the file, its own or an imported one.
    Top(String),
    /// A function of this file.
    Fn(usize),
    /// What a call gives back, by its place in `Read::sites`.
    Call(usize),
    /// The rows that are read from a table.
    Rows(String),
    Member(Box<Ex>, String),
    /// The keys in their order; None for a spread.
    Object(Vec<(Option<String>, Ex)>),
    /// All of them: a list, a text of several parts.
    Any(Vec<Ex>),
    /// One of them: `friend ? withoutNote(order) : order`.
    Choice(Vec<Ex>),
    /// Without these keys: `const { giftNote, ...rest } = order`.
    Without(Box<Ex>, Vec<String>),
    /// With these keys alone.
    Only(Box<Ex>, Vec<String>),
    /// A text made of it. An object in a text says nothing.
    Text(Box<Ex>),
    /// The type that the source gives it.
    Typed(Box<Ex>, Ty),
}

/// A type, as far as it can hold a field.
#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    /// `boolean`, `never`, a function.
    No,
    /// A text or a number.
    Text,
    /// One that is not read.
    Plain,
    Name(String, Vec<Ty>),
    Object(Vec<(String, Ty)>),
    Any(Vec<Ty>),
    Without(Box<Ty>, Vec<String>),
    Only(Box<Ty>, Vec<String>),
    At(Box<Ty>, String),
    /// Of the value of this name: `z.infer<typeof order>`.
    Of(String),
}

pub struct Local {
    pub name: String,
    pub from: Ex,
}

pub struct Fun {
    /// The declaration it is in.
    pub decl: String,
    pub params: Vec<Option<Ty>>,
    pub gives: Ex,
    pub gives_type: Option<Ty>,
}

/// One call.
pub struct Site {
    pub decl: String,
    pub line: u32,
    pub callee: Ex,
    /// The last name of what is called.
    pub name: String,
    pub types: Vec<Ty>,
    pub args: Vec<Ex>,
    /// A list is spread among the arguments, so their places are not known.
    pub spread: bool,
    /// It is waited for: what it gives back is an answer.
    pub waited: bool,
    /// Where it lets its arguments out.
    pub out: Option<Out>,
    pub at: Place,
}

/// What stands around a call or a name. Empty when the config names no check functions.
#[derive(Debug, Default, Clone)]
pub struct Place {
    /// The functions it is in, by their place in `Read::funs`.
    pub funs: Vec<usize>,
    /// The checks that are asked before it.
    pub asked: Mask,
}

/// A name of the top of the file, or an imported one, where it is used.
pub struct Ref {
    pub decl: String,
    pub at: Place,
}

#[derive(Default)]
pub struct Read {
    pub locals: Vec<Local>,
    pub funs: Vec<Fun>,
    /// The functions that are a key of a declaration: an action of a store, a method, what a hook gives back.
    pub members: HashMap<(String, String), usize>,
    pub sites: Vec<Site>,
    /// The values of the names at the top of the file.
    pub tops: HashMap<String, Ex>,
    /// Those that nothing else can be set to.
    pub fixed: HashSet<String>,
    pub types: HashMap<String, Ty>,
    /// By the local name, the file or package it comes from and its name there.
    pub imports: HashMap<String, (String, String)>,
    /// By the name other files use: the local name, or a file and the name there.
    pub exports: HashMap<String, (Option<String>, String)>,
    /// `export * from`.
    pub all_of: Vec<String>,
    /// Empty when the config names no check functions.
    pub refs: HashMap<String, Vec<Ref>>,
}

pub type Wrapper<'w> = &'w dyn Fn(Option<&str>, &str, &str) -> Option<Kind>;
/// The checks that a name is, the same way.
pub type Check<'w> = &'w dyn Fn(Option<&str>, &str, &str) -> Mask;

/// `wrapper`: the kind that the config gives to a function, by the file it is from (None: this one), its name there, and its
/// name with what is called on it.
/// `check`: None when the config names no check functions.
pub fn read(path: &str, text: &str, wrapper: Wrapper, check: Option<Check>) -> Option<Read> {
    with_file(path, text, |f| {
        let out = Read { imports: imports(f), ..Default::default() };
        let mut l = Lower { f, known: HashMap::default(), funs: HashMap::default(), sites: HashMap::default(), returns: returns(f), out };
        let asks = check.map(|c| Asks::new(f, &|n| l.out.imports.get(n).cloned(), c));
        l.tops();
        for n in f.nodes.iter() {
            match n.kind() {
                AstKind::CallExpression(c) => {
                    let out = {
                        let imports = &l.out.imports;
                        let import = |name: &str| imports.get(name).cloned();
                        let wrapper = |root: &str, whole: &str| {
                            let from = imports.get(root);
                            wrapper(from.map(|i| i.0.as_str()), from.map_or(root, |i| i.1.as_str()), whole)
                        };
                        outs::of(c, &Around { import: &import, wrapper: &wrapper })
                    };
                    let i = l.site(c);
                    l.out.sites[i].out = out;
                    if let Some(asks) = &asks {
                        let mut at = l.place(n.id(), asks);
                        at.asked |= c.arguments.iter().fold(0, |m, a| m | asks.of_value(a.span()));
                        l.out.sites[i].at = at;
                    }
                }
                // db`insert into orders values (${note})`
                AstKind::TaggedTemplateExpression(t) if is_sql_template(&t.quasi) => {
                    let out = Out { kind: Kind::Database, to: outs::sql_table(&t.quasi).unwrap_or_default(), skip: 0 };
                    let args = t.quasi.expressions.iter().map(|e| l.ex(e)).collect();
                    let mut at = asks.as_ref().map(|a| l.place(n.id(), a)).unwrap_or_default();
                    at.asked |= asks.iter().fold(0, |m, a| m | a.of_value(t.quasi.span));
                    l.out.sites.push(Site { decl: f.decl_of(n.id()), line: f.line(t.span.start), callee: Ex::Unknown, name: String::new(), types: Vec::new(), args, spread: false, waited: true, out: Some(out), at });
                }
                AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) => drop(l.fun(n.id())),
                // `export { send }` is no use of it.
                AstKind::IdentifierReference(i) if !matches!(f.nodes.parent_kind(n.id()), AstKind::ExportSpecifier(_)) => {
                    if let Some(asks) = &asks
                        && f.scoping.get_reference(i.reference_id()).symbol_id().is_some_and(|s| f.scoping.symbol_scope_id(s) == f.scoping.root_scope_id())
                    {
                        let at = l.place(n.id(), asks);
                        l.out.refs.entry(i.name.to_string()).or_default().push(Ref { decl: f.decl_of(n.id()), at });
                    }
                }
                _ => {}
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

/// Functions that give back a function they are given.
const KEEPS: [&str; 5] = ["useCallback", "memo", "useMemo", "useEffectEvent", "useEvent"];
/// Packages whose functions only make an id.
const IDS: [&str; 8] = ["uuid", "nanoid", "ulid", "cuid", "@paralleldrive/cuid2", "nanoid/non-secure", "react-native-uuid", "expo-crypto"];
/// Methods that give a number or the text of one.
const NUMBERS: [&str; 7] = ["toISOString", "getTime", "toFixed", "getTimezoneOffset", "getFullYear", "getMonth", "getDate"];
/// What is made of its arguments, and of nothing else.
const PLAIN: [&str; 11] = ["Array", "Map", "Set", "Error", "TypeError", "Date", "URL", "URLSearchParams", "FormData", "Headers", "Uint8Array"];

const WRITES: [&str; 6] = ["insert", "upsert", "update", "delete", "create", "rpc"];

struct Lower<'f, 'a, 'b> {
    f: &'f File<'a, 'b>,
    known: HashMap<SymbolId, usize>,
    funs: HashMap<NodeId, usize>,
    sites: HashMap<NodeId, usize>,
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

    /// The values, types and exports at the top of the file.
    fn tops(&mut self) {
        let f = self.f;
        for st in &f.program.body {
            let of = |me: &mut Self, d: &Declaration<'a>, export: bool| {
                let names = me.top(d);
                if export {
                    me.out.exports.extend(names.into_iter().map(|n| (n.clone(), (None, n))));
                }
            };
            match st {
                Statement::ExportDeclaration(d) => of(self, &d.declaration, true),
                Statement::ExportNamedDeclaration(d) => self.out.exports.extend(d.specifiers.iter().map(|s| (s.exported.name().to_string(), (None, s.local.name().to_string())))),
                Statement::ExportFromDeclaration(d) => self.out.exports.extend(d.specifiers.iter().map(|s| (s.exported.name().to_string(), (Some(js_text(d.source.value)), s.local.name().to_string())))),
                Statement::ExportAllDeclaration(d) if d.exported.is_none() => self.out.all_of.push(js_text(d.source.value)),
                Statement::ExportDefaultDeclaration(d) => {
                    let (name, value) = match &d.declaration {
                        ExportDefaultDeclarationKind::FunctionDeclaration(x) => (x.id.as_ref().map_or("default", |i| i.name.as_str()).to_string(), Ex::Fn(self.fun(x.node_id.get()))),
                        ExportDefaultDeclarationKind::ClassDeclaration(x) => (x.id.as_ref().map_or("default", |i| i.name.as_str()).to_string(), Ex::Unknown),
                        e => match e.as_expression() {
                            Some(Expression::Identifier(i)) => {
                                self.out.exports.insert("default".into(), (None, i.name.to_string()));
                                continue;
                            }
                            Some(e) => ("default".to_string(), self.ex(e)),
                            None => continue,
                        },
                    };
                    self.out.exports.insert("default".into(), (None, name.clone()));
                    self.out.fixed.insert(name.clone());
                    self.out.tops.insert(name, value);
                }
                st => {
                    if let Some(d) = st.as_declaration() {
                        of(self, d, false);
                    }
                }
            }
        }
    }

    fn top(&mut self, d: &Declaration<'a>) -> Vec<String> {
        match d {
            Declaration::VariableDeclaration(v) => {
                let mut out = Vec::new();
                for d in &v.declarations {
                    let Some(name) = d.id.get_binding_identifier().map(|i| i.name.to_string()) else { continue };
                    let value = d.init.as_ref().map_or(Ex::Unknown, |e| self.ex(e));
                    let value = typed(value, d.type_annotation.as_deref());
                    if v.kind.is_const() {
                        self.out.fixed.insert(name.clone());
                    }
                    self.out.tops.insert(name.clone(), value);
                    out.push(name);
                }
                out
            }
            Declaration::FunctionDeclaration(x) => {
                let Some(name) = x.id.as_ref().map(|i| i.name.to_string()) else { return Vec::new() };
                let value = Ex::Fn(self.fun(x.node_id.get()));
                // The last of several is the one with the body.
                self.out.fixed.insert(name.clone());
                self.out.tops.insert(name.clone(), value);
                vec![name]
            }
            Declaration::ClassDeclaration(x) => x.id.as_ref().map(|i| i.name.to_string()).into_iter().inspect(|n| drop(self.out.tops.insert(n.clone(), Ex::Unknown))).collect(),
            Declaration::TSTypeAliasDeclaration(t) => {
                self.out.types.insert(t.id.name.to_string(), ty(&t.type_annotation));
                vec![t.id.name.to_string()]
            }
            Declaration::TSInterfaceDeclaration(t) => {
                let mut all = vec![signatures(&t.body.body)];
                all.extend(t.extends.iter().map(|h| type_name(&h.type_name).map_or(Ty::Plain, |n| named_type(n, &h.type_arguments.iter().flat_map(|a| &a.params).collect::<Vec<_>>()))));
                // An interface may be written in parts.
                let name = t.id.name.to_string();
                all.extend(self.out.types.remove(&name));
                self.out.types.insert(name.clone(), Ty::Any(all));
                vec![name]
            }
            Declaration::TSEnumDeclaration(t) => {
                self.out.types.insert(t.id.name.to_string(), Ty::Text);
                vec![t.id.name.to_string()]
            }
            _ => Vec::new(),
        }
    }

    fn place(&mut self, id: NodeId, asks: &Asks) -> Place {
        let nodes = self.f.nodes;
        let funs: Vec<NodeId> = nodes.ancestor_ids(id).filter(|&a| is_function(nodes.kind(a))).collect();
        Place { funs: funs.into_iter().map(|f| self.fun(f)).collect(), asked: asks.before(id) }
    }

    /// A function, by its place in `Read::funs`.
    fn fun(&mut self, id: NodeId) -> usize {
        if let Some(&i) = self.funs.get(&id) {
            return i;
        }
        let (f, nodes) = (self.f, self.f.nodes);
        let i = self.out.funs.len();
        self.funs.insert(id, i);
        let (params, gives_type) = match nodes.kind(id) {
            AstKind::Function(x) => (Some(&x.params), x.return_type.as_deref()),
            AstKind::ArrowFunctionExpression(x) => (Some(&x.params), x.return_type.as_deref()),
            _ => (None, None),
        };
        let params = params.map_or(Vec::new(), |p| p.items.iter().map(|p| p.type_annotation.as_deref().map(|t| ty(&t.type_annotation))).collect());
        // Inside it: a function at the top of a file is its own declaration.
        let decl = f.decl_of(match nodes.kind(id) {
            AstKind::Function(x) => x.body.as_ref().map_or(id, |b| b.node_id.get()),
            _ => id,
        });
        self.out.funs.push(Fun { decl: decl.clone(), params, gives: Ex::Unknown, gives_type: gives_type.map(|t| ty(&t.type_annotation)) });
        if let Some(key) = self.key(id) {
            self.out.members.entry((decl, key)).or_insert(i);
        }
        self.out.funs[i].gives = self.gives(id);
        i
    }

    /// The key that a function stands under in the object of its declaration, or the object that its declaration gives back.
    fn key(&self, id: NodeId) -> Option<String> {
        let nodes = self.f.nodes;
        let mut around = nodes.ancestor_kinds(id);
        let key = match around.next()? {
            AstKind::ObjectProperty(p) => key_of(&p.key)?,
            AstKind::ObjectMethodProperty(p) => key_of(&p.key)?,
            AstKind::MethodDefinition(p) => key_of(&p.key)?,
            AstKind::PropertyDefinition(p) => key_of(&p.key)?,
            AstKind::VariableDeclarator(d) => d.id.get_binding_identifier()?.name.to_string(),
            // `send: useCallback((order) => ...)`
            AstKind::CallExpression(_) => match around.next()? {
                AstKind::ObjectProperty(p) => key_of(&p.key)?,
                AstKind::VariableDeclarator(d) => d.id.get_binding_identifier()?.name.to_string(),
                _ => return None,
            },
            AstKind::Function(_) | AstKind::FunctionBody(_) | AstKind::ArrowFunctionExpression(_) => match nodes.kind(id) {
                AstKind::Function(x) => x.id.as_ref()?.name.to_string(),
                _ => return None,
            },
            _ => return None,
        };
        (nodes.ancestor_kinds(id).filter(|k| is_function(*k)).count() <= 1).then_some(key)
    }

    /// A call, by its place in `Read::sites`.
    fn site(&mut self, c: &CallExpression<'a>) -> usize {
        let id = c.node_id.get();
        if let Some(&i) = self.sites.get(&id) {
            return i;
        }
        let i = self.out.sites.len();
        self.sites.insert(id, i);
        let waited = matches!(self.f.nodes.parent_kind(id), AstKind::AwaitExpression(_));
        let types = c.type_arguments.iter().flat_map(|t| &t.params).map(ty).collect();
        let line = self.f.line(c.callee.span().end.saturating_sub(1));
        self.out.sites.push(Site { decl: self.f.decl_of(id), line, callee: Ex::Unknown, name: c.callee_name().unwrap_or_default().to_string(), types, args: Vec::new(), spread: c.arguments.iter().any(Argument::is_spread), waited, out: None, at: Place::default() });
        let callee = self.ex(&c.callee);
        let args = c.arguments.iter().map(|a| self.argument(a)).collect();
        self.out.sites[i].callee = callee;
        self.out.sites[i].args = args;
        i
    }

    /// The table that a chain of calls reads: `db.from('orders').select('*').eq('id', id)`, `prisma.order.findMany()`.
    fn rows(&self, c: &CallExpression<'a>) -> Option<String> {
        let mut c = c;
        let mut table = None;
        loop {
            let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() else { return None };
            let name = m.property.name.as_str();
            if WRITES.iter().any(|w| name.starts_with(w)) {
                return None;
            }
            if name == "from" {
                table = c.arguments.first().and_then(|a| a.as_expression()).and_then(|e| match e.get_inner_expression() {
                    Expression::Identifier(i) => Some(i.name.to_string()),
                    e => static_string(e),
                });
            }
            match m.object.get_inner_expression() {
                Expression::CallExpression(inner) => c = inner,
                Expression::StaticMemberExpression(t) if name.starts_with("find") && matches!(t.object.get_inner_expression(), Expression::Identifier(i) if matches!(i.name.as_str(), "prisma" | "db" | "tx")) => return Some(t.property.name.to_string()),
                _ => return table,
            }
        }
    }

    fn ex(&mut self, e: &Expression<'a>) -> Ex {
        match e {
            Expression::TSAsExpression(t) if !is_const(&t.type_annotation) => return Ex::Typed(Box::new(self.ex(&t.expression)), ty(&t.type_annotation)),
            Expression::TSSatisfiesExpression(t) => return Ex::Typed(Box::new(self.ex(&t.expression)), ty(&t.type_annotation)),
            _ => {}
        }
        match e.get_inner_expression() {
            Expression::ArrowFunctionExpression(f) => Ex::Fn(self.fun(f.node_id.get())),
            Expression::FunctionExpression(f) => Ex::Fn(self.fun(f.node_id.get())),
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
            Expression::ConditionalExpression(c) => Ex::Choice(vec![self.ex(&c.consequent), self.ex(&c.alternate)]),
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
                let mut given: Vec<Ex> = n.arguments.iter().map(|a| self.argument(a)).collect();
                if !matches!(&n.callee, Expression::Identifier(i) if PLAIN.contains(&i.name.as_str()) && self.f.scoping.get_reference(i.reference_id()).symbol_id().is_none()) {
                    given.push(Ex::Unread);
                }
                let given = Ex::Any(given);
                // `new Error(text)` holds the text; `new Map(rows)` the rows.
                if matches!(&n.callee, Expression::Identifier(i) if i.name == "Date") { Ex::Text(Box::new(given)) } else { given }
            }
            Expression::BooleanLiteral(_) | Expression::NullLiteral(_) | Expression::NumericLiteral(_) | Expression::BigIntLiteral(_) | Expression::RegExpLiteral(_) | Expression::StringLiteral(_) => Ex::No,
            Expression::UnaryExpression(_) | Expression::BinaryExpression(_) | Expression::UpdateExpression(_) | Expression::PrivateInExpression(_) | Expression::ImportMeta(_) | Expression::NewTarget(_) => Ex::No,
            e if e.as_member_expression().is_some() => e.as_member_expression().map_or(Ex::Unknown, |m| self.member(m)),
            // `this.payload(order)`: what stands beside it in its class or object.
            Expression::ThisExpression(t) => Ex::Top(self.f.decl_of(t.node_id.get())),
            Expression::TaggedTemplateExpression(_) | Expression::YieldExpression(_) => Ex::Unknown,
            _ => Ex::Unread,
        }
    }

    fn object(&mut self, o: &ObjectExpression<'a>) -> Ex {
        let of = |me: &mut Self, p: &ObjectPropertyKind<'a>| match p {
            ObjectPropertyKind::ObjectProperty(p) => Some((Some(key_of(&p.key).unwrap_or_default()), me.ex(&p.value))),
            ObjectPropertyKind::SpreadProperty(s) => Some((None, me.ex(&s.argument))),
            ObjectPropertyKind::MethodProperty(p) => (p.kind == ObjectMethodKind::Get).then_some((None, Ex::Unread)),
        };
        Ex::Object(o.properties.iter().filter_map(|p| of(self, p)).collect())
    }

    fn member(&mut self, m: &MemberExpression<'a>) -> Ex {
        // `process.env.API_URL`
        if let Expression::StaticMemberExpression(o) = m.object().get_inner_expression()
            && o.property.name == "env"
            && matches!(o.object.get_inner_expression(), Expression::Identifier(i) if i.name == "process")
        {
            return text_of_its_own();
        }
        let of = self.ex(m.object());
        match m.static_property_name().and_then(|n| n.as_str().map(String::from)) {
            Some(k) => Ex::Member(Box::new(of), k),
            None if matches!(m, MemberExpression::ComputedMemberExpression(c) if self.is_place(&c.expression)) => of,
            None => Ex::Part(Box::new(of)),
        }
    }

    /// `rows[0]`, `rows[i]` of a loop that counts: a place in a list.
    fn is_place(&self, e: &Expression<'a>) -> bool {
        match e.get_inner_expression() {
            Expression::NumericLiteral(_) => true,
            Expression::Identifier(i) => self.f.scoping.get_reference(i.reference_id()).symbol_id().is_some_and(|s| {
                let d = self.f.nodes.kind(self.f.scoping.symbol_declaration(s));
                matches!(d, AstKind::VariableDeclarator(d) if matches!(&d.init, Some(Expression::NumericLiteral(_))))
            }),
            _ => false,
        }
    }

    fn call(&mut self, c: &CallExpression<'a>, waited: bool) -> Ex {
        let Some(name) = c.callee_name() else { return Ex::Call(self.site(c)) };
        let arg = |i: usize| c.arguments.get(i).and_then(|a| a.as_expression());
        let hidden = { let n = name.to_ascii_lowercase(); HIDES.iter().any(|h| n.contains(h)) };
        if hidden {
            return Ex::Unread;
        }
        let own = |i: &IdentifierReference<'a>| self.f.scoping.get_reference(i.reference_id()).symbol_id().is_some();
        let id = match c.callee.get_inner_expression() {
            Expression::Identifier(i) => self.out.imports.get(i.name.as_str()).is_some_and(|f| IDS.contains(&f.0.as_str())),
            Expression::StaticMemberExpression(m) => NUMBERS.contains(&name) || matches!(m.object.get_inner_expression(), Expression::Identifier(i)
                if matches!((i.name.as_str(), name), ("Date", "now") | ("Math", _) | ("crypto", "randomUUID") | ("performance", "now")) && !own(i) || self.out.imports.get(i.name.as_str()).is_some_and(|f| IDS.contains(&f.0.as_str()) && name != "digestStringAsync")),
            _ => false,
        };
        // `Date.now()`, `uuid()`
        if id {
            self.site(c);
            return text_of_its_own();
        }
        if let Some(t) = self.rows(c) {
            return Ex::Rows(t);
        }
        if matches!(name, "omit" | "pick") && c.arguments.len() > 1 {
            let keys: Vec<String> = c.arguments.iter().skip(1).filter_map(|a| a.as_expression()).flat_map(texts).collect();
            let of = Box::new(arg(0).map_or(Ex::Unknown, |e| self.ex(e)));
            let whole = !keys.is_empty() && c.arguments.iter().skip(1).all(|a| a.as_expression().is_some_and(all_texts));
            let keys = match name {
                "omit" => Ex::Without(of, keys),
                _ if whole => Ex::Only(of, keys),
                _ => Ex::Any(vec![Ex::Only(of, keys), Ex::Unread]),
            };
            return Ex::Helper { call: self.site(c), keys: Box::new(keys), whole };
        }
        let on = match c.callee.get_inner_expression() {
            Expression::StaticMemberExpression(m) => Some(&m.object),
            Expression::Identifier(_) if matches!(name, "structuredClone" | "String") => return arg(0).map_or(Ex::No, |e| self.ex(e)),
            // `const [order, setOrder] = useState<Order>()`.
            Expression::Identifier(_) if matches!(name, "useState" | "useRef") => {
                let first = arg(0).map_or(Ex::Unknown, |e| self.ex(e));
                let first = match c.type_arguments.as_ref().and_then(|t| t.params.first()) {
                    Some(t) => Ex::Typed(Box::new(Ex::Unknown), ty(t)),
                    // It can be set to anything later.
                    None => Ex::Any(vec![first, Ex::Unread]),
                };
                return if name == "useRef" { Ex::Object(vec![(Some("current".into()), first)]) } else { first };
            }
            Expression::Identifier(_) if name == "useMemo" => return arg(0).map_or(Ex::Unknown, |e| self.answer(e)),
            Expression::Identifier(_) if KEEPS.contains(&name) => return arg(0).map_or(Ex::Unknown, |e| self.ex(e)),
            Expression::Identifier(_) if matches!(name, "Boolean" | "Number" | "parseInt" | "parseFloat") => return Ex::No,
            _ => None,
        };
        if let Some(on) = on {
            let of = if let Expression::Identifier(i) = on.get_inner_expression() { i.name.as_str() } else { "" };
            match (of, name) {
                ("Object", "values" | "entries" | "fromEntries") => return arg(0).map_or(Ex::No, |e| Ex::Part(Box::new(self.ex(e)))),
                ("JSON", "stringify" | "parse") | ("Object", "freeze") | ("Array", "from") | ("Promise", "resolve" | "all") => {
                    return arg(0).map_or(Ex::No, |e| self.ex(e));
                }
                ("Object", "keys") => return Ex::No,
                ("Object", "assign") => return Ex::Object(c.arguments.iter().map(|a| (None, self.argument(a))).collect()),
                // `text.search(/x/)` is a number, `index.search(text)` is not.
                (_, "search") => return Ex::Unread,
                _ if ASKS.contains(&name) => return Ex::No,
                // What it gives after a failure is another thing.
                (_, "catch") => return Ex::Any(vec![self.ex(on), Ex::Unread]),
                _ if SAME.contains(&name) => return self.ex(on),
                _ if RUNS.contains(&name) => {
                    return match arg(0) {
                        Some(f) if self.is_given(f) => self.answer(f),
                        // `orders.map(withoutNote)`
                        Some(f) => {
                            let (callee, args) = (self.ex(f), vec![self.ex(on)]);
                            let name = f.get_inner_expression().get_identifier_reference().map_or(String::new(), |i| i.name.to_string());
                            let line = self.f.line(f.span().start);
                            self.out.sites.push(Site { decl: self.f.decl_of(c.node_id.get()), line, callee, name, types: Vec::new(), args, spread: false, at: Place::default(), waited: false, out: None });
                            Ex::Call(self.out.sites.len() - 1)
                        }
                        None => Ex::Unknown,
                    };
                }
                ("", "concat" | "join" | "replace" | "replaceAll" | "split" | "padEnd" | "padStart" | "substring") | (_, "concat" | "join" | "replace" | "replaceAll" | "split" | "padEnd" | "padStart" | "substring") => {
                    let all = Ex::Any(std::iter::once(self.ex(on)).chain(c.arguments.iter().map(|a| self.argument(a)).collect::<Vec<_>>()).collect());
                    return if name == "concat" { all } else { Ex::Text(Box::new(all)) };
                }
                _ => {}
            }
        }
        let i = self.site(c);
        self.out.sites[i].waited |= waited;
        Ex::Call(i)
    }

    /// Whether it is a function that is written there.
    fn is_given(&self, e: &Expression<'a>) -> bool {
        matches!(e.get_inner_expression(), Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_))
    }

    /// What a function that is written there gives back.
    fn answer(&mut self, f: &Expression<'a>) -> Ex {
        match f.get_inner_expression() {
            Expression::ArrowFunctionExpression(a) => self.gives(a.node_id.get()),
            Expression::FunctionExpression(f) => self.gives(f.node_id.get()),
            _ => Ex::Unknown,
        }
    }

    fn gives(&mut self, id: NodeId) -> Ex {
        let nodes = self.f.nodes;
        if let AstKind::ArrowFunctionExpression(a) = nodes.kind(id)
            && let Some(e) = a.body.as_expression()
        {
            return self.ex(e);
        }
        // Only its type is written here: `declare function load(): Order`.
        if matches!(nodes.kind(id), AstKind::Function(x) if x.body.is_none()) {
            return Ex::Unknown;
        }
        let list = self.returns.get(&id).cloned().unwrap_or_default();
        let mut all: Vec<Ex> = list.into_iter().filter_map(|r| if let AstKind::ReturnStatement(r) = nodes.kind(r) { r.argument.as_ref() } else { None }).map(|e| self.ex(e)).collect();
        if matches!(nodes.kind(id), AstKind::Function(x) if x.generator) {
            all.push(Ex::Unread);
        }
        if all.len() == 1 { all.remove(0) } else { Ex::Choice(all) }
    }

    /// A name that is read: where a key was taken out of it before, without that key.
    fn name(&mut self, id: &IdentifierReference<'a>) -> Ex {
        let scoping = self.f.scoping;
        let Some(sym) = scoping.get_reference(id.reference_id()).symbol_id() else { return Ex::Top(id.name.to_string()) };
        if scoping.symbol_scope_id(sym) == scoping.root_scope_id() {
            return Ex::Top(id.name.to_string());
        }
        let local = Ex::Local(self.local(sym));
        let (gone, some) = self.taken_out(sym, id.span);
        let local = if gone.is_empty() { local } else { Ex::Without(Box::new(local), gone) };
        if some.is_empty() { local } else { Ex::Choice(vec![Ex::Without(Box::new(local.clone()), some), local]) }
    }

    /// The keys that `delete x.key` or `x.key = undefined` took out on every way to `at`, and those on some ways.
    fn taken_out(&self, sym: SymbolId, at: Span) -> (Vec<String>, Vec<String>) {
        let (f, nodes) = (self.f, self.f.nodes);
        let (mut out, mut some) = (Vec::new(), Vec::new());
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
            let after = nodes.kind(n).span().start;
            let back = f.refs(sym).into_iter().filter(|&r| (after..at.start).contains(&nodes.kind(r).span().start) && r != n).any(|r| self.puts_back(r, &m.property.name));
            let around = nodes.parent_kind(statement);
            let always = matches!(nodes.kind(statement), AstKind::ExpressionStatement(_)) && matches!(around, AstKind::BlockStatement(_) | AstKind::FunctionBody(_));
            if gone {
                let to = if always && !back && around.span().contains_inclusive(at) { &mut out } else { &mut some };
                to.push(m.property.name.to_string());
            }
        }
        (out, some)
    }

    /// Whether what stands here may give an object that key again: `row.note = x`, `row = other`, `fill(row)`.
    fn puts_back(&self, r: NodeId, key: &str) -> bool {
        let nodes = self.f.nodes;
        let at = nodes.kind(r).span();
        let parent = nodes.parent_id(r);
        match (nodes.kind(parent), nodes.parent_kind(parent)) {
            (AstKind::StaticMemberExpression(m), AstKind::AssignmentExpression(a)) => a.left.span() == m.span && m.property.name == key && !is_nothing(&a.right),
            (AstKind::ComputedMemberExpression(m), AstKind::AssignmentExpression(a)) => a.left.span() == m.span && m.object.span() == at,
            (AstKind::AssignmentExpression(a), _) => a.left.span() == at,
            (AstKind::CallExpression(c), AstKind::ExpressionStatement(_)) => c.arguments.iter().any(|a| a.span() == at),
            _ => false,
        }
    }

    /// Whether something is put in a part of it, or it is given to a function that may do so: `row.state.note = x`, `fill(row)`.
    fn is_changed(&self, sym: SymbolId, r: NodeId) -> bool {
        let (f, nodes) = (self.f, self.f.nodes);
        let (mut at, mut keys) = (r, 0);
        loop {
            let (span, parent) = (nodes.kind(at).span(), nodes.parent_id(at));
            match nodes.kind(parent) {
                AstKind::StaticMemberExpression(m) if m.object.span() == span => {
                    if let AstKind::CallExpression(c) = nodes.parent_kind(parent)
                        && c.callee.span() == m.span
                    {
                        return keys > 0 && matches!(m.property.name.as_str(), "push" | "unshift" | "add" | "set" | "append" | "splice");
                    }
                }
                AstKind::ComputedMemberExpression(m) if m.object.span() == span => {}
                AstKind::TSNonNullExpression(_) | AstKind::TSAsExpression(_) | AstKind::ParenthesizedExpression(_) | AstKind::ChainExpression(_) => {
                    at = parent;
                    continue;
                }
                AstKind::AssignmentExpression(a) => return keys > 1 && a.left.span() == span,
                AstKind::CallExpression(c) if keys == 0 && matches!(nodes.parent_kind(parent), AstKind::ExpressionStatement(_)) => {
                    let logs = matches!(c.callee.get_inner_expression(), Expression::StaticMemberExpression(m) if matches!(m.object.get_inner_expression(), Expression::Identifier(i) if i.name == "console"));
                    // After its last use it does not matter.
                    return !logs && c.arguments.iter().any(|a| a.span() == span) && f.refs(sym).into_iter().any(|o| nodes.kind(o).span().start > span.end);
                }
                _ => return false,
            }
            at = parent;
            keys += 1;
        }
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
                    out.extend(defaulted(&d.id, sym).then_some(Ex::Unread));
                    let from = typed(self.ex(init), d.type_annotation.as_deref());
                    out.push(taken(&d.id, sym, from).unwrap_or(Ex::Unknown));
                }
                (None, AstKind::ForOfStatement(s)) => {
                    out.extend(defaulted(&d.id, sym).then_some(Ex::Unread));
                    let from = self.ex(&s.right);
                    out.push(taken(&d.id, sym, from).unwrap_or(Ex::Unknown));
                }
                // `let row: Order;`
                _ => out.extend(d.type_annotation.as_deref().map(|t| typed(Ex::Unknown, Some(t)))),
            },
            AstKind::Function(x) => out.push(Ex::Fn(self.fun(x.node_id.get()))),
            AstKind::FormalParameter(p) => {
                let from = self.handed(decl);
                // `(order = latest)`
                let other = p.initializer.as_ref().is_some_and(|e| !is_empty(e)) || defaulted(&p.pattern, sym);
                out.extend(other.then_some(Ex::Unread));
                out.push(taken(&p.pattern, sym, from).unwrap_or(Ex::Unknown));
            }
            _ => out.push(Ex::Unknown),
        }
        for &r in f.scoping.get_resolved_reference_ids(sym) {
            let r = f.scoping.get_reference(r);
            if r.is_write() {
                let set = nodes.ancestor_kinds(r.node_id()).take(6).find_map(|k| if let AstKind::AssignmentExpression(a) = k { Some(a) } else { None });
                match set {
                    Some(a) if a.left.get_identifier_name().is_some_and(|n| n == f.scoping.symbol_name(sym)) => out.push(self.ex(&a.right)),
                    _ => out.push(Ex::Unknown),
                }
            } else {
                self.put(r.node_id(), &mut out);
                out.extend(self.is_changed(sym, r.node_id()).then_some(Ex::Unread));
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
            // What the run before gave back, and what it starts with.
            if name == "reduce" && first == Some(at) {
                return Ex::Any(vec![self.ex(&m.object), Ex::Unread]);
            }
            // `(order, i) => ...`
            let second = match nodes.kind(f) {
                AstKind::ArrowFunctionExpression(f) => f.params.items.get(1).map(|p| p.span),
                AstKind::Function(f) => f.params.items.get(1).map(|p| p.span),
                _ => None,
            };
            if second == Some(at) && matches!(name, "map" | "flatMap" | "forEach" | "filter") {
                return text_of_its_own();
            }
            if name == "reduce" || first == Some(at) && (RUNS.contains(&name) || SAME.contains(&name) && name != "catch" || matches!(name, "forEach" | "some" | "every")) {
                return self.ex(&m.object);
            }
        }
        let place = match nodes.kind(f) {
            AstKind::Function(f) => f.params.items.iter().position(|p| p.span == at),
            AstKind::ArrowFunctionExpression(f) => f.params.items.iter().position(|p| p.span == at),
            _ => None,
        };
        place.map_or(Ex::Unknown, |i| Ex::Param(self.fun(f), i))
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
            // `Object.assign(row, order)`
            (AstKind::CallExpression(c), _) if c.callee_name() == Some("assign") && c.arguments.first().is_some_and(|a| a.span() == at) => {
                out.extend(c.arguments.iter().skip(1).map(|a| self.argument(a)).collect::<Vec<_>>());
            }
            _ => {}
        }
    }
}

/// A number, an id, a setting: nothing of a field, whatever else it is.
fn text_of_its_own() -> Ex {
    Ex::Typed(Box::new(Ex::Unknown), Ty::Text)
}

fn is_empty(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::ObjectExpression(o) => o.properties.is_empty(),
        Expression::ArrayExpression(a) => a.elements.is_empty(),
        e => is_nothing(e) || e.is_literal(),
    }
}

/// Whether a name in a pattern gets something else when there is nothing: `{ note = other }`.
fn defaulted(p: &BindingPattern, sym: SymbolId) -> bool {
    match p {
        BindingPattern::BindingIdentifier(_) => false,
        BindingPattern::AssignmentPattern(a) => has(&a.left, sym) && (!is_empty(&a.right) || defaulted(&a.left, sym)),
        BindingPattern::ArrayPattern(a) => a.elements.iter().filter_map(|e| e.as_binding_pattern()).any(|p| defaulted(p, sym)),
        BindingPattern::ObjectPattern(o) => o.properties.iter().any(|p| defaulted(&p.value, sym)),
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

fn all_texts(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::ArrayExpression(a) => a.elements.iter().all(|x| x.as_expression().is_some_and(all_texts)),
        e => static_string(e).is_some(),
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

fn typed(e: Ex, t: Option<&TSTypeAnnotation>) -> Ex {
    match t {
        Some(t) => Ex::Typed(Box::new(e), ty(&t.type_annotation)),
        None => e,
    }
}

fn is_const(t: &TSType) -> bool {
    matches!(t, TSType::TSTypeReference(r) if type_name(&r.type_name).as_deref() == Some("const"))
}

fn type_name(n: &TSTypeName) -> Option<String> {
    match n {
        TSTypeName::IdentifierReference(i) => Some(i.name.to_string()),
        TSTypeName::QualifiedName(q) => Some(format!("{}.{}", type_name(&q.left)?, q.right.name)),
        _ => None,
    }
}

fn signatures(list: &[TSSignature]) -> Ty {
    let one = |s: &TSSignature| if let TSSignature::TSPropertySignature(p) = s { Some((key_of(&p.key)?, p.type_annotation.as_ref().map_or(Ty::Plain, |t| ty(&t.type_annotation)))) } else { None };
    let keys = Ty::Object(list.iter().filter_map(one).collect());
    // `[key: string]: string` can be any key.
    let more = list.iter().any(|s| match s {
        TSSignature::TSIndexSignature(_) => true,
        TSSignature::TSPropertySignature(p) => key_of(&p.key).is_none(),
        _ => false,
    });
    if more { Ty::Any(vec![keys, Ty::Plain]) } else { keys }
}

/// With a part that is not read, next to what is.
fn and_more(t: Ty) -> Ty {
    if t == Ty::No { t } else { Ty::Any(vec![t, Ty::Plain]) }
}

/// Whether `keys` has all of them.
fn all_keys(t: &TSType) -> bool {
    match t {
        TSType::TSUnionType(u) => u.types.iter().all(all_keys),
        TSType::TSParenthesizedType(p) => all_keys(&p.type_annotation),
        TSType::TSLiteralType(l) => matches!(l.literal, TSLiteral::StringLiteral(_)),
        _ => false,
    }
}

fn named_type(name: String, args: &[&TSType]) -> Ty {
    match (name.as_str(), args) {
        ("Omit", [of, k]) => Ty::Without(Box::new(ty(of)), keys(k)),
        ("Pick", [of, k]) => {
            let only = Ty::Only(Box::new(ty(of)), keys(k));
            if all_keys(k) { only } else { and_more(only) }
        }
        ("Record" | "Map", [_, v]) => and_more(ty(v)),
        ("Promise" | "Array" | "ReadonlyArray" | "Readonly" | "Partial" | "Required" | "NonNullable" | "Awaited" | "Set" | "PropsWithChildren" | "z.infer" | "z.output" | "z.input" | "infer" | "InferSelectModel" | "InferInsertModel", [of]) => ty(of),
        _ => Ty::Name(name, args.iter().map(|t| ty(t)).collect()),
    }
}

/// The texts of `'a' | 'b'`.
fn keys(t: &TSType) -> Vec<String> {
    match t {
        TSType::TSUnionType(u) => u.types.iter().flat_map(keys).collect(),
        TSType::TSParenthesizedType(p) => keys(&p.type_annotation),
        TSType::TSLiteralType(l) => if let TSLiteral::StringLiteral(s) = &l.literal { vec![js_text(s.value)] } else { Vec::new() },
        _ => Vec::new(),
    }
}

fn ty(t: &TSType) -> Ty {
    match t {
        TSType::TSBooleanKeyword(_) | TSType::TSNeverKeyword(_) | TSType::TSNullKeyword(_) | TSType::TSUndefinedKeyword(_) | TSType::TSVoidKeyword(_) | TSType::TSFunctionType(_) | TSType::TSLiteralType(_) => Ty::No,
        TSType::TSStringKeyword(_) | TSType::TSNumberKeyword(_) | TSType::TSBigIntKeyword(_) | TSType::TSTemplateLiteralType(_) => Ty::Text,
        TSType::TSArrayType(a) => ty(&a.element_type),
        TSType::TSParenthesizedType(p) => ty(&p.type_annotation),
        TSType::TSTypeOperatorType(o) => ty(&o.type_annotation),
        TSType::TSUnionType(u) => Ty::Any(u.types.iter().map(ty).collect()),
        TSType::TSIntersectionType(u) => Ty::Any(u.types.iter().map(ty).collect()),
        TSType::TSTupleType(u) => Ty::Any(u.element_types.iter().map(|e| e.as_ts_type().map_or(Ty::Plain, ty)).collect()),
        TSType::TSTypeLiteral(l) => signatures(&l.members),
        TSType::TSIndexedAccessType(i) => match keys(&i.index_type).as_slice() {
            [k] => Ty::At(Box::new(ty(&i.object_type)), k.clone()),
            // `Order['lines'][number]`
            _ if matches!(i.index_type, TSType::TSNumberKeyword(_)) => ty(&i.object_type),
            _ => and_more(ty(&i.object_type)),
        },
        TSType::TSTypeQuery(q) => match q.expr_name.as_ts_type_name().and_then(type_name) {
            // `typeof orders.$inferSelect`
            Some(n) => Ty::Of(n.split('.').next().unwrap_or(&n).to_string()),
            None => Ty::Plain,
        },
        TSType::TSTypeReference(r) => {
            let Some(name) = type_name(&r.type_name) else { return Ty::Plain };
            named_type(name, &r.type_arguments.iter().flat_map(|a| &a.params).collect::<Vec<_>>())
        }
        _ => Ty::Plain,
    }
}
