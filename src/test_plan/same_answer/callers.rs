//! What a file does when a function it calls gives a certain "no": the code that runs for that answer and not for a real
//! one. `if (!(await ensureAgreed())) deleteOffers()`, `if (found) return found; await create()`.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{NodeId, SymbolId};
use oxc_span::{GetSpan, Span};

use super::acts::{self, Act, Does};
use super::answers::{No, around, short};
use super::past::{Behind, Past};
use super::value::{Answer, Val};
use crate::actions::read::{File, identifier, with_file};
use crate::parse::js_text;
use crate::test_plan::paths::Lines;

/// One function whose callers are asked for.
pub struct Ask<'q> {
    /// Its name, when it is declared in this file.
    pub own: Option<&'q str>,
    /// Whether an import is this function: (specifier, imported name). For `*`, the names it has there.
    pub import: &'q (dyn Fn(&str, &str) -> Vec<String> + Sync),
    /// The "no" that it gives.
    pub no: No,
    /// What it gave before, when that one is new.
    pub olds: &'q [No],
    /// Whether a constant that a declaration here imports is empty: (the declaration, the imported name).
    pub empty: &'q (dyn Fn(&str, &str) -> bool + Sync),
}

/// One call of it.
#[derive(Debug)]
pub struct Use {
    /// Where the call starts, in bytes.
    pub at: u32,
    /// The declaration that calls it.
    pub decl: String,
    /// The line of the call.
    pub line: u32,
    /// The lines of the function that the call is in.
    pub lines: Lines,
    pub acts: Vec<Act>,
    /// The declaration hands on a "no" of its own for it.
    pub hands_on: Option<No>,
    /// Checks that keep an older value out and let the new one by.
    pub past: Vec<Past>,
    /// The function asks for the new value, or for `false` or `true` by name.
    pub knows: bool,
}

pub fn read(path: &str, text: &str, asks: &[Ask]) -> Vec<Vec<Use>> {
    with_file(path, text, |f| asks.iter().map(|a| calls(f, a).into_iter().filter_map(|c| used(f, text, c, a)).collect()).collect())
        .unwrap_or_else(|| asks.iter().map(|_| Vec::new()).collect())
}

/// The calls of the function.
fn calls(f: &File, ask: &Ask) -> Vec<NodeId> {
    let mut imports: HashMap<&str, (String, String)> = HashMap::default();
    for st in &f.program.body {
        let Statement::ImportDeclaration(d) = st else { continue };
        for s in d.specifiers.iter().flatten() {
            let (local, name) = match s {
                ImportDeclarationSpecifier::ImportSpecifier(s) => (s.local.name.as_str(), s.imported.name().to_string()),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (s.local.name.as_str(), "default".into()),
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (s.local.name.as_str(), "*".into()),
            };
            imports.insert(local, (js_text(d.source.value), name));
        }
    }
    let mut out = Vec::new();
    for sym in f.scoping.iter_bindings_in(f.scoping.root_scope_id()) {
        let name = f.scoping.symbol_name(sym);
        let module = match imports.get(name) {
            Some((spec, imported)) => {
                let names = (ask.import)(spec, imported);
                if names.is_empty() {
                    continue;
                }
                (imported == "*").then_some(names)
            }
            None if ask.own == Some(name) => None,
            None => continue,
        };
        for r in f.refs(sym) {
            let at = match (&module, f.nodes.parent_kind(r)) {
                (None, _) => r,
                (Some(names), AstKind::StaticMemberExpression(m)) if names.iter().any(|n| *n == m.property.name.as_str()) => f.nodes.parent_id(r),
                _ => continue,
            };
            let call = f.nodes.parent_id(at);
            if matches!(f.nodes.kind(call), AstKind::CallExpression(c) if c.callee.span() == f.nodes.kind(at).span()) {
                out.push(call);
            }
        }
    }
    out
}

/// Out of `await`, parentheses and casts: the outermost node with the same value.
fn outer(f: &File, mut n: NodeId) -> NodeId {
    loop {
        let p = f.nodes.parent_id(n);
        match f.nodes.kind(p) {
            AstKind::ParenthesizedExpression(_) | AstKind::TSAsExpression(_) | AstKind::TSSatisfiesExpression(_) | AstKind::TSNonNullExpression(_) | AstKind::AwaitExpression(_) => n = p,
            _ => return n,
        }
    }
}

/// The variable that gets the answer.
fn holder(f: &File, call: NodeId) -> Option<SymbolId> {
    let at = outer(f, call);
    let span = f.nodes.kind(at).span();
    let p = f.nodes.parent_id(at);
    match f.nodes.kind(p) {
        AstKind::VariableDeclarator(d) => identifier(&d.id),
        AstKind::AssignmentExpression(a) if a.operator == AssignmentOperator::Assign && a.right.span() == span => match &a.left {
            AssignmentTarget::AssignmentTargetIdentifier(i) => f.scoping.get_reference(i.reference_id()).symbol_id(),
            _ => None,
        },
        // `check().then((ok) => ...)`
        AstKind::StaticMemberExpression(m) if m.property.name == "then" => {
            let AstKind::CallExpression(c) = f.nodes.parent_kind(p) else { return None };
            let first = c.arguments.first()?.as_expression()?;
            let (params, _) = crate::actions::read::func_of(first)?;
            identifier(&params.items.first()?.pattern)
        }
        // `const [ok, rows] = await Promise.all([check(), load()])`
        AstKind::ArrayExpression(a) => {
            let i = a.elements.iter().position(|e| e.span() == span)?;
            let all = f.nodes.parent_id(p);
            if !matches!(f.nodes.kind(all), AstKind::CallExpression(c) if c.callee_name() == Some("all")) {
                return None;
            }
            let AstKind::VariableDeclarator(d) = f.nodes.parent_kind(outer(f, all)) else { return None };
            let BindingPattern::ArrayPattern(p) = &d.id else { return None };
            identifier(p.elements.get(i)?.as_binding_pattern()?)
        }
        _ => None,
    }
}

/// Whether a statement always leaves the code after it.
fn leaves(s: &Statement) -> bool {
    match s {
        Statement::ReturnStatement(_) | Statement::ThrowStatement(_) | Statement::ContinueStatement(_) | Statement::BreakStatement(_) => true,
        Statement::BlockStatement(b) => b.body.iter().any(leaves),
        Statement::IfStatement(i) => leaves(&i.consequent) && i.alternate.as_ref().is_some_and(leaves),
        _ => false,
    }
}

/// From the end of a statement to the end of the block that it is in.
fn rest(f: &File, n: NodeId) -> Option<Span> {
    let end = match f.nodes.parent_kind(n) {
        AstKind::BlockStatement(b) => b.span.end,
        AstKind::FunctionBody(b) => b.span.end,
        AstKind::SwitchCase(c) => c.span.end,
        _ => return None,
    };
    Some(Span::new(f.nodes.kind(n).span().end, end))
}

/// Code that runs for the answer and not for a real value.
struct Run {
    span: Span,
    test: Span,
    /// The condition has `true` or `false` in it.
    named: bool,
    /// It comes after an `if` that leaves, so it is also the normal way on.
    after: bool,
}

impl Run {
    /// Whether the code at `n` runs with it: not in a handler that something else calls, nor when something failed, and
    /// after an `if` that leaves, in no other condition.
    fn leads_to(&self, f: &File, n: NodeId) -> bool {
        let mut child = n;
        for a in f.nodes.ancestor_ids(n) {
            let k = f.nodes.kind(a);
            if !self.span.contains_inclusive(k.span()) {
                break;
            }
            let inside = f.nodes.kind(child).span();
            match k {
                AstKind::CatchClause(_) => return false,
                AstKind::IfStatement(s) if self.after && s.test.span() != inside => return false,
                AstKind::ConditionalExpression(c) if self.after && c.test.span() != inside => return false,
                AstKind::LogicalExpression(l) if self.after && l.left.span() != inside => return false,
                AstKind::SwitchCase(_) if self.after => return false,
                AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) if !runs_now(f, a) => return false,
                _ => {}
            }
            child = a;
        }
        true
    }
}

/// Whether a function is given to a call that runs it: `rows.forEach(...)`, `Alert.alert(...)`, not `onPress={...}`.
fn runs_now(f: &File, function: NodeId) -> bool {
    let over = f.nodes.ancestor_kinds(function).find(|k| !matches!(k, AstKind::ParenthesizedExpression(_) | AstKind::ObjectProperty(_) | AstKind::ObjectExpression(_) | AstKind::ArrayExpression(_)));
    matches!(over, Some(AstKind::CallExpression(c)) if !c.callee_name().is_some_and(|n| matches!(n, "useCallback" | "useMemo" | "useMutation" | "addEventListener" | "on" | "once")))
}

fn used(f: &File, text: &str, call: NodeId, ask: &Ask) -> Option<Use> {
    let no = ask.no;
    let inside = around(f, call)?;
    let scope = f.nodes.kind(inside).span();
    let at = f.nodes.kind(call).span();
    let held: HashSet<SymbolId> = holder(f, call).into_iter().collect();
    // Written again later, it holds something else.
    let again = held.iter().flat_map(|&s| f.scoping.get_resolved_references(s)).filter(|r| r.is_write()).map(|r| f.nodes.kind(r.node_id()).span().start).filter(|&p| p > at.end).min();
    let answer = Answer { f, call: at, held };
    let (mut runs, mut dead): (Vec<Run>, Vec<Span>) = (Vec::new(), Vec::new());
    let mut behind: Vec<Behind> = Vec::new();
    let mut hands_on = None;
    let decl = f.decl_of(call);
    let empty = |name: &str| (ask.empty)(&decl, name);
    let own = f.function_of(&decl).map(|d| d.1);
    for n in f.nodes.iter() {
        let span = n.span();
        // `a(await check())`: what holds the call starts before it.
        if !scope.contains_inclusive(span) || span.end < at.start || again.is_some_and(|p| span.start > p) || dead.iter().any(|d| d.contains_inclusive(span)) {
            continue;
        }
        let mut side = |test: &Expression, after: bool, (yes, other): (Option<Span>, Option<Span>)| {
            for (span, holds) in [(yes, true), (other, false)] {
                if let Some(span) = span
                    && let Some((stops, check)) = answer.past(test, holds, no, ask.olds)
                {
                    behind.push(Behind { span, stops, check });
                }
            }
            let (a, real) = answer.both(test, no);
            if a == real {
                return;
            }
            let named = answer.names_it(test);
            if a != Some(false) && real != Some(true) {
                runs.extend(yes.map(|span| Run { span, test: test.span(), named, after }));
            }
            if a != Some(true) && real != Some(false) {
                runs.extend(other.map(|span| Run { span, test: test.span(), named, after }));
            }
        };
        match n.kind() {
            AstKind::IfStatement(s) => {
                side(&s.test, false, (Some(s.consequent.span()), s.alternate.as_ref().map(|a| a.span())));
                let (ends, other) = (leaves(&s.consequent), s.alternate.as_ref().is_some_and(leaves));
                let after = rest(f, n.id());
                side(&s.test, true, (after.filter(|_| other && !ends), after.filter(|_| ends && !other)));
                // What this answer never reaches.
                match answer.both(&s.test, no).0 {
                    Some(true) => {
                        dead.extend(s.alternate.as_ref().map(|a| a.span()));
                        dead.extend(after.filter(|_| ends));
                    }
                    Some(false) => {
                        dead.push(s.consequent.span());
                        dead.extend(after.filter(|_| other));
                    }
                    None => {}
                }
            }
            AstKind::ConditionalExpression(c) => {
                side(&c.test, false, (Some(c.consequent.span()), Some(c.alternate.span())));
                dead.extend(answer.both(&c.test, no).0.map(|holds| if holds { c.alternate.span() } else { c.consequent.span() }));
            }
            // `a ?? b` is only said for `null`, by who wrote it.
            AstKind::LogicalExpression(l) if l.operator != LogicalOperator::Coalesce => {
                let and = l.operator == LogicalOperator::And;
                let right = Some(l.right.span());
                side(&l.left, false, if and { (right, None) } else { (None, right) });
                dead.extend(right.filter(|_| answer.both(&l.left, no).0 == Some(!and)));
            }
            AstKind::ReturnStatement(r) if around(f, n.id()) == own => {
                let Some(e) = &r.argument else { continue };
                let (a, real) = answer.is(e, no);
                let here = runs.iter().any(|r| r.span.contains_inclusive(span));
                if let Val::No(x) = a
                    && (a != real || here)
                {
                    hands_on = hands_on.or(Some(x));
                }
            }
            _ => {}
        }
    }
    // `const allowed = () => ensureAgreed()`
    if let Some(AstKind::ArrowFunctionExpression(a)) = own.map(|o| f.nodes.kind(o))
        && let Some(e) = a.body.as_expression()
        && let (Val::No(x), real) = answer.is(e, no)
        && real != Val::No(x)
    {
        hands_on = Some(x);
    }
    let mut found: Vec<Act> = Vec::new();
    for n in f.nodes.iter() {
        let AstKind::CallExpression(c) = n.kind() else { continue };
        let Some(run) = runs.iter().filter(|r| r.span.contains_inclusive(c.span)).find(|r| r.leads_to(f, n.id())) else { continue };
        if dead.iter().any(|d| d.contains_inclusive(c.span)) {
            continue;
        }
        if let Some(mut act) = acts::of(f, text, n.id(), c, &empty) {
            act.named = run.named;
            act.test = (short(text, run.test), f.line(run.test.start));
            if !found.iter().any(|a| a.what == act.what && a.does == act.does) {
                found.push(act);
            }
        }
    }
    // A row that is deleted and then made anew is not lost: the code for a login that is sent again.
    let made: HashSet<String> = found.iter().filter(|a| a.does == Does::Saves).filter_map(|a| a.what.split_once(' ')).map(|(_, t)| t.to_string()).collect();
    for a in found.iter_mut().filter(|a| a.does == Does::Removes) {
        if a.what.split_once(' ').is_some_and(|(_, t)| made.contains(t)) {
            a.does = Does::Saves;
        }
    }
    let names = !ask.olds.is_empty() && answer.knows(scope, no);
    let past = if behind.is_empty() || names { Vec::new() } else { past(f, text, &behind, &dead, &empty) };
    (!found.is_empty() || hands_on.is_some() || !past.is_empty()).then(|| Use { at: at.start, line: f.line(at.start), decl, lines: (f.line(scope.start), f.line(scope.end)), acts: found, hands_on, past, knows: names || !ask.olds.is_empty() && answer.names_one(scope) })
}

/// What is lost behind a check that the new value gets past.
fn past(f: &File, text: &str, behind: &[Behind], dead: &[Span], empty: &dyn Fn(&str) -> bool) -> Vec<Past> {
    let mut out: Vec<(Span, Past)> = Vec::new();
    for n in f.nodes.iter() {
        let AstKind::CallExpression(c) = n.kind() else { continue };
        // The nearest check, as the others are for more.
        let Some(b) = behind.iter().filter(|b| b.span.contains_inclusive(c.span)).min_by_key(|b| b.span.size()) else { continue };
        let run = Run { span: b.span, test: b.check, named: false, after: false };
        if dead.iter().any(|d| d.contains_inclusive(c.span)) || !run.leads_to(f, n.id()) {
            continue;
        }
        let Some(act) = acts::of(f, text, n.id(), c, empty).filter(|a| matches!(a.does, Does::Removes | Does::Empties)) else { continue };
        match out.iter_mut().find(|(s, _)| *s == b.check) {
            Some((_, p)) => if !p.acts.iter().any(|a| a.what == act.what) { p.acts.push(act) },
            None => out.push((b.check, Past { stops: b.stops.clone(), check: (short(text, b.check), f.line(b.check.start)), acts: vec![act] })),
        }
    }
    out.into_iter().map(|p| p.1).collect()
}
