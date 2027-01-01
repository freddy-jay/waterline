//! One branch stops writing a field of what it stores under a key (`localStorage.setItem('cart', ...)`); the other newly
//! reads that field from the same key. The text in the store has no type, so nothing else tells.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType, Span};
use rustc_hash::FxHashMap as HashMap;

use super::whole::{Type, types};
use super::{At, File, Found, Why, named, starts};
use crate::parse::js_text;

/// A field that is no longer written under a key.
pub struct Gone {
    keys: BTreeSet<String>,
    field: String,
    /// Fields that are written there now and were not before.
    instead: BTreeSet<String>,
    at: At,
}

/// A field that is newly read from a key.
pub struct Reads {
    keys: BTreeSet<String>,
    field: String,
    at: At,
}

const WRITES: [&str; 7] = ["setItem", "set", "put", "setJSON", "setItemAsync", "save", "saveItem"];
const READS: [&str; 8] = ["getItem", "get", "getJSON", "getItemAsync", "getString", "load", "loadItem", "read"];

fn may(text: &str, calls: &[&str]) -> bool {
    calls.iter().any(|c| text.match_indices(c).any(|(i, _)| text[..i].ends_with('.') && text[i + c.len()..].starts_with(['(', '<'])))
}

pub fn gone(files: &[File]) -> Vec<Gone> {
    let mut out: Vec<Gone> = Vec::new();
    let writers: Vec<&File> = files.iter().filter(|f| f.was.as_deref().is_some_and(|w| may(w, &WRITES)) && may(&f.now, &WRITES)).collect();
    if writers.is_empty() {
        return out;
    }
    let declares = |t: &str| ["interface ", "type "].iter().any(|w| t.contains(w));
    let (mut new_types, mut old_types) = (BTreeMap::new(), BTreeMap::new());
    for f in files {
        // A type that two files declare can be either.
        for (texts, all) in [(Some(&f.now), &mut new_types), (f.was.as_ref(), &mut old_types)] {
            for (name, t) in texts.filter(|t| declares(t)).map(|t| types(&f.name, t)).unwrap_or_default() {
                all.entry(name).and_modify(|x: &mut Option<Type>| *x = None).or_insert(Some(t));
            }
        }
    }
    for f in writers {
        let now = one(&f.name, &f.now).writes;
        let was = one(&f.name, f.was.as_deref().unwrap_or_default()).writes;
        for w in &now {
            // Written from one place before and after, or it isn't clear which shape is the one that stays.
            let alone = |all: &[Write]| all.iter().filter(|o| !o.keys.is_disjoint(&w.keys)).count() == 1;
            let Some(old) = was.iter().find(|o| !o.keys.is_disjoint(&w.keys)).filter(|_| alone(&now) && alone(&was)) else { continue };
            let (mut before, mut after) = (BTreeSet::new(), BTreeSet::new());
            if !w.shape.fields.is_empty() && w.shape.spreads <= old.shape.spreads {
                before.extend(old.shape.fields.iter().cloned());
            }
            after.extend(w.shape.fields.iter().cloned());
            for t in &old.shape.types {
                if !w.shape.types.contains(t) {
                    continue;
                }
                for k in inside(t, &old_types) {
                    if let (Some(Some(a)), Some(Some(b))) = (old_types.get(&k), new_types.get(&k)) {
                        before.extend(a.fields.keys().cloned());
                        after.extend(b.fields.keys().cloned());
                    }
                }
            }
            for field in before.difference(&after) {
                let instead = after.difference(&before).filter(|i| !old.shape.fields.contains(*i)).cloned().collect();
                out.push(Gone { keys: w.keys.clone(), field: field.clone(), instead, at: At(f.name.clone(), w.line) });
            }
        }
    }
    out
}

/// A type and every type it holds.
fn inside(kind: &str, all: &BTreeMap<String, Option<Type>>) -> BTreeSet<String> {
    let mut out = BTreeSet::from([kind.to_string()]);
    let mut next = vec![kind.to_string()];
    while let Some(k) = next.pop() {
        for h in all.get(&k).into_iter().flatten().flat_map(|t| &t.holds) {
            if out.insert(h.clone()) {
                next.push(h.clone());
            }
        }
    }
    out
}

/// Where `files` newly read a field that `theirs` no longer writes.
pub fn clash(set: usize, files: &[File], on: usize, theirs: &[Gone]) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    if theirs.is_empty() {
        return out;
    }
    for f in files.iter().filter(|f| may(&f.now, &READS) && theirs.iter().any(|g| f.now.contains(&g.field))) {
        let old = f.was.as_deref().filter(|t| may(t, &READS)).map(|t| one(&f.name, t).reads).unwrap_or_default();
        for r in one(&f.name, &f.now).reads {
            if old.iter().any(|o| o.field == r.field && !o.keys.is_disjoint(&r.keys)) {
                continue;
            }
            for g in theirs.iter().filter(|g| g.field == r.field) {
                let Some(key) = g.keys.intersection(&r.keys).next() else { continue };
                if out.iter().any(|o| o.field == g.field && o.changed == g.at) {
                    continue;
                }
                let why = Why::Stored { key: key.clone(), instead: g.instead.clone() };
                out.push(Found { set, on, field: g.field.clone(), changed: g.at.clone(), relies: r.at.clone(), why });
            }
        }
    }
    out
}

/// Whether the side that reads the field has stopped writing it too, or the other reads it there as well. `began` is the
/// file that changed the shape, with its text from before.
pub fn known(f: &Found, changed: Option<&str>, relies: Option<&str>, began: Option<&File>) -> bool {
    let Why::Stored { key, .. } = &f.why else { return false };
    let stopped = |now: &str| {
        let Some(b) = began else { return false };
        let file = File { name: b.name.clone(), now: now.to_string(), was: b.was.clone() };
        now == b.now || gone(&[file]).iter().any(|g| g.field == f.field && g.keys.contains(key))
    };
    changed.is_some_and(stopped)
        || relies.is_some_and(|t| one(&f.relies.0, t).reads.iter().any(|r| r.field == f.field && r.keys.contains(key)))
}

/// What is known of the shape of a value.
#[derive(Clone, Default)]
struct Shape {
    fields: BTreeSet<String>,
    types: BTreeSet<String>,
    spreads: usize,
}

impl Shape {
    fn add(&mut self, o: &Shape) {
        self.fields.extend(o.fields.iter().cloned());
        self.types.extend(o.types.iter().cloned());
        self.spreads += o.spreads;
    }
}

struct Write {
    keys: BTreeSet<String>,
    shape: Shape,
    line: u32,
}

#[derive(Default)]
struct One {
    writes: Vec<Write>,
    reads: Vec<Reads>,
}

/// What each declaration at the top of a file does.
#[derive(Default)]
struct Part {
    name: Option<String>,
    /// Each key it reads.
    keys: BTreeSet<String>,
    /// The fields it takes from any object, and where.
    fields: BTreeMap<String, Span>,
    /// The names it uses.
    uses: BTreeSet<String>,
}

fn one(path: &str, text: &str) -> One {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return One::default();
    }
    let sem = SemanticBuilder::new().build(&ret.program).semantic;
    let starts = starts(text);
    let line = |s: Span| starts.partition_point(|&l| l <= s.start) as u32;
    let mut r = Reader { scoping: sem.scoping(), texts: HashMap::default(), shapes: HashMap::default(), writes: Vec::new(), part: Part::default() };
    // A key can be declared below the function that uses it.
    r.visit_program(&ret.program);
    r.writes.clear();
    let mut parts = Vec::new();
    for s in &ret.program.body {
        r.part = Part { name: name(s), ..Part::default() };
        r.visit_statement(s);
        parts.push(std::mem::take(&mut r.part));
    }
    let writes = r.writes.into_iter().map(|(keys, shape, at)| Write { keys, shape, line: line(at) }).collect();
    let mut reads = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        // A function that reads the key, and those of the file that call it.
        let mut keys = p.keys.clone();
        for o in parts.iter().enumerate().filter(|(j, o)| *j != i && o.name.as_ref().is_some_and(|n| p.uses.contains(n))) {
            keys.extend(o.1.keys.iter().cloned());
        }
        if !keys.is_empty() {
            reads.extend(p.fields.iter().map(|(f, at)| Reads { keys: keys.clone(), field: f.clone(), at: At(path.to_string(), line(*at)) }));
        }
    }
    One { writes, reads }
}

fn name(s: &Statement) -> Option<String> {
    let d = match s {
        Statement::ExportDeclaration(e) => &e.declaration,
        s => s.as_declaration()?,
    };
    match d {
        Declaration::FunctionDeclaration(f) => Some(f.id.as_ref()?.name.to_string()),
        Declaration::VariableDeclaration(v) => Some(v.declarations.first()?.id.get_binding_identifier()?.name.to_string()),
        Declaration::ClassDeclaration(c) => Some(c.id.as_ref()?.name.to_string()),
        _ => None,
    }
}

struct Reader<'s> {
    scoping: &'s Scoping,
    /// Constants that hold a text.
    texts: HashMap<SymbolId, String>,
    shapes: HashMap<SymbolId, Shape>,
    writes: Vec<(BTreeSet<String>, Shape, Span)>,
    part: Part,
}

impl<'a> Reader<'_> {
    fn symbol(&self, i: &IdentifierReference) -> Option<SymbolId> {
        self.scoping.get_reference(i.reference_id.get()?).symbol_id()
    }

    /// A key as the code writes it: its text, and the name of a constant that holds it.
    fn keys(&self, e: &Expression<'a>) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let top = |s: SymbolId| self.scoping.symbol_scope_id(s) == self.scoping.root_scope_id();
        match e.get_inner_expression() {
            Expression::StringLiteral(s) => drop(out.insert(js_text(s.value))),
            Expression::TemplateLiteral(t) => {
                let text = t.quasis.iter().map(|q| q.value.raw.to_string()).collect::<Vec<_>>().join("${}");
                if text.replace("${}", "").chars().filter(|c| c.is_alphanumeric()).count() > 2 {
                    out.insert(text);
                }
            }
            Expression::Identifier(i) => {
                // `key` as a parameter says nothing.
                if let Some(s) = self.symbol(i).filter(|&s| top(s)) {
                    out.insert(i.name.to_string());
                    out.extend(self.texts.get(&s).cloned());
                }
            }
            Expression::StaticMemberExpression(m) => {
                if let Expression::Identifier(i) = m.object.get_inner_expression()
                    && self.symbol(i).is_some_and(top)
                {
                    out.insert(format!("{}.{}", i.name, m.property.name));
                }
            }
            _ => {}
        }
        out
    }

    /// The key of a call, and what is stored: `set(key, value)` or `set({ key, value })`.
    fn stored(&self, c: &CallExpression<'a>) -> Option<(BTreeSet<String>, Shape)> {
        let mut shape = Shaped { r: self, out: Shape::default() };
        let keys = match c.arguments.first()?.as_expression()? {
            Expression::ObjectExpression(o) => {
                let of = |name: &str| {
                    o.properties.iter().find_map(|p| match p {
                        ObjectPropertyKind::ObjectProperty(p) if named(&p.key).as_deref() == Some(name) => Some(&p.value),
                        _ => None,
                    })
                };
                if let Some(v) = of("value") {
                    shape.visit_expression(v);
                }
                self.keys(of("key")?)
            }
            e => {
                if let Some(v) = c.arguments.get(1).and_then(|a| a.as_expression()) {
                    shape.visit_expression(v);
                }
                self.keys(e)
            }
        };
        (!keys.is_empty()).then_some((keys, shape.out))
    }

    fn typed(&mut self, p: &BindingPattern<'a>, t: &TSType<'a>) {
        if let Some(s) = p.get_binding_identifier().and_then(|i| i.symbol_id.get()) {
            self.shapes.entry(s).or_default().types.extend(super::whole::names(t));
        }
    }
}

/// The fields, types and variables in a value.
struct Shaped<'r, 's> {
    r: &'r Reader<'s>,
    out: Shape,
}

impl<'a> Visit<'a> for Shaped<'_, '_> {
    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        for p in &it.properties {
            match p {
                ObjectPropertyKind::ObjectProperty(p) => match named(&p.key) {
                    Some(n) => drop(self.out.fields.insert(n)),
                    None => self.out.spreads += 1,
                },
                ObjectPropertyKind::SpreadProperty(_) => self.out.spreads += 1,
                _ => {}
            }
        }
        walk::walk_object_expression(self, it);
    }

    fn visit_member_expression(&mut self, it: &MemberExpression<'a>) {
        // `order.id` is one value of it: the rest of `order` isn't stored. `lines.filter(...)` is some of them, and
        // what `lines.map(...)` makes is in its argument.
        if !matches!(it, MemberExpression::StaticMemberExpression(m) if !matches!(m.property.name.as_str(), "filter" | "slice" | "concat" | "values")) {
            walk::walk_member_expression(self, it);
        }
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if let Some(s) = self.r.symbol(it).and_then(|s| self.r.shapes.get(&s)) {
            self.out.add(s);
        }
    }
}

impl<'a> Visit<'a> for Reader<'_> {
    fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
        if let Some(t) = &it.type_annotation {
            self.typed(&it.pattern, &t.type_annotation);
        }
        walk::walk_formal_parameter(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        let id = it.id.get_binding_identifier().and_then(|i| i.symbol_id.get());
        if let (Some(s), Some(init)) = (id, &it.init) {
            match init.get_inner_expression() {
                Expression::StringLiteral(t) => drop(self.texts.insert(s, js_text(t.value))),
                // What a function makes is another question.
                Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) => {}
                e => {
                    let mut shape = Shaped { r: self, out: Shape::default() };
                    shape.visit_expression(e);
                    let out = shape.out;
                    self.shapes.insert(s, out);
                }
            }
        }
        if let Some(t) = &it.type_annotation {
            self.typed(&it.id, &t.type_annotation);
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Some(name) = it.callee_name()
            && it.callee.is_member_expression()
        {
            if WRITES.contains(&name) {
                if let Some((keys, shape)) = self.stored(it) {
                    self.writes.push((keys, shape, it.span));
                }
            } else if READS.contains(&name)
                && let Some((keys, _)) = self.stored(it)
            {
                self.part.keys.extend(keys);
            }
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        self.part.uses.insert(it.name.to_string());
    }

    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        self.part.fields.entry(it.property.name.to_string()).or_insert(it.property.span);
        walk::walk_static_member_expression(self, it);
    }

    fn visit_object_pattern(&mut self, it: &ObjectPattern<'a>) {
        for p in &it.properties {
            if let Some(n) = named(&p.key) {
                self.part.fields.entry(n).or_insert(p.key.span());
            }
        }
        walk::walk_object_pattern(self, it);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAS: &str = "export type Line = { id: string; qty: number };\nexport function saveCart(lines: Line[]) {\n  localStorage.setItem('cart', JSON.stringify(lines.map((l) => ({ id: l.id, qty: l.qty }))));\n}\n";
    const READ: &str = "export function count() {\n  const all = JSON.parse(localStorage.getItem('cart') ?? '[]');\n  return all.reduce((n, l) => n + l.qty, 0);\n}\n";

    fn file(name: &str, now: &str, was: &str) -> Vec<File> {
        vec![File { name: name.into(), now: now.into(), was: Some(was.into()) }]
    }

    fn found(was: &str, now: &str, read: &str, read_was: &str) -> Vec<(String, u32, u32, Vec<String>)> {
        clash(0, &file("badge.ts", read, read_was), 1, &gone(&file("cart.ts", now, was)))
            .into_iter()
            .map(|f| match f.why {
                Why::Stored { instead, .. } => (f.field, f.changed.1, f.relies.1, instead.into_iter().collect()),
                _ => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn a_field_that_is_no_longer_stored() {
        let hit = [("qty".to_string(), 3, 3, vec!["quantity".to_string()])];
        let now = WAS.replace("qty: l.qty", "quantity: l.qty");
        assert_eq!(found(WAS, &now, READ, ""), hit);
        // The type tells what is stored.
        let typed = WAS.replace("lines.map((l) => ({ id: l.id, qty: l.qty }))", "lines");
        assert_eq!(found(&typed, &typed.replace("qty", "quantity"), READ, ""), hit);
        // Through a variable, and a reader that another function calls.
        let var = |f: &str| format!("export function saveCart(lines) {{\n  const all = lines.map((l) => ({{ id: l.id, {f}: l.n }}));\n  storage.set('cart', JSON.stringify(all));\n}}");
        let helper = "const load = () => JSON.parse(storage.getString('cart'));\nexport const count = () =>\n  load().map(({ qty }) => qty);";
        assert_eq!(found(&var("qty"), &var("quantity"), helper, ""), hit);
        // The key is a constant of one file, and the store takes one object.
        let named = |f: &str| format!("export const CART_KEY = 'cart';\nexport const saveCart = (n) =>\n  Preferences.set({{ key: CART_KEY, value: JSON.stringify({{ {f}: n }}) }});");
        let by_name = "import { CART_KEY } from './cart';\nexport const count = async () => JSON.parse((await Preferences.get({ key: CART_KEY })).value)\n  .qty;";
        assert_eq!(found(&named("qty"), &named("quantity"), by_name, ""), hit);
        assert_eq!(found(&named("qty"), &named("quantity"), READ, ""), hit);
    }

    #[test]
    fn what_still_fits_is_quiet() {
        let now = WAS.replace("qty: l.qty", "quantity: l.qty");
        assert_eq!(found(WAS, &WAS.replace("qty: l.qty", "qty: l.qty, at: 1"), READ, ""), [], "a new field");
        assert_eq!(found(WAS, &now, READ, &format!("// moved\n{READ}")), [], "it read the field before");
        assert_eq!(found(WAS, &now, &READ.replace("'cart'", "'other'"), ""), [], "another key");
        assert_eq!(found(WAS, &now, &READ.replace("l.qty", "l.id"), ""), [], "a field that stays");
        assert_eq!(found(WAS, &WAS.replace("({ id: l.id, qty: l.qty })", "({ ...l })"), READ, ""), [], "the field may be in there");
        assert_eq!(found(WAS, &WAS.replace("lines.map((l) => ({ id: l.id, qty: l.qty }))", "pack(lines)"), READ, ""), [], "made elsewhere");
        let any = |f: &str| format!("export const put = (key, n) => localStorage.setItem(key, JSON.stringify({{ {f}: n }}));");
        assert_eq!(found(&any("qty"), &any("quantity"), &READ.replace("count()", "count(key)").replace("'cart'", "key"), ""), [], "any key");
    }
}
