//! The test cases (`it`, `test`) of a test file that use a name it imports: what the tests of a declaration are called.
//! A case counts when the name is written in it, in a local helper it uses, or in a `beforeEach` around it. A title says
//! what its author meant to check, not that the check is right.

use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType, Span};

use crate::parse::js_text;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Case {
    pub line: u32,
    /// With the titles of the `describe` blocks around it: `move > keeps the order`.
    pub title: String,
    /// `it.skip`, `it.todo`, or in a `describe.skip`: it does not run.
    pub skipped: bool,
}

/// A call to `it`, `describe` or a hook such as `beforeEach`: its root name, and whether it is skipped.
fn runner_call(c: &CallExpression) -> Option<(&'static str, bool)> {
    let mut e = &c.callee;
    let mut skipped = false;
    loop {
        match e.get_inner_expression() {
            Expression::StaticMemberExpression(m) => {
                skipped |= matches!(m.property.name.as_str(), "skip" | "todo");
                e = &m.object;
            }
            // `it.each([...])('...')`
            Expression::CallExpression(c) => e = &c.callee,
            Expression::TaggedTemplateExpression(t) => e = &t.tag,
            Expression::Identifier(i) => {
                let name = match i.name.as_str() {
                    "it" | "test" | "fit" => "it",
                    "describe" | "suite" | "fdescribe" => "describe",
                    "beforeEach" | "beforeAll" | "before" => "before",
                    "xit" | "xtest" => return Some(("it", true)),
                    "xdescribe" => return Some(("describe", true)),
                    _ => return None,
                };
                return Some((name, skipped));
            }
            _ => return None,
        }
    }
}

fn title(c: &CallExpression, text: &str) -> Option<String> {
    let e = c.arguments.first()?.as_expression()?;
    let s = match e.get_inner_expression() {
        Expression::StringLiteral(s) => js_text(s.value),
        e => {
            let s = e.span();
            text[s.start as usize..s.end as usize].trim_matches('`').to_string()
        }
    };
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(if s.chars().count() > 160 { s.chars().take(159).chain(['…']).collect() } else { s })
}

/// The binding a pattern gives to `name` of a module: itself for the whole module, or the key's.
fn bound(p: &BindingPattern, name: &str) -> Option<SymbolId> {
    match p {
        BindingPattern::BindingIdentifier(id) => Some(id.symbol_id()),
        BindingPattern::ObjectPattern(o) => o
            .properties
            .iter()
            .find(|p| p.key.static_name().is_some_and(|k| k.as_str().is_some_and(|k| k == name)))
            .and_then(|p| p.value.get_binding_identifier())
            .map(|id| id.symbol_id()),
        _ => None,
    }
}

/// The module a value loads: `await import('./x')`, `require('./x')`.
fn loads(e: &Expression) -> Option<String> {
    match e.get_inner_expression() {
        Expression::AwaitExpression(a) => loads(&a.argument),
        Expression::ImportExpression(i) => crate::parse::static_string(&i.source),
        Expression::CallExpression(c) if c.callee_name() == Some("require") => c.arguments.first()?.as_expression().and_then(crate::parse::static_string),
        _ => None,
    }
}

/// The cases in `text` (the test file `path`) that use `name` of a module for which `from` holds, by its specifier.
/// `word`: only the cases that hold this word too, as an action's name in a store. None when the file does not parse.
pub fn using(path: &str, text: &str, name: &str, from: &dyn Fn(&str) -> bool, word: Option<&str>) -> Option<Vec<Case>> {
    let alloc = Allocator::default();
    let st = SourceType::from_path(Path::new(path)).unwrap_or_default();
    let ret = Parser::new(&alloc, text, st).parse();
    if ret.fatal_error {
        return None;
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let (nodes, scoping) = (sem.nodes(), sem.scoping());
    let mut syms: Vec<SymbolId> = Vec::new();
    // Every case, by its call's span; and every `describe`.
    let mut all: Vec<(NodeId, Span)> = Vec::new();
    for n in nodes.iter() {
        match n.kind() {
            AstKind::ImportDeclaration(d) if from(&js_text(d.source.value)) => {
                for s in d.specifiers.iter().flatten() {
                    let hit = match s {
                        ImportDeclarationSpecifier::ImportSpecifier(s) => s.imported.name() == name || s.imported.name() == "default",
                        _ => true,
                    };
                    if hit {
                        syms.push(s.local().symbol_id());
                    }
                }
            }
            AstKind::VariableDeclarator(d) if d.init.as_ref().and_then(loads).is_some_and(|s| from(&s)) => syms.extend(bound(&d.id, name)),
            AstKind::CallExpression(c) if runner_call(c).is_some_and(|(k, _)| k == "it") && title(c, text).is_some() => {
                // `it.each(table)('...')`: the inner call has no title of its own.
                if !matches!(nodes.parent_kind(n.id()), AstKind::CallExpression(p) if p.callee.span() == c.span) {
                    all.push((n.id(), c.span));
                }
            }
            _ => {}
        }
    }
    // `let move; beforeEach(async () => { ({ move } = await import('./move')) })` is not followed.
    let mut hit: HashSet<NodeId> = HashSet::default();
    let mut seen: HashSet<SymbolId> = syms.iter().copied().collect();
    while let Some(sym) = syms.pop() {
        for r in scoping.get_resolved_references(sym) {
            let at = r.node_id();
            if let Some(a) = nodes.ancestor_ids(at).find(|a| all.iter().any(|(n, _)| n == a)) {
                hit.insert(a);
                continue;
            }
            if let Some(b) = nodes.ancestor_ids(at).find(|&a| matches!(nodes.kind(a), AstKind::CallExpression(c) if runner_call(c).is_some_and(|(k, _)| k == "before"))) {
                // For all cases of the block it is in.
                let block = nodes.ancestor_ids(b).find(|&a| matches!(nodes.kind(a), AstKind::CallExpression(c) if runner_call(c).is_some_and(|(k, _)| k == "describe")));
                let span = block.map_or(ret.program.span, |b| nodes.get_node(b).span());
                hit.extend(all.iter().filter(|(_, s)| span.contains_inclusive(*s)).map(|(n, _)| *n));
                continue;
            }
            syms.extend(holder(nodes, at).filter(|s| seen.insert(*s)));
        }
    }
    let line = |pos: u32| text.as_bytes()[..pos as usize].iter().filter(|b| **b == b'\n').count() as u32 + 1;
    let has_word = |s: Span| {
        let t = &text[s.start as usize..s.end as usize];
        word.is_none_or(|w| t.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).any(|x| x == w))
    };
    let mut out: Vec<Case> = all
        .into_iter()
        .filter(|(n, s)| hit.contains(n) && has_word(*s))
        .map(|(n, s)| {
            let AstKind::CallExpression(c) = nodes.kind(n) else { unreachable!() };
            let mut skipped = runner_call(c).is_some_and(|r| r.1);
            let mut names = vec![title(c, text).unwrap_or_default()];
            for a in nodes.ancestor_ids(n) {
                if let AstKind::CallExpression(d) = nodes.kind(a)
                    && let Some(("describe", skip)) = runner_call(d)
                {
                    skipped |= skip;
                    names.extend(title(d, text));
                }
            }
            names.reverse();
            Case { line: line(s.start), title: names.join(" > "), skipped }
        })
        .collect();
    out.sort();
    Some(out)
}

/// The function or variable a reference is written in, outside every case: a helper of the test file.
fn holder(nodes: &AstNodes, at: NodeId) -> Option<SymbolId> {
    nodes.ancestor_ids(at).find_map(|a| match nodes.kind(a) {
        AstKind::Function(f) if f.is_declaration() => f.id.as_ref().map(|i| i.symbol_id()),
        AstKind::VariableDeclarator(d) => d.id.get_binding_identifier().map(|i| i.symbol_id()),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str, word: Option<&str>) -> Vec<(u32, String, bool)> {
        using("a.test.tsx", text, "move", &|s| s == "./move", word).unwrap().into_iter().map(|c| (c.line, c.title, c.skipped)).collect()
    }

    #[test]
    fn cases_that_use_the_name_directly_or_through_a_helper() {
        let text = "import { move, other } from './move'\nconst run = (n) => { const r = move(n); return r }\ndescribe('move', () => {\n  it('goes up', () => { const r = move(1); expect(r) })\n  it('goes down', () => expect(run(2)))\n  it('is unrelated', () => expect(other()))\n  it.skip('waits', () => move(3))\n})\nit.each([1, 2])('takes %i', (n) => move(n))\n";
        let want = [(4, "move > goes up", false), (5, "move > goes down", false), (7, "move > waits", true), (9, "takes %i", false)];
        assert_eq!(of(text, None), want.map(|(l, t, s)| (l, t.to_string(), s)));
    }

    #[test]
    fn a_before_block_counts_for_the_cases_around_it() {
        let text = "import * as m from './move'\ndescribe('a', () => {\n  beforeEach(() => { m.move(1) })\n  test(`one`, () => {})\n})\ntest('two', () => {})\n";
        assert_eq!(of(text, None), [(4, "a > one".to_string(), false)]);
    }

    #[test]
    fn a_module_loaded_later_and_a_word() {
        let text = "const { move } = await import('./move')\nit('adds', () => move.getState().add(1))\nit('clears', () => move.getState().clear())\n";
        assert_eq!(of(text, None).len(), 2);
        assert_eq!(of(text, Some("add")), [(2, "adds".to_string(), false)]);
    }
}
