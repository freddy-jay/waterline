//! What one file says about merges by id: where two copies of an item are found by the same id and made into one, where a
//! field of an item is changed, and which list each item comes from.

use std::collections::BTreeSet;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, ScopeFlags, Scoping, Semantic, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType, Span};

/// How many constants are followed to the expression they stand for.
const DEPTH: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Var(SymbolId),
    /// A function of this file, by its index.
    Fun(usize),
    /// A name of another file.
    Name(String),
    /// `cart.lines`: the last name.
    Field(String),
    Other,
}

/// Where a list comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum List {
    Var(SymbolId),
    /// A list named so: `lines` for `cart.lines`.
    Named(String),
}

#[derive(Debug)]
pub struct Call {
    pub callee: Arg,
    pub args: Vec<Arg>,
    /// Arguments that are copies of the same item, found by this field: `both(byId.get(x.id), x)`.
    pub same: Vec<(usize, usize, String)>,
    pub line: u32,
}

#[derive(Debug)]
pub struct Fun {
    pub name: Option<String>,
    pub params: Vec<Option<SymbolId>>,
}

/// One item made from two copies.
#[derive(Debug, Default)]
pub struct Merge {
    pub items: BTreeSet<SymbolId>,
    /// Fields made from the ones of both: `count: a.count + b.count`.
    pub combines: BTreeSet<String>,
    /// Fields it takes from one of them by name, or chooses between.
    pub takes: BTreeSet<String>,
    /// Every field it names.
    pub names: BTreeSet<String>,
    /// The other fields come from one of them.
    pub spreads: bool,
    pub line: u32,
}

/// A field of an item gets a new value.
#[derive(Debug)]
pub struct Change {
    pub item: SymbolId,
    pub field: String,
    /// The other fields that change with it or are left out.
    pub with: BTreeSet<String>,
    /// The fields whose new value names `field` too: `sets` for `{ ...e, machineId, sets: e.sets.map((s) => ({ ...s, machineId })) }`.
    pub inside: BTreeSet<String>,
    pub line: u32,
}

#[derive(Debug, Default)]
pub struct Facts {
    pub funs: Vec<Fun>,
    pub calls: Vec<Call>,
    pub merges: Vec<Merge>,
    pub changes: Vec<Change>,
    /// Copies of the same item, and the field that says so.
    pub same: Vec<(SymbolId, SymbolId, String)>,
    /// Fields that are compared between two items.
    pub compared: Vec<(SymbolId, SymbolId, String)>,
    /// Items, and the list each one is of.
    pub items: Vec<(SymbolId, List)>,
    /// Variables that hold the items of another list.
    pub lists: Vec<(SymbolId, List)>,
    /// What stands for a part of an item: `rest` for `const { note, ...rest } = line`.
    pub parts: Vec<(SymbolId, SymbolId)>,
    /// Fields that such a part leaves out.
    pub without: HashMap<SymbolId, BTreeSet<String>>,
    /// The names of the variables above, for lists that nothing else names.
    pub names: HashMap<SymbolId, String>,
}

/// A field that says which thing this is, or which other thing it is about.
pub(crate) fn is_id(field: &str) -> bool {
    matches!(field, "id" | "_id" | "uuid" | "guid" | "uid" | "key") || ["Id", "ID", "_id", "Uuid", "_uuid"].iter().any(|e| field.ends_with(e))
}

fn peel<'a, 'b>(e: &'b Expression<'a>) -> &'b Expression<'a> {
    match e.get_inner_expression() {
        Expression::LogicalExpression(l) if l.operator == LogicalOperator::Coalesce || l.operator == LogicalOperator::Or => peel(&l.left),
        e => e,
    }
}

fn member<'a, 'b>(e: &'b Expression<'a>) -> Option<&'b StaticMemberExpression<'a>> {
    match peel(e) {
        Expression::StaticMemberExpression(m) => Some(m),
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::StaticMemberExpression(m) => Some(m),
            _ => None,
        },
        _ => None,
    }
}

fn call<'a, 'b>(e: &'b Expression<'a>) -> Option<&'b CallExpression<'a>> {
    match peel(e) {
        Expression::CallExpression(c) => Some(c),
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::CallExpression(c) => Some(c),
            _ => None,
        },
        _ => None,
    }
}

fn arg<'a, 'b>(c: &'b CallExpression<'a>, i: usize) -> Option<&'b Expression<'a>> {
    c.arguments.get(i)?.as_expression()
}

/// `lines.find` as `lines` and `find`.
fn method<'a, 'b>(c: &'b CallExpression<'a>) -> Option<(&'b Expression<'a>, &'b str)> {
    let m = member(&c.callee)?;
    Some((&m.object, m.property.name.as_str()))
}

fn equality(op: BinaryOperator) -> bool {
    matches!(op, BinaryOperator::StrictEquality | BinaryOperator::Equality | BinaryOperator::StrictInequality | BinaryOperator::Inequality)
}

/// The comparisons of a condition.
fn comparisons<'a, 'b>(e: &'b Expression<'a>, out: &mut Vec<(&'b Expression<'a>, &'b Expression<'a>)>) {
    match e.get_inner_expression() {
        Expression::BinaryExpression(b) if equality(b.operator) => out.push((&b.left, &b.right)),
        Expression::LogicalExpression(l) => {
            comparisons(&l.left, out);
            comparisons(&l.right, out);
        }
        _ => {}
    }
}

fn params<'a, 'b>(e: &'b Expression<'a>) -> Option<&'b FormalParameters<'a>> {
    match e.get_inner_expression() {
        Expression::ArrowFunctionExpression(f) => Some(&f.params),
        Expression::FunctionExpression(f) => Some(&f.params),
        _ => None,
    }
}

fn param(p: &FormalParameters, i: usize) -> Option<SymbolId> {
    p.items.get(i)?.pattern.get_binding_identifier()?.symbol_id.get()
}

/// `Line` for `Line[]`, `readonly Line[]` and `Array<Line>`, with whether it is a list. A type parameter says nothing.
fn type_name(t: &TSType) -> Option<(String, bool)> {
    let known = |n: &str| (n.len() > 2).then(|| format!(":{n}"));
    match t {
        TSType::TSArrayType(a) => type_name(&a.element_type).filter(|t| !t.1).map(|t| (t.0, true)),
        TSType::TSTypeOperatorType(o) => type_name(&o.type_annotation),
        TSType::TSTypeReference(r) => {
            let TSTypeName::IdentifierReference(i) = &r.type_name else { return None };
            match i.name.as_str() {
                "Array" | "ReadonlyArray" => type_name(r.type_arguments.as_ref()?.params.first()?).filter(|t| !t.1).map(|t| (t.0, true)),
                n if r.type_arguments.is_none() => known(n).map(|n| (n, false)),
                _ => None,
            }
        }
        _ => None,
    }
}

struct Reader<'a, 'b> {
    nodes: &'b AstNodes<'a>,
    scoping: &'b Scoping,
    starts: Vec<u32>,
    /// The expression that a constant stands for.
    inits: HashMap<SymbolId, &'b Expression<'a>>,
    /// `id` for `const id = line.id`: the item and the field.
    fields: HashMap<SymbolId, (SymbolId, String)>,
    funs: HashMap<Span, usize>,
    /// Constants and declarations that are functions.
    named: HashMap<SymbolId, usize>,
}

/// What a lookup finds: the copy of an item with the same field, or what a variable holds the key of.
enum Found {
    Same(SymbolId, String),
    Key(SymbolId),
}

impl<'a, 'b> Reader<'a, 'b> {
    fn line(&self, pos: u32) -> u32 {
        self.starts.partition_point(|&s| s <= pos) as u32
    }

    fn symbol(&self, i: &IdentifierReference) -> Option<SymbolId> {
        self.scoping.get_reference(i.reference_id.get()?).symbol_id()
    }

    fn var(&self, e: &Expression) -> Option<SymbolId> {
        match peel(e) {
            Expression::Identifier(i) => self.symbol(i),
            _ => None,
        }
    }

    /// `line.id`, or a constant that holds it.
    fn field(&self, e: &Expression) -> Option<(SymbolId, String)> {
        if let Some(m) = member(e) {
            return Some((self.var(&m.object)?, m.property.name.to_string()));
        }
        self.fields.get(&self.var(e)?).cloned()
    }

    fn key(&self, e: &Expression) -> Option<Found> {
        let e = match call(e) {
            Some(c) if c.callee.is_specific_id("String") => arg(c, 0)?,
            _ => e,
        };
        match self.field(e) {
            Some((of, f)) => is_id(&f).then_some(Found::Same(of, f)),
            None => self.var(e).map(Found::Key),
        }
    }

    /// `byId.get(x.id)`, `byId[x.id]`, `lines.find((l) => l.id === x.id)`: the list it looks in, and what it finds.
    fn lookup<'e>(&self, e: &'e Expression<'a>) -> Option<(&'e Expression<'a>, Option<Found>)> {
        if let Expression::ComputedMemberExpression(m) = peel(e) {
            return Some((&m.object, self.key(&m.expression)));
        }
        if let Expression::ChainExpression(c) = peel(e)
            && let ChainElement::ComputedMemberExpression(m) = &c.expression
        {
            return Some((&m.object, self.key(&m.expression)));
        }
        let c = call(e)?;
        let (list, name) = method(c)?;
        match name {
            "get" => Some((list, self.key(arg(c, 0)?))),
            "find" | "findLast" => {
                let Expression::ArrowFunctionExpression(f) = arg(c, 0)?.get_inner_expression() else { return Some((list, None)) };
                let own = param(&f.params, 0);
                let mut all = Vec::new();
                if let Some(e) = f.get_expression() {
                    comparisons(e, &mut all);
                }
                let of = |a: &Expression, b: &Expression| {
                    let (x, k) = self.field(a).filter(|(x, k)| Some(*x) == own && is_id(k))?;
                    match self.field(b) {
                        Some((y, _)) => (y != x).then_some(Found::Same(y, k)),
                        None => self.var(b).map(Found::Key),
                    }
                };
                Some((list, all.into_iter().find_map(|(a, b)| of(a, b).or_else(|| of(b, a)))))
            }
            _ => None,
        }
    }

    /// The list that an expression holds the items of.
    fn list(&self, e: &Expression<'a>) -> Option<List> {
        if let Some(m) = member(e) {
            return Some(List::Named(m.property.name.to_string()));
        }
        match peel(e) {
            Expression::Identifier(i) => self.symbol(i).map(List::Var),
            Expression::NewExpression(n) => self.list(n.arguments.first()?.as_expression()?),
            Expression::ArrayExpression(a) => a.elements.iter().find_map(|x| match x {
                ArrayExpressionElement::SpreadElement(s) => self.list(&s.argument),
                _ => None,
            }),
            _ => {
                let c = call(e)?;
                match method(c) {
                    Some((o, "values" | "entries" | "fromEntries" | "from")) if matches!(peel(o), Expression::Identifier(i) if matches!(i.name.as_str(), "Object" | "Array")) => self.list(arg(c, 0)?),
                    Some((o, "map" | "filter" | "slice" | "sort" | "toSorted" | "reverse" | "concat" | "values" | "entries" | "flatMap")) => self.list(o),
                    Some((_, "keyBy")) => self.list(arg(c, 0)?),
                    None if matches!(c.callee_name(), Some("keyBy")) => self.list(arg(c, 0)?),
                    _ => None,
                }
            }
        }
    }

    fn arg(&self, e: &Expression<'a>) -> Arg {
        match peel(e) {
            Expression::Identifier(i) => match self.symbol(i) {
                Some(s) if self.scoping.symbol_flags(s).is_import() => Arg::Name(i.name.to_string()),
                Some(s) => self.named.get(&s).map_or(Arg::Var(s), |&f| Arg::Fun(f)),
                None => Arg::Other,
            },
            Expression::ArrowFunctionExpression(f) => self.funs.get(&f.span).map_or(Arg::Other, |&f| Arg::Fun(f)),
            Expression::FunctionExpression(f) => self.funs.get(&f.span).map_or(Arg::Other, |&f| Arg::Fun(f)),
            _ => match self.list(e) {
                Some(List::Named(n)) => Arg::Field(n),
                Some(List::Var(v)) => Arg::Var(v),
                None => Arg::Other,
            },
        }
    }

    /// The items whose field `f` an expression reads, and whether it makes one value from several of them.
    fn reads(&self, e: &Expression<'a>, f: &str) -> (BTreeSet<SymbolId>, bool) {
        let mut v = Reads { r: self, field: f, items: BTreeSet::new(), combined: false, depth: 0 };
        v.visit_expression(e);
        (v.items, v.combined)
    }

    /// The items a spread takes its fields from, also through a function that is given them.
    fn whole(&self, e: &Expression<'a>, depth: u32) -> BTreeSet<SymbolId> {
        match peel(e) {
            Expression::ConditionalExpression(c) => &self.whole(&c.consequent, depth) | &self.whole(&c.alternate, depth),
            Expression::Identifier(i) => {
                let Some(s) = self.symbol(i) else { return BTreeSet::new() };
                match self.inits.get(&s) {
                    Some(e) if depth < DEPTH && call(e).is_some() && self.lookup(e).is_none() => self.whole(e, depth + 1),
                    _ => BTreeSet::from([s]),
                }
            }
            e => call(e).into_iter().flat_map(|c| &c.arguments).filter_map(|a| self.var(a.as_expression()?)).collect(),
        }
    }

    /// An object made from two copies, or one item with other values.
    fn object(&self, at: NodeId, o: &ObjectExpression<'a>, out: &mut Facts) {
        let mut m = Merge { line: self.line(o.span.start), ..Default::default() };
        let (mut spread, mut base, mut single, mut fresh) = (BTreeSet::new(), None, Vec::new(), Vec::new());
        for p in &o.properties {
            match p {
                ObjectPropertyKind::SpreadProperty(s) => {
                    let of = self.whole(&s.argument, 0);
                    if base.is_none() && fresh.is_empty() {
                        base = Some(of.clone());
                    }
                    spread.extend(of);
                }
                ObjectPropertyKind::ObjectProperty(p) => {
                    let Some(f) = p.key.static_name().and_then(|n| n.as_str().map(String::from)) else { continue };
                    let (of, combined) = self.reads(&p.value, &f);
                    if of.len() > 1 {
                        if combined { m.combines.insert(f.clone()) } else { m.takes.insert(f.clone()) };
                        m.items.extend(&of);
                    } else if let Some(&x) = of.first() {
                        single.push((f.clone(), x));
                    }
                    if !empty(&p.value) {
                        fresh.push((f.clone(), of, self.line(p.span.start)));
                    }
                    m.names.insert(f);
                }
                _ => {}
            }
        }
        if !m.combines.is_empty() {
            m.takes.extend(single.into_iter().filter(|s| m.items.contains(&s.1)).map(|s| s.0));
            m.spreads = !spread.is_disjoint(&m.items);
            out.merges.push(m);
        } else if let Some([item]) = base.map(|b| b.into_iter().collect::<Vec<_>>()).as_deref() {
            for (field, _, line) in fresh.into_iter().filter(|f| is_id(&f.0) && !f.1.contains(item) && !self.renames(at, *item, &f.0)) {
                let inside = o.properties.iter().filter_map(|p| match p {
                    ObjectPropertyKind::ObjectProperty(p) if sets(&p.value, &field) => p.key.static_name()?.as_str().map(String::from),
                    _ => None,
                });
                out.changes.push(Change { item: *item, inside: inside.collect(), field, with: m.names.clone(), line });
            }
        }
    }

    /// `l.productId === from ? { ...l, productId: to } : l`: every item with the old value gets the new one, so the thing
    /// has another id, and the item is still about it.
    fn renames(&self, at: NodeId, item: SymbolId, field: &str) -> bool {
        let same = |e: &Expression<'a>| match e.get_inner_expression() {
            Expression::BinaryExpression(b) => {
                let one = |e: &Expression| member(e).is_some_and(|m| m.property.name == field && self.var(&m.object) == Some(item));
                matches!(b.operator, BinaryOperator::StrictEquality | BinaryOperator::Equality) && (one(&b.left) || one(&b.right))
            }
            Expression::CallExpression(c) => c.arguments.iter().filter_map(|a| member(a.as_expression()?)).any(|m| m.property.name == field && self.var(&m.object) == Some(item)),
            _ => false,
        };
        fn any<'a>(e: &Expression<'a>, same: &dyn Fn(&Expression<'a>) -> bool) -> bool {
            match e.get_inner_expression() {
                Expression::LogicalExpression(l) => any(&l.left, same) || any(&l.right, same),
                e => same(e),
            }
        }
        let inside = |s: Span, of: Span| of.start <= s.start && s.end <= of.end;
        let own = self.nodes.kind(at).span();
        self.nodes.ancestors(at).any(|n| match n.kind() {
            AstKind::ConditionalExpression(c) => inside(own, c.consequent.span()) && any(&c.test, &same),
            AstKind::IfStatement(i) => inside(own, i.consequent.span()) && any(&i.test, &same),
            _ => false,
        })
    }

    /// `mine.count += theirs.count`, `line.productId = id`.
    fn assignment(&self, at: NodeId, a: &AssignmentExpression<'a>, out: &mut Facts) {
        let AssignmentTarget::StaticMemberExpression(t) = &a.left else { return };
        let Some(item) = self.var(&t.object) else { return };
        let (field, line) = (t.property.name.to_string(), self.line(a.span.start));
        let (mut of, mut combined) = self.reads(&a.right, &field);
        if a.operator == AssignmentOperator::Addition {
            of.insert(item);
            combined = true;
        }
        if of.len() > 1 && of.contains(&item) && combined {
            let one = BTreeSet::from([field]);
            out.merges.push(Merge { items: of, combines: one.clone(), names: one, spreads: true, line, ..Default::default() });
        } else if !of.contains(&item) && a.operator == AssignmentOperator::Assign && is_id(&field) && !empty(&a.right) && !self.renames(at, item, &field) {
            out.changes.push(Change { item, field, with: BTreeSet::new(), inside: BTreeSet::new(), line });
        }
    }

    fn call(&self, c: &CallExpression<'a>, out: &mut Facts) {
        let args: Vec<Option<&Expression>> = c.arguments.iter().map(|a| a.as_expression()).collect();
        if let Some((list, name)) = method(c) {
            let at = match name {
                "map" | "forEach" | "flatMap" | "filter" | "find" | "findLast" | "findIndex" | "some" | "every" => Some(0),
                "reduce" => Some(1),
                _ => None,
            };
            let item = at.and_then(|i| param(params((*args.first()?)?)?, i));
            if let (Some(item), Some(list)) = (item, self.list(list)) {
                out.items.push((item, list));
            }
            // `byId.set(x.id, x)`: the map holds what `x` is.
            if let ("set", Some(map), Some(Some(x))) = (name, self.var(list), args.get(1)) && let Some(x) = self.var(x) {
                out.parts.push((map, x));
            }
        }
        let callee = self.arg(&c.callee);
        if let (Expression::Identifier(i), Some(Some(f))) = (&c.callee, args.first())
            && let Some(rest) = i.name.strip_prefix("set").filter(|r| r.starts_with(|c: char| c.is_uppercase()))
            && let Some(p) = params(f).and_then(|p| param(p, 0))
        {
            // `setLines((all) => ...)` of `useState`.
            out.lists.push((p, List::Named(rest[..1].to_lowercase() + &rest[1..])));
        }
        if !matches!(callee, Arg::Var(_) | Arg::Fun(_) | Arg::Name(_)) {
            return;
        }
        let mut same = Vec::new();
        for (i, e) in args.iter().enumerate() {
            let Some((_, Some(Found::Same(of, k)))) = e.and_then(|e| self.lookup(e)) else { continue };
            same.extend(args.iter().enumerate().filter(|(_, x)| x.and_then(|x| self.var(x)) == Some(of)).map(|(j, _)| (i, j, k.clone())));
        }
        let args = args.iter().map(|e| e.map_or(Arg::Other, |e| self.arg(e))).collect();
        out.calls.push(Call { callee, args, same, line: self.line(c.span.start) });
    }

    /// `const mine = byId.get(x.id)`, `const byId = new Map(...)`, `const { note, ...rest } = line`.
    fn binding(&self, to: SymbolId, e: &Expression<'a>, keys: &mut Vec<(SymbolId, SymbolId)>, out: &mut Facts) {
        match self.lookup(e) {
            Some((list, found)) => {
                match found {
                    Some(Found::Same(of, k)) if of != to => out.same.push((to, of, k)),
                    Some(Found::Key(k)) => keys.push((to, k)),
                    _ => {}
                }
                out.items.extend(self.list(list).map(|l| (to, l)));
            }
            None => match (peel(e), self.var(e)) {
                (_, Some(of)) => out.parts.push((to, of)),
                _ => out.lists.extend(self.list(e).map(|l| (to, l))),
            },
        }
    }
}

/// Whether an expression makes objects with this field.
fn sets(e: &Expression, field: &str) -> bool {
    struct Sets<'f>(&'f str, bool);
    impl<'a> Visit<'a> for Sets<'_> {
        fn visit_object_property(&mut self, p: &ObjectProperty<'a>) {
            self.1 |= p.key.static_name().is_some_and(|n| n.as_str() == Some(self.0));
            walk::walk_object_property(self, p);
        }
    }
    let mut v = Sets(field, false);
    v.visit_expression(e);
    v.1
}

/// `null`, `undefined`, `''`: the item is about nothing now, not about something else.
fn empty(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::NullLiteral(_) => true,
        Expression::Identifier(i) => i.name == "undefined",
        Expression::StringLiteral(s) => s.value.is_empty(),
        _ => false,
    }
}

struct Reads<'r, 'a, 'b> {
    r: &'r Reader<'a, 'b>,
    field: &'r str,
    items: BTreeSet<SymbolId>,
    combined: bool,
    depth: u32,
}

impl<'a> Visit<'a> for Reads<'_, 'a, '_> {
    fn visit_expression(&mut self, e: &Expression<'a>) {
        let before = std::mem::take(&mut self.items);
        walk::walk_expression(self, e);
        let joins = match e {
            Expression::BinaryExpression(b) => b.operator == BinaryOperator::Addition,
            Expression::CallExpression(_) | Expression::ArrayExpression(_) | Expression::NewExpression(_) | Expression::ObjectExpression(_) => true,
            _ => false,
        };
        self.combined |= joins && self.items.len() > 1;
        self.items.extend(before);
    }

    fn visit_static_member_expression(&mut self, m: &StaticMemberExpression<'a>) {
        if m.property.name == self.field {
            self.items.extend(self.r.var(&m.object));
        }
        walk::walk_static_member_expression(self, m);
    }

    fn visit_identifier_reference(&mut self, i: &IdentifierReference<'a>) {
        let of = self.r.symbol(i).and_then(|s| self.r.inits.get(&s)).filter(|e| self.depth < DEPTH && self.r.lookup(e).is_none());
        if let Some(e) = of {
            self.depth += 1;
            self.visit_expression(e);
            self.depth -= 1;
        }
    }

    /// What decides is no part of the value.
    fn visit_conditional_expression(&mut self, c: &ConditionalExpression<'a>) {
        self.visit_expression(&c.consequent);
        self.visit_expression(&c.alternate);
    }

    fn visit_function(&mut self, _: &Function<'a>, _: ScopeFlags) {}
}

fn functions(sem: &Semantic, r: &mut Reader, out: &mut Facts) {
    let nodes = sem.nodes();
    for n in nodes.iter() {
        let (span, p, own) = match n.kind() {
            AstKind::Function(f) => (f.span, &f.params, f.id.as_ref()),
            AstKind::ArrowFunctionExpression(f) => (f.span, &f.params, None),
            _ => continue,
        };
        // `const save = () => ...`, `const save = useCallback(() => ...)`, `{ save: () => ... }`.
        let mut up = nodes.ancestors(n.id()).map(|a| a.kind()).filter(|k| !matches!(k, AstKind::TSAsExpression(_) | AstKind::TSSatisfiesExpression(_) | AstKind::ParenthesizedExpression(_)));
        let mut above = up.next();
        if matches!(above, Some(AstKind::CallExpression(c)) if c.callee_name() == Some("useCallback")) {
            above = up.next();
        }
        let id = match above {
            Some(AstKind::VariableDeclarator(d)) => d.id.get_binding_identifier(),
            _ => None,
        };
        let id = own.or(id);
        if let Some(s) = id.and_then(|i| i.symbol_id.get()) {
            r.named.insert(s, out.funs.len());
        }
        r.funs.insert(span, out.funs.len());
        let params = p.items.iter().map(|p| p.pattern.get_binding_identifier()?.symbol_id.get()).collect();
        out.funs.push(Fun { name: id.map(|i| i.name.to_string()), params });
    }
}

pub fn read(path: &str, text: &str) -> Option<Facts> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return None;
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let starts = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let mut out = Facts::default();
    let mut r = Reader { nodes: sem.nodes(), scoping: sem.scoping(), starts, inits: HashMap::default(), fields: HashMap::default(), funs: HashMap::default(), named: HashMap::default() };
    functions(&sem, &mut r, &mut out);
    for n in sem.nodes().iter() {
        let AstKind::VariableDeclarator(d) = n.kind() else { continue };
        let (Some(id), Some(e)) = (d.id.get_binding_identifier().and_then(|b| b.symbol_id.get()), &d.init) else { continue };
        if !r.scoping.symbol_flags(id).is_const_variable() || r.named.contains_key(&id) {
            continue;
        }
        if let Some(f) = member(e).and_then(|_| r.field(e)).filter(|f| is_id(&f.1)) {
            r.fields.insert(id, f);
        }
        r.inits.insert(id, e);
    }
    // Two lookups with the same key find copies of one item.
    let mut keys: Vec<(SymbolId, SymbolId)> = Vec::new();
    for n in sem.nodes().iter() {
        match n.kind() {
            AstKind::ObjectExpression(o) => r.object(n.id(), o, &mut out),
            AstKind::AssignmentExpression(a) => {
                r.assignment(n.id(), a, &mut out);
                if let AssignmentTarget::AssignmentTargetIdentifier(i) = &a.left && let Some(s) = r.symbol(i) {
                    r.binding(s, &a.right, &mut keys, &mut out);
                }
            }
            AstKind::CallExpression(c) => r.call(c, &mut out),
            AstKind::BinaryExpression(b) if equality(b.operator) => {
                if let (Some((x, f)), Some((y, g))) = (r.field(&b.left), r.field(&b.right)) && f == g && x != y {
                    out.compared.push((x, y, f));
                }
            }
            AstKind::VariableDeclarator(d) => match (&d.id, &d.init) {
                (BindingPattern::BindingIdentifier(id), Some(e)) => {
                    if let Some(s) = id.symbol_id.get().filter(|s| !r.named.contains_key(s)) {
                        r.binding(s, e, &mut keys, &mut out);
                    }
                }
                (BindingPattern::ObjectPattern(o), Some(e)) => {
                    let rest = o.rest.as_ref().and_then(|r| r.argument.get_binding_identifier()?.symbol_id.get());
                    if let (Some(rest), Some(of)) = (rest, r.var(e)) {
                        out.parts.push((rest, of));
                        out.without.insert(rest, o.properties.iter().filter_map(|p| p.key.static_name()?.as_str().map(String::from)).collect());
                    }
                }
                _ => {}
            },
            AstKind::ForOfStatement(f) => {
                if let ForStatementLeft::VariableDeclaration(d) = &f.left
                    && let Some(s) = d.declarations.first().and_then(|d| d.id.get_binding_identifier()?.symbol_id.get())
                {
                    out.items.extend(r.list(&f.right).map(|l| (s, l)));
                }
            }
            AstKind::FormalParameter(p) => {
                let id = p.pattern.get_binding_identifier().and_then(|b| b.symbol_id.get());
                if let (Some(s), Some((t, list))) = (id, p.type_annotation.as_ref().and_then(|t| type_name(&t.type_annotation))) {
                    if list { &mut out.lists } else { &mut out.items }.push((s, List::Named(t)));
                }
            }
            _ => {}
        }
    }
    for (i, (a, k)) in keys.iter().enumerate() {
        out.same.extend(keys[i + 1..].iter().filter(|(b, l)| k == l && a != b).map(|(b, _)| (*a, *b, r.scoping.symbol_name(*k).to_string())));
    }
    // Two items with the same id are copies of one.
    out.same.extend(out.compared.iter().filter(|c| matches!(c.2.as_str(), "id" | "_id" | "uuid" | "guid" | "uid" | "key")).cloned());
    let vars: HashSet<SymbolId> = out.lists.iter().map(|l| l.0).chain(out.items.iter().filter_map(|i| if let List::Var(v) = i.1 { Some(v) } else { None })).collect();
    out.names = vars.into_iter().map(|v| (v, r.scoping.symbol_name(v).to_string())).collect();
    Some(out)
}
