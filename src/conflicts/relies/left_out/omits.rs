//! Which fields a function leaves out of what it gives back, by itself or through helpers.

use std::collections::{BTreeMap, BTreeSet};

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_semantic::Scoping;
use oxc_span::Span;

use super::{Function2, at_top, each, line, named};
use crate::parse::js_text;

/// How many helpers deep a field is followed.
const DEEP: usize = 4;

/// A field that is left out: the line in the function, the part of its result, and the files that it takes.
#[derive(Clone)]
pub struct Out {
    pub line: u32,
    pub inside: Option<String>,
    pub files: BTreeSet<String>,
}

/// What one function does by itself.
#[derive(Default)]
struct Own {
    left: BTreeMap<String, (u32, Option<String>)>,
    /// Fields that the function also gives a value.
    given: BTreeSet<String>,
    /// Names from the top of the file that what it gives back is made with, with the texts that they are given.
    uses: Vec<(String, Vec<String>, u32, Option<String>)>,
    /// It takes out the keys that it is given: `delete out[key]`.
    any: bool,
}

type Key = (String, String);

/// Each function of `files`, by file and name, with the fields it leaves out. A helper is looked for in its own file first.
pub fn all(files: &[(&str, &str)]) -> BTreeMap<Key, BTreeMap<String, Out>> {
    let mut own: BTreeMap<Key, Own> = BTreeMap::new();
    for (path, text) in files {
        each(path, text, |name, f, scoping, starts| {
            // What the actions of a store and its `migrate` take out is not what its hook gives back.
            if makes_a_store(&f) {
                return;
            }
            let mut o = Omits { scoping, starts, own: Own::default(), back: 0, inside: None };
            f.walk(&mut o);
            own.insert((path.to_string(), name), o.own);
        });
    }
    let mut by_name: BTreeMap<&str, Vec<&Key>> = BTreeMap::new();
    for k in own.keys() {
        by_name.entry(&k.1).or_default().push(k);
    }
    let mut out: BTreeMap<Key, BTreeMap<String, Out>> = own.iter().map(|(k, o)| (k.clone(), alone(k, o))).collect();
    // One helper deeper each time, until nothing is new.
    for _ in 0..DEEP {
        let mut more: Vec<(&Key, String, Out)> = Vec::new();
        for (k, o) in &own {
            for (name, texts, line, inside) in &o.uses {
                let here = (k.0.clone(), name.clone());
                let helper = match by_name.get(name.as_str()).map(Vec::as_slice) {
                    Some(all) if all.contains(&&here) => &here,
                    Some([one]) => *one,
                    _ => continue,
                };
                let by_text = texts.iter().filter(|_| own[helper].any).map(|t| (t, None, None));
                for (field, part, files) in by_text.chain(out[helper].iter().map(|(f, by)| (f, by.inside.clone(), Some(&by.files)))) {
                    if helper == k || o.given.contains(field) || out[k].contains_key(field) {
                        continue;
                    }
                    let files = files.into_iter().flatten().chain([&k.0, &helper.0]).cloned().collect();
                    more.push((k, field.clone(), Out { line: *line, inside: inside.clone().or(part), files }));
                }
            }
        }
        if more.is_empty() {
            break;
        }
        for (k, field, o) in more {
            out.entry(k.clone()).or_default().entry(field).or_insert(o);
        }
    }
    out
}

/// `create<Account>()(persist(...))`, `createStore(...)`.
fn makes_a_store(f: &Function2) -> bool {
    let Function2::Value(e) = f else { return false };
    let Expression::CallExpression(c) = e.get_inner_expression() else { return false };
    let mut c = &**c;
    while let Expression::CallExpression(inner) = c.callee.get_inner_expression() {
        c = inner;
    }
    matches!(c.callee.get_inner_expression(), Expression::Identifier(i) if matches!(i.name.as_str(), "create" | "createStore" | "createWithEqualityFn" | "defineStore"))
}

/// What a function leaves out by itself.
fn alone(k: &Key, o: &Own) -> BTreeMap<String, Out> {
    let files = BTreeSet::from([k.0.clone()]);
    let left = o.left.iter().filter(|(f, _)| !o.given.contains(*f));
    left.map(|(f, (line, inside))| (f.clone(), Out { line: *line, inside: inside.clone(), files: files.clone() })).collect()
}

struct Omits<'s> {
    scoping: &'s Scoping,
    starts: &'s [u32],
    own: Own,
    /// How many returns or objects it is in: only there a helper makes a part of the result.
    back: u32,
    /// The outermost key of an object that it is in.
    inside: Option<String>,
}

impl Omits<'_> {
    fn leave(&mut self, name: String, at: Span) {
        let line = line(self.starts, at);
        self.own.left.entry(name).or_insert((line, self.inside.clone()));
    }
}

fn is_undefined(e: &Expression) -> bool {
    matches!(e.get_inner_expression(), Expression::Identifier(i) if i.name == "undefined")
}

impl<'a> Visit<'a> for Omits<'_> {
    fn visit_object_pattern(&mut self, it: &ObjectPattern<'a>) {
        if it.rest.is_some() {
            for p in &it.properties {
                // A part that the function goes on to use is taken out to be looked at, or put elsewhere.
                let unused = p.value.get_binding_identifier().and_then(|i| i.symbol_id.get()).is_some_and(|s| self.scoping.get_resolved_references(s).next().is_none());
                if unused && let Some(n) = named(&p.key) {
                    self.leave(n, p.span);
                }
            }
        }
        walk::walk_object_pattern(self, it);
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        let spreads = it.properties.iter().any(|p| matches!(p, ObjectPropertyKind::SpreadProperty(_)));
        for p in &it.properties {
            let ObjectPropertyKind::ObjectProperty(p) = p else { continue };
            let Some(n) = named(&p.key) else { continue };
            match (is_undefined(&p.value), spreads) {
                (true, true) => self.leave(n, p.span),
                (true, false) => {}
                _ => drop(self.own.given.insert(n)),
            }
        }
        self.back += 1;
        for p in &it.properties {
            let outer = self.inside.clone();
            if let (None, ObjectPropertyKind::ObjectProperty(p)) = (&outer, p) {
                self.inside = named(&p.key);
            }
            self.visit_object_property_kind(p);
            self.inside = outer;
        }
        self.back -= 1;
    }

    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        self.back += 1;
        walk::walk_return_statement(self, it);
        self.back -= 1;
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        let gives = u32::from(it.body.as_expression().is_some());
        self.back += gives;
        walk::walk_arrow_function_expression(self, it);
        self.back -= gives;
    }

    fn visit_conditional_expression(&mut self, it: &ConditionalExpression<'a>) {
        // What is only asked is no part of the result.
        let back = std::mem::take(&mut self.back);
        self.visit_expression(&it.test);
        self.back = back;
        self.visit_expression(&it.consequent);
        self.visit_expression(&it.alternate);
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if self.back > 0 && let Some(n) = at_top(self.scoping, it) {
            self.own.uses.push((n.to_string(), Vec::new(), line(self.starts, it.span), self.inside.clone()));
        }
    }

    fn visit_unary_expression(&mut self, it: &UnaryExpression<'a>) {
        if it.operator == UnaryOperator::Delete
            && let Expression::StaticMemberExpression(m) = it.argument.get_inner_expression()
        {
            self.leave(m.property.name.to_string(), it.span);
        }
        if it.operator == UnaryOperator::Delete && matches!(it.argument.get_inner_expression(), Expression::ComputedMemberExpression(m) if matches!(m.expression, Expression::Identifier(_))) {
            self.own.any = true;
        }
        walk::walk_unary_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if it.callee_name() == Some("omit") {
            for a in it.arguments.iter().skip(1) {
                match a {
                    Argument::StringLiteral(s) => self.leave(js_text(s.value), it.span),
                    Argument::ArrayExpression(l) => {
                        for e in &l.elements {
                            if let ArrayExpressionElement::StringLiteral(s) = e {
                                self.leave(js_text(s.value), it.span);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if self.back > 0
            && let Expression::Identifier(i) = it.callee.get_inner_expression()
            && let Some(n) = at_top(self.scoping, i)
        {
            let texts: Vec<String> = it.arguments.iter().filter_map(|a| if let Argument::StringLiteral(s) = a { Some(js_text(s.value)) } else { None }).collect();
            if !texts.is_empty() {
                self.own.uses.push((n.to_string(), texts, line(self.starts, it.span), self.inside.clone()));
            }
        }
        walk::walk_call_expression(self, it);
    }
}
