//! One branch makes a function leave a field out of what it gives back; the other newly saves or sends that result as if
//! it were complete. Git and the types are content, and the field never arrives.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType, Span};

use super::{At, File, Found, Why, named, starts};
use crate::parse::js_text;

/// A function that now leaves a field out of its result.
pub struct Left {
    function: String,
    field: String,
    at: At,
}

/// A result that is newly passed on.
struct Sent {
    function: String,
    /// The declaration that does it, and the call that takes the result.
    by: String,
    to: String,
    at: At,
    /// The code of `by`.
    text: String,
}

/// What a side makes functions leave out.
pub fn read(files: &[File]) -> Vec<Left> {
    let mut out = Vec::new();
    for f in files {
        let Some(was) = &f.was else { continue };
        let old: BTreeSet<&str> = was.lines().map(str::trim).collect();
        let may = |l: &str| ["...", "delete ", "omit(", "undefined"].iter().any(|w| l.contains(w));
        // Parsing is slow: only a file with a new line that can leave a field out is read.
        if !f.now.lines().any(|l| may(l) && !old.contains(l.trim())) {
            continue;
        }
        let (now, was) = (omits(&f.name, &f.now), omits(&f.name, was));
        for (function, fields) in now {
            // A new function has no caller that expects all of it.
            let Some(before) = was.get(&function) else { continue };
            for (field, line) in fields.into_iter().filter(|(k, _)| !before.contains_key(k)) {
                out.push(Left { function: function.clone(), field, at: At(f.name.clone(), line) });
            }
        }
    }
    out
}

/// Where `files` newly pass on the result of a function that `theirs` changed.
pub fn clash(set: usize, files: &[File], on: usize, theirs: &[Left]) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    if theirs.is_empty() {
        return out;
    }
    let names: BTreeSet<&str> = theirs.iter().map(|l| l.function.as_str()).collect();
    for f in files.iter().filter(|f| names.iter().any(|n| f.now.contains(n))) {
        let old = f.was.as_deref().map(|t| sends(&f.name, t, &names)).unwrap_or_default();
        for s in sends(&f.name, &f.now, &names) {
            if old.iter().any(|o| o.function == s.function && o.by == s.by && o.to == s.to) {
                continue;
            }
            for l in theirs.iter().filter(|l| l.function == s.function) {
                // It takes the field from elsewhere.
                let said = out.iter().any(|o| o.relies == s.at && o.field == l.field);
                if said || has_word(&s.text, &l.field) {
                    continue;
                }
                let why = Why::LeftOut { function: l.function.clone(), to: s.to.clone() };
                out.push(Found { set, on, field: l.field.clone(), changed: l.at.clone(), relies: s.at.clone(), why });
            }
        }
    }
    out
}

/// Whether the side that sends the result leaves the field out too, or the other sends the result there as well.
pub fn known(f: &Found, changed: Option<&str>, relies: Option<&str>) -> bool {
    let Why::LeftOut { function, to } = &f.why else { return false };
    let names = BTreeSet::from([function.as_str()]);
    changed.is_some_and(|t| omits(&f.changed.0, t).get(function).is_some_and(|l| l.contains_key(&f.field)))
        || relies.is_some_and(|t| t.contains(function) && sends(&f.relies.0, t, &names).iter().any(|s| s.to == *to))
}

fn has_word(text: &str, word: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    text.match_indices(word).any(|(i, _)| !text[..i].chars().next_back().is_some_and(part) && !text[i + word.len()..].chars().next().is_some_and(part))
}

/// The functions at the top of a file, each with its span.
fn functions<'a, 'b>(p: &'b Program<'a>) -> Vec<(String, Function2<'a, 'b>)> {
    let mut out = Vec::new();
    for s in &p.body {
        let d = match s {
            Statement::ExportDeclaration(e) => Some(&e.declaration),
            Statement::ExportDefaultDeclaration(e) => {
                if let ExportDefaultDeclarationKind::FunctionDeclaration(f) = &e.declaration
                    && let Some(id) = &f.id
                {
                    out.push((id.name.to_string(), Function2::Plain(f)));
                }
                None
            }
            s => s.as_declaration(),
        };
        match d {
            Some(Declaration::FunctionDeclaration(f)) => {
                if let Some(id) = &f.id {
                    out.push((id.name.to_string(), Function2::Plain(f)));
                }
            }
            Some(Declaration::VariableDeclaration(v)) => {
                for d in &v.declarations {
                    let (Some(id), Some(init)) = (d.id.get_binding_identifier(), &d.init) else { continue };
                    out.push((id.name.to_string(), Function2::Value(init)));
                }
            }
            _ => {}
        }
    }
    out
}

/// A function at the top of a file: a declaration, or the value of a constant (an arrow function, a hook's result).
enum Function2<'a, 'b> {
    Plain(&'b Function<'a>),
    Value(&'b Expression<'a>),
}

impl<'a> Function2<'a, '_> {
    fn walk(&self, v: &mut impl Visit<'a>) {
        match self {
            Function2::Plain(f) => v.visit_function(f, oxc_semantic::ScopeFlags::Function),
            Function2::Value(e) => v.visit_expression(e),
        }
    }

    fn span(&self) -> Span {
        match self {
            Function2::Plain(f) => f.span,
            Function2::Value(e) => e.span(),
        }
    }
}

/// Each function with the fields it leaves out, and their lines.
fn omits(path: &str, text: &str) -> BTreeMap<String, BTreeMap<String, u32>> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return BTreeMap::new();
    }
    let sem = SemanticBuilder::new().build(&ret.program).semantic;
    let starts = starts(text);
    let mut out = BTreeMap::new();
    for (name, f) in functions(&ret.program) {
        let mut o = Omits { scoping: sem.scoping(), starts: &starts, left: BTreeMap::new(), given: BTreeSet::new() };
        f.walk(&mut o);
        let given = o.given;
        o.left.retain(|k, _| !given.contains(k));
        out.insert(name, o.left);
    }
    out
}

struct Omits<'s> {
    scoping: &'s Scoping,
    starts: &'s [u32],
    left: BTreeMap<String, u32>,
    /// Fields that the function also gives a value.
    given: BTreeSet<String>,
}

impl Omits<'_> {
    fn leave(&mut self, name: String, at: Span) {
        let line = self.starts.partition_point(|&s| s <= at.start) as u32;
        self.left.entry(name).or_insert(line);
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
                _ => drop(self.given.insert(n)),
            }
        }
        walk::walk_object_expression(self, it);
    }

    fn visit_unary_expression(&mut self, it: &UnaryExpression<'a>) {
        if it.operator == UnaryOperator::Delete
            && let Expression::StaticMemberExpression(m) = it.argument.get_inner_expression()
        {
            self.leave(m.property.name.to_string(), it.span);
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
        walk::walk_call_expression(self, it);
    }
}

/// Words that start the name of a call that saves or sends what it is given.
const SENDS: [&str; 17] = [
    "insert", "upsert", "update", "save", "send", "post", "put", "patch", "upload", "setItem", "create", "publish", "fetch", "rpc", "invoke",
    "mutate", "write",
];

fn sends(path: &str, text: &str, names: &BTreeSet<&str>) -> Vec<Sent> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Vec::new();
    }
    let sem = SemanticBuilder::new().build(&ret.program).semantic;
    let starts = starts(text);
    let mut out = Vec::new();
    for (by, f) in functions(&ret.program) {
        let mut r = Sends { scoping: sem.scoping(), names, holds: BTreeMap::new(), out: Vec::new() };
        f.walk(&mut r);
        let span = f.span();
        for (function, to, at) in r.out {
            let line = starts.partition_point(|&s| s <= at.start) as u32;
            let text = text[span.start as usize..span.end as usize].to_string();
            out.push(Sent { function, by: by.clone(), to, at: At(path.to_string(), line), text });
        }
    }
    out
}

struct Sends<'s> {
    scoping: &'s Scoping,
    names: &'s BTreeSet<&'s str>,
    /// The variables that hold a result, and the function it is from.
    holds: BTreeMap<SymbolId, String>,
    out: Vec<(String, String, Span)>,
}

impl Sends<'_> {
    /// The function whose whole result, or a part of it that can hold the field, an expression is.
    fn from(&self, e: &Expression) -> Option<String> {
        match e.get_inner_expression() {
            Expression::AwaitExpression(a) => self.from(&a.argument),
            Expression::Identifier(i) => self.holds.get(&self.scoping.get_reference(i.reference_id.get()?).symbol_id()?).cloned(),
            Expression::StaticMemberExpression(m) => self.from(&m.object),
            Expression::CallExpression(c) => match c.callee.get_inner_expression() {
                Expression::Identifier(i) if self.names.contains(i.name.as_str()) => Some(i.name.to_string()),
                _ if c.callee_name() == Some("stringify") => self.from(c.arguments.first()?.as_expression()?),
                _ => None,
            },
            Expression::ObjectExpression(o) => o.properties.iter().find_map(|p| match p {
                ObjectPropertyKind::SpreadProperty(s) => self.from(&s.argument),
                ObjectPropertyKind::ObjectProperty(p) => self.from(&p.value),
                _ => None,
            }),
            Expression::ArrayExpression(l) => l.elements.iter().find_map(|e| match e {
                ArrayExpressionElement::SpreadElement(s) => self.from(&s.argument),
                e => self.from(e.as_expression()?),
            }),
            _ => None,
        }
    }
}

impl<'a> Visit<'a> for Sends<'_> {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (Some(s), Some(from)) = (it.id.get_binding_identifier().and_then(|i| i.symbol_id.get()), it.init.as_ref().and_then(|e| self.from(e))) {
            self.holds.insert(s, from);
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Some(name) = it.callee_name()
            && !self.names.contains(name)
            && SENDS.iter().any(|w| name.strip_prefix(w).is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_lowercase())))
            && let Some(from) = it.arguments.iter().find_map(|a| self.from(a.as_expression()?))
        {
            self.out.push((from, name.to_string(), it.span));
        }
        walk::walk_call_expression(self, it);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAS: &str = "export function stamped(o: Order) {\n  return { ...o, at: 1 };\n}\n";
    const NOW: &str = "export function stamped({ later, ...o }: Order) {\n  return { ...o, at: 1 };\n}\n";

    fn file(now: &str, was: &str) -> Vec<File> {
        vec![File { name: "a.ts".into(), now: now.into(), was: Some(was.into()) }]
    }

    fn found(change: &str, code: &str, was: &str) -> Vec<(String, u32)> {
        clash(0, &file(code, was), 1, &read(&file(change, WAS))).into_iter().map(|f| (f.field, f.relies.1)).collect()
    }

    #[test]
    fn a_result_that_is_saved_as_if_complete() {
        let later = vec![("later".to_string(), 2)];
        assert_eq!(found(NOW, "export async function close(o) {\n  await db.from('h').insert(stamped(o)); }", ""), later);
        assert_eq!(found(NOW, "export async function close(o) { const whole = stamped(o);\n  await db.from('h').insert({ lines: whole.lines }); }", ""), later);
        assert_eq!(found(NOW, "export const close = (o) =>\n  fetch('/h', { method: 'POST', body: JSON.stringify(stamped(o)) });", ""), later);
        for change in [
            WAS.replace("at: 1", "at: 1, later: undefined"),
            WAS.replace("return {", "const c = {").replace("};\n}", "};\n  delete c.later;\n  return c;\n}"),
            WAS.replace("...o", "...omit(o, ['later'])"),
            WAS.replace("return { ...o", "return { ...o, lines: o.lines.map(({ later, ...l }) => l)"),
        ] {
            assert_eq!(found(&change, "export const close = (o) =>\n  save(stamped(o));", ""), later, "{change}");
        }
    }

    #[test]
    fn what_arrives_whole_is_quiet() {
        let code = "export const close = (o) => save(stamped(o));";
        for change in [
            WAS.replace("at: 1", "at: 2"),
            WAS.replace("(o: Order)", "({ later, ...o }: Order)").replace("at: 1", "at: 1, waiting: later"),
            WAS.replace("(o: Order)", "({ later: _l, ...o }: Order)").replace("at: 1", "at: 1, later: []"),
        ] {
            assert_eq!(found(&change, code, ""), [], "{change}");
        }
        assert_eq!(found(NOW, "export const close = (o) => save({ ...stamped(o), later: o.later });", ""), [], "taken from elsewhere");
        assert_eq!(found(NOW, "export const close = (o) => show(stamped(o));", ""), [], "not saved");
        assert_eq!(found(NOW, &format!("// moved\n{code}"), code), [], "it did so before");
    }
}
