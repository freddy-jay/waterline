//! Declarations a diff touches without changing their code: only comments, spacing or their place in the file differ
//! from the base version. Their lines are left out of the diff, so they reach nothing. On the way, a `const` object
//! that only gained members is noted for `members`, which finds out whether anything reads them. In a declaration whose
//! code did change, the lines that hold only comments are left out (`comment_lines`).
//!
//! Both versions are parsed and compared as syntax trees, so `//` inside a string or a changed space inside a text is
//! still a change.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::VisitMut;
use oxc_parser::Parser;
use oxc_span::{ContentEq, GetSpan, SourceType};
use rayon::prelude::*;

use crate::deletions::Ranges;
use crate::diff::Touched;
use crate::members::{self, Added};
use crate::props::Hunk;

/// Takes the lines of declarations whose code is the same out of `touched`. `diff`: the text it came from, which also
/// gives the base version of each file.
pub fn leave_out(root: &Path, diff: &str, ranges: &Ranges, touched: &mut Touched) -> Vec<Added> {
    let files: Vec<(&String, &mut Vec<u32>)> = touched
        .iter_mut()
        .filter_map(|(f, lines)| Some((f, lines.as_mut()?)))
        .filter(|(f, lines)| {
            let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
            crate::resolve::CODE_EXT.contains(&ext)
                && ranges.get(*f).is_some_and(|r| r.iter().any(|(_, a, b)| lines.iter().any(|l| (a..=b).contains(&l))))
        })
        .collect();
    if files.is_empty() {
        return Vec::new();
    }
    let hunks = crate::props::hunks(diff);
    let added: Vec<Vec<Added>> = files
        .into_par_iter()
        .map(|(f, lines)| {
            let Ok(now) = std::fs::read_to_string(root.join(f)) else { return Vec::new() };
            let Some(hunks) = hunks.get(f) else { return Vec::new() };
            let Some(was) = crate::props::undo(&now, hunks) else { return Vec::new() };
            in_file(f, &was, &now, hunks, lines)
        })
        .collect();
    added.into_iter().flatten().collect()
}

/// The names a top-level statement declares or re-exports, as `parse` names them. None: imports, export lists and
/// code that is not a declaration.
fn names(st: &Statement) -> Vec<String> {
    fn of(d: &Declaration) -> Vec<String> {
        match d {
            Declaration::VariableDeclaration(v) => v.declarations.iter().flat_map(|d| d.id.get_binding_identifiers()).map(|i| i.name.to_string()).collect(),
            Declaration::FunctionDeclaration(f) => vec![f.id.as_ref().map_or("default".into(), |i| i.name.to_string())],
            Declaration::ClassDeclaration(c) => vec![c.id.as_ref().map_or("default".into(), |i| i.name.to_string())],
            Declaration::TSTypeAliasDeclaration(t) => vec![t.id.name.to_string()],
            Declaration::TSInterfaceDeclaration(t) => vec![t.id.name.to_string()],
            Declaration::TSEnumDeclaration(t) => vec![t.id.name.to_string()],
            _ => Vec::new(),
        }
    }
    match st {
        Statement::ExportDeclaration(d) => of(&d.declaration),
        Statement::ExportFromDeclaration(d) => d.specifiers.iter().map(|s| s.exported.name().to_string()).collect(),
        Statement::ExportDefaultDeclaration(d) => match &d.declaration {
            ExportDefaultDeclarationKind::FunctionDeclaration(f) => vec![f.id.as_ref().map_or("default".into(), |i| i.name.to_string())],
            ExportDefaultDeclarationKind::ClassDeclaration(c) => vec![c.id.as_ref().map_or("default".into(), |i| i.name.to_string())],
            ExportDefaultDeclarationKind::TSInterfaceDeclaration(t) => vec![t.id.name.to_string()],
            _ => vec!["default".into()],
        },
        st => st.as_declaration().map(of).unwrap_or_default(),
    }
}

/// The start of a statement with its decorators: one before `export` is outside the statement's span.
fn start(st: &Statement) -> u32 {
    let class = match st {
        Statement::ClassDeclaration(c) => Some(c),
        Statement::ExportDeclaration(d) => match &d.declaration {
            Declaration::ClassDeclaration(c) => Some(c),
            _ => None,
        },
        Statement::ExportDefaultDeclaration(d) => match &d.declaration {
            ExportDefaultDeclarationKind::ClassDeclaration(c) => Some(c),
            _ => None,
        },
        _ => None,
    };
    let first = class.and_then(|c| c.decorators.first()).map(|d| d.span.start);
    first.map_or(st.span().start, |d| d.min(st.span().start))
}

fn by_name<'p, 'a>(program: &'p Program<'a>) -> HashMap<String, Vec<&'p Statement<'a>>> {
    let mut out: HashMap<String, Vec<&Statement>> = HashMap::new();
    for st in &program.body {
        for n in names(st) {
            out.entry(n).or_default().push(st);
        }
    }
    out
}

fn in_file(file: &str, was: &str, now: &str, hunks: &[Hunk], lines: &mut Vec<u32>) -> Vec<Added> {
    let alloc = Allocator::default();
    let source = SourceType::from_path(Path::new(file)).unwrap_or_default();
    let read = |text| {
        let ret = Parser::new(&alloc, text, source).parse();
        // A tree with an error in it may miss code.
        if ret.fatal_error || ret.diagnostics.errors().next().is_some() {
            return None;
        }
        let mut program = ret.program;
        JsxSpace { alloc: &alloc }.visit_program(&mut program);
        Some(program)
    };
    let (Some(base), Some(program)) = (read(was), read(now)) else { return Vec::new() };
    let line_starts: Vec<u32> = std::iter::once(0).chain(now.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let line = |pos: u32| line_starts.partition_point(|&s| s <= pos) as u32;
    let (before, after) = (by_name(&base), by_name(&program));

    let mut same: HashSet<&str> = HashSet::new();
    let mut gained: HashMap<&str, Added> = HashMap::new();
    for (name, sts) in &after {
        let Some(olds) = before.get(name) else { continue };
        if sts.len() == olds.len() && sts.iter().zip(olds).all(|(a, b)| a.content_eq(b)) {
            same.insert(name);
        } else if let ([st], [old]) = (sts.as_slice(), olds.as_slice())
            && let Some(paths) = members::added(old, st)
        {
            let lines = (line(start(st)), line(st.span().end));
            gained.insert(name, Added { file: file.to_string(), name: name.clone(), paths, lines });
        }
    }
    // A line two declarations share stays when either changed.
    let spans: Vec<(u32, u32, bool)> = program
        .body
        .iter()
        .filter_map(|st| {
            let names = names(st);
            (!names.is_empty()).then(|| (line(start(st)), line(st.span().end), names.iter().all(|n| same.contains(n.as_str()))))
        })
        .collect();
    lines.retain(|&l| {
        let mut on = spans.iter().filter(|(a, b, _)| (*a..=*b).contains(&l)).peekable();
        on.peek().is_none() || !on.all(|s| s.2)
    });
    let comments = crate::comment_lines::of((was, &base), (now, &program), hunks);
    let code: Vec<u32> = lines.iter().copied().filter(|l| !comments.contains(l)).collect();
    // A changed declaration keeps its lines when no other line shows the change.
    let shown = |l: u32| spans.iter().filter(|(a, b, _)| (*a..=*b).contains(&l)).all(|(a, b, _)| code.iter().any(|c| (a..=b).contains(&c)));
    lines.retain(|&l| !comments.contains(&l) || !shown(l));
    let alone = |a: &Added| spans.iter().filter(|(x, y, same)| !same && *x <= a.lines.1 && a.lines.0 <= *y).count() == 1;
    let mut gained: Vec<Added> = gained.into_values().filter(alone).collect();
    gained.sort_by_key(|a| a.lines);
    gained
}

/// Writes JSX children as React reads them: no `{/* comment */}`, and no line breaks or indentation around a text.
struct JsxSpace<'a> {
    alloc: &'a Allocator,
}

impl<'a> VisitMut<'a> for JsxSpace<'a> {
    fn visit_jsx_children(&mut self, it: &mut oxc_allocator::Vec<'a, JSXChild<'a>>) {
        it.retain_mut(|c| match c {
            JSXChild::ExpressionContainer(e) => !matches!(e.expression, JSXExpression::EmptyExpression(_)),
            JSXChild::Text(t) if t.value.contains('\n') => {
                let last = t.value.split('\n').count() - 1;
                let kept: Vec<&str> = t
                    .value
                    .as_str()
                    .split('\n')
                    .enumerate()
                    .map(|(i, l)| {
                        let space = [' ', '\t', '\r'];
                        let l = if i > 0 { l.trim_start_matches(space) } else { l };
                        if i < last { l.trim_end_matches(space) } else { l }
                    })
                    .filter(|l| !l.is_empty())
                    .collect();
                t.value = Str::from_str_in(&kept.join(" "), &self.alloc);
                !t.value.is_empty()
            }
            _ => true,
        });
        oxc_ast_visit::walk_mut::walk_jsx_children(self, it);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines left of a change to every line, and the members only added.
    fn left(was: &str, now: &str) -> (Vec<u32>, Vec<String>) {
        let mut lines: Vec<u32> = (1..=now.lines().count() as u32).collect();
        let added = in_file("a.tsx", was, now, &[], &mut lines);
        (lines, added.iter().flat_map(Added::names).collect())
    }

    fn is_same(was: &str, now: &str) -> bool {
        left(was, now).0.is_empty()
    }

    #[test]
    fn comments_and_spacing_are_no_change() {
        let was = "export function A() {\n  return <B>\n    <C />\n    two words\n  </B>\n}";
        assert!(is_same(was, "export function A() {\n  // why\n\n  return <B>\n    <C />\n    two words\n  </B>\n}"));
        assert!(is_same(was, "export function A() {\n  return <B>\n    {/* why */}\n    <C />\n    {/* why */}\n    two words\n  </B>\n}"));
        assert!(is_same(was, "export function A() {\n  return (\n    <B>\n      <C />\n      two\n      words\n    </B>\n  )\n}".replace("(\n    <B>", "<B>").replace("\n  )", "").as_str()));
        assert!(is_same("const a = { b: 1 }", "const a = {\n  /** why */\n  b: 1,\n}"));
    }

    #[test]
    fn text_that_looks_like_a_comment_or_a_space_is_a_change() {
        assert!(!is_same("const a = 'x'", "const a = 'x // y'"));
        assert!(!is_same("const a = `x\ny`", "const a = `x\n\ny`"));
        assert!(!is_same("const a = <A>x y</A>", "const a = <A>x  y</A>"));
        assert!(!is_same("const a = <A><B /><C /></A>", "const a = <A><B /> <C /></A>"));
        assert!(!is_same("const a = <A>x // y</A>", "const a = <A>x // z</A>"));
    }

    #[test]
    fn only_the_same_declarations_are_left_out() {
        let was = "const a = 1\nconst b = 1\nconst c = 1; const d = 1";
        assert_eq!(left(was, "const a = 1 // why\nconst b = 2\nconst c = 1; const d = 2").0, [2, 3]);
        // An unreadable version leaves the diff as it was.
        assert_eq!(left("const a = ", "const a = 1").0, [1]);
    }

    #[test]
    fn added_members_are_noted() {
        let added = |was: &str, now: &str| left(&format!("export const size = {was}"), &format!("export const size = {now}")).1;
        assert_eq!(added("{ a: 1 }", "{ a: 1, b: 2 }"), ["size.b"]);
        assert_eq!(added("{ a: { x: 1 }, c: 1 } as const", "{ b: 2, a: { x: 1, y: 2 }, c: 1 } as const"), ["size.b", "size.a.y"]);
        assert_eq!(added("StyleSheet.create({ a: {} })", "StyleSheet.create({ a: {}, b: { flex: 1 } })"), ["size.b"]);
        for (was, now) in [
            ("{ a: 1 }", "{ a: 2, b: 2 }"),
            ("{ a: 1, c: 1 }", "{ a: 1, b: 2 }"),
            ("{ ...x, a: 1 }", "{ ...x, a: 1, b: 2 }"),
            ("{ a: 1 }", "{ a: 1, [b]: 2 }"),
            ("{ a: 1 }", "{ a: 1, a: 2 }"),
            ("{ a: 1 }", "{ a: 1, b: start() }"),
            ("{ a() { return this } }", "{ a() { return this }, b: 1 }"),
            ("make({ a: 1 })", "make({ a: 1, b: 2 })"),
        ] {
            assert!(added(was, now).is_empty(), "{now}");
        }
        assert!(left("let size = { a: 1 }", "let size = { a: 1, b: 2 }").1.is_empty());
    }
}
