//! A download that asks for page after page and keeps nothing until the last one: when it breaks off, the next try starts
//! from the first page. Read from the source, by name inside one function: the place starts from a constant, the loop
//! moves it on, and the pages go into a list of the function. Anything in the loop that may keep a page or the place, or
//! a failure that ends the loop as if it were the last page, and it says nothing.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_span::Span;

use super::after::{names_in, names_set};
use super::read::{callee, fails, gives_error, reads_error};
use crate::test_plan::saves::{How, how};

type Names = HashSet<String>;

pub struct Download {
    /// Where the loop starts and ends, as positions in the text.
    pub at: Span,
    /// Where the pages are first used once all are there.
    pub kept: u32,
    /// Functions called in the loop: one of them may keep the page.
    pub calls: Vec<String>,
}

/// How a variable starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    /// `0`, `null`, `''`, or nothing.
    Constant,
    /// `[]`, `{}`, `new Map()`.
    Empty,
    Other,
}

fn start(e: Option<&Expression>) -> Start {
    let Some(e) = e.map(|e| e.get_inner_expression()) else { return Start::Constant };
    match e {
        Expression::ArrayExpression(a) if a.elements.is_empty() => Start::Empty,
        Expression::ObjectExpression(o) if o.properties.is_empty() => Start::Empty,
        Expression::NewExpression(n) if n.arguments.is_empty() && matches!(&n.callee, Expression::Identifier(i) if matches!(i.name.as_str(), "Map" | "Set" | "Array")) => Start::Empty,
        Expression::Identifier(i) if i.name == "undefined" => Start::Constant,
        e if e.is_literal() => Start::Constant,
        _ => Start::Other,
    }
}

fn meets(a: &Names, b: &Names) -> bool {
    a.iter().any(|n| b.contains(n))
}

/// The call an expression waits for, or makes: `save(x)` in `await save(x)` and `void save(x)`.
fn call<'a, 'b>(e: &'b Expression<'a>) -> Option<&'b CallExpression<'a>> {
    match e.get_inner_expression() {
        Expression::AwaitExpression(a) => call(&a.argument),
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::Void => call(&u.argument),
        Expression::CallExpression(c) => Some(c),
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::CallExpression(c) => Some(c),
            _ => None,
        },
        _ => None,
    }
}

/// The names that `e` reads, without the ones it only counts: `all.length`.
fn values(e: &Expression) -> Names {
    #[derive(Default)]
    struct Values(Names);
    impl<'a> Visit<'a> for Values {
        fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
            self.0.insert(it.name.to_string());
        }
        fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
            if !matches!(it.property.name.as_str(), "length" | "size") {
                walk::walk_static_member_expression(self, it);
            }
        }
    }
    let mut v = Values::default();
    v.visit_expression(e);
    v.0
}

/// What is known of the variables of a function before its loops are read.
#[derive(Default)]
struct Body {
    declared: HashMap<String, (Start, u32)>,
    /// Where each name is set again.
    set: Vec<(String, u32)>,
    /// Where each name is read as a whole, and the names that get the value: `sorted` for `const sorted = all.sort()`.
    used: Vec<(String, u32, Names)>,
    into: Names,
}

impl<'a> Visit<'a> for Body {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        let names: Names = it.id.get_binding_identifiers().iter().map(|b| b.name.to_string()).collect();
        let start = if it.id.get_binding_identifier().is_some() { start(it.init.as_ref()) } else { Start::Other };
        for n in &names {
            // Two with one name: not known which one is meant.
            self.declared.entry(n.clone()).and_modify(|d| d.0 = Start::Other).or_insert((start, it.span.start));
        }
        let waits = it.init.as_ref().is_some_and(|e| matches!(e.get_inner_expression(), Expression::AwaitExpression(_)));
        let outer = std::mem::replace(&mut self.into, if waits { Names::default() } else { names });
        walk::walk_variable_declarator(self, it);
        self.into = outer;
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        self.set.extend(names_set(&it.left).into_iter().map(|n| (n, it.span.start)));
        walk::walk_assignment_expression(self, it);
    }

    fn visit_update_expression(&mut self, it: &UpdateExpression<'a>) {
        if let SimpleAssignmentTarget::AssignmentTargetIdentifier(i) = &it.argument {
            self.set.push((i.name.to_string(), it.span.start));
        }
    }

    fn visit_expression_statement(&mut self, it: &ExpressionStatement<'a>) {
        // `all.sort()` and `console.log(all)` do not use the pages yet.
        if call(&it.expression).is_some_and(|c| logs(c) || orders(c)) {
            return;
        }
        walk::walk_expression_statement(self, it);
    }

    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        if !matches!(it.property.name.as_str(), "length" | "size") {
            walk::walk_static_member_expression(self, it);
        }
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        self.used.push((it.name.to_string(), it.span.start, self.into.clone()));
    }
}

fn logs(c: &CallExpression) -> bool {
    callee(c).first().is_some_and(|n| matches!(n.as_str(), "console" | "log" | "logger"))
}

fn orders(c: &CallExpression) -> bool {
    let names = callee(c);
    names.len() == 2 && matches!(names[1].as_str(), "sort" | "reverse")
}

/// The first place after `from` where the pages in `all` are used.
fn first_use(body: &Body, all: &Names, from: u32) -> Option<u32> {
    let mut names = all.clone();
    for (n, at, into) in body.used.iter().filter(|u| u.1 >= from) {
        if names.contains(n) {
            if into.is_empty() {
                return Some(*at);
            }
            names.extend(into.iter().cloned());
        }
    }
    None
}

/// What one loop does, by name.
struct Loop<'e> {
    errors: &'e Names,
    /// `to` for `const to = from + 999`: the names in its value, and whether it waits for something.
    values: Vec<(String, Names, bool)>,
    declared: Names,
    /// What is waited for: the names in it, and in the arguments of its call, and whether it gives its error back.
    waits: Vec<(Names, Names, bool)>,
    /// `all.push(...rows)`: the list, and what goes in.
    collects: Vec<(String, Names)>,
    /// Calls whose result nobody uses, which may keep their arguments. None: one without arguments.
    loose: Vec<Option<Names>>,
    /// What `return` gives, with its position.
    returns: Vec<(Names, u32)>,
    calls: Vec<String>,
    /// Names in the tests that end it.
    ends: Names,
    /// `i < ids.length`: the list it goes through.
    counts: Names,
    /// It looks at an error, and leaves.
    checked: bool,
    /// Something in it may keep a page, or hide a failure.
    unclear: bool,
    failing: bool,
}

/// Whether an expression makes a longer list: `all.concat(rows)`, `[...all, ...rows]`, `{ ...all, [id]: r }`.
fn adds(e: &Expression) -> bool {
    match e.get_inner_expression() {
        Expression::ArrayExpression(_) | Expression::ObjectExpression(_) => true,
        Expression::CallExpression(c) => callee(c).last().is_some_and(|n| n == "concat"),
        _ => false,
    }
}

/// Whether a statement always leaves the function.
fn out(s: &Statement) -> bool {
    match s {
        Statement::ReturnStatement(_) | Statement::ThrowStatement(_) => true,
        Statement::BlockStatement(b) => b.body.last().is_some_and(out),
        _ => false,
    }
}

/// Whether a statement ends the loop.
fn ends(s: &Statement) -> bool {
    match s {
        Statement::BreakStatement(_) | Statement::ReturnStatement(_) => true,
        Statement::BlockStatement(b) => b.body.last().is_some_and(ends),
        _ => false,
    }
}

impl Loop<'_> {
    fn gives(&mut self, names: impl IntoIterator<Item = String>, from: &Names, waits: bool) {
        self.values.extend(names.into_iter().map(|n| (n, from.clone(), waits)));
    }

    /// A call that stands alone.
    fn alone(&mut self, c: &CallExpression) {
        let names = callee(c);
        let args: Vec<&Expression> = c.arguments.iter().map(|a| match a {
            Argument::SpreadElement(s) => &s.argument,
            a => a.to_expression(),
        }).collect();
        if let [list, "push" | "unshift" | "set" | "add"] = names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            let what = args.iter().flat_map(|a| values(a)).collect();
            self.collects.push((list.to_string(), what));
        } else if names.last().is_some_and(|n| n == "forEach") || logs(c) {
            // Its callback is read as part of the loop.
        } else if args.is_empty() {
            if !names.last().is_some_and(|n| ["throw", "check", "assert"].iter().any(|p| n.starts_with(p))) {
                self.loose.push(None);
            }
        } else {
            self.loose.push(Some(args.iter().flat_map(|a| values(a)).collect()));
        }
    }

    fn test(&mut self, e: &Expression) {
        self.ends.extend(names_in(e));
        if let Expression::BinaryExpression(b) = e.get_inner_expression()
            && let Expression::StaticMemberExpression(m) = b.right.get_inner_expression()
            && m.property.name == "length"
        {
            self.counts.extend(names_in(&m.object));
        }
        self.visit_expression(e);
    }
}

impl<'a> Visit<'a> for Loop<'_> {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        let names: Vec<String> = it.id.get_binding_identifiers().iter().map(|b| b.name.to_string()).collect();
        self.declared.extend(names.iter().cloned());
        if let Some(e) = &it.init {
            self.gives(names, &names_in(e), waits(e));
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        let from = names_in(&it.right);
        match &it.left {
            AssignmentTarget::StaticMemberExpression(_) | AssignmentTarget::ComputedMemberExpression(_) | AssignmentTarget::PrivateFieldExpression(_) => {
                let root = match &it.left {
                    AssignmentTarget::ComputedMemberExpression(m) => m.object.get_identifier_reference().map(|i| i.name.to_string()),
                    _ => None,
                };
                // `byId[r.id] = r`. A field of something may be read elsewhere.
                match root {
                    Some(list) => self.collects.push((list, from.clone())),
                    None => self.loose.push(Some(from.clone())),
                }
            }
            left => {
                let names = names_set(left);
                // all = all.concat(rows), all = [...all, ...rows]
                if let (1, Some(n)) = (names.len(), names.iter().next().filter(|n| from.contains(*n) && adds(&it.right))) {
                    self.collects.push((n.clone(), from.iter().filter(|f| *f != n).cloned().collect()));
                }
                self.gives(names, &from, waits(&it.right));
            }
        }
        walk::walk_assignment_expression(self, it);
    }

    fn visit_update_expression(&mut self, it: &UpdateExpression<'a>) {
        if let SimpleAssignmentTarget::AssignmentTargetIdentifier(i) = &it.argument {
            self.gives([i.name.to_string()], &Names::default(), false);
        }
    }

    fn visit_expression_statement(&mut self, it: &ExpressionStatement<'a>) {
        if let Some(c) = call(&it.expression) {
            self.alone(c);
        }
        walk::walk_expression_statement(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let names = callee(it);
        let last = names.last().map(String::as_str).unwrap_or_default();
        // A failure that is caught here may count as the last page.
        self.unclear |= last == "catch" || (last == "then" && it.arguments.len() > 1);
        self.unclear |= matches!(how(it), Some(How::Database | How::Device));
        for f in it.arguments.iter().filter_map(|a| a.as_expression()) {
            if let Expression::ArrowFunctionExpression(f) = f.get_inner_expression() {
                let mut of = Names::default();
                if let Expression::StaticMemberExpression(m) = it.callee.get_inner_expression() {
                    of = names_in(&m.object);
                }
                let params: Vec<String> = f.params.items.iter().flat_map(|p| p.pattern.get_binding_identifiers()).map(|b| b.name.to_string()).collect();
                self.declared.extend(params.iter().cloned());
                self.gives(params, &of, false);
                if last == "forEach" && let Some(c) = f.body.as_expression().and_then(call) {
                    self.alone(c);
                }
            }
        }
        self.calls.extend(names.last().cloned());
        walk::walk_call_expression(self, it);
    }

    fn visit_await_expression(&mut self, it: &AwaitExpression<'a>) {
        let args = call(&it.argument).map(|c| c.arguments.iter().flat_map(|a| match a {
            Argument::SpreadElement(s) => values(&s.argument),
            a => values(a.to_expression()),
        }).collect());
        // A query that was put together before may give its error back too.
        let gives = gives_error(&it.argument) || matches!(it.argument.get_inner_expression(), Expression::Identifier(_));
        self.waits.push((names_in(&it.argument), args.unwrap_or_default(), gives));
        walk::walk_await_expression(self, it);
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        if let ForStatementLeft::VariableDeclaration(d) = &it.left {
            let names: Vec<String> = d.declarations.iter().flat_map(|d| d.id.get_binding_identifiers()).map(|b| b.name.to_string()).collect();
            self.declared.extend(names.iter().cloned());
            self.gives(names, &names_in(&it.right), false);
        }
        walk::walk_for_of_statement(self, it);
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        if ends(&it.consequent) {
            self.ends.extend(names_in(&it.test));
        }
        self.visit_expression(&it.test);
        let failure = reads_error(&it.test, self.errors);
        if failure {
            // `if (error || !rows.length) break;` ends it as the last page does.
            let leaves = out(&it.consequent) && fails(&it.test, self.errors) == Some(true);
            self.checked |= leaves;
            self.unclear |= !leaves;
        }
        let outer = std::mem::replace(&mut self.failing, failure);
        self.visit_statement(&it.consequent);
        self.failing = outer;
        if let Some(s) = &it.alternate {
            self.visit_statement(s);
        }
    }

    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        if let Some(e) = &it.argument {
            self.returns.push((values(e), if self.failing { u32::MAX } else { it.span.start }));
        }
        walk::walk_return_statement(self, it);
    }

    fn visit_try_statement(&mut self, it: &TryStatement<'a>) {
        self.unclear |= it.finalizer.is_some() || it.handler.as_ref().is_some_and(|h| !matches!(h.body.body.last(), Some(Statement::ThrowStatement(_))));
        walk::walk_try_statement(self, it);
    }

    fn visit_yield_expression(&mut self, _: &YieldExpression<'a>) {
        self.unclear = true;
    }
}

fn waits(e: &Expression) -> bool {
    struct Waits(bool);
    impl<'a> Visit<'a> for Waits {
        fn visit_await_expression(&mut self, _: &AwaitExpression<'a>) {
            self.0 = true;
        }
    }
    let mut w = Waits(false);
    w.visit_expression(e);
    w.0
}

/// A name that says that the place is one in a list of pages.
fn is_place(n: &str) -> bool {
    let n = n.to_ascii_lowercase();
    ["page", "offset", "cursor", "from", "skip", "start", "after", "token"].iter().any(|w| n.contains(w))
}

pub struct Pages<'e> {
    errors: &'e Names,
    bodies: Vec<Body>,
    /// What each `catch` and `finally` around this place reads, up to the function.
    handlers: Vec<Vec<Names>>,
    pub found: Vec<Download>,
}

/// The downloads of a file. `errors`: the names in it that hold an error.
pub fn read(program: &Program, text: &str, errors: &Names) -> Vec<Download> {
    // Most files have no such loop, and are not read again.
    let loops = text.contains("while") || text.contains("for (") || text.contains("for(") || text.contains("do {");
    if !loops || !text.contains("await") {
        return Vec::new();
    }
    let mut p = Pages { errors, bodies: Vec::new(), handlers: Vec::new(), found: Vec::new() };
    p.visit_program(program);
    p.found
}

impl Pages<'_> {
    fn read(&mut self, span: Span, body: &Statement, test: Option<&Expression>, update: Option<&Expression>) {
        let mut l = Loop {
            errors: self.errors,
            values: Vec::new(),
            declared: Names::default(),
            waits: Vec::new(),
            collects: Vec::new(),
            loose: Vec::new(),
            returns: Vec::new(),
            calls: Vec::new(),
            ends: Names::default(),
            counts: Names::default(),
            checked: false,
            unclear: false,
            failing: false,
        };
        l.visit_statement(body);
        test.into_iter().for_each(|t| l.test(t));
        update.into_iter().for_each(|u| l.visit_expression(u));
        if let Some(d) = self.download(span, l) {
            self.found.push(d);
        }
    }

    fn download(&self, span: Span, l: Loop) -> Option<Download> {
        let body = self.bodies.last()?;
        if l.unclear || l.waits.is_empty() || l.collects.is_empty() {
            return None;
        }
        // What the loop sets again and did not start itself: the place, the list, flags.
        let moved: Names = l.values.iter().map(|v| &v.0).filter(|n| !l.declared.contains(*n)).cloned().collect();
        let inside = |at: u32| span.start <= at && at < span.end;
        let starts = |n: &String, s: Start| body.declared.get(n).is_some_and(|d| d.0 == s && (d.1 < span.start || inside(d.1)));
        let lists: Names = l.collects.iter().map(|c| &c.0).filter(|n| !l.declared.contains(*n)).cloned().collect();
        // The place, with what the loop makes from it: `to` for `const to = from + 999`.
        let mut place: Names = moved.iter().filter(|n| !lists.contains(*n)).cloned().collect();
        place.extend(lists.iter().cloned());
        let given = |to: &Names, waits: bool| -> Vec<String> { l.values.iter().filter(|(n, from, w)| *w == waits && !to.contains(n) && meets(from, to)).map(|v| v.0.clone()).collect() };
        loop {
            let more: Vec<String> = given(&place, false).into_iter().filter(|n| l.declared.contains(n)).collect();
            if more.is_empty() {
                break;
            }
            place.extend(more);
        }
        // What a page holds.
        let mut pages: Names = l.values.iter().filter(|(_, from, w)| *w && meets(from, &place)).map(|v| v.0.clone()).collect();
        let asked: Vec<&(Names, Names, bool)> = l.waits.iter().filter(|w| meets(&w.0, &place) && !meets(&w.1, &pages)).collect();
        if pages.is_empty() || asked.is_empty() {
            return None;
        }
        loop {
            let more: Vec<String> = l.values.iter().filter(|(n, from, _)| !pages.contains(n) && !lists.contains(n) && meets(from, &pages)).map(|v| v.0.clone()).collect();
            if more.is_empty() {
                break;
            }
            pages.extend(more);
        }
        // The variables that decide which page it asks for: each one starts from a constant, and is set in the loop alone.
        let mut asks: Names = asked.iter().flat_map(|w| w.0.iter().cloned()).collect();
        loop {
            let more: Vec<String> = l.values.iter().filter(|(n, _, w)| !w && asks.contains(n) && l.declared.contains(n)).flat_map(|v| v.1.iter().cloned()).filter(|n| !asks.contains(n)).collect();
            if more.is_empty() {
                break;
            }
            asks.extend(more);
        }
        let places: Vec<&String> = asks.iter().filter(|n| moved.contains(*n) || lists.contains(*n)).collect();
        let again = |n: &String| body.set.iter().any(|(m, at)| m == n && !inside(*at));
        let tries = |n: &String| ["attempt", "retr", "tries"].iter().any(|w| n.to_ascii_lowercase().contains(w));
        if places.is_empty() || places.iter().any(|n| tries(n) || again(n) || !(starts(n, Start::Constant) || (lists.contains(*n) && starts(n, Start::Empty)))) {
            return None;
        }
        // `for (let i = 0; i < ids.length; i++)` goes through a list that is there already.
        let paged = places.iter().any(|n| is_place(n) || pages.contains(*n) || lists.contains(*n)) || meets(&l.ends, &pages);
        if !paged || l.counts.iter().any(|n| !pages.contains(n) && !lists.contains(n)) {
            return None;
        }
        // The pages go into lists of this function alone.
        let filled: Names = l.collects.iter().filter(|c| meets(&c.1, &pages)).map(|c| c.0.clone()).filter(|n| !l.declared.contains(n)).collect();
        if filled.is_empty() || filled.iter().any(|n| !starts(n, Start::Empty) || again(n)) || moved.iter().any(|n| !body.declared.contains_key(n)) {
            return None;
        }
        // Something else may get a page, or the place. The place itself may come from a page: `cursor = page.next`.
        let data: Names = pages.iter().filter(|n| !places.contains(n)).cloned().collect();
        let holds: Names = pages.iter().chain(&place).cloned().collect();
        if l.loose.iter().any(|c| c.as_ref().is_none_or(|args| meets(args, &holds))) || l.waits.iter().any(|w| meets(&w.1, &data) || (meets(&w.1, &filled) && !meets(&w.0, &place))) {
            return None;
        }
        // A failure leaves the function without the pages.
        if asked.iter().any(|w| w.2) && !l.checked {
            return None;
        }
        if l.returns.iter().any(|(names, at)| *at == u32::MAX && (meets(names, &filled) || meets(names, &pages))) || self.handlers.last()?.iter().any(|h| meets(h, &holds)) {
            return None;
        }
        let back = l.returns.iter().filter(|r| meets(&r.0, &filled)).map(|r| r.1).min();
        let kept = back.or_else(|| first_use(body, &filled, span.end))?;
        Some(Download { at: span, kept, calls: l.calls })
    }
}

impl<'a> Visit<'a> for Pages<'_> {
    fn visit_function_body(&mut self, it: &FunctionBody<'a>) {
        let mut b = Body::default();
        walk::walk_function_body(&mut b, it);
        self.bodies.push(b);
        self.handlers.push(Vec::new());
        walk::walk_function_body(self, it);
        self.handlers.pop();
        self.bodies.pop();
    }

    fn visit_while_statement(&mut self, it: &WhileStatement<'a>) {
        self.read(it.span, &it.body, Some(&it.test), None);
        walk::walk_while_statement(self, it);
    }

    fn visit_do_while_statement(&mut self, it: &DoWhileStatement<'a>) {
        self.read(it.span, &it.body, Some(&it.test), None);
        walk::walk_do_while_statement(self, it);
    }

    fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
        self.read(it.span, &it.body, it.test.as_ref(), it.update.as_ref());
        walk::walk_for_statement(self, it);
    }

    fn visit_try_statement(&mut self, it: &TryStatement<'a>) {
        let mut reads = Body::default();
        it.handler.iter().for_each(|h| reads.visit_block_statement(&h.body));
        it.finalizer.iter().for_each(|f| reads.visit_block_statement(f));
        let names = reads.used.into_iter().map(|u| u.0).collect();
        if let Some(h) = self.handlers.last_mut() {
            h.push(names);
        }
        self.visit_block_statement(&it.block);
        if let Some(h) = self.handlers.last_mut() {
            h.pop();
        }
        it.handler.iter().for_each(|h| self.visit_block_statement(&h.body));
        it.finalizer.iter().for_each(|f| self.visit_block_statement(f));
    }
}

#[cfg(test)]
mod tests {
    use crate::test_plan::steps::read::read;

    /// `9 until 14`: the line of each loop, and where the pages are used.
    fn found(body: &str) -> Vec<String> {
        let all = read("a.ts", &format!("async function f(shop) {{\n{body}\n}}\n"), &Default::default());
        all.iter().flat_map(|f| &f.downloads).map(|d| format!("{} until {}", d.lines.0 - 1, d.kept - 1)).collect()
    }

    const ASK: &str = "const { data, error } = await db.from('orders').select('*').range(from, from + 999);\nif (error) throw error;";

    fn loops(rest: &str) -> String {
        format!("const all = [];\nlet from = 0;\nwhile (true) {{\n{ASK}\n{rest}\nif (data.length < 1000) break;\nfrom += 1000;\n}}\nsetOrders(all);")
    }

    #[test]
    fn keeps_nothing_until_the_last_page() {
        assert_eq!(found(&loops("all.push(...data);")), ["3 until 10"]);
        for keep in ["for (const o of data) all.push(o);", "data.forEach((o) => all.push(o));", "const rows = data.map((o) => toOrder(o));\nall.push(...rows);", "all.push(...data);\nsetProgress(all.length);\nawait sleep(100);\nconsole.log(from);"] {
            assert_eq!(found(&loops(keep)).len(), 1, "{keep}");
        }
        for (text, want) in [
            // The caller gets them.
            ("let all = [];\nlet cursor = null;\ndo {\nconst page = await fetchOrders({ cursor });\nall = all.concat(page.items);\ncursor = page.next;\n} while (cursor);\nreturn all;", "3 until 8"),
            ("const byId = new Map();\nlet cursor;\ndo {\nconst res = await fetch(`/orders?cursor=${cursor}`);\nif (!res.ok) throw new Error('no');\nconst page = await res.json();\npage.items.forEach((o) => byId.set(o.id, o));\ncursor = page.next;\n} while (cursor);\nconst list = [...byId.values()];\nif (!list.length) return;\nawait db.from('copies').insert(list);", "3 until 12"),
            ("const all = [];\nfor (let page = 1; ; page++) {\nconst url = `/orders?page=${page}`;\nconst { items } = await api.get(url);\nall.push(...items);\nif (!items.length) return all;\n}", "2 until 6"),
            // The list says how far it is.
            ("const all = [];\nlet more = true;\nwhile (more) {\nconst rows = await fetchOrders(all.length);\nall.push(...rows);\nmore = rows.length > 0;\n}\nsetOrders(all);", "3 until 8"),
            // A catch around it that knows nothing of the pages.
            ("try {\nconst all = [];\nlet from = 0;\nwhile (from >= 0) {\nconst rows = await fetchOrders(from);\nall.push(...rows);\nfrom = rows.length ? from + 10 : -1;\n}\nsetOrders(all);\n} catch (e) {\nsetFailed(true);\n}", "4 until 9"),
        ] {
            assert_eq!(found(text), [want], "{text}");
        }
    }

    #[test]
    fn says_nothing_when_a_page_or_the_place_is_kept() {
        for keep in ["all.push(...data);\nawait saveOrders(data);", "all.push(...data);\nsetOrders([...all]);", "all.push(...data);\nawait AsyncStorage.setItem('from', String(from));", "all.push(...data);\nplace.current = from;", "all.push(...data);\nflush();", "all.push(...data);\nfor (const o of data) keep(o);", "all.push(...data);\ndata.forEach((o) => keep(o));", "all.push(...data);\nawait db.from('copies').insert(data);", "all.push(...data);\nlast = data;", "save(data);", "all.push(...data);\nyield data;"] {
            assert_eq!(found(&loops(keep)), [] as [&str; 0], "{keep}");
        }
        for (a, b) in [
            // It goes on from where it was.
            ("let from = 0;", "let from = await readPlace();"),
            ("let from = 0;", "let from = shop.from;"),
            ("let from = 0;", "let from = 0;\nif (shop) from = shop.from;"),
            ("const all = [];", "const all = [...shop.orders];"),
            ("const all = [];", "const all = shop.orders;"),
            // A failure ends it like the last page, or gives what is there.
            ("if (error) throw error;", ""),
            ("if (error) throw error;", "if (error || !data) break;"),
            ("if (error) throw error;", "if (error) return all;"),
            ("if (error) throw error;", "if (error) { setOrders(all); throw error; }"),
        ] {
            assert_eq!(found(&loops("all.push(...data);").replace(a, b)), [] as [&str; 0], "{b}");
        }
        assert_eq!(found(&loops("all.push(...data);").replace("while", "try {\nwhile").replace("setOrders(all);", "} finally {\nsetOrders(all);\n}")), [] as [&str; 0]);
    }

    #[test]
    fn other_loops_are_no_download() {
        for text in [
            "const all = [];\nfor (const id of ids) all.push(await fetchOrder(id));\nreturn all;",
            "const all = [];\nfor (let i = 0; i < ids.length; i++) {\nconst o = await fetchOrder(ids[i]);\nall.push(o);\n}\nreturn all;",
            "const all = [];\nfor (let from = 0; from < ids.length; from += 100) {\nconst o = await fetchOrders(ids.slice(from, from + 100));\nall.push(...o);\n}\nreturn all;",
            "const all = [];\nfor (let attempt = 0; attempt < 3; attempt++) {\nconst rows = await fetchOrders(attempt);\nall.push(...rows);\n}\nreturn all;",
            "const all = [];\nwhile (all.length < 3) all.push(1);\nreturn all;",
            "const all = [];\nfor (let i = 0; i < count; i++) {\nconst o = await run(i);\nif (Array.isArray(o)) all.push(...o);\n}\nreturn all;",
            "let n = 0;\nwhile (true) {\nconst rows = await fetchOrders(n);\nn++;\nif (!rows.length) break;\n}",
        ] {
            assert_eq!(found(text), [] as [&str; 0], "{text}");
        }
    }
}
