//! The reasons for which a function gives one of the values that say "no": `false`, `null` or `undefined`. A reason is a
//! failure when the value is returned in a `catch`, or in an `if` that holds after an error (`if (error)`, `if (!res.ok)`).

use std::collections::BTreeMap;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::NodeId;
use oxc_span::{GetSpan, Span};
use rustc_hash::FxHashSet as HashSet;

use crate::actions::read::{File, identifier, with_file};
use crate::parse::static_string;
use crate::test_plan::is_function as is_function_name;
use crate::test_plan::saves::{How, how};
use crate::test_plan::steps::{always, call_names, errors_in, reads_error};

/// Longest text of a condition kept.
const MAX: usize = 60;
/// How many constants are followed: `const ok = res.status === 200; return ok`.
const DEPTH: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum No {
    False,
    Null,
    Undefined,
}

impl No {
    pub fn word(self) -> &'static str {
        match self {
            No::False => "false",
            No::Null => "null",
            No::Undefined => "undefined",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub line: u32,
    /// Something could not be read or saved, so the value says nothing about what was asked.
    pub failed: bool,
    /// `when readAgreed failed`, `when !agreed`.
    pub when: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub no: No,
    pub reasons: Vec<Reason>,
}

/// What one file says of one function.
#[derive(Debug, Default)]
pub struct Read {
    /// The values that it gives both after a failure and for another reason.
    pub same: Vec<Answer>,
    /// The names that other files import it by.
    pub exported: Vec<String>,
}

/// Whether the text of a function may say "no" after a failure: most don't, and need not be parsed.
pub fn may(text: &str) -> bool {
    ["catch", "rror", ".ok", "failed"].iter().any(|w| text.contains(w)) && ["false", "null", "undefined", "return;", "return\n"].iter().any(|w| text.contains(w))
}

/// In the order of `names`, which are declarations at the top of the file.
pub fn read(path: &str, text: &str, names: &[&str]) -> Vec<Read> {
    let all = with_file(path, text, |f| {
        let errors = errors_in(f.program);
        names.iter().map(|n| Read { same: function(f, text, n, &errors), exported: exported(f, n) }).collect()
    });
    all.unwrap_or_else(|| names.iter().map(|_| Read::default()).collect())
}

fn exported(f: &File, name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    for st in &f.program.body {
        match st {
            Statement::ExportDefaultDeclaration(d) => {
                let of = match &d.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(x) => x.id.as_ref().map(|i| i.name.as_str()),
                    e => e.as_expression().and_then(|e| e.get_inner_expression().get_identifier_reference()).map(|i| i.name.as_str()),
                };
                if of == Some(name) {
                    out.push("default".into());
                }
            }
            Statement::ExportNamedDeclaration(d) => out.extend(d.specifiers.iter().filter(|s| s.local.name() == name).map(|s| s.exported.name().to_string())),
            _ => {}
        }
    }
    out
}

pub fn short(text: &str, s: Span) -> String {
    let t = text[s.start as usize..s.end as usize].split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= MAX { t } else { t.chars().take(MAX - 1).chain(['…']).collect() }
}

fn is_function(k: AstKind) -> bool {
    matches!(k, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_))
}

/// The function a node is in.
pub fn around(f: &File, n: NodeId) -> Option<NodeId> {
    f.nodes.ancestor_ids(n).find(|&a| is_function(f.nodes.kind(a)))
}

struct Function<'a, 'b, 'o> {
    f: &'o File<'a, 'b>,
    text: &'o str,
    at: NodeId,
    errors: &'o HashSet<String>,
}

fn function(f: &File, text: &str, name: &str, errors: &HashSet<String>) -> Vec<Answer> {
    let Some((_, at)) = f.function_of(name) else { return Vec::new() };
    let me = Function { f, text, at, errors };
    // (value, reason)
    let mut all: Vec<(No, Reason)> = Vec::new();
    let mut gives = false;
    // What waits for nothing reads nothing that can fail. A hook says it when it is drawn again.
    let waits = match f.nodes.kind(at) {
        AstKind::ArrowFunctionExpression(a) => a.r#async,
        AstKind::Function(x) => x.r#async && !x.generator,
        _ => false,
    };
    if !waits && is_function_name(name) {
        return Vec::new();
    }
    if let AstKind::ArrowFunctionExpression(a) = f.nodes.kind(at)
        && let Some(e) = a.body.as_expression()
    {
        me.given(e, e.span(), &[], &mut all);
    }
    for n in f.nodes.iter() {
        let AstKind::ReturnStatement(r) = n.kind() else { continue };
        if around(f, n.id()) != Some(at) {
            continue;
        }
        gives |= r.argument.is_some();
        let Some(why) = me.why(n.id()) else { continue };
        match &r.argument {
            Some(e) => me.given(e, r.span, &why, &mut all),
            None => all.extend(why_or_end(&why, me.f.line(r.span.start)).into_iter().map(|w| (No::Undefined, w))),
        }
    }
    let mut out: Vec<Answer> = Vec::new();
    for (no, reason) in all {
        // One that returns nothing anywhere gives no answer.
        if no == No::Undefined && !gives {
            continue;
        }
        match out.iter_mut().find(|a| a.no == no) {
            Some(a) if a.reasons.contains(&reason) => {}
            Some(a) => a.reasons.push(reason),
            None => out.push(Answer { no, reasons: vec![reason] }),
        }
    }
    out.retain(|a| a.reasons.iter().any(|r| r.failed) && a.reasons.iter().any(|r| !r.failed));
    out.iter_mut().for_each(|a| a.reasons.sort_by_key(|r| r.line));
    out
}

/// Whether it holds, and the text.
type Cond = (bool, String);

fn why_or_end(why: &[Cond], line: u32) -> Vec<Reason> {
    if why.is_empty() {
        return vec![Reason { line, failed: false, when: "otherwise".into() }];
    }
    why.iter().map(|(failed, when)| Reason { line, failed: *failed, when: when.clone() }).collect()
}

impl<'a, 'b> Function<'a, 'b, '_> {
    fn say(&self, e: &Expression) -> String {
        short(self.text, e.without_parentheses().span())
    }

    /// Why the code at `n` runs: failures, or the nearest condition around it. None when a condition asks for a certain
    /// error: what that one means is not known.
    fn why(&self, n: NodeId) -> Option<Vec<Cond>> {
        let nodes = self.f.nodes;
        let mut near: Option<String> = None;
        let mut tests: Vec<Span> = Vec::new();
        let mut child = n;
        for a in nodes.ancestor_ids(n) {
            if a == self.at {
                break;
            }
            let span = nodes.kind(child).span();
            match nodes.kind(a) {
                AstKind::CatchClause(c) => {
                    let error = c.param.as_ref().map(|p| p.pattern.get_binding_identifiers()).unwrap_or_default();
                    let asked = |id: &&BindingIdentifier| self.f.refs(id.symbol_id()).iter().any(|&r| tests.iter().any(|t| t.contains_inclusive(nodes.kind(r).span())));
                    if error.iter().any(asked) {
                        return None;
                    }
                    let AstKind::TryStatement(t) = nodes.parent_kind(a) else { return None };
                    return Some(vec![(true, self.what_fails(t.block.span))]);
                }
                AstKind::IfStatement(s) if s.test.span() != span => {
                    let holds = s.consequent.span() == span;
                    tests.push(s.test.span());
                    // `if (error || !row)`: each side is a reason of its own.
                    let mut parts = Vec::new();
                    sides(&s.test, holds, &mut parts);
                    let mut all: Vec<Cond> = Vec::new();
                    for (e, yes) in parts {
                        match self.always(e) {
                            Some(x) if x == yes => all.push(self.error_of(e)?),
                            Some(_) => {}
                            None if self.reads_error(e) => return None,
                            None => all.push((false, self.when(e, yes))),
                        }
                    }
                    if all.iter().any(|c| c.0) {
                        return Some(all);
                    }
                    near = near.or_else(|| Some(all.into_iter().map(|c| c.1).collect::<Vec<_>>().join(" or ")).filter(|t| !t.is_empty()));
                }
                AstKind::SwitchCase(c) => {
                    near = near.or_else(|| Some(c.test.as_ref().map_or("when no case fits".into(), |t| format!("in the case {}", self.say(t)))));
                }
                _ => {}
            }
            child = a;
        }
        Some(near.map(|n| (false, n)).into_iter().collect())
    }

    /// Whether a condition holds after a failure. An `ok` or a `success` of its own is an answer: `if (!ok)`.
    fn always(&self, e: &Expression) -> Option<bool> {
        if is_answer(e) { None } else { always(e, self.errors) }
    }

    fn reads_error(&self, e: &Expression) -> bool {
        !is_answer(e) && reads_error(e, self.errors)
    }

    fn when(&self, e: &Expression, holds: bool) -> String {
        format!("{} {}", if holds { "when" } else { "unless" }, self.say(e))
    }

    /// The ways in which an expression gives a "no".
    fn given(&self, e: &Expression<'a>, at: Span, why: &[Cond], out: &mut Vec<(No, Reason)>) {
        self.split(e, self.f.line(at.start), why, DEPTH, out);
    }

    fn split(&self, e: &Expression<'a>, line: u32, why: &[Cond], depth: u8, out: &mut Vec<(No, Reason)>) {
        // After a failure, all that it gives says so.
        let failed = why.iter().any(|w| w.0);
        let mut add = |no: No, when: String| {
            if failed {
                out.extend(why_or_end(why, line).into_iter().map(|r| (no, r)));
            } else {
                out.push((no, Reason { line, failed: false, when }));
            }
        };
        let plain = || why.first().map_or("otherwise".to_string(), |w| w.1.clone());
        match e.get_inner_expression() {
            Expression::BooleanLiteral(b) => if !b.value { add(No::False, plain()) },
            Expression::NullLiteral(_) => add(No::Null, plain()),
            Expression::Identifier(i) if i.name == "undefined" => add(No::Undefined, plain()),
            Expression::AwaitExpression(a) => self.split(&a.argument, line, why, depth, out),
            Expression::ConditionalExpression(c) => {
                for (side, holds) in [(&c.consequent, true), (&c.alternate, false)] {
                    let own = match self.always(&c.test) {
                        _ if failed => why.to_vec(),
                        Some(x) if x == holds => match self.error_of(&c.test) {
                            Some(w) => vec![w],
                            None => continue,
                        },
                        Some(_) => why.to_vec(),
                        None if self.reads_error(&c.test) => continue,
                        None => vec![(false, self.when(&c.test, holds))],
                    };
                    self.split(side, line, &own, depth, out);
                }
            }
            Expression::LogicalExpression(l) => match l.operator {
                LogicalOperator::And => {
                    for side in [&l.left, &l.right] {
                        if is_test(side) {
                            self.split(side, line, why, depth, out);
                        }
                    }
                }
                _ => {
                    let own = if failed { why.to_vec() } else { vec![(false, format!("without {}", self.say(&l.left)))] };
                    self.split(&l.right, line, &own, depth, out);
                }
            },
            Expression::Identifier(i) => {
                let Some(left) = depth.checked_sub(1) else { return };
                let Some(sym) = self.f.scoping.get_reference(i.reference_id()).symbol_id() else { return };
                if let AstKind::VariableDeclarator(d) = self.f.nodes.kind(self.f.scoping.symbol_declaration(sym))
                    && !self.f.scoping.symbol_is_mutated(sym)
                    && d.id.get_binding_identifier().is_some()
                    && let Some(init) = d.init.as_ref().filter(|e| is_test(e))
                {
                    self.split(init, line, why, left, out);
                }
            }
            e if is_test(e) => match self.always(e) {
                // `return !error`
                Some(false) if !failed => out.extend(self.error_of(e).map(|(failed, when)| (No::False, Reason { line, failed, when }))),
                None if !failed && self.reads_error(e) => {}
                _ => add(No::False, format!("unless {}", self.say(e))),
            },
            _ => {}
        }
    }

    /// The failure that a condition reads: `when saving to orders failed`. Not one when something was only judged
    /// (`validate(text).error`), and None when it is not known what the error is of.
    fn error_of(&self, e: &Expression) -> Option<Cond> {
        let span = e.span();
        let nodes = self.f.nodes;
        for n in nodes.iter().filter(|n| span.contains_inclusive(n.span())) {
            let AstKind::IdentifierReference(i) = n.kind() else { continue };
            let Some(sym) = self.f.scoping.get_reference(i.reference_id()).symbol_id() else { continue };
            // `{ data, error }`
            let at = self.f.scoping.symbol_declaration(sym);
            let made = std::iter::once(at).chain(nodes.ancestor_ids(at)).take_while(|&a| !is_function(nodes.kind(a))).find_map(|a| match nodes.kind(a) {
                AstKind::VariableDeclarator(d) => Some(d.init.as_ref()),
                _ => None,
            });
            if let Some(what) = made.flatten().and_then(|e| called(e)) {
                // `.ok` of something that asks nobody may be an answer too.
                let low = what.to_ascii_lowercase();
                if judges(&what) || self.say(e).contains(".ok") && !["request", "fetch", "http", "api", "get", "post", "res"].iter().any(|w| low.contains(w)) {
                    return Some((false, self.when(e, self.always(e) != Some(false))));
                }
                return Some((true, format!("when {what} failed")));
            }
        }
        None
    }

    /// What may fail in a block: the calls that it waits for, or else its first calls.
    fn what_fails(&self, block: Span) -> String {
        let nodes = self.f.nodes;
        let mut waits: Vec<String> = Vec::new();
        for n in nodes.iter().filter(|n| block.contains_inclusive(n.span())) {
            if let AstKind::AwaitExpression(a) = n.kind()
                && around(self.f, n.id()) == Some(self.at)
                && let Some(w) = called(&a.argument)
                && !waits.contains(&w)
            {
                waits.push(w);
            }
        }
        match waits.as_slice() {
            [] => "when something failed".into(),
            [one] => format!("when {one} failed"),
            [a, b] => format!("when {a} or {b} failed"),
            [a, b, ..] => format!("when {a}, {b} or a later step failed"),
        }
    }
}

/// The parts of a condition of which each is enough for it: `a` and `b` of `a || b` when it holds, and of `a && b` when
/// it does not.
fn sides<'a, 'b>(e: &'b Expression<'a>, holds: bool, out: &mut Vec<(&'b Expression<'a>, bool)>) {
    match e.get_inner_expression() {
        Expression::LogicalExpression(l) if l.operator == (if holds { LogicalOperator::Or } else { LogicalOperator::And }) => {
            sides(&l.left, holds, out);
            sides(&l.right, holds, out);
        }
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot && matches!(u.argument.get_inner_expression(), Expression::LogicalExpression(_)) => sides(&u.argument, !holds, out),
        _ => out.push((e, holds)),
    }
}

/// `ok`, `!limit.success`, `success === false`
fn is_answer(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::UnaryExpression(u) => is_answer(&u.argument),
        Expression::BinaryExpression(b) => is_answer(&b.left),
        Expression::Identifier(i) => matches!(i.name.as_str(), "ok" | "success"),
        Expression::StaticMemberExpression(m) => m.property.name == "success",
        _ => false,
    }
}

/// Whether a name says that a function only looks at what it is given, or judges it: its error is a "no".
fn judges(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["valid", "parse", "check", "verify"].iter().any(|w| n.contains(w))
}

/// Whether an expression is true or false: `a === b`, `!a`, `ids.includes(id)`.
fn is_test(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::BooleanLiteral(_) => true,
        Expression::UnaryExpression(u) => u.operator == UnaryOperator::LogicalNot,
        Expression::BinaryExpression(b) => b.operator.is_equality() || b.operator.is_compare() || matches!(b.operator, BinaryOperator::In | BinaryOperator::Instanceof),
        Expression::LogicalExpression(l) => l.operator != LogicalOperator::Coalesce && is_test(&l.left) && is_test(&l.right),
        Expression::CallExpression(c) => match c.callee.get_inner_expression() {
            Expression::Identifier(i) => i.name == "Boolean",
            Expression::StaticMemberExpression(m) => matches!(m.property.name.as_str(), "has" | "includes" | "some" | "every" | "startsWith" | "endsWith"),
            _ => false,
        },
        _ => false,
    }
}

/// A call in words: `readAgreed`, `reading orders`, `saving to orders`, `the request`. None for what is no call.
fn called(e: &Expression) -> Option<String> {
    let c = match e.get_inner_expression() {
        Expression::AwaitExpression(a) => return called(&a.argument),
        Expression::CallExpression(c) => c,
        _ => return None,
    };
    let names = call_names(c);
    let has = |n: &str| names.iter().any(|x| x == n);
    if let Some(t) = table(c) {
        let saves = ["insert", "update", "upsert", "delete"].iter().any(|v| has(v));
        return Some(format!("{} {t}", if saves { "saving to" } else { "reading" }));
    }
    match how(c) {
        Some(How::Rpc(n) | How::Invoke(n)) if !n.is_empty() => return Some(n),
        _ => {}
    }
    let root = names.first()?.as_str();
    if matches!(root, "fetch" | "axios" | "ky") {
        return Some("the request".into());
    }
    let last = names.iter().rev().find(|n| !matches!(n.as_str(), "then" | "catch" | "finally" | "json"))?;
    // `prisma.order.findFirst`, `JSON.parse`: the last name alone says too little.
    let short = ["get", "find", "parse", "load", "read", "fetch"].iter().any(|v| last == v) || last.starts_with("find");
    Some(if short && names.len() > 1 { format!("{}.{last}", names[names.len() - 2]) } else { last.clone() })
}

/// `orders` of `db.from('orders').select()`.
fn table(c: &CallExpression) -> Option<String> {
    let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() else { return None };
    if m.property.name == "from" && !matches!(&m.object, Expression::Identifier(o) if o.name.starts_with(char::is_uppercase)) {
        return c.arguments.first().and_then(|a| a.as_expression()).and_then(static_string);
    }
    match m.object.get_inner_expression() {
        Expression::CallExpression(c) => table(c),
        _ => None,
    }
}

/// The names that other files import a declaration by.
pub fn exports(path: &str, text: &str, name: &str) -> Vec<String> {
    with_file(path, text, |f| exported(f, name)).unwrap_or_default()
}

/// Every "no" that a function can give, whatever the reason, each with the first line that gives it.
pub type Kinds = BTreeMap<No, u32>;

/// In the order of `names`. None for one that the file does not have, or that is no function.
pub fn kinds(path: &str, text: &str, names: &[&str]) -> Vec<Option<Kinds>> {
    let all = with_file(path, text, |f| {
        // What failed does not matter here.
        let errors = HashSet::default();
        names.iter().map(|n| f.function_of(n).map(|(_, at)| Function { f, text, at, errors: &errors }.kinds())).collect()
    });
    all.unwrap_or_else(|| names.iter().map(|_| None).collect())
}

/// The "no" kinds of a type: `boolean | null`, `Promise<boolean>`.
fn of_type(t: &TSType, out: &mut Vec<No>) {
    match t {
        TSType::TSBooleanKeyword(_) => out.push(No::False),
        TSType::TSNullKeyword(_) => out.push(No::Null),
        TSType::TSUndefinedKeyword(_) => out.push(No::Undefined),
        TSType::TSLiteralType(l) if matches!(&l.literal, TSLiteral::BooleanLiteral(b) if !b.value) => out.push(No::False),
        TSType::TSUnionType(u) => u.types.iter().for_each(|t| of_type(t, out)),
        TSType::TSParenthesizedType(p) => of_type(&p.type_annotation, out),
        TSType::TSTypeReference(r) if matches!(&r.type_name, TSTypeName::IdentifierReference(n) if n.name == "Promise") => {
            r.type_arguments.iter().flat_map(|a| &a.params).for_each(|t| of_type(t, out));
        }
        _ => {}
    }
}

impl<'a, 'b> Function<'a, 'b, '_> {
    fn kinds(&self) -> Kinds {
        let nodes = self.f.nodes;
        let told = match nodes.kind(self.at) {
            AstKind::Function(x) => x.return_type.as_ref(),
            AstKind::ArrowFunctionExpression(x) => x.return_type.as_ref(),
            _ => None,
        };
        let (mut found, mut gives) = (Vec::new(), false);
        if let AstKind::ArrowFunctionExpression(a) = nodes.kind(self.at)
            && let Some(e) = a.body.as_expression()
        {
            self.gives(e, self.f.line(e.span().start), &mut found);
        }
        for n in nodes.iter() {
            let AstKind::ReturnStatement(r) = n.kind() else { continue };
            if around(self.f, n.id()) != Some(self.at) {
                continue;
            }
            let line = self.f.line(r.span.start);
            match &r.argument {
                Some(e) => {
                    gives = true;
                    self.gives(e, line, &mut found);
                }
                None => found.push((No::Undefined, line)),
            }
        }
        if !gives {
            found.retain(|f| f.0 != No::Undefined);
        }
        let mut given: BTreeMap<No, u32> = BTreeMap::new();
        for (no, line) in found {
            let at = given.entry(no).or_insert(line);
            *at = line.min(*at);
        }
        // A type is all that the callers know of, and TypeScript holds the code to it.
        let Some(t) = told else { return given };
        let mut nos = Vec::new();
        of_type(&t.type_annotation, &mut nos);
        nos.into_iter().map(|n| (n, given.get(&n).copied().unwrap_or(self.f.line(t.span.start)))).collect()
    }

    /// The same as `given`, and what a variable or a state was set to.
    fn gives(&self, e: &Expression<'a>, line: u32, out: &mut Vec<(No, u32)>) {
        let mut all = Vec::new();
        self.split(e, line, &[], DEPTH, &mut all);
        out.extend(all.into_iter().map(|(no, r)| (no, r.line)));
        let Expression::Identifier(i) = e.get_inner_expression() else { return };
        let Some(sym) = self.f.scoping.get_reference(i.reference_id()).symbol_id() else { return };
        let nodes = self.f.nodes;
        let at = self.f.scoping.symbol_declaration(sym);
        let Some(AstKind::VariableDeclarator(d)) = std::iter::once(at).chain(nodes.ancestor_ids(at)).map(|a| nodes.kind(a)).find(|k| matches!(k, AstKind::VariableDeclarator(_) | AstKind::FormalParameter(_))) else { return };
        let mut add = |e: &Expression<'a>| {
            let mut all = Vec::new();
            self.split(e, self.f.line(e.span().start), &[], DEPTH, &mut all);
            out.extend(all.into_iter().map(|(no, r)| (no, r.line)));
        };
        match &d.id {
            // `let agreed = null; ... agreed = false`
            BindingPattern::BindingIdentifier(_) if self.f.scoping.symbol_is_mutated(sym) => {
                d.init.iter().for_each(&mut add);
                for r in self.f.scoping.get_resolved_references(sym).filter(|r| r.is_write()) {
                    if let AstKind::AssignmentExpression(a) = nodes.parent_kind(r.node_id()) {
                        add(&a.right);
                    }
                }
            }
            // `const [agreed, setAgreed] = useState<boolean | null>()`
            BindingPattern::ArrayPattern(p) => {
                let Some(Expression::CallExpression(c)) = d.init.as_ref().map(|e| e.get_inner_expression()) else { return };
                let is = |i: usize| p.elements.get(i).and_then(|e| e.as_binding_pattern()).and_then(identifier);
                if c.callee_name() != Some("useState") || is(0) != Some(sym) {
                    return;
                }
                c.arguments.first().and_then(|a| a.as_expression()).into_iter().for_each(&mut add);
                for r in is(1).map(|s| self.f.refs(s)).unwrap_or_default() {
                    if let AstKind::CallExpression(c) = nodes.parent_kind(r)
                        && c.callee.span() == nodes.kind(r).span()
                        && let Some(e) = c.arguments.first().and_then(|a| a.as_expression())
                    {
                        add(e);
                    }
                }
                let first = self.f.line(c.span.start);
                if c.arguments.is_empty() {
                    out.push((No::Undefined, first));
                }
                let mut nos = Vec::new();
                c.type_arguments.iter().flat_map(|a| &a.params).for_each(|t| of_type(t, &mut nos));
                out.extend(nos.into_iter().map(|n| (n, first)));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(text: &str) -> Vec<String> {
        let found = read("a.ts", text, &["f"]).remove(0).same;
        found.into_iter().map(|a| format!("{}: {}", a.no.word(), a.reasons.iter().map(|r| format!("{} {}{}", r.line, r.when, if r.failed { "!" } else { "" })).collect::<Vec<_>>().join("; "))).collect()
    }

    #[test]
    fn a_failure_and_a_real_no() {
        let f = |body: &str| same(&format!("export async function f(id) {{\n{body}\n}}"));
        assert_eq!(f("try { ok = await load(id) } catch { return false }\nif (!ok) return false;\nreturn true;"), ["false: 2 when load failed!; 3 when !ok"]);
        assert_eq!(f("const { data, error } = await db.from('orders').select();\nif (error || !data) return null;\nreturn data;"), ["null: 3 when reading orders failed!; 3 when !data"]);
        assert_eq!(f("const { error: bad } = await db.from('orders').insert({});\nif (bad) return;\nif (id) return;\nreturn 1;"), ["undefined: 3 when saving to orders failed!; 4 when id"]);
        assert_eq!(f("const res = await fetch(id);\nif (!res.ok) return false;\nreturn (await res.json()).on === true;"), ["false: 3 when the request failed!; 4 unless (await res.json()).on === true"]);
        assert_eq!(f("try {\nconst res = await axios.get(id);\nconst done = res.status === 200;\nreturn done;\n} catch { return false }"), ["false: 5 unless res.status === 200; 6 when the request failed!"]);
        assert_eq!(f("try { a = await one(); b = await two(); } catch (e) { log(e); return null }\nreturn a ? b : null;"), ["null: 2 when one or two failed!; 3 unless a"]);
        assert_eq!(f("try { a = await one() } catch (e) { return null }\nreturn a ?? null;"), ["null: 2 when one failed!; 3 without a"]);
    }

    #[test]
    fn each_reason_has_its_own_answer() {
        let f = |body: &str| same(&format!("export const f = async (id) => {{\n{body}\n}}"));
        let none: Vec<String> = Vec::new();
        for body in [
            "try { ok = await load(id) } catch { return null }\nif (!ok) return false;\nreturn true;",
            "try { ok = await load(id) } catch (e) { throw e }\nif (!ok) return false;\nreturn true;",
            // Two failures are one reason: it is not known.
            "try { res = await load(id) } catch { return false }\nconst { error } = await db.from('a').insert({});\nif (error) return false;\nreturn true;",
            // A certain error says what it means.
            "try { a = await load(id) } catch (e) { if (e.code === 'P2025') return null; throw e }\nif (!a) return null;\nreturn a;",
            // What was asked said no, twice.
            "const ok = await allowed();\nif (!ok) return false;\nconst { success } = await limit(id);\nif (!success) return false;\nreturn true;",
            "const { error } = await validate(id);\nif (error) return null;\nif (!id.on) return null;\nreturn id;",
            // A text that does not fit is no failure.
            "const p = schema.safeParse(await text());\nif (!p.success) return null;\nif (!p.data.id) return null;\nreturn p.data;",
            // Nothing is given back at all.
            "try { await save(id) } catch { return }\nif (!id) return;\nawait go();",
            "const go = () => { try { await x() } catch { return false } };\nif (!id) return false;\nreturn true;",
        ] {
            assert_eq!(f(body), none, "{body}");
        }
        assert_eq!(same("export function f(t) { try { return JSON.parse(t) } catch { return null } }"), none);
    }
}
