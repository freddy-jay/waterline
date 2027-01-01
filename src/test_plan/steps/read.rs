//! The saves of each function of a file in the order they run, and for each one, which others may be done by then. Read
//! from the source: both sides of a condition count, a side that returns ends there, and a callback that a call runs
//! itself (`rows.forEach((r) => ...)`) is part of the function around it.

use std::collections::BTreeMap;
use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use oxc_allocator::{Allocator, ArenaVec};
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::ScopeFlags;
use oxc_span::{GetSpan, SourceType, Span};

use super::after::{Flow, names_in, names_set};
use super::{pages, skips};
use crate::parse::static_string;
use crate::test_plan::paths::Lines;
use crate::test_plan::saves::{How, chain, how, is_sql_template, writes_sql};

/// One save as written: `update` and `orders` for `db.from('orders').update(x)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    pub how: How,
    pub verb: String,
    pub target: Option<String>,
    /// It leaves the device or the server it runs on. False for a database file next to the code.
    pub network: bool,
    /// It gives an error back and does not throw it: a Supabase query, or an answer of `fetch`.
    pub gives_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Save(Write),
    /// A call of another function, which may save.
    Call(String),
}

#[derive(Debug, Clone)]
pub struct Step {
    pub act: Act,
    pub line: u32,
    /// The steps that may be done before this one, and whether each one is on every way to it.
    pub done: BTreeMap<usize, bool>,
    /// It runs once per item of a loop.
    pub looped: bool,
    /// The steps of one `Promise.all` share a number.
    pub together: Option<u32>,
    /// So do the ones of one transaction.
    pub transaction: Option<u32>,
    /// It runs only after one of these steps failed. Before `settle`: after the last one of them that saves.
    pub handles: Option<Vec<usize>>,
    /// It is in a `catch`: any of `handles` may have failed.
    pub caught: bool,
}

pub struct Function {
    pub name: Option<String>,
    pub lines: Lines,
    /// It stands inside another function.
    pub nested: bool,
    pub steps: Vec<Step>,
    /// Which loops go on after a step failed.
    pub flow: Flow,
    /// The downloads in it that keep nothing until the last page.
    pub downloads: Vec<Download>,
    /// The items that its loops leave out when a read failed.
    pub skips: Vec<Skip>,
}

pub struct Skip {
    /// Of the loop.
    pub lines: Lines,
    pub line: u32,
    /// What is read: its first line and its last one.
    pub read: Lines,
    /// The error of the read is not looked at.
    pub unseen: bool,
}

pub struct Download {
    /// Of the loop.
    pub lines: Lines,
    /// Where the pages are first used.
    pub kept: u32,
    /// Functions called in the loop.
    pub calls: Vec<String>,
}

/// Decides which steps failed, now that it is known which of them save: the last one before the condition that does, and
/// when that one was another try, also the ones it tried again. What failed is not done.
pub fn settle(steps: &mut [Step], saves: &[bool]) {
    for i in 0..steps.len() {
        let Some(before) = steps[i].handles.take() else { continue };
        if steps[i].caught {
            steps[i].handles = Some(before);
            continue;
        }
        let Some(&last) = before.iter().rev().find(|&&b| saves[b]) else { continue };
        let tried = &steps[last];
        let mut failed = tried.handles.clone().filter(|_| !tried.caught).unwrap_or_default();
        failed.push(last);
        steps[i].done.retain(|k, _| !failed.contains(k));
        steps[i].handles = Some(failed);
    }
}

/// What is done at a point of the code. None where no way leads.
type State = Option<BTreeMap<usize, bool>>;

fn merge(a: State, b: State) -> State {
    let (mut a, b) = match (a, b) {
        (Some(a), Some(b)) => (a, b),
        (a, b) => return a.or(b),
    };
    a.iter_mut().for_each(|(k, sure)| *sure &= b.get(k).copied().unwrap_or(false));
    for k in b.into_keys() {
        a.entry(k).or_insert(false);
    }
    Some(a)
}

#[derive(Default)]
struct Frame {
    steps: Vec<Step>,
    state: State,
    /// Where `return` goes in each callback that is part of this function.
    returns: Vec<State>,
    /// Where `break` goes, and `continue`.
    breaks: Vec<State>,
    continues: Vec<State>,
    loops: usize,
    transaction: Option<u32>,
    failing: Vec<Vec<usize>>,
    catches: usize,
    flow: Flow,
}

struct Reader<'n> {
    starts: Vec<u32>,
    /// Functions of the file, and of other files that it uses.
    known: &'n HashSet<String>,
    own: HashSet<String>,
    errors: HashSet<String>,
    out: Vec<Function>,
    frame: Frame,
    depth: usize,
    /// The name the next function gets.
    name: Option<String>,
    /// Where the calls end that an `await` or a `return` waits for: they run their callback now. Others may keep it for
    /// later, as `server.on('order', async () => ...)` does.
    waited: HashSet<u32>,
    ids: u32,
}

/// Names that hold a function: `const save = async () => ...`, `const save = useCallback(...)`, methods.
#[derive(Default)]
struct Names {
    functions: HashSet<String>,
    /// `failed` for `const { error: failed } = ...`.
    errors: HashSet<String>,
}

fn is_function(e: &Expression) -> bool {
    matches!(e.get_inner_expression(), Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_))
}

fn holds_function(e: &Expression) -> bool {
    is_function(e) || matches!(e.get_inner_expression(), Expression::CallExpression(c) if c.arguments.first().and_then(|a| a.as_expression()).is_some_and(is_function) && callee(c).last().is_some_and(|n| n.starts_with("use")))
}

/// The names a call is made of: `db.from('t').insert` is `[db, from, insert]`.
pub fn callee(c: &CallExpression) -> Vec<String> {
    let mut names = Vec::new();
    chain(&c.callee, &mut names);
    names
}

impl<'a> Visit<'a> for Names {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (Some(id), Some(e)) = (it.id.get_binding_identifier(), &it.init)
            && holds_function(e)
        {
            self.functions.insert(id.name.to_string());
        }
        // const missing = error?.code === '42703';
        if let (Some(id), Some(Expression::BinaryExpression(b))) = (it.id.get_binding_identifier(), &it.init)
            && matches!(b.operator, BinaryOperator::Equality | BinaryOperator::StrictEquality)
            && !matches!(b.right, Expression::NullLiteral(_))
            && of_error(&b.left, &self.errors)
        {
            self.errors.insert(id.name.to_string());
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_function(&mut self, it: &Function_<'a>, flags: ScopeFlags) {
        self.functions.extend(it.id.as_ref().map(|i| i.name.to_string()));
        walk::walk_function(self, it, flags);
    }

    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        self.functions.extend(it.key.static_name().and_then(|n| n.as_str().map(String::from)));
        walk::walk_method_definition(self, it);
    }

    fn visit_binding_property(&mut self, it: &BindingProperty<'a>) {
        if let (true, Some(b)) = (it.key.static_name().is_some_and(|k| k == "error"), it.value.get_binding_identifier()) {
            self.errors.insert(b.name.to_string());
        }
        walk::walk_binding_property(self, it);
    }
}

/// `Function` of the syntax tree: here the name is taken.
type Function_<'a> = oxc_ast::ast::Function<'a>;

/// The names that hold an error in a file: `failed` for `const { error: failed } = ...`.
pub fn errors_in(program: &Program) -> HashSet<String> {
    let mut own = Names::default();
    own.visit_program(program);
    own.errors
}

/// `known`: functions of other files that this one may call.
pub fn read(path: &str, text: &str, known: &HashSet<String>) -> Vec<Function> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Vec::new();
    }
    let mut own = Names::default();
    own.visit_program(&ret.program);
    let starts = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let mut r = Reader { starts, known, own: own.functions, errors: own.errors, out: Vec::new(), frame: Frame::default(), depth: 0, name: None, waited: HashSet::default(), ids: 0 };
    r.visit_program(&ret.program);
    r.out.sort_by_key(|f| (f.lines.0, std::cmp::Reverse(f.lines.1)));
    for d in pages::read(&ret.program, text, &r.errors) {
        let d = Download { lines: (r.line(d.at.start), r.line(d.at.end)), kept: r.line(d.kept), calls: d.calls };
        let around = r.out.iter_mut().filter(|f| f.lines.0 <= d.lines.0 && d.lines.1 <= f.lines.1);
        if let Some(f) = around.min_by_key(|f| f.lines.1 - f.lines.0) {
            f.downloads.push(d);
        }
    }
    for s in skips::read(&ret.program, text, &r.errors) {
        let s = Skip { lines: (r.line(s.of.start), r.line(s.of.end)), line: r.line(s.at), read: (r.line(s.read.start), r.line(s.read.end)), unseen: s.unseen };
        let around = r.out.iter_mut().filter(|f| f.lines.0 <= s.lines.0 && s.lines.1 <= f.lines.1);
        if let Some(f) = around.min_by_key(|f| f.lines.1 - f.lines.0) {
            f.skips.push(s);
        }
    }
    r.out
}

/// The verb and table of an SQL text that writes.
fn sql(text: &str) -> (String, Option<String>) {
    let words: Vec<&str> = text.split(|c: char| c.is_whitespace() || c == '(').filter(|w| !w.is_empty()).collect();
    let verb = words.first().map_or(String::new(), |w| w.to_ascii_lowercase());
    let skip = |w: &&&str| !matches!(w.to_ascii_lowercase().as_str(), "into" | "from" | "or" | "replace" | "ignore" | "only");
    let table = words.iter().skip(1).find(skip).map(|w| w.trim_matches(|c| matches!(c, '"' | '`' | ';')).to_string());
    (verb, table.filter(|t| t.starts_with(|c: char| c.is_alphabetic() || c == '_')))
}

/// The start of an SQL text: `begin`, `commit`, `insert into orders`.
fn sql_text(c: &CallExpression) -> Option<String> {
    match c.arguments.first()?.as_expression()?.get_inner_expression() {
        Expression::TemplateLiteral(t) => t.quasis.first().map(|q| q.value.raw.to_string()),
        e => static_string(e),
    }
}

/// A name or text an argument gives: `'orders'`, `orders`, `schema.orders`, the start of `` `/orders/${id}` ``.
fn said(e: &Expression) -> Option<String> {
    match e.get_inner_expression() {
        Expression::Identifier(i) => Some(i.name.to_string()),
        Expression::StaticMemberExpression(m) => Some(m.property.name.to_string()),
        Expression::TemplateLiteral(t) if !t.expressions.is_empty() => t.quasis.first().map(|q| q.value.raw.to_string()).filter(|q| !q.is_empty()).map(|q| format!("{q}…")),
        e => static_string(e),
    }
}

/// The first argument of the call to `name` in a chain: `orders` for `db.from('orders').update(x)`.
fn arg_of(e: &Expression, name: &str) -> Option<String> {
    match e.get_inner_expression() {
        Expression::CallExpression(c) => {
            if let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression()
                && m.property.name == name
            {
                return c.arguments.first()?.as_expression().and_then(said);
            }
            arg_of(&c.callee, name)
        }
        Expression::StaticMemberExpression(m) => arg_of(&m.object, name),
        Expression::AwaitExpression(a) => arg_of(&a.argument, name),
        _ => None,
    }
}

fn method(c: &CallExpression) -> Option<String> {
    let objects = c.arguments.iter().filter_map(|a| match a.as_expression()?.get_inner_expression() {
        Expression::ObjectExpression(o) => Some(o),
        _ => None,
    });
    let mut props = objects.flat_map(|o| &o.properties);
    props.find_map(|p| match p {
        ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|n| n == "method") => static_string(&p.value).map(|m| m.to_ascii_uppercase()),
        _ => None,
    })
}

/// What a call that saves does: `upsert`, `POST`, or the name of the database function.
pub fn call_verb(c: &CallExpression, how: How) -> String {
    let w = write(c, how, &callee(c));
    if w.verb == "call" { w.target.unwrap_or(w.verb) } else { w.verb }
}

/// The same with what it is done to: `delete orders`.
pub fn call_said(c: &CallExpression, how: How) -> String {
    let w = write(c, how, &callee(c));
    match w.target {
        Some(t) if w.verb == "call" => t,
        Some(t) => format!("{} {t}", w.verb),
        None => w.verb,
    }
}

fn write(c: &CallExpression, how: How, names: &[String]) -> Write {
    let last = names.last().map(String::as_str).unwrap_or_default();
    let first = c.arguments.first().and_then(|a| a.as_expression()).and_then(said);
    let mut network = true;
    let (verb, target) = match &how {
        How::Rpc(n) | How::Invoke(n) => ("call".to_string(), (!n.is_empty()).then(|| n.clone())),
        How::Device => {
            network = false;
            (last.to_string(), first)
        }
        How::Send => match (names.iter().any(|n| n == "storage"), method(c)) {
            (true, _) => (last.to_string(), arg_of(&c.callee, "from")),
            (_, Some(m)) => (m, first),
            _ => (last.to_ascii_uppercase(), first),
        },
        How::Database => match sql_text(c).filter(|t| writes_sql(t)) {
            Some(t) => {
                network = !["run", "exec"].iter().any(|p| last.starts_with(p)) && last != "executeSql";
                sql(&t)
            }
            None => {
                let verb = last.trim_end_matches("Many").to_string();
                let table = arg_of(&c.callee, "from").or_else(|| match names {
                    // prisma.order.create(...)
                    [.., model, _] if names.len() > 2 && model != "db" && model != "prisma" => Some(model.clone()),
                    _ => first.filter(|_| names.len() > 1),
                });
                (verb, table)
            }
        },
    };
    let gives_error = names == ["fetch"] || ["from", "rpc", "functions"].iter().any(|n| names.iter().any(|x| x == n));
    Write { how, verb, target, network, gives_error }
}

fn names_error(n: &str) -> bool {
    let n = n.to_ascii_lowercase();
    n.ends_with("error") || n.ends_with("err") || n == "failed"
}

/// Whether an expression reads an error: `error`, `error?.code`, `paid.error.message`, `isTimeout(error)`.
fn of_error(e: &Expression, errors: &HashSet<String>) -> bool {
    let member = |m: &StaticMemberExpression| names_error(&m.property.name) || of_error(&m.object, errors);
    let call = |c: &CallExpression| of_error(&c.callee, errors) || c.arguments.iter().filter_map(|a| a.as_expression()).any(|a| of_error(a, errors));
    match e.get_inner_expression() {
        Expression::Identifier(i) => errors.contains(i.name.as_str()) || names_error(&i.name),
        Expression::StaticMemberExpression(m) => member(m),
        Expression::CallExpression(c) => call(c),
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::StaticMemberExpression(m) => member(m),
            ChainElement::CallExpression(c) => call(c),
            _ => false,
        },
        _ => false,
    }
}

/// Whether a condition holds after a failure: `error`, `!res.ok`, `error?.code === '23505'`, `isTimeout(error)`.
/// `Some(false)`: when it does not hold.
pub(super) fn fails(e: &Expression, errors: &HashSet<String>) -> Option<bool> {
    let word = |n: &str| if names_error(n) { Some(true) } else { matches!(n, "ok" | "success").then_some(false) };
    match e.get_inner_expression() {
        Expression::Identifier(i) if errors.contains(i.name.as_str()) => Some(true),
        Expression::Identifier(i) => word(&i.name),
        Expression::StaticMemberExpression(m) => word(&m.property.name).or_else(|| of_error(&m.object, errors).then_some(true)),
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::StaticMemberExpression(m) => word(&m.property.name).or_else(|| of_error(&m.object, errors).then_some(true)),
            _ => of_error(e, errors).then_some(true),
        },
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => fails(&u.argument, errors).map(|f| !f),
        Expression::BinaryExpression(b) if matches!(b.right.get_inner_expression(), Expression::NullLiteral(_)) || matches!(b.right.get_inner_expression(), Expression::Identifier(i) if i.name == "undefined") => {
            let is = fails(&b.left, errors)?;
            match b.operator {
                BinaryOperator::Inequality | BinaryOperator::StrictInequality => Some(is),
                BinaryOperator::Equality | BinaryOperator::StrictEquality => Some(!is),
                _ => None,
            }
        }
        // A certain error. Any other one, or none, says nothing.
        Expression::BinaryExpression(b) if of_error(&b.left, errors) || of_error(&b.right, errors) => match b.operator {
            BinaryOperator::Equality | BinaryOperator::StrictEquality => Some(true),
            BinaryOperator::Inequality | BinaryOperator::StrictInequality => Some(false),
            _ => None,
        },
        Expression::CallExpression(_) => of_error(e, errors).then_some(true),
        // `if (error || !data)`, `if (error && error.code !== '1')`: a failure either way.
        Expression::LogicalExpression(l) => fails(&l.left, errors).or_else(|| fails(&l.right, errors)).filter(|f| *f),
        _ => None,
    }
}

/// The call an `await` or a `return` waits for.
fn waited(e: &Expression) -> Option<u32> {
    matches!(e.get_inner_expression(), Expression::CallExpression(_)).then(|| e.get_inner_expression().span().end)
}

/// What a condition gives after every failure: `true` for `error || !data`, `false` for `!error && latest === m`. None
/// when it depends on the failure or on something else: `!error || known.has(error.code)`, `error?.code !== '23505'`.
pub fn always(e: &Expression, errors: &HashSet<String>) -> Option<bool> {
    match e.get_inner_expression() {
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => always(&u.argument, errors).map(|a| !a),
        Expression::LogicalExpression(l) => {
            let (left, right) = (always(&l.left, errors), always(&l.right, errors));
            // The value that one side alone decides.
            let one = l.operator != LogicalOperator::And;
            if left == Some(one) || right == Some(one) { Some(one) } else { left.and(right) }
        }
        Expression::BinaryExpression(b) => {
            always(&b.left, errors)?;
            let null = matches!(b.right.get_inner_expression(), Expression::NullLiteral(_)) || matches!(b.right.get_inner_expression(), Expression::Identifier(i) if i.name == "undefined");
            if null { fails(e, errors) } else { None }
        }
        Expression::StaticMemberExpression(m) if !tells(&m.property.name) => None,
        Expression::ChainExpression(c) if !matches!(&c.expression, ChainElement::StaticMemberExpression(m) if tells(&m.property.name)) => None,
        Expression::CallExpression(_) => None,
        e => fails(e, errors),
    }
}

/// Whether a field is the error itself or the success, or is set in every error. `code` and `retryable` are not.
fn tells(field: &str) -> bool {
    names_error(field) || matches!(field, "ok" | "success" | "message")
}

/// Whether a condition reads an error, or a success, anywhere.
pub fn reads_error(e: &Expression, errors: &HashSet<String>) -> bool {
    struct Find<'s>(&'s HashSet<String>, bool);
    impl<'a> Visit<'a> for Find<'_> {
        fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
            self.1 |= self.0.contains(it.name.as_str()) || names_error(&it.name) || matches!(it.name.as_str(), "ok" | "success");
        }
        fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
            self.1 |= tells(&it.property.name) && it.property.name != "message";
            walk::walk_static_member_expression(self, it);
        }
    }
    let mut f = Find(errors, false);
    f.visit_expression(e);
    f.1
}

/// Whether a call gives its error back and does not throw it: a Supabase query, or an answer of `fetch`.
pub(super) fn gives_error(e: &Expression) -> bool {
    let e = match e.get_inner_expression() {
        Expression::AwaitExpression(a) => a.argument.get_inner_expression(),
        e => e,
    };
    let Expression::CallExpression(c) = e else { return false };
    let names = callee(c);
    let has = |n: &str| names.iter().any(|x| x == n);
    names == ["fetch"] || (["from", "rpc", "functions"].iter().any(|n| has(n)) && !["then", "catch", "finally", "throwOnError"].iter().any(|n| has(n)))
}

/// The body of an arrow function that is one expression.
fn gives<'a, 'b>(e: &'b Expression<'a>) -> Option<&'b Expression<'a>> {
    match e.get_inner_expression() {
        Expression::ArrowFunctionExpression(f) => f.body.as_expression(),
        _ => None,
    }
}

/// Whether a callback that runs for each item only starts its save: a failure then stops no other item.
fn only_starts(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::ArrowFunctionExpression(f) if f.r#async => true,
        Expression::FunctionExpression(f) => f.r#async,
        _ => gives(e).is_some_and(gives_error),
    }
}

fn repeats(name: &str) -> bool {
    matches!(name, "forEach" | "map" | "flatMap" | "filter" | "reduce" | "some" | "every" | "each")
}

impl Reader<'_> {
    fn line(&self, pos: u32) -> u32 {
        self.starts.partition_point(|&s| s <= pos) as u32
    }

    fn id(&mut self) -> u32 {
        self.ids += 1;
        self.ids
    }

    fn step(&mut self, pos: u32, act: Act) {
        let line = self.line(pos);
        let f = &mut self.frame;
        let Some(state) = &mut f.state else { return };
        let done = state.clone();
        state.insert(f.steps.len(), true);
        f.steps.push(Step { act, line, done, looped: f.loops > 0, together: None, transaction: f.transaction, handles: f.failing.last().cloned(), caught: f.catches > 0 });
        f.flow.step();
    }

    /// The steps whose result the code read since `from` gives: the last one, with those started together with it.
    fn result(&self, from: usize) -> Vec<usize> {
        let steps = &self.frame.steps;
        let Some(last) = steps.len().checked_sub(1).filter(|&l| l >= from) else { return Vec::new() };
        (from..=last).filter(|&i| i == last || (steps[i].together.is_some() && steps[i].together == steps[last].together)).collect()
    }

    /// The steps the value of `e` comes from, with those read since `from` in it. Empty for another call, None when
    /// nothing is known of it.
    fn origin(&self, e: &Expression, from: usize) -> Option<Vec<usize>> {
        let own = self.result(from);
        if !own.is_empty() {
            return Some(own);
        }
        let call = matches!(e.get_inner_expression(), Expression::AwaitExpression(_) | Expression::CallExpression(_));
        self.frame.flow.origin(&names_in(e)).or(call.then(Vec::new))
    }

    /// A function of its own.
    fn apart(&mut self, span: Span, name: Option<String>, body: impl FnOnce(&mut Self)) {
        let outer = std::mem::replace(&mut self.frame, Frame { state: Some(BTreeMap::new()), ..Default::default() });
        self.depth += 1;
        body(self);
        self.depth -= 1;
        let mut f = std::mem::replace(&mut self.frame, outer);
        f.flow.open_end = f.state.is_some();
        let lines = (self.line(span.start), self.line(span.end));
        self.out.push(Function { name, lines, nested: self.depth > 0, steps: f.steps, flow: f.flow, downloads: Vec::new(), skips: Vec::new() });
    }

    /// A callback that is run where it stands: its `return` ends the callback alone.
    fn inline<'a>(&mut self, e: &Expression<'a>) {
        let before = self.frame.state.clone();
        self.frame.returns.push(None);
        self.frame.flow.enter_callback();
        match e.get_inner_expression() {
            Expression::ArrowFunctionExpression(f) => walk::walk_arrow_function_expression(self, f),
            Expression::FunctionExpression(f) => walk::walk_function(self, f, ScopeFlags::Function),
            _ => {}
        }
        self.frame.flow.leave();
        let back = self.frame.returns.pop().flatten();
        let end = self.frame.state.take();
        // One that always throws ends the way here, but the code after it is still read.
        self.frame.state = merge(end, back).or(before);
    }

    /// One way of several: from the state now, back to it. Gives the state at its end.
    fn way(&mut self, body: impl FnOnce(&mut Self)) -> State {
        let before = self.frame.state.clone();
        body(self);
        std::mem::replace(&mut self.frame.state, before)
    }

    /// Code that runs only after `failed` did not work.
    fn after_failure(&mut self, failed: Vec<usize>, body: impl FnOnce(&mut Self)) {
        self.frame.failing.push(failed);
        body(self);
        self.frame.failing.pop();
    }

    /// One side of a condition, `failure` when it holds after a failure.
    fn side(&mut self, failure: bool, body: impl FnOnce(&mut Self)) -> State {
        let done: Vec<usize> = self.frame.state.iter().flat_map(|s| s.keys().copied()).filter(|_| failure).collect();
        self.way(|r| if done.is_empty() { body(r) } else { r.after_failure(done, body) })
    }

    /// `items`: it goes through items one by one, or, with `together`, starts them all. `counts` alone: a `while`.
    fn repeat(&mut self, counts: bool, items: bool, together: bool, body: impl FnOnce(&mut Self)) {
        let id = self.id();
        // A transaction around the loop takes back every item.
        self.frame.flow.enter_loop(id, items && self.frame.transaction.is_none(), together);
        self.frame.loops += usize::from(counts);
        self.frame.breaks.push(None);
        self.frame.continues.push(None);
        let before = self.frame.state.clone();
        body(self);
        let next = self.frame.continues.pop().flatten();
        let left = self.frame.breaks.pop().flatten();
        let end = self.frame.state.take();
        // A loop over nothing is left out: what it saves is taken as done after it.
        self.frame.state = merge(merge(end, next), left).or(before);
        self.frame.loops -= usize::from(counts);
        self.frame.flow.leave();
    }

    /// Whether the call is one this reader follows: a function of the file, or one it uses.
    fn follows(&self, names: &[String]) -> Option<String> {
        let last = names.last()?;
        let plain = names.len() == 1 || (names.len() == 2 && names[0] == "this");
        ((plain && self.own.contains(last)) || (names.len() <= 2 && self.known.contains(last))).then(|| last.clone())
    }

    /// Whether an expression is a call this reader follows, and nothing else.
    fn is_call(&self, e: &Expression) -> bool {
        match e.get_inner_expression() {
            Expression::AwaitExpression(a) => self.is_call(&a.argument),
            Expression::UnaryExpression(u) if u.operator == UnaryOperator::Void => self.is_call(&u.argument),
            Expression::CallExpression(c) => self.follows(&callee(c)).is_some(),
            _ => false,
        }
    }

    /// The function returns `e`, with the steps read since `from` in it.
    fn gives_back(&mut self, e: &Expression, from: usize) {
        if matches!(e.get_inner_expression(), Expression::Identifier(i) if i.name == "undefined") {
            return;
        }
        self.frame.flow.gives = true;
        let of = self.origin(e, from).unwrap_or_default();
        self.frame.flow.hands_back(&of);
    }

    fn all_at_once<'a>(&mut self, a: &ArrayExpression<'a>) {
        let from = self.frame.steps.len();
        let id = self.id();
        for e in &a.elements {
            let start = self.frame.steps.len();
            self.visit_array_expression_element(e);
            for s in &mut self.frame.steps[start..] {
                s.done.retain(|k, _| !(from..start).contains(k));
                s.together.get_or_insert(id);
            }
        }
    }
}

impl<'a> Visit<'a> for Reader<'_> {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        self.name = it.id.get_binding_identifier().filter(|_| it.init.as_ref().is_some_and(holds_function)).map(|i| i.name.to_string());
        let from = self.frame.steps.len();
        walk::walk_variable_declarator(self, it);
        self.name = None;
        if let Some(e) = &it.init {
            let of = self.origin(e, from);
            it.id.get_binding_identifiers().iter().for_each(|b| self.frame.flow.holds(&b.name, of.as_deref(), false));
        }
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        let from = self.frame.steps.len();
        walk::walk_assignment_expression(self, it);
        let of = self.origin(&it.right, from);
        names_set(&it.left).iter().for_each(|n| self.frame.flow.holds(n, of.as_deref(), true));
    }

    fn visit_expression_statement(&mut self, it: &ExpressionStatement<'a>) {
        let from = self.frame.steps.len();
        walk::walk_expression_statement(self, it);
        let last = self.frame.steps.len().wrapping_sub(1);
        if self.frame.steps.len() > from && matches!(self.frame.steps[last].act, Act::Save(_)) && gives_error(&it.expression) {
            self.frame.flow.unchecked(last);
        } else if self.frame.steps.len() > from && matches!(self.frame.steps[last].act, Act::Call(_)) && self.is_call(&it.expression) {
            self.frame.flow.dropped(last);
        }
    }

    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if is_function(&it.value) {
            self.name = it.key.static_name().and_then(|n| n.as_str().map(String::from));
        }
        walk::walk_object_property(self, it);
        self.name = None;
    }

    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        self.name = it.key.static_name().and_then(|n| n.as_str().map(String::from));
        walk::walk_method_definition(self, it);
        self.name = None;
    }

    fn visit_function(&mut self, it: &Function_<'a>, flags: ScopeFlags) {
        let name = self.name.take().or_else(|| it.id.as_ref().map(|i| i.name.to_string()));
        self.apart(it.span, name, |r| walk::walk_function(r, it, flags));
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        let name = self.name.take();
        self.apart(it.span, name, |r| {
            walk::walk_arrow_function_expression(r, it);
            if let Some(e) = it.body.as_expression() {
                r.gives_back(e, 0);
            }
        });
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        let from = self.frame.steps.len();
        self.visit_expression(&it.test);
        let fails = fails(&it.test, &self.errors);
        // The side that runs after a failure, for the loop around it: the first one, or the other. None: either of them.
        let first = always(&it.test, &self.errors);
        let of = if first.is_some() || fails.is_some() {
            self.origin(&it.test, from)
        } else if reads_error(&it.test, &self.errors) && self.result(from).is_empty() {
            self.frame.flow.origin(&names_in(&it.test))
        } else {
            None
        };
        let start = self.frame.flow.mark();
        let done: Vec<usize> = self.frame.state.iter().flat_map(|s| s.keys().copied()).collect();
        let yes = self.side(fails == Some(true), |r| r.visit_statement(&it.consequent));
        let line = self.line(it.span.start);
        if let Some(of) = of.clone().filter(|_| first == Some(true)) {
            self.frame.flow.check(of, Some(start), line, yes.is_some());
        }
        let between = self.frame.flow.mark();
        let no = self.side(fails == Some(false), |r| {
            if let Some(s) = &it.alternate {
                r.visit_statement(s);
            }
        });
        if let Some(of) = of.clone().filter(|_| first.is_none()) {
            // The side that a success never takes, when it is known.
            let failure = fails.map(|f| if f { (start, between) } else { (between, self.frame.flow.mark()) });
            self.frame.flow.either(of, start, failure, line, yes.is_some() || no.is_some());
        }
        if let Some(of) = of.filter(|_| first == Some(false)) {
            // After `if (!error) continue;` the rest of the block is what runs after the failure.
            let apart = it.alternate.is_some() || yes.is_some();
            self.frame.flow.check(of, apart.then_some(between), line, no.is_some());
        }
        // `if (!error) return;`: the rest of the block runs after a failure.
        if fails == Some(false) && yes.is_none() && !done.is_empty() {
            self.frame.failing.push(done);
        }
        self.frame.state = merge(yes, no);
    }

    fn visit_statements(&mut self, it: &ArenaVec<'a, Statement<'a>>) {
        let failing = self.frame.failing.len();
        let mut rests = Vec::new();
        for s in it {
            let known = self.frame.flow.checks();
            self.visit_statement(s);
            if matches!(s, Statement::IfStatement(_)) && let Some(c) = self.frame.flow.open_check(known) {
                rests.push((c, self.frame.flow.mark(), self.line(s.span().start)));
            }
        }
        for (check, start, line) in rests {
            self.frame.flow.rest(check, start, line, self.frame.state.is_some());
        }
        self.frame.failing.truncate(failing);
    }

    fn visit_conditional_expression(&mut self, it: &ConditionalExpression<'a>) {
        self.visit_expression(&it.test);
        let yes = self.way(|r| r.visit_expression(&it.consequent));
        let no = self.way(|r| r.visit_expression(&it.alternate));
        self.frame.state = merge(yes, no);
    }

    fn visit_logical_expression(&mut self, it: &LogicalExpression<'a>) {
        self.visit_expression(&it.left);
        let taken = self.way(|r| r.visit_expression(&it.right));
        self.frame.state = merge(taken, self.frame.state.take());
    }

    fn visit_switch_statement(&mut self, it: &SwitchStatement<'a>) {
        self.visit_expression(&it.discriminant);
        let before = self.frame.state.clone();
        self.frame.breaks.push(None);
        self.frame.flow.enter_switch();
        let mut through: State = None;
        for c in &it.cases {
            self.frame.state = merge(before.clone(), through.take());
            c.consequent.iter().for_each(|s| self.visit_statement(s));
            through = self.frame.state.take();
        }
        self.frame.flow.leave();
        let left = self.frame.breaks.pop().flatten();
        let none = if it.cases.iter().any(|c| c.test.is_none()) { None } else { before };
        self.frame.state = merge(merge(through, left), none);
    }

    fn visit_try_statement(&mut self, it: &TryStatement<'a>) {
        let before = self.frame.state.clone();
        let from = self.frame.steps.len();
        let id = self.id();
        if it.handler.is_some() {
            self.frame.flow.enter_try(id);
        }
        self.visit_block_statement(&it.block);
        if it.handler.is_some() {
            self.frame.flow.leave();
        }
        let end = self.frame.state.take();
        // Anything in the block may be done when it stops.
        let tried: Vec<usize> = (from..self.frame.steps.len()).collect();
        let stopped = before.map(|mut s| {
            s.extend(tried.iter().map(|&i| (i, false)));
            s
        });
        let mut after = end.clone();
        if let Some(h) = &it.handler {
            self.frame.state = stopped.clone();
            self.frame.catches += 1;
            let start = self.frame.flow.mark();
            self.after_failure(tried, |r| r.visit_block_statement(&h.body));
            self.frame.catches -= 1;
            let line = self.line(h.span.start);
            self.frame.flow.handler(id, start, line, self.frame.state.is_some());
            after = merge(end, self.frame.state.take());
        }
        self.frame.state = after.clone();
        if let Some(f) = &it.finalizer {
            self.frame.state = after.clone().or(stopped);
            self.visit_block_statement(f);
            if after.is_none() {
                self.frame.state = None;
            }
        }
    }

    fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
        if let Some(i) = &it.init {
            self.visit_for_statement_init(i);
        }
        // A loop that tries again saves once.
        let tries = |e: &Expression| {
            let mut names = Vec::new();
            if let Expression::BinaryExpression(b) = e.get_inner_expression() {
                chain(&b.left, &mut names);
                chain(&b.right, &mut names);
            }
            names.iter().any(|n| ["attempt", "retr", "tries"].iter().any(|w| n.to_ascii_lowercase().contains(w)))
        };
        let items = it.test.as_ref().is_some_and(|t| !tries(t));
        self.repeat(items, items, false, |r| r.visit_statement(&it.body));
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        self.visit_expression(&it.right);
        self.repeat(true, true, false, |r| r.visit_statement(&it.body));
    }

    fn visit_for_in_statement(&mut self, it: &ForInStatement<'a>) {
        self.visit_expression(&it.right);
        self.repeat(true, true, false, |r| r.visit_statement(&it.body));
    }

    fn visit_while_statement(&mut self, it: &WhileStatement<'a>) {
        self.visit_expression(&it.test);
        self.repeat(!matches!(it.test, Expression::BooleanLiteral(_)), false, false, |r| r.visit_statement(&it.body));
    }

    fn visit_do_while_statement(&mut self, it: &DoWhileStatement<'a>) {
        self.repeat(true, false, false, |r| r.visit_statement(&it.body));
        self.visit_expression(&it.test);
    }

    fn visit_await_expression(&mut self, it: &AwaitExpression<'a>) {
        self.waited.extend(waited(&it.argument));
        walk::walk_await_expression(self, it);
    }

    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        self.waited.extend(it.argument.as_ref().and_then(waited));
        let from = self.frame.steps.len();
        walk::walk_return_statement(self, it);
        if let Some(e) = it.argument.as_ref().filter(|_| self.frame.returns.is_empty()) {
            self.gives_back(e, from);
        }
        let line = self.line(it.span.start);
        self.frame.flow.returns(line);
        let state = self.frame.state.take();
        if let Some(back) = self.frame.returns.last_mut() {
            *back = merge(back.take(), state);
        }
    }

    fn visit_throw_statement(&mut self, it: &ThrowStatement<'a>) {
        walk::walk_throw_statement(self, it);
        self.frame.flow.throws();
        self.frame.state = None;
    }

    fn visit_break_statement(&mut self, it: &BreakStatement<'a>) {
        self.frame.flow.breaks(it.label.is_some());
        let state = self.frame.state.take();
        if let Some(b) = self.frame.breaks.last_mut() {
            *b = merge(b.take(), state);
        }
    }

    fn visit_continue_statement(&mut self, it: &ContinueStatement<'a>) {
        let line = self.line(it.span.start);
        self.frame.flow.continues(line, it.label.is_some());
        let state = self.frame.state.take();
        if let Some(c) = self.frame.continues.last_mut() {
            *c = merge(c.take(), state);
        }
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let names = callee(it);
        let last = names.last().map(String::as_str).unwrap_or_default();
        let args = || it.arguments.iter().filter_map(|a| a.as_expression());
        let from = self.frame.steps.len();
        // (async () => { ... })()
        if is_function(&it.callee) {
            args().for_each(|a| self.visit_expression(a));
            return self.inline(&it.callee);
        }
        self.visit_expression(&it.callee);
        let array = args().next().and_then(|a| match a.get_inner_expression() {
            Expression::ArrayExpression(a) => Some(a),
            _ => None,
        });
        if let ([p, "all" | "allSettled"], Some(a)) = (names.iter().map(String::as_str).collect::<Vec<_>>().as_slice(), array)
            && *p == "Promise"
        {
            return self.all_at_once(a);
        }
        let low = last.to_ascii_lowercase();
        let atomic = low.contains("transaction") || (last == "begin" && args().any(is_function));
        // A transaction inside another one is part of it.
        let now = atomic || matches!(last, "then" | "catch" | "finally") || self.waited.contains(&it.span.end);
        let outside = (self.frame.transaction, self.frame.loops);
        if atomic && outside.0.is_none() {
            self.frame.transaction = Some(self.id());
        }
        for (i, a) in args().enumerate() {
            if !is_function(a) {
                self.visit_expression(a);
            } else if repeats(last) {
                self.repeat(true, true, last != "reduce" && only_starts(a), |r| r.inline(a));
            } else if !now {
                self.visit_expression(a);
            } else if (last == "catch" && i == 0) || (last == "then" && i == 1) {
                // What the call before it saved, or did not.
                let (of, start) = (self.result(from), self.frame.flow.mark());
                let end = self.side(true, |r| r.inline(a));
                let line = self.line(a.span().start);
                self.frame.flow.check(of, Some(start), line, true);
                self.frame.state = merge(self.frame.state.take(), end);
            } else {
                self.inline(a);
            }
        }
        // rows.forEach(saveRow)
        if repeats(last) && let Some(Expression::Identifier(f)) = args().next().map(|a| a.get_inner_expression()) {
            if let Some(name) = self.follows(&[f.name.to_string()]) {
                self.repeat(true, true, false, |r| r.step(it.span.start, Act::Call(name)));
                if last == "forEach" && self.frame.steps.len() > from {
                    self.frame.flow.dropped(self.frame.steps.len() - 1);
                }
            }
        }
        if atomic {
            (self.frame.transaction, self.frame.loops) = outside;
            if self.frame.steps.len() > from {
                return;
            }
        }
        if last == "throwOnError" {
            for i in self.result(from) {
                if let Act::Save(w) = &mut self.frame.steps[i].act {
                    w.gives_error = false;
                }
            }
        }
        let at = it.callee.span().end.saturating_sub(1);
        if let Some(h) = how(it) {
            self.step(at, Act::Save(write(it, h, &names)));
        } else if let Some(name) = self.follows(&names) {
            self.step(at, Act::Call(name));
        } else if names.len() > 1 && let Some(t) = sql_text(it) {
            // client.query('BEGIN') ... client.query('COMMIT')
            match t.trim().trim_end_matches(';').to_ascii_lowercase().as_str() {
                "begin" | "begin transaction" | "start transaction" => self.frame.transaction = Some(self.id()),
                "commit" | "end" => self.frame.transaction = None,
                _ => {}
            }
        }
    }

    fn visit_tagged_template_expression(&mut self, it: &TaggedTemplateExpression<'a>) {
        walk::walk_tagged_template_expression(self, it);
        if let Some(q) = it.quasi.quasis.first().filter(|_| is_sql_template(&it.quasi)) {
            let (verb, target) = sql(q.value.raw.as_str());
            self.step(it.span.start, Act::Save(Write { how: How::Database, verb, target, network: true, gives_error: false }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `5 update orders after 3?`: a step, its line and what may be done before it. `?`: not on every way.
    fn steps(body: &str) -> Vec<String> {
        let known = HashSet::from_iter(["takeStock".to_string(), "isMissing".to_string()]);
        let text = format!("async function f() {{\n{body}\n}}\n");
        let all = read("a.ts", &text, &known);
        let mut f = all.into_iter().find(|f| f.name.as_deref() == Some("f")).unwrap();
        let reads: Vec<bool> = f.steps.iter().map(|s| s.act == Act::Call("isMissing".into())).collect();
        settle(&mut f.steps, &reads.iter().map(|r| !r).collect::<Vec<_>>());
        let line = |i: &usize| f.steps[*i].line - 1;
        f.steps
            .iter()
            .filter(|s| s.act != Act::Call("isMissing".into()))
            .map(|s| {
                let mut out = match &s.act {
                    Act::Save(w) => format!("{} {} {}", s.line - 1, w.verb, w.target.as_deref().unwrap_or("?")),
                    Act::Call(n) => format!("{} {n}()", s.line - 1),
                };
                let done: Vec<String> = s.done.iter().filter(|(i, _)| !reads[**i]).map(|(i, sure)| format!("{}{}", line(i), if *sure { "" } else { "?" })).collect();
                if !done.is_empty() {
                    out += &format!(" after {}", done.join(","));
                }
                if s.looped {
                    out += " looped";
                }
                if s.together.is_some() {
                    out += " together";
                }
                if s.transaction.is_some() {
                    out += " atomic";
                }
                if let Some(h) = &s.handles {
                    out += &format!(" if {} fails", h.iter().map(|i| line(i).to_string()).collect::<Vec<_>>().join(","));
                }
                out
            })
            .collect()
    }

    const A: &str = "await db.from('a').insert(x);";
    const B: &str = "await db.from('b').update(x).eq('id', 1);";

    #[test]
    fn one_after_the_other() {
        assert_eq!(steps(&format!("{A}\n{B}")), ["1 insert a", "2 update b after 1"]);
        assert_eq!(steps(&format!("const r = {A}\nif (r.error) throw r.error;\n{B}")), ["1 insert a", "3 update b after 1"]);
        assert_eq!(steps(&format!("{A}\nawait takeStock(1);\nawait other();")), ["1 insert a", "2 takeStock() after 1"]);
        assert_eq!(steps("await db.from('a').insert(x)\n.then(() => db.from('b').delete());"), ["1 insert a", "2 delete b after 1"]);
    }

    #[test]
    fn sides_of_a_condition() {
        assert_eq!(steps(&format!("if (x) {{\n{A}\n}} else {{\n{B}\n}}")), ["2 insert a", "4 update b"]);
        assert_eq!(steps(&format!("if (x) {{\n{A}\nreturn;\n}}\n{B}")), ["2 insert a", "5 update b"]);
        assert_eq!(steps(&format!("if (x)\n{A}\n{B}")), ["2 insert a", "3 update b after 2?"]);
        assert_eq!(steps(&format!("switch (x) {{\ncase 1:\n{A}\nbreak;\ndefault:\n{B}\n}}")), ["3 insert a", "6 update b"]);
        assert_eq!(steps(&format!("x &&\n{}\n{B}", A.replace("await ", ""))), ["2 insert a", "3 update b after 2?"]);
    }

    #[test]
    fn after_a_failure() {
        let undo = "await db.from('a').delete().eq('id', 1);";
        assert_eq!(
            steps(&format!("{A}\nconst {{ error }} = {B}\nif (error) {{\n{undo}\nthrow error;\n}}\nawait db.from('c').insert(x);")),
            ["1 insert a", "2 update b after 1", "4 delete a after 1 if 2 fails", "7 insert c after 1,2"]
        );
        assert_eq!(steps(&format!("{A}\nconst {{ error: e2 }} = {B}\nif (e2) {{\n{undo}\n}}")), ["1 insert a", "2 update b after 1", "4 delete a after 1 if 2 fails"]);
        assert_eq!(steps(&format!("try {{\n{A}\n{B}\n}} catch {{\n{undo}\n}}")), ["2 insert a", "3 update b after 2", "5 delete a after 2?,3? if 2,3 fails"]);
        assert_eq!(steps("await db.from('a').insert(x)\n.catch(() => db.from('b').insert(x));"), ["1 insert a", "2 insert b if 1 fails"]);
    }

    /// The second save runs only when the first one failed: it is another try, and nothing stays.
    #[test]
    fn after_a_certain_error() {
        let first = "let { error } = await db.from('a').insert(full);";
        for test in ["error?.code === '42703'", "error && error.code === '42703'", "'42703' === error.code", "isMissing(error)", "error?.message.includes('column')", "['42703'].includes(error?.code)"] {
            assert_eq!(steps(&format!("{first}\nif ({test}) ({{ error }} = {});", A.trim_end_matches(';'))), ["1 insert a", "2 insert a if 1 fails"], "{test}");
        }
        assert_eq!(steps(&format!("{first}\nconst old = error?.code === '42703';\nif (old) {A}")), ["1 insert a", "3 insert a if 1 fails"]);
        // Whichever try fails, the same code takes the first step back.
        assert_eq!(
            steps(&format!("{A}\nlet {{ error }} = {B}\nif (error?.code === '1') ({{ error }} = {b});\nif (isMissing(error)) ({{ error }} = {b});\nif (error) await db.from('a').delete();", b = B.trim_end_matches(';'))),
            ["1 insert a", "2 update b after 1", "3 update b after 1 if 2 fails", "4 update b after 1 if 2,3 fails", "5 delete a after 1 if 2,3,4 fails"]
        );
        assert_eq!(steps(&format!("{first}\nif (!error) return;\n{B}")), ["1 insert a", "3 update b if 1 fails"]);
        assert_eq!(steps(&format!("for (const r of rows) {{\n{first}\nif (!error) continue;\n{A}\n}}\n{B}")), ["2 insert a looped", "4 insert a looped if 2 fails", "6 update b after 2,4?"]);
        // Another error than this one, or none.
        assert_eq!(steps(&format!("{first}\nif (error?.code !== '42703') {{\n{B}\n}} else {{\n{A}\n}}")), ["1 insert a", "3 update b after 1", "5 insert a if 1 fails"]);
        assert_eq!(steps(&format!("{first}\nif (row.code === '1') {B}")), ["1 insert a", "2 update b after 1"]);
    }

    #[test]
    fn loops_and_groups() {
        assert_eq!(steps(&format!("for (const r of rows) {{\n{A}\n}}\n{B}")), ["2 insert a looped", "4 update b after 2"]);
        assert_eq!(steps(&format!("for (let attempt = 0; attempt < 3; attempt++) {{\n{A}\n}}")), ["2 insert a"]);
        assert_eq!(steps("await Promise.all(rows.map((r) =>\ndb.from('a').insert(r)));"), ["2 insert a looped"]);
        assert_eq!(steps("rows.forEach(takeStock);"), ["1 takeStock() looped"]);
        assert_eq!(steps(&format!("{A}\nawait Promise.all([\ndb.from('b').delete(),\ntakeStock(),\n]);")), ["1 insert a", "3 delete b after 1 together", "4 takeStock() after 1 together"]);
        assert_eq!(steps("await db.transaction(async (tx) => {\nawait tx.insert(a);\nawait tx.update(b);\n});\nawait db.insert(c);"), ["2 insert a atomic", "3 update b after 2 atomic", "5 insert c after 2,3"]);
        assert_eq!(steps("await c.query('BEGIN');\nawait c.query('insert into a values (1)');\nawait c.query('update b set x = 1');\nawait c.query('COMMIT');"), ["2 insert a atomic", "3 update b after 2 atomic"]);
        assert_eq!(steps("await prisma.$transaction([\nprisma.order.create(x),\nprisma.stock.updateMany(y),\n]);"), ["2 create order atomic", "3 update stock after 2 atomic"]);
    }

    /// Whether the loop goes on after each step failed: the line that lets it, `?` for a result nobody checks, or no.
    fn goes_on(body: &str) -> Vec<String> {
        let known = HashSet::from_iter(["takeStock".to_string()]);
        let all = read("a.ts", &format!("async function f() {{\n{body}\n}}\n"), &known);
        let f = all.into_iter().find(|f| f.name.as_deref() == Some("f")).unwrap();
        let say = |i| match f.flow.goes_on(i) {
            None => "no".to_string(),
            Some(g) if g.unchecked => "?".into(),
            Some(g) => g.line.map_or("yes".into(), |l| (l - 1).to_string()),
        };
        (0..f.steps.len()).map(say).collect()
    }

    #[test]
    fn a_loop_goes_on_after_a_failure() {
        let each = |body: &str| goes_on(&format!("for (const r of rows) {{\n{body}\n}}"));
        let first = "const { error } = await db.rpc('move', { r });";
        for (rest, want) in [
            ("if (error) continue;", "3"),
            ("if (error || !r) {\nlog(error);\ncontinue;\n}\ndone(r);", "5"),
            ("if (error) log(error);\nelse done(r);", "3"),
            ("if (!error) done(r);", "3"),
            ("if (r.last && !error) done(r);", "3"),
            ("if (!error && r.last) return;", "no"),
            ("if (!error) {\ndone(r);\n} else {\nfailed.push(r);\n}", "3"),
            ("switch (error?.code) { case '1': break; }\nif (error) continue;", "4"),
            // A failure may take either side.
            ("if (!error || known.has(error.code ?? '')) done(r);", "3"),
            ("if (known.has(error?.code ?? '')) done(r);\nelse log(r);", "3"),
            ("if (!error || known.has(error.code)) done(r);\nelse throw error;", "no"),
            ("if (!error || known.has(error.code)) continue;\nbreak;", "no"),
            ("if (!known.has(error.code)) throw error;", "no"),
            ("if (error?.code !== '1') break;", "no"),
            ("if (error) throw error;", "no"),
            ("if (error) return;", "no"),
            ("if (error) break;", "no"),
            ("if (error?.code === '1') continue;\nif (error) throw error;", "no"),
            ("if (error) log(error);\nif (stop) break;", "no"),
            ("if (!error) continue;\nthrow error;", "no"),
            // Not known what it does with the error.
            ("check(error);", "no"),
        ] {
            assert_eq!(each(&format!("{first}\n{rest}")), [want], "{rest}");
        }
        // The error of a read, and of another save.
        assert_eq!(each("await prisma.a.create(r);\nconst { error } = await db.from('b').select('*');\nif (error) continue;"), ["no"]);
        assert_eq!(each(&format!("{first}\nif (error) log(error);\nconst {{ error: e2 }} = {B}\nif (e2) throw e2;")), ["3", "no"]);
        // Nobody looks at the result. Other clients throw.
        for (call, want) in [(A, "?"), ("await fetch('/a', { method: 'POST' });", "?"), ("await db.from('a').insert(r).throwOnError();", "no"), ("await prisma.a.create(r);", "no"), ("await takeStock(r);", "no"), ("check(await db.from('a').insert(r));", "no"), ("await withLock(() => db.from('a').insert(r));", "no")] {
            assert_eq!(each(call), [want], "{call}");
        }
    }

    #[test]
    fn a_loop_goes_on_after_a_catch() {
        let each = |body: &str| goes_on(&format!("for (const r of rows) {{\n{body}\n}}"));
        assert_eq!(each("try {\nawait takeStock(r);\n} catch (e) {\nlog(e);\n}"), ["4"]);
        assert_eq!(each("try {\nconst { error } = await db.rpc('move', { r });\nif (error) throw error;\n} catch {\ncontinue;\n}"), ["6"]);
        assert_eq!(each("try {\nawait takeStock(r);\n} catch (e) {\nthrow e;\n}"), ["no"]);
        assert_eq!(each("try {\nawait takeStock(r);\n} catch (e) {\nif (old(e)) continue;\nbreak;\n}"), ["no"]);
        assert_eq!(each("let failed = false;\ntry {\nawait takeStock(r);\n} catch {\nfailed = true;\n}\nif (failed) break;"), ["no"]);
        assert_eq!(each("try {\nawait takeStock(r);\n} finally {\nlog(r);\n}"), ["no"]);
        assert_eq!(each("await takeStock(r).catch(() => {});"), ["2"]);
        assert_eq!(each("await takeStock(r).catch((e) => { throw e; });"), ["no"]);
        // Around the loop, it stops.
        assert_eq!(goes_on("try {\nfor (const r of rows) await takeStock(r);\n} catch {}"), ["no"]);
        assert_eq!(each("for (const x of r) {\nif (await takeStock(x)) break;\n}\nawait db.from('a').insert(r);"), ["no", "?"]);
    }

    #[test]
    fn items_started_together_and_loops_over_no_items() {
        assert_eq!(goes_on("await Promise.all(rows.map(async (r) => {\nawait takeStock(r);\n}));"), ["yes"]);
        assert_eq!(goes_on("await Promise.all(rows.map((r) => db.from('a').insert(r)));"), ["yes"]);
        assert_eq!(goes_on("rows.forEach((r) => { db.runSync('insert into a values (1)'); });"), ["no"]);
        // The same item again, a transaction, no loop.
        assert_eq!(goes_on(&format!("while (n < 3) {{\n{A}\n}}")), ["no"]);
        assert_eq!(goes_on(&format!("for (const r of rows) {{\nfor (let attempt = 0; attempt < 3; attempt++) {{\n{A}\n}}\n}}")), ["no"]);
        assert_eq!(goes_on("await db.transaction(async (tx) => {\nfor (const r of rows) {\ntry {\nawait tx.insert(a);\n} catch {}\n}\n});"), ["no"]);
        assert_eq!(goes_on(A), ["no"]);
    }

    #[test]
    fn callbacks_run_now_or_later() {
        assert_eq!(steps(&format!("await withLock(async () => {{\n{A}\n}});\n{B}")), ["2 insert a", "4 update b after 2"]);
        assert_eq!(steps(&format!("server.tool('add', async () => {{\n{A}\n}});\n{B}")), ["4 update b"]);
    }

    #[test]
    fn a_handler_is_a_function_of_its_own() {
        let text = "function Page() {\n  const go = async () => {\n    await fetch('/api/pay', { method: 'POST' });\n    await AsyncStorage.setItem('paid', '1');\n  };\n  useEffect(() => { db.from('a').insert(1); }, []);\n  return <Button onPress={go} />;\n}\n";
        let all = read("a.tsx", text, &HashSet::default());
        let of = |n: Option<&str>| all.iter().filter(|f| f.name.as_deref() == n).map(|f| (f.lines, f.nested, f.steps.len())).collect::<Vec<_>>();
        assert_eq!((of(Some("Page")), of(Some("go")), of(None)), (vec![((1, 8), false, 0)], vec![((2, 5), true, 2)], vec![((6, 6), true, 1)]));
        let go = &all.iter().find(|f| f.name.as_deref() == Some("go")).unwrap().steps;
        let Act::Save(w) = &go[0].act else { panic!() };
        assert_eq!((w.verb.as_str(), w.target.as_deref(), w.network), ("POST", Some("/api/pay"), true));
    }
}
