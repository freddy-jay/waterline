//! At which window widths a test can hold: `phone`, where `const phone = width < 600`, holds below 600. A visit where a
//! test the change needs cannot hold would not show the change, so the plan leaves it out.
//!
//! A test is read as a small expression over the window's width, through the constants of its declaration, named
//! numbers and hooks (`const { tablet } = useViewport()`), and worked out at one width. What cannot be read is unknown,
//! and only a test known to fail counts.

use oxc_ast::ast::*;
use waterline_core::{INIT, mask_of_name};

use super::Need;
use super::facts::{Raw, Read, media_widths, used, value};
use crate::parse::static_string;
use crate::report::Report;

/// Names and calls followed from one test at most.
const STEPS: u32 = 12;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Ex {
    Num(f64),
    Str(String),
    Bool(bool),
    Null,
    Name(String),
    Member(Box<Ex>, String),
    Object(Vec<(String, Ex)>),
    /// A call of a function by name.
    Call(String),
    /// The window's size, an object with a `width`.
    Window,
    Width,
    /// A media query's widths, all of which must match: (width, at most).
    Media(Vec<(f64, bool)>),
    Not(Box<Ex>),
    And(Box<Ex>, Box<Ex>),
    Or(Box<Ex>, Box<Ex>),
    /// Left is less than right, or equal when the flag is set.
    Less(Box<Ex>, Box<Ex>, bool),
    Equal(Box<Ex>, Box<Ex>),
    Choice(Box<Ex>, Box<Ex>, Box<Ex>),
    Unknown,
}

/// What an expression comes to. An object keeps the declaration its values are read in.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    Num(f64),
    Str(String),
    Bool(bool),
    Null,
    Window,
    Object(Vec<(String, Ex)>, u32),
}

impl Val {
    fn truthy(&self) -> bool {
        match self {
            Val::Num(n) => *n != 0.0,
            Val::Str(s) => !s.is_empty(),
            Val::Bool(b) => *b,
            Val::Null => false,
            Val::Window | Val::Object(..) => true,
        }
    }
}

impl Ex {
    pub(super) fn of(e: &Expression) -> Ex {
        let two = |a: &Expression, b: &Expression| (Box::new(Ex::of(a)), Box::new(Ex::of(b)));
        match e.without_parentheses() {
            Expression::NumericLiteral(n) => Ex::Num(n.value),
            Expression::BooleanLiteral(b) => Ex::Bool(b.value),
            Expression::NullLiteral(_) => Ex::Null,
            Expression::Identifier(i) if i.name == "innerWidth" => Ex::Width,
            Expression::Identifier(i) if i.name == "undefined" => Ex::Null,
            Expression::Identifier(i) => Ex::Name(i.name.to_string()),
            Expression::StaticMemberExpression(m) if m.property.name == "innerWidth" => Ex::Width,
            Expression::StaticMemberExpression(m) => Ex::Member(Box::new(Ex::of(&m.object)), m.property.name.to_string()),
            Expression::TSAsExpression(a) => Ex::of(&a.expression),
            Expression::TSSatisfiesExpression(a) => Ex::of(&a.expression),
            Expression::TSNonNullExpression(a) => Ex::of(&a.expression),
            Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => Ex::Not(Box::new(Ex::of(&u.argument))),
            Expression::LogicalExpression(l) => {
                let (a, b) = two(&l.left, &l.right);
                match l.operator {
                    LogicalOperator::And => Ex::And(a, b),
                    LogicalOperator::Or => Ex::Or(a, b),
                    _ => Ex::Unknown,
                }
            }
            Expression::ConditionalExpression(c) => {
                let (a, b) = two(&c.consequent, &c.alternate);
                Ex::Choice(Box::new(Ex::of(&c.test)), a, b)
            }
            Expression::BinaryExpression(b) => {
                let (l, r) = two(&b.left, &b.right);
                match b.operator {
                    BinaryOperator::LessThan => Ex::Less(l, r, false),
                    BinaryOperator::LessEqualThan => Ex::Less(l, r, true),
                    BinaryOperator::GreaterThan => Ex::Less(r, l, false),
                    BinaryOperator::GreaterEqualThan => Ex::Less(r, l, true),
                    BinaryOperator::StrictEquality => Ex::Equal(l, r),
                    BinaryOperator::StrictInequality => Ex::Not(Box::new(Ex::Equal(l, r))),
                    _ => Ex::Unknown,
                }
            }
            Expression::ObjectExpression(o) => {
                let mut out = Vec::new();
                for p in &o.properties {
                    // A spread can replace what stands before it.
                    let ObjectPropertyKind::ObjectProperty(p) = p else { return Ex::Unknown };
                    let Some(k) = p.key.static_name() else { return Ex::Unknown };
                    out.push((k.as_str().unwrap_or_default().to_string(), Ex::of(&p.value)));
                }
                Ex::Object(out)
            }
            Expression::CallExpression(c) => Ex::call(c),
            e => static_string(e).map_or(Ex::Unknown, Ex::Str),
        }
    }

    fn call(c: &CallExpression) -> Ex {
        let argument = |i: usize| c.arguments.get(i).and_then(Argument::as_expression);
        // `Dimensions.get('window')`
        if let Expression::StaticMemberExpression(m) = &c.callee {
            let known = m.property.name == "get" && matches!(&m.object, Expression::Identifier(o) if o.name == "Dimensions");
            return if known && argument(0).and_then(static_string).as_deref() == Some("window") { Ex::Window } else { Ex::Unknown };
        }
        match c.callee_name() {
            Some("useWindowDimensions" | "useWindowSize") => Ex::Window,
            Some("useMediaQuery") => argument(0).and_then(static_string).and_then(|q| media(&q)).map_or(Ex::Unknown, Ex::Media),
            // What the function in it gives.
            Some("useSyncExternalStore") => argument(1).map_or(Ex::Unknown, given),
            Some("useMemo") => argument(0).map_or(Ex::Unknown, given),
            Some(n) => Ex::Call(n.to_string()),
            None => Ex::Unknown,
        }
    }
}

/// A media query that asks for widths only: `(min-width: 600px) and (max-width: 899px)`.
fn media(q: &str) -> Option<Vec<(f64, bool)>> {
    let widths = media_widths(q);
    (!widths.is_empty() && widths.len() == q.matches('(').count() && !q.contains([',', '<', '>']) && !q.contains("not ")).then_some(widths)
}

/// What a function expression returns.
pub(super) fn given(e: &Expression) -> Ex {
    match e.without_parentheses() {
        Expression::ArrowFunctionExpression(a) => arrow(a),
        Expression::FunctionExpression(f) => f.body.as_ref().map_or(Ex::Unknown, |b| returned(&b.statements)),
        _ => Ex::Unknown,
    }
}

fn arrow(a: &ArrowFunctionExpression) -> Ex {
    match &a.body {
        ArrowFunctionBody::FunctionBody(b) => returned(&b.statements),
        body => body.as_expression().map_or(Ex::Unknown, Ex::of),
    }
}

/// What a body returns: `if (w < 600) return 'compact'; return 'regular'` is a choice of the two.
pub(super) fn returned(body: &[Statement]) -> Ex {
    let Some((first, rest)) = body.split_first() else { return Ex::Null };
    let one = |s: &Statement| match s {
        Statement::BlockStatement(b) => returned(&b.body),
        s => returned(std::slice::from_ref(s)),
    };
    match first {
        Statement::ReturnStatement(r) => r.argument.as_ref().map_or(Ex::Null, Ex::of),
        Statement::IfStatement(s) if ends(&s.consequent) => {
            let other = match &s.alternate {
                None => returned(rest),
                Some(a) if ends(a) => one(a),
                Some(_) => Ex::Unknown,
            };
            Ex::Choice(Box::new(Ex::of(&s.test)), Box::new(one(&s.consequent)), Box::new(other))
        }
        Statement::VariableDeclaration(_) | Statement::ExpressionStatement(_) | Statement::FunctionDeclaration(_) => returned(rest),
        _ => Ex::Unknown,
    }
}

/// A statement that always returns.
fn ends(s: &Statement) -> bool {
    match s {
        Statement::ReturnStatement(_) => true,
        Statement::BlockStatement(b) => b.body.last().is_some_and(ends),
        _ => false,
    }
}

/// The names a declaration or a parameter gives, each with what it holds.
pub(super) fn bound(id: &BindingPattern, init: Ex) -> Vec<(String, Ex)> {
    if let BindingPattern::BindingIdentifier(i) = id {
        return vec![(i.name.to_string(), init)];
    }
    let mut out: Vec<(String, Ex)> = id.get_binding_identifiers().iter().map(|i| (i.name.to_string(), Ex::Unknown)).collect();
    if let BindingPattern::ObjectPattern(o) = id {
        for p in &o.properties {
            if let (Some(k), BindingPattern::BindingIdentifier(v)) = (p.key.static_name(), &p.value)
                && let Some(b) = out.iter_mut().find(|b| b.0 == v.name.as_str())
            {
                b.1 = Ex::Member(Box::new(init.clone()), k.as_str().unwrap_or_default().to_string());
            }
        }
    }
    out
}

/// Works tests out at one window width, on one platform (its bit).
struct At<'r> {
    rep: &'r Report<'r>,
    read: &'r Read,
    width: f64,
    on: u8,
}

impl At<'_> {
    fn raw(&self, node: u32) -> Option<&Raw> {
        self.read.of(self.rep.built.graph.node_file[node as usize])
    }

    fn eval(&self, e: &Ex, node: u32, steps: u32) -> Option<Val> {
        let steps = steps.checked_sub(1)?;
        let val = |e: &Ex| self.eval(e, node, steps);
        let holds = |e: &Ex| val(e).map(|v| v.truthy());
        Some(match e {
            Ex::Num(n) => Val::Num(*n),
            Ex::Str(s) => Val::Str(s.clone()),
            Ex::Bool(b) => Val::Bool(*b),
            Ex::Null => Val::Null,
            Ex::Window => Val::Window,
            Ex::Width => Val::Num(self.width),
            Ex::Object(o) => Val::Object(o.clone(), node),
            Ex::Media(m) => Val::Bool(m.iter().all(|&(px, most)| if most { self.width <= px } else { self.width >= px })),
            Ex::Name(n) => return self.name(n, node, steps),
            Ex::Member(of, key) => match val(of) {
                Some(Val::Window) if key == "width" => Val::Num(self.width),
                Some(Val::Object(o, at)) => return self.eval(&o.iter().rfind(|p| p.0 == *key)?.1, at, steps),
                None if let Ex::Name(n) = &**of => Val::Num(value(self.rep, self.read, node, &format!("{n}.{key}"), self.on)?),
                _ => return None,
            },
            Ex::Call(n) => {
                let at = self.function(n, node)?;
                let given = self.raw(at)?.functions.get(&self.rep.built.graph.node_name[at as usize])?;
                return self.eval(given, at, steps);
            }
            Ex::Not(a) => Val::Bool(!holds(a)?),
            Ex::And(a, b) => match holds(a) {
                Some(false) => Val::Bool(false),
                Some(true) => return val(b),
                // One side that fails is enough.
                None if holds(b) == Some(false) => Val::Bool(false),
                None => return None,
            },
            Ex::Or(a, b) => match val(a) {
                Some(v) if v.truthy() => v,
                Some(_) => return val(b),
                None if holds(b) == Some(true) => Val::Bool(true),
                None => return None,
            },
            Ex::Less(a, b, or_equal) => match (val(a)?, val(b)?) {
                (Val::Num(a), Val::Num(b)) => Val::Bool(a < b || *or_equal && a == b),
                _ => return None,
            },
            Ex::Equal(a, b) => match (val(a)?, val(b)?) {
                (Val::Window | Val::Object(..), _) | (_, Val::Window | Val::Object(..)) => return None,
                (a, b) => Val::Bool(a == b),
            },
            Ex::Choice(test, a, b) => match holds(test) {
                Some(true) => return val(a),
                Some(false) => return val(b),
                None => {
                    let (a, b) = (val(a)?, val(b)?);
                    if a != b {
                        return None;
                    }
                    a
                }
            },
            Ex::Unknown => return None,
        })
    }

    /// A name as the declaration sees it: its own, then the file's, then a named number from elsewhere.
    fn name(&self, name: &str, node: u32, steps: u32) -> Option<Val> {
        let raw = self.raw(node)?;
        let lines = self.rep.lines_of(node);
        let mut own = raw.bindings.iter().filter(|b| b.name == name && lines.is_none_or(|(a, z)| (a..=z).contains(&b.line)));
        if let Some(b) = own.next() {
            // Two of one name: which one the test sees is not told apart.
            return if own.next().is_none() { self.eval(&b.holds, node, steps) } else { None };
        }
        if let Some(b) = raw.bindings.iter().find(|b| b.top && b.name == name) {
            return self.eval(&b.holds, node, steps);
        }
        value(self.rep, self.read, node, name, self.on).map(Val::Num)
    }

    /// The declaration of a function called by name, through the import and re-exports.
    fn function(&self, name: &str, node: u32) -> Option<u32> {
        let name = self.raw(node)?.imports.get(name).map_or(name, String::as_str);
        let mut at = node;
        for _ in 0..4 {
            at = used(self.rep, at, name, self.on)?;
            if !self.rep.built.reexports.contains(&at) {
                return Some(at);
            }
        }
        None
    }
}

/// False when one of the tests is known to fail at this window width on this platform.
pub(super) fn can_hold<'n>(rep: &Report, read: &Read, needs: impl IntoIterator<Item = &'n Need>, width: u32, platform: &str) -> bool {
    let at = At { rep, read, width: f64::from(width), on: mask_of_name(platform) };
    needs.into_iter().all(|n| {
        let Some(raw) = at.raw(n.site) else { return true };
        let Some(t) = raw.tests.iter().find(|t| t.line == n.line && t.text == n.test) else { return true };
        at.eval(&t.holds, n.site, STEPS).is_none_or(|v| v.truthy() == n.holds)
    })
}

impl Report<'_> {
    /// The lines of a declaration. None for a file's top-level code.
    fn lines_of(&self, node: u32) -> Option<(u32, u32)> {
        let g = &self.built.graph;
        let name = &g.node_name[node as usize];
        if name == INIT {
            return None;
        }
        self.built.ranges.get(self.file(g.node_file[node as usize]))?.iter().find(|r| &r.0 == name).map(|r| (r.1, r.2))
    }
}
