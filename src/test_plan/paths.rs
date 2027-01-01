//! The ways through one declaration that a test can take, read from its source: each condition with both outcomes, the
//! cases of a `switch`, a loop with nothing in it, a caught error, a default that fills in. And its form, which decides
//! the lowest level that can take them: a plain function can be called, a component or a hook has to be drawn.
//! What the outcome should be is not in the source: a wrong condition reads as well as a right one.

use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType, Span};

use super::by_position::{self, ByPosition};
use super::callbacks::{self, Call};

/// First and last line, 1-based.
pub type Lines = (u32, u32);
/// A line from 1 and a column from 0 in UTF-16 units, as coverage reports count.
pub type Pos = (u32, u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// It holds JSX.
    Component,
    /// It calls hooks and holds no JSX.
    Hook,
    /// A function, a class, or an object or store that holds functions.
    Code,
    /// Nothing in it runs on its own: a constant, a style.
    Value,
    /// A database object, defined in a migration. Its paths are not read.
    Sql,
    /// A JSON file: it has no paths.
    Data,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    If,
    Ternary,
    And,
    Or,
    Fallback,
    Switch,
    Loop,
    Catch,
    Default,
    /// An order comparison in no condition: `return a.at > b.at`.
    Compare,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::If => "if",
            Kind::Ternary => "ternary",
            Kind::And => "and",
            Kind::Or => "or",
            Kind::Fallback => "fallback",
            Kind::Switch => "switch",
            Kind::Loop => "loop",
            Kind::Catch => "catch",
            Kind::Default => "default",
            Kind::Compare => "compare",
        }
    }
}

/// An order comparison: a value on each side of it and one right on it can differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    pub left: String,
    pub op: &'static str,
    pub right: String,
}

#[derive(Clone)]
pub struct PathPoint {
    pub kind: Kind,
    /// As written, on one line.
    pub text: String,
    pub line: u32,
    /// The operands, when `&&`, `||` or `??` joins several.
    pub parts: Vec<String>,
    /// For a `switch`: its cases as written.
    pub cases: Vec<String>,
    pub bounds: Vec<Bound>,
    /// For an `if` or a `catch`: how its block leaves, `returns`, `throws`, `continues` or `breaks`.
    pub ends: Option<&'static str>,
    /// What it returns there, as written. None for a `return` alone.
    pub gives: Option<String>,
    /// A changed line is in it, or in the code it decides on and in no nearer path. None without a diff.
    pub changed: Option<bool>,
    /// Where the statement or expression starts, where its condition does, and the first statement of a loop's or a
    /// `catch`'s block: how a coverage report knows them.
    pub at: Pos,
    pub test_at: Pos,
    pub inner: Option<Pos>,
    /// For a `switch`: the place of `default` among the cases.
    pub default_at: Option<usize>,
    /// With a coverage report that knows it: what the tests took.
    pub taken: Option<super::coverage::Taken>,
    /// The condition, then all it decides on.
    test: Span,
    whole: Span,
}

pub struct Shape {
    pub form: Form,
    pub paths: Vec<PathPoint>,
    pub by_position: Vec<ByPosition>,
    /// The calls in it that hand a function to another one.
    pub calls: Vec<Call>,
    /// When it is a function: which of its parameters it calls.
    pub runs: Vec<usize>,
}

/// One declaration, or one part of it, to read.
pub struct Want<'a> {
    pub ranges: &'a [Lines],
    /// The changed lines of the file, when they are known. `Some(None)`: all of them.
    pub touched: Option<Option<&'a [u32]>>,
}

/// Longest text of a condition kept, and of a returned value.
const MAX: usize = 120;
const MAX_GIVEN: usize = 60;

fn one_line(text: &str, s: Span, max: usize) -> String {
    let t = text[s.start as usize..s.end as usize].split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max { t } else { t.chars().take(max - 1).chain(['…']).collect() }
}

/// The operands `op` joins, in order.
fn operands<'a, 'b>(e: &'b Expression<'a>, op: LogicalOperator, out: &mut Vec<&'b Expression<'a>>) {
    match e.without_parentheses() {
        Expression::LogicalExpression(l) if l.operator == op => {
            operands(&l.left, op, out);
            operands(&l.right, op, out);
        }
        e => out.push(e),
    }
}

/// Whether an operand is a test or a plain value itself (`i < n`), not what the test decides on (`<Badge/>`, `save()`).
fn plain(e: &Expression) -> bool {
    match e.without_parentheses() {
        Expression::BinaryExpression(_) | Expression::Identifier(_) | Expression::StaticMemberExpression(_) | Expression::ComputedMemberExpression(_) => true,
        Expression::LogicalExpression(l) => plain(&l.left) && plain(&l.right),
        Expression::UnaryExpression(u) => plain(&u.argument),
        e => e.is_literal(),
    }
}

/// How a statement leaves, and the value it returns.
fn leaves(s: &Statement) -> Option<(&'static str, Option<Span>)> {
    match s {
        Statement::ReturnStatement(r) => Some(("returns", r.argument.as_ref().map(|e| e.without_parentheses().span()))),
        Statement::ThrowStatement(_) => Some(("throws", None)),
        Statement::ContinueStatement(_) => Some(("continues", None)),
        Statement::BreakStatement(_) => Some(("breaks", None)),
        Statement::BlockStatement(b) => b.body.last().and_then(leaves),
        _ => None,
    }
}

fn is_hook_call(c: &CallExpression) -> bool {
    let name = match c.callee.get_inner_expression() {
        Expression::Identifier(i) => i.name.as_str(),
        Expression::StaticMemberExpression(m) => m.property.name.as_str(),
        _ => return false,
    };
    name.strip_prefix("use").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// Reads the declarations of one file, in the order of `wants`. None when the file does not parse.
pub fn read(path: &str, text: &str, wants: &[Want]) -> Option<Vec<Shape>> {
    let alloc = Allocator::default();
    let st = SourceType::from_path(Path::new(path)).unwrap_or_default();
    let ret = Parser::new(&alloc, text, st).parse();
    if ret.fatal_error {
        return None;
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let starts: Vec<u32> = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let line = |pos: u32| starts.partition_point(|&s| s <= pos) as u32;
    let pos = |at: u32| -> Pos {
        let l = line(at);
        (l, text[starts[l as usize - 1] as usize..at as usize].encode_utf16().count() as u32)
    };
    let say = |s: Span| one_line(text, s, MAX);
    let mut out: Vec<(Shape, bool, bool, bool)> =
        wants.iter().map(|_| (Shape { form: Form::Value, paths: Vec::new(), by_position: Vec::new(), calls: Vec::new(), runs: Vec::new() }, false, false, false)).collect();
    let mut compares: Vec<Vec<(Span, Bound)>> = wants.iter().map(|_| Vec::new()).collect();
    for node in sem.nodes().iter() {
        let kind = node.kind();
        let span = kind.span();
        let at = line(span.start);
        let point = |kind, shown: Span, test: Span, whole: Span| PathPoint {
            kind,
            text: say(shown),
            line: line(shown.start),
            parts: Vec::new(),
            cases: Vec::new(),
            bounds: Vec::new(),
            ends: None,
            gives: None,
            changed: None,
            at: pos(whole.start),
            test_at: pos(test.start),
            inner: None,
            default_at: None,
            taken: None,
            test,
            whole,
        };
        let on = |kind, e: &Expression, whole| {
            let mut p = point(kind, e.span(), e.span(), whole);
            p.test_at = pos(e.without_parentheses().span().start);
            if let Expression::LogicalExpression(l) = e.without_parentheses() {
                let mut ops = Vec::new();
                operands(e, l.operator, &mut ops);
                p.parts = ops.iter().map(|o| say(o.span())).collect();
            }
            p
        };
        let end = |p: &mut PathPoint, last: Option<(&'static str, Option<Span>)>| {
            p.ends = last.map(|l| l.0);
            p.gives = last.and_then(|l| l.1).map(|s| one_line(text, s, MAX_GIVEN));
        };
        let repeat = |test: Span, whole: Span, body: &Statement| {
            let mut p = point(Kind::Loop, test, test, whole);
            let first = match body {
                Statement::BlockStatement(b) => b.body.first().map(|s| s.span()),
                s => Some(s.span()),
            };
            p.inner = first.map(|s| pos(s.start));
            p
        };
        let filled = |shown: Span| Some(point(Kind::Default, shown, shown, shown));
        let found: Option<PathPoint> = match kind {
            AstKind::IfStatement(s) => {
                let mut p = on(Kind::If, &s.test, s.span);
                end(&mut p, leaves(&s.consequent));
                Some(p)
            }
            AstKind::ConditionalExpression(c) => Some(on(Kind::Ternary, &c.test, c.span)),
            AstKind::LogicalExpression(l) => {
                let kind = match l.operator {
                    LogicalOperator::And => Kind::And,
                    LogicalOperator::Or => Kind::Or,
                    LogicalOperator::Coalesce => Kind::Fallback,
                };
                let shown = if l.operator == LogicalOperator::Coalesce || plain(&l.right) { l.span } else { l.left.span() };
                let mut p = point(kind, shown, shown, l.span);
                let mut ops = Vec::new();
                operands(&l.left, l.operator, &mut ops);
                if shown == l.span {
                    operands(&l.right, l.operator, &mut ops);
                }
                if ops.len() > 1 {
                    p.parts = ops.iter().map(|o| say(o.span())).collect();
                }
                Some(p)
            }
            AstKind::SwitchStatement(s) => {
                let mut p = point(Kind::Switch, s.discriminant.span(), s.discriminant.span(), s.span);
                p.cases = s.cases.iter().filter_map(|c| c.test.as_ref()).map(|t| say(t.span())).collect();
                p.default_at = s.cases.iter().position(|c| c.test.is_none());
                Some(p)
            }
            AstKind::ForStatement(s) => s.test.as_ref().map(|t| repeat(t.span(), s.span, &s.body)),
            AstKind::ForOfStatement(s) => Some(repeat(s.right.span(), s.span, &s.body)),
            AstKind::ForInStatement(s) => Some(repeat(s.right.span(), s.span, &s.body)),
            AstKind::WhileStatement(s) => Some(repeat(s.test.span(), s.span, &s.body)),
            AstKind::DoWhileStatement(s) => Some(repeat(s.test.span(), s.span, &s.body)),
            AstKind::TryStatement(s) => s.handler.as_ref().map(|h| {
                // The first statement of the block says what may fail.
                let first = s.block.body.first().map_or(s.block.span, |b| b.span());
                let mut p = point(Kind::Catch, first, Span::new(s.span.start, s.span.start + 3), h.span);
                p.line = line(h.span.start);
                p.at = pos(s.span.start);
                p.inner = h.body.body.first().map(|b| pos(b.span().start));
                end(&mut p, h.body.body.last().and_then(leaves));
                p
            }),
            AstKind::FormalParameter(f) => f.initializer.as_ref().and_then(|_| filled(Span::new(f.pattern.span().start, f.span.end))),
            AstKind::AssignmentPattern(a) => filled(a.span),
            _ => None,
        };
        let bound = match kind {
            AstKind::BinaryExpression(b) if b.operator.is_compare() => Some(Bound { left: say(b.left.span()), op: b.operator.as_str(), right: say(b.right.span()) }),
            _ => None,
        };
        let jsx = matches!(kind, AstKind::JSXElement(_) | AstKind::JSXFragment(_));
        let hook = matches!(kind, AstKind::CallExpression(c) if is_hook_call(c));
        let func = matches!(kind, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) | AstKind::Class(_));
        if found.is_none() && bound.is_none() && !jsx && !hook && !func {
            continue;
        }
        // A line belongs to the last declaration that starts before it, so one want takes it.
        let Some(i) = wants.iter().position(|w| w.ranges.iter().any(|&(a, b)| a <= at && at <= b)) else { continue };
        let (shape, has_jsx, has_hook, has_func) = &mut out[i];
        if func && !*has_func {
            shape.runs = callbacks::runs(&sem, node.id());
        }
        *has_jsx |= jsx;
        *has_hook |= hook;
        *has_func |= func;
        shape.paths.extend(found);
        compares[i].extend(bound.map(|b| (span, b)));
    }
    let holds = |at: u32| wants.iter().position(|w| w.ranges.iter().any(|&(a, b)| a <= at && at <= b));
    let changed = |i: usize, s: Span| {
        let whole = line(s.start)..=line(s.end.saturating_sub(1));
        wants[i].touched.map(|t| t.is_none_or(|t| t.iter().any(|l| whole.contains(l))))
    };
    for c in callbacks::given(&sem) {
        let at = line(c.span.start);
        let Some(i) = holds(at) else { continue };
        out[i].0.calls.push(Call { name: c.name, line: at, places: c.places, changed: changed(i, c.span) });
    }
    for f in by_position::find(&sem) {
        let at = line(f.list.start);
        let Some(i) = holds(at) else { continue };
        let changed = changed(i, f.whole);
        out[i].0.by_position.push(ByPosition { list: say(f.list), with: say(f.with), line: at, has_id: f.has_id, changed });
    }
    let shapes = out.into_iter().zip(compares).zip(wants).map(|(((mut s, jsx, hook, func), compares), w)| {
        s.form = match (jsx, hook, func) {
            (true, _, _) => Form::Component,
            (_, true, true) => Form::Hook,
            (_, _, true) => Form::Code,
            _ => Form::Value,
        };
        // A condition inside another one's test is a part of it: `if (a && b)` is one point, not two.
        let tests: Vec<(Kind, Span)> = s.paths.iter().map(|p| (p.kind, p.test)).collect();
        let mut i = 0;
        s.paths.retain(|p| {
            i += 1;
            !tests.iter().enumerate().any(|(j, (kind, test))| j + 1 != i && *kind != Kind::Default && test.contains_inclusive(p.whole))
        });
        for (span, b) in compares {
            let near = s.paths.iter_mut().filter(|p| p.test.contains_inclusive(span)).min_by_key(|p| p.test.size());
            match near {
                Some(p) if p.kind == Kind::Loop => {}
                Some(p) => p.bounds.push(b),
                None => s.paths.push(PathPoint {
                    kind: Kind::Compare,
                    text: say(span),
                    line: line(span.start),
                    parts: Vec::new(),
                    cases: Vec::new(),
                            bounds: vec![b],
                    ends: None,
                    gives: None,
                    changed: None,
                    at: pos(span.start),
                    test_at: pos(span.start),
                    inner: None,
                    default_at: None,
                    taken: None,
                    test: span,
                    whole: span,
                }),
            }
        }
        s.paths.sort_by_key(|p| (p.line, p.test.start));
        if let Some(touched) = w.touched {
            let on = |s: Span, l: u32| (line(s.start)..=line(s.end.saturating_sub(1))).contains(&l);
            let mut hit = vec![touched.is_none(); s.paths.len()];
            for &l in touched.unwrap_or_default() {
                let near = (0..s.paths.len()).filter(|&i| on(s.paths[i].whole, l)).min_by_key(|&i| s.paths[i].whole.size());
                for i in (0..s.paths.len()).filter(|&i| on(s.paths[i].test, l)).chain(near) {
                    hit[i] = true;
                }
            }
            s.paths.iter_mut().zip(hit).for_each(|(p, h)| p.changed = Some(h));
        }
        s
    });
    Some(shapes.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(text: &str, touched: Option<&[u32]>) -> Shape {
        let ranges = [(1, text.lines().count() as u32)];
        read("a.tsx", text, &[Want { ranges: &ranges, touched: touched.map(Some) }]).unwrap().remove(0)
    }

    fn points(text: &str) -> Vec<(&'static str, u32, String)> {
        shape(text, None).paths.into_iter().map(|p| (p.kind.word(), p.line, p.text)).collect()
    }

    #[test]
    fn a_condition_is_one_point_with_its_parts_and_bounds() {
        let s = shape("export function move(items, to) {\n  if (to < 0 || (to >= items.length)) return items;\n  return to;\n}", None);
        assert_eq!(s.form, Form::Code);
        assert_eq!(s.paths.len(), 1);
        let p = &s.paths[0];
        assert_eq!((p.kind, p.line, p.ends), (Kind::If, 2, Some("returns")));
        assert_eq!(p.parts, ["to < 0", "to >= items.length"]);
        let b: Vec<(&str, &str, &str)> = p.bounds.iter().map(|b| (b.left.as_str(), b.op, b.right.as_str())).collect();
        assert_eq!(b, [("to", "<", "0"), ("to", ">=", "items.length")]);
    }

    #[test]
    fn every_kind() {
        let got = points(
            "function f(a, n = 1, { b = 2 } = {}) {\n  const x = a ?? 'none';\n  for (const i of a) {}\n  switch (n) { case 1: break; case 2: break }\n  try { load(a) } catch { return null }\n  const ok = n > 1 && a.on;\n  return a ? n : a.at > b.at;\n}",
        );
        let want = [
            ("default", 1, "n = 1"),
            ("default", 1, "{ b = 2 } = {}"),
            ("default", 1, "b = 2"),
            ("fallback", 2, "a ?? 'none'"),
            ("loop", 3, "a"),
            ("switch", 4, "n"),
            ("catch", 5, "load(a)"),
            ("and", 6, "n > 1 && a.on"),
            ("ternary", 7, "a"),
            ("compare", 7, "a.at > b.at"),
        ];
        assert_eq!(got, want.map(|(k, l, t)| (k, l, t.to_string())));
    }

    #[test]
    fn how_a_block_leaves() {
        let text = "function f(a) {\n  if (a.x) return;\n  if (a.y) { go(); return (\n    false\n  ); }\n  if (a.z) throw a;\n  try { go() } catch { return null }\n  try { go() } catch (e) { log(e) }\n  if (a.w) return 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';\n}";
        let got: Vec<_> = shape(text, None).paths.into_iter().map(|p| (p.ends, p.gives)).collect();
        let long = format!("'{}…", "a".repeat(58));
        let want = [(Some("returns"), None), (Some("returns"), Some("false")), (Some("throws"), None), (Some("returns"), Some("null")), (None, None), (Some("returns"), Some(long.as_str()))];
        assert_eq!(got, want.map(|(e, g)| (e, g.map(String::from))));
    }

    #[test]
    fn nested_elements_keep_their_own_conditions() {
        let text = "const A = ({ open, x }) => (\n  <V>\n    {open && x && (\n      <V>{x.on && <B />}</V>\n    )}\n  </V>\n);";
        assert_eq!(points(text), [("and", 3, "open && x".to_string()), ("and", 4, "x.on".to_string())]);
        assert_eq!(shape(text, None).form, Form::Component);
    }

    #[test]
    fn forms() {
        assert_eq!(shape("const useA = () => useState(0)[0]", None).form, Form::Hook);
        assert_eq!(shape("const useBag = create((set) => ({ add: () => set({}) }))", None).form, Form::Code);
        assert_eq!(shape("const LIMIT = 5", None).form, Form::Value);
    }

    #[test]
    fn changed_lines_pick_the_nearest_condition() {
        let text = "function f(a) {\n  if (a.x) {\n    if (a.y) {\n      go();\n    }\n    stop();\n  }\n  return a ? 1 : 2;\n}";
        let at = |l: u32| shape(text, Some(&[l])).paths.iter().map(|p| p.changed.unwrap()).collect::<Vec<_>>();
        assert_eq!(at(4), [false, true, false]);
        assert_eq!(at(6), [true, false, false]);
        assert_eq!(at(8), [false, false, true]);
        assert_eq!(at(9), [false, false, false]);
    }
}
