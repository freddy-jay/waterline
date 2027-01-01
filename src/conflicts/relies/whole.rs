//! One branch adds a field to a type and sets it on objects that are there already; the other compares whole objects of
//! that type: as text (`JSON.stringify(a) === JSON.stringify(b)`), or with a deep equal. The new field then makes two
//! copies of one thing differ.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{ScopeFlags, Scoping, SemanticBuilder, SymbolId};
use oxc_span::{SourceType, Span};
use rustc_hash::FxHashMap as HashMap;

use super::{At, File, Found, Why, named, starts};

/// What a side adds to types, where it sets fields, and where it compares whole objects.
#[derive(Default)]
pub struct Facts {
    /// The type, the field and where.
    added: Vec<(String, String, At)>,
    /// The types that each type of the changed files holds.
    holds: BTreeMap<String, BTreeSet<String>>,
    /// Where a field is set on an object that is there already, by field, with the types that the file names.
    set: BTreeMap<String, Vec<(At, BTreeSet<String>)>>,
    compares: Vec<Compare>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Compare {
    kind: String,
    without: BTreeSet<String>,
    at: At,
    /// The file declares a type of this name itself.
    own: bool,
}

/// What `set` compares that `on` adds to.
pub fn clash(set: usize, mine: &Facts, on: usize, theirs: &Facts) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    for c in &mine.compares {
        for (kind, field, at) in &theirs.added {
            let holds = theirs.inside(&c.kind).contains(kind);
            // A field of an object inside is there when the field that holds it is: only the type's own fields are left out.
            if !holds || (c.kind == *kind && c.without.contains(field)) || (c.own && at.0 != c.at.0) {
                continue;
            }
            // `{ ...line, sentAt }` in code that never speaks of an order sets it on other lines, in an open cart say.
            let of = |names: &BTreeSet<String>| names.contains(&c.kind);
            let Some((written, _)) = theirs.set.get(field).and_then(|all| all.iter().find(|(_, names)| of(names))) else { continue };
            if out.iter().any(|f| f.relies == c.at && f.field == *field) {
                continue;
            }
            let why = Why::Whole { kind: c.kind.clone(), owner: kind.clone(), written: written.clone(), without: c.without.clone() };
            out.push(Found { set, on, field: field.clone(), changed: at.clone(), relies: c.at.clone(), why });
        }
    }
    out
}

/// Whether the side that compares has the field already, or the one that adds it has such a comparison.
pub fn known(f: &Found, changed: Option<&str>, relies: Option<&str>) -> bool {
    let Why::Whole { kind, owner, .. } = &f.why else { return false };
    changed.is_some_and(|t| types(&f.changed.0, t).get(owner).is_some_and(|t| t.fields.contains_key(&f.field)))
        || relies.is_some_and(|t| may_compare(t) && one(&f.relies.0, t).compares.iter().any(|(k, ..)| k == kind))
}

impl Facts {
    /// A type and every type it holds, as far as the changed files say.
    fn inside(&self, kind: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::from([kind.to_string()]);
        let mut next = vec![kind.to_string()];
        while let Some(k) = next.pop() {
            for h in self.holds.get(&k).into_iter().flatten() {
                if out.insert(h.clone()) {
                    next.push(h.clone());
                }
            }
        }
        out
    }
}

pub fn read(files: &[File]) -> Facts {
    let mut out = Facts::default();
    for f in files {
        // Parsing is slow: only files that can say something are read.
        let types = ["interface ", "type "].iter().any(|w| f.now.contains(w));
        let compares = may_compare(&f.now);
        if !types && !compares {
            continue;
        }
        let now = one(&f.name, &f.now);
        let was = f.was.as_deref().map(|t| one(&f.name, t)).unwrap_or_default();
        for (kind, t) in &now.types {
            // A new type has no objects that the other branch knows.
            if let Some(old) = was.types.get(kind) {
                for (field, line) in t.fields.iter().filter(|(f, _)| !old.fields.contains_key(*f)) {
                    out.added.push((kind.clone(), field.clone(), At(f.name.clone(), *line)));
                }
            }
            out.holds.entry(kind.clone()).or_default().extend(t.holds.iter().cloned());
        }
        for (kind, without, line) in &now.compares {
            if was.compares.iter().any(|(k, w, _)| k == kind && w == without) {
                continue;
            }
            let own = now.types.contains_key(kind);
            out.compares.push(Compare { kind: kind.clone(), without: without.clone(), at: At(f.name.clone(), *line), own });
        }
    }
    let wanted: BTreeSet<&str> = out.added.iter().map(|a| a.1.as_str()).collect();
    if wanted.is_empty() {
        return out;
    }
    let mut set: BTreeMap<String, Vec<(At, BTreeSet<String>)>> = BTreeMap::new();
    for f in files.iter().filter(|f| wanted.iter().any(|w| f.now.contains(w))) {
        let (fields, names) = sets(&f.name, &f.now, &wanted);
        for (field, line) in fields {
            set.entry(field).or_default().push((At(f.name.clone(), line), names.clone()));
        }
    }
    out.set = set;
    out
}

const EQUAL: [&str; 9] =
    ["isEqual", "deepEqual", "dequal", "isDeepEqual", "deepEquals", "fastDeepEqual", "isDeepStrictEqual", "isEqualWith", "shallowEqual"];

fn may_compare(text: &str) -> bool {
    text.contains("stringify(") || text.contains("qual(") || text.contains("quals(")
}

#[derive(Default)]
pub struct Type {
    /// Each field and its line.
    pub fields: BTreeMap<String, u32>,
    pub holds: BTreeSet<String>,
}

#[derive(Default)]
struct One {
    types: BTreeMap<String, Type>,
    /// The type, the fields left out, and the line.
    compares: Vec<(String, BTreeSet<String>, u32)>,
}

fn one(path: &str, text: &str) -> One {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return One::default();
    }
    let mut types = Types { starts: starts(text), out: BTreeMap::new() };
    types.visit_program(&ret.program);
    let mut out = One { types: types.out, compares: Vec::new() };
    if may_compare(text) {
        let sem = SemanticBuilder::new().build(&ret.program).semantic;
        let mut r = Reader { scoping: sem.scoping(), starts: types.starts, last: false, typed: HashMap::default(), texts: HashMap::default(), out: Vec::new() };
        // First what each name holds, then where it is compared: a function can be used above the place that makes it.
        for last in [false, false, true] {
            r.last = last;
            r.visit_program(&ret.program);
        }
        out.compares = r.out;
    }
    out
}

/// The types that a text declares.
pub fn types(path: &str, text: &str) -> BTreeMap<String, Type> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    let mut types = Types { starts: starts(text), out: BTreeMap::new() };
    if !ret.fatal_error {
        types.visit_program(&ret.program);
    }
    types.out
}

/// The names of the types in a type.
pub fn names(t: &TSType) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    Names(&mut out).visit_ts_type(t);
    out
}

/// The types that a file declares.
struct Types {
    starts: Vec<u32>,
    out: BTreeMap<String, Type>,
}

impl Types {
    fn members(&mut self, name: &str, list: &[TSSignature]) {
        for m in list {
            let TSSignature::TSPropertySignature(p) = m else { continue };
            let Some(key) = named(&p.key) else { continue };
            let line = self.starts.partition_point(|&s| s <= p.span.start) as u32;
            let t = self.out.entry(name.to_string()).or_default();
            t.fields.insert(key, line);
            if let Some(a) = &p.type_annotation {
                let mut h = Names(&mut t.holds);
                h.visit_ts_type(&a.type_annotation);
            }
        }
    }

    fn of(&mut self, name: &str, t: &TSType) {
        match t {
            TSType::TSTypeLiteral(l) => self.members(name, &l.members),
            TSType::TSIntersectionType(i) => i.types.iter().for_each(|t| self.of(name, t)),
            TSType::TSParenthesizedType(p) => self.of(name, &p.type_annotation),
            _ => {}
        }
    }
}

/// The names of the types in a type.
struct Names<'s>(&'s mut BTreeSet<String>);

impl<'a> Visit<'a> for Names<'_> {
    fn visit_ts_type_reference(&mut self, it: &TSTypeReference<'a>) {
        if let TSTypeName::IdentifierReference(i) = &it.type_name {
            self.0.insert(i.name.to_string());
        }
        walk::walk_ts_type_reference(self, it);
    }
}

impl<'a> Visit<'a> for Types {
    fn visit_ts_interface_declaration(&mut self, it: &TSInterfaceDeclaration<'a>) {
        self.members(&it.id.name, &it.body.body);
    }

    fn visit_ts_type_alias_declaration(&mut self, it: &TSTypeAliasDeclaration<'a>) {
        self.of(&it.id.name, &it.type_annotation);
    }
}

/// An object of a type, or a list of them, without some fields.
#[derive(Clone, PartialEq, Debug)]
struct Held {
    kind: String,
    list: bool,
    without: BTreeSet<String>,
}

fn held(t: &TSType) -> Option<Held> {
    let list = |h: Held| (!h.list).then_some(Held { list: true, ..h });
    match t {
        TSType::TSArrayType(a) => held(&a.element_type).and_then(list),
        TSType::TSTypeOperatorType(o) => held(&o.type_annotation),
        TSType::TSParenthesizedType(p) => held(&p.type_annotation),
        // `Order | undefined`
        TSType::TSUnionType(u) => {
            let mut some = u.types.iter().filter(|t| !matches!(t, TSType::TSUndefinedKeyword(_) | TSType::TSNullKeyword(_)));
            some.next().filter(|_| some.next().is_none()).and_then(held)
        }
        TSType::TSTypeReference(r) => {
            let TSTypeName::IdentifierReference(i) = &r.type_name else { return None };
            let first = || r.type_arguments.as_ref().and_then(|a| a.params.first());
            match i.name.as_str() {
                "Array" | "ReadonlyArray" => held(first()?).and_then(list),
                "Readonly" | "Partial" | "Required" => held(first()?),
                // A type parameter (`T`) says nothing.
                n if n.len() > 2 && r.type_arguments.is_none() => Some(Held { kind: n.to_string(), list: false, without: BTreeSet::new() }),
                _ => None,
            }
        }
        _ => None,
    }
}

struct Reader<'b> {
    scoping: &'b Scoping,
    starts: Vec<u32>,
    /// The pass that lists the comparisons.
    last: bool,
    typed: HashMap<SymbolId, Held>,
    /// Constants that are the text of a whole object, and functions that give one.
    texts: HashMap<SymbolId, Held>,
    out: Vec<(String, BTreeSet<String>, u32)>,
}

impl<'a> Reader<'_> {
    fn symbol(&self, e: &Expression<'a>) -> Option<SymbolId> {
        let Expression::Identifier(i) = e.get_inner_expression() else { return None };
        self.scoping.get_reference(i.reference_id.get()?).symbol_id()
    }

    /// The whole object that an expression is: a variable of a type, or a copy of one.
    fn object(&self, e: &Expression<'a>) -> Option<Held> {
        if let Expression::ObjectExpression(o) = e.get_inner_expression() {
            // `{ ...order, sentAt: undefined }`
            let mut out: Option<Held> = None;
            for p in &o.properties {
                match p {
                    ObjectPropertyKind::SpreadProperty(s) if out.is_none() => out = Some(self.object(&s.argument)?),
                    ObjectPropertyKind::SpreadProperty(_) | ObjectPropertyKind::MethodProperty(_) => return None,
                    ObjectPropertyKind::ObjectProperty(p) => {
                        let name = named(&p.key)?;
                        out.as_mut()?.without.insert(name);
                    }
                }
            }
            return out;
        }
        self.typed.get(&self.symbol(e)?).cloned()
    }

    /// The whole object that an expression is the text of.
    fn text(&self, e: &Expression<'a>) -> Option<Held> {
        if let Some(h) = self.symbol(e).and_then(|s| self.texts.get(&s)) {
            return Some(h.clone());
        }
        let Expression::CallExpression(c) = e.get_inner_expression() else { return None };
        if let Some(h) = self.symbol(&c.callee).and_then(|s| self.texts.get(&s)) {
            return Some(h.clone());
        }
        let name = c.callee_name()?;
        // A second argument can choose the fields.
        let plain = c.arguments.len() == 1 || matches!(c.arguments.get(1), Some(Argument::NullLiteral(_)));
        let whole = matches!(name, "stringify" | "stableStringify" | "fastStableStringify" | "canonicalize") || name.to_ascii_lowercase().contains("hash");
        let arg = c.arguments.first()?.as_expression()?;
        if !(whole && plain) {
            return None;
        }
        self.object(arg).or_else(|| self.text(arg))
    }

    fn bind(&mut self, p: &BindingPattern<'a>, h: Held) {
        match p {
            BindingPattern::BindingIdentifier(i) => {
                if let Some(s) = i.symbol_id.get() {
                    self.typed.insert(s, h);
                }
            }
            BindingPattern::ObjectPattern(o) if !h.list => {
                let Some(rest) = &o.rest else { return };
                let Some(s) = rest.argument.get_binding_identifier().and_then(|i| i.symbol_id.get()) else { return };
                let mut h = h;
                h.without.extend(o.properties.iter().filter_map(|p| named(&p.key)));
                self.typed.insert(s, h);
            }
            BindingPattern::AssignmentPattern(a) => self.bind(&a.left, h),
            _ => {}
        }
    }

    /// What a function gives back, when it is the text of a whole object.
    fn gives(&self, body: &FunctionBody<'a>) -> Option<Held> {
        body.statements.iter().find_map(|s| match s {
            Statement::ReturnStatement(r) => self.text(r.argument.as_ref()?),
            _ => None,
        })
    }

    fn found(&mut self, h: Held, at: Span) {
        let line = self.starts.partition_point(|&s| s <= at.start) as u32;
        if self.last && !self.out.iter().any(|(k, w, _)| *k == h.kind && *w == h.without) {
            self.out.push((h.kind, h.without, line));
        }
    }
}

impl<'a> Visit<'a> for Reader<'_> {
    fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
        if let Some(h) = it.type_annotation.as_ref().and_then(|t| held(&t.type_annotation)) {
            self.bind(&it.pattern, h);
        }
        walk::walk_formal_parameter(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let Some(h) = it.type_annotation.as_ref().and_then(|t| held(&t.type_annotation)) {
            self.bind(&it.id, h);
        } else if let Some(init) = &it.init {
            if let Some(h) = self.object(init) {
                self.bind(&it.id, h);
            }
            let text = match init.get_inner_expression() {
                Expression::ArrowFunctionExpression(f) => match (&f.body, f.get_expression()) {
                    (ArrowFunctionBody::FunctionBody(b), _) => self.gives(b),
                    (_, Some(e)) => self.text(e),
                    _ => None,
                },
                Expression::FunctionExpression(f) => f.body.as_ref().and_then(|b| self.gives(b)),
                _ => self.text(init),
            };
            if let (Some(h), Some(s)) = (text, it.id.get_binding_identifier().and_then(|i| i.symbol_id.get())) {
                self.texts.insert(s, h);
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        if let (Some(s), Some(h)) = (it.id.as_ref().and_then(|i| i.symbol_id.get()), it.body.as_ref().and_then(|b| self.gives(b))) {
            self.texts.insert(s, h);
        }
        walk::walk_function(self, it, flags);
    }

    fn visit_binary_expression(&mut self, it: &BinaryExpression<'a>) {
        if it.operator.is_equality()
            && let Some(h) = self.text(&it.left).or_else(|| self.text(&it.right))
        {
            self.found(h, it.span);
        }
        walk::walk_binary_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if it.callee_name().is_some_and(|n| EQUAL.contains(&n)) {
            if let Some(h) = it.arguments.iter().take(2).find_map(|a| self.object(a.as_expression()?)) {
                self.found(h, it.span);
            }
        } else if let Some(m) = it.callee.as_member_expression()
            && let Some(of) = self.object(m.object()).filter(|h| h.list)
        {
            // `orders.find((o) => ...)`: `o` is one of them.
            let params = match it.arguments.first().and_then(|a| a.as_expression()).map(|e| e.get_inner_expression()) {
                Some(Expression::ArrowFunctionExpression(f)) => Some(&f.params),
                Some(Expression::FunctionExpression(f)) => Some(&f.params),
                _ => None,
            };
            if let Some(p) = params.and_then(|p| p.items.first()).filter(|p| p.type_annotation.is_none()) {
                self.bind(&p.pattern, Held { list: false, ..of });
            }
        }
        walk::walk_call_expression(self, it);
    }
}

/// Where one of the `wanted` fields is set on an object that is there already: `{ ...order, receipt }`, `order.receipt = x`,
/// `update(id, { receipt })`. Also the types that the file names.
fn sets(path: &str, text: &str, wanted: &BTreeSet<&str>) -> (Vec<(String, u32)>, BTreeSet<String>) {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Default::default();
    }
    let mut r = Sets { starts: starts(text), wanted, out: Vec::new() };
    r.visit_program(&ret.program);
    let mut names = BTreeSet::new();
    Names(&mut names).visit_program(&ret.program);
    (r.out, names)
}

struct Sets<'w> {
    starts: Vec<u32>,
    wanted: &'w BTreeSet<&'w str>,
    out: Vec<(String, u32)>,
}

impl Sets<'_> {
    fn add(&mut self, name: &str, at: Span) {
        if self.wanted.contains(name) {
            self.out.push((name.to_string(), self.starts.partition_point(|&s| s <= at.start) as u32));
        }
    }

    fn fields(&mut self, o: &ObjectExpression) {
        for p in &o.properties {
            if let ObjectPropertyKind::ObjectProperty(p) = p
                && !matches!(&p.value, Expression::Identifier(i) if i.name == "undefined")
                && let Some(n) = named(&p.key)
            {
                self.add(&n, p.span);
            }
        }
    }
}

impl<'a> Visit<'a> for Sets<'_> {
    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        if it.properties.iter().any(|p| matches!(p, ObjectPropertyKind::SpreadProperty(_))) {
            self.fields(it);
        }
        walk::walk_object_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        // `update(id, { receipt })`, `patch({ receipt })`: a few fields, for an object named elsewhere.
        let changes = it.callee_name().is_some_and(|n| ["update", "patch", "merge", "assign", "set"].iter().any(|w| n.to_ascii_lowercase().starts_with(w)));
        if changes {
            for a in &it.arguments {
                if let Argument::ObjectExpression(o) = a {
                    self.fields(o);
                }
            }
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        if let AssignmentTarget::StaticMemberExpression(m) = &it.left {
            self.add(&m.property.name, it.span);
        }
        walk::walk_assignment_expression(self, it);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TYPES: &str = "export type Line = { id: string };\nexport type Order = { id: string; lines: Line[]; serverId?: string };\n";

    fn file(name: &str, now: &str, was: &str) -> File {
        File { name: name.into(), now: now.into(), was: Some(was.into()) }
    }

    /// The lines that a comparison is found on, when the other branch adds `receipt` to `Order` and sets it later.
    fn lines(code: &str, set: &str) -> Vec<(u32, Vec<String>)> {
        let now = TYPES.replace("serverId?", "receipt?: number; serverId?");
        let on = read(&[file("types.ts", &now, TYPES), file("orders.ts", set, "")]);
        let mine = read(&[file("reopen.ts", &format!("import type {{ Order }} from './types';\n{code}"), "")]);
        clash(0, &mine, 1, &on).into_iter().map(|f| match f.why { Why::Whole { without, .. } => (f.relies.1, without.into_iter().collect()), _ => unreachable!() }).collect()
    }

    const LATER: &str = "export const upload = (o: Order) => save({ ...o, receipt: 1 });";

    #[test]
    fn a_whole_object_is_compared() {
        let text = "const content = ({ serverId, ...o }: Order) => JSON.stringify(o);\nexport const same = (a: Order, b: Order) => content(a) === content(b);";
        assert_eq!(lines(text, LATER), [(3, vec!["serverId".to_string()])]);
        assert_eq!(lines("export const f = (a: Order, b: Order) => isEqual(a, b);", LATER).len(), 1);
        assert_eq!(lines("export const f = (all: Order[], b: string) => all.find((o) => JSON.stringify(o) === b);", LATER).len(), 1);
        assert_eq!(lines("export function f(a: Order, b: string) { const now = JSON.stringify(a); return now !== b; }", LATER).len(), 1);
    }

    #[test]
    fn a_field_of_an_object_inside_counts() {
        let on = read(&[file("types.ts", &TYPES.replace("{ id: string };", "{ id: string; sentAt?: number };"), TYPES), file("o.ts", "export const send = (o: Order) => { for (const l of o.lines) l.sentAt = 1; };", "")]);
        let mine = read(&[file("r.ts", "const f = (a: Order, b: Order) => isEqual(a, b);", "")]);
        assert_eq!(clash(0, &mine, 1, &on).len(), 1);
    }

    #[test]
    fn what_stays_right_is_quiet() {
        for code in [
            "export const save = (o: Order) => localStorage.setItem('o', JSON.stringify(o));",
            "export const same = (a: Order, b: Order) => a.id === b.id && a.serverId === b.serverId;",
            "export const same = (a: Order, b: Order) => JSON.stringify(a, ['id']) === JSON.stringify(b, ['id']);",
            "const content = ({ receipt, ...o }: Order) => JSON.stringify(o);\nexport const same = (a: Order, b: Order) => content(a) === content(b);",
            "const text = (o: Order) => JSON.stringify({ id: o.id });\nexport const same = (a: Order, b: Order) => text(a) === text(b);",
            "type Order = { a: 1 };\nexport const f = (a: Order, b: Order) => isEqual(a, b);",
        ] {
            assert_eq!(lines(code, LATER), [], "{code}");
        }
        let text = "export const f = (a: Order, b: Order) => isEqual(a, b);";
        assert_eq!(lines(text, "export const make = (): Order => ({ id: '1', lines: [], receipt: 1 });"), [], "set only when the object is made");
        assert_eq!(lines(text, "export const mark = (c: Cart) => save({ ...c, receipt: 1 });"), [], "set on something else");
    }
}
