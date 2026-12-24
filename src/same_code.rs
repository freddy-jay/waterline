//! Declarations a diff touches without changing what runs: only comments, spacing, brackets, type annotations, the names
//! of locals, `export` or their place in the file differ from the base version (`plain`). Their lines are left out of the diff, so they reach nothing. On the way, a `const` object
//! that only gained members is noted for `members`, which finds out whether anything reads them. In a declaration whose
//! code did change, the lines that hold only comments are left out (`comment_lines`).
//!
//! Both versions are parsed and compared as syntax trees, so `//` inside a string or a changed space inside a text is
//! still a change.

pub mod plain;

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_parser::{ParseOptions, Parser};
use oxc_span::{ContentEq, GetSpan, SourceType};
use rayon::prelude::*;

use crate::diff::Touched;
use crate::graph::Built;
use crate::members::{self, Added};
use crate::props::Hunk;
use crate::top_level::{self, Top, Tops};

/// Takes the lines of declarations whose code is the same out of `touched`. `diff`: the text it came from, which also
/// gives the base version of each file. On the way, the top-level code of both versions is compared (`top_level`).
pub fn leave_out(root: &Path, diff: &str, built: &Built, touched: &mut Touched) -> (Vec<Added>, Tops) {
    let hunks = crate::props::hunks(diff);
    let holds = |(a, b): (u32, u32), lines: &[u32]| lines.iter().any(|l| (a..=b).contains(l));
    // A removed statement leaves no line behind.
    let top_may_change = |f: &str, lines: &[u32]| {
        !crate::config::is_test_file(f)
            && (built.top.get(f).is_some_and(|t| t.iter().any(|&r| holds(r, lines))) || hunks.get(f).is_some_and(|h| h.iter().any(|h| !h.old.is_empty())))
    };
    let files: Vec<(&String, &mut Vec<u32>)> = touched
        .iter_mut()
        .filter_map(|(f, lines)| Some((f, lines.as_mut()?)))
        .filter(|(f, lines)| {
            let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
            crate::resolve::CODE_EXT.contains(&ext)
                && built.ranges.get(*f).is_some_and(|r| r.iter().any(|&(_, a, b)| holds((a, b), lines)) || top_may_change(f, lines))
        })
        .collect();
    if files.is_empty() {
        return Default::default();
    }
    let read: Vec<(&String, Vec<Added>, Top)> = files
        .into_par_iter()
        .map(|(f, lines)| {
            let compared = (|| {
                let now = std::fs::read_to_string(root.join(f)).ok()?;
                let hunks = hunks.get(f)?;
                in_file(f, &crate::props::undo(&now, hunks)?, &now, hunks, lines)
            })();
            let (added, top) = compared.unwrap_or_else(|| (Vec::new(), Top::touched(built.top.get(f).map_or(&[], Vec::as_slice), lines)));
            (f, added, top)
        })
        .collect();
    let (mut added, mut tops) = (Vec::new(), Tops::new());
    for (f, more, top) in read {
        added.extend(more);
        if !top.is_empty() {
            tops.insert(f.clone(), top);
        }
    }
    (added, tops)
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

pub fn by_name<'p, 'a>(program: &'p Program<'a>) -> HashMap<String, Vec<&'p Statement<'a>>> {
    let mut out: HashMap<String, Vec<&Statement>> = HashMap::default();
    for st in &program.body {
        for n in names(st) {
            out.entry(n).or_default().push(st);
        }
    }
    out
}

/// A file in its plain form; None when it does not parse.
pub fn read<'a>(alloc: &'a Allocator, source: SourceType, text: &'a str) -> Option<Program<'a>> {
    // `(a)` is `a`.
    let options = ParseOptions { preserve_parens: false, ..ParseOptions::default() };
    let ret = Parser::new(alloc, text, source).with_options(options).parse();
    // A tree with an error in it may miss code.
    if ret.fatal_error || ret.diagnostics.errors().next().is_some() {
        return None;
    }
    let mut program = ret.program;
    plain::write(alloc, &mut program);
    Some(program)
}

/// Whether one is the other with `export` in front: whoever used it gets the same. `export default` names another export.
fn same_but_export(a: &Statement, b: &Statement) -> bool {
    let default = |s: &Statement| matches!(s, Statement::ExportDefaultDeclaration(_));
    !default(a) && !default(b) && same_declaration(a, b)
}

/// Whether two statements declare the same, whichever of them exports it.
pub fn same_declaration<'a>(a: &Statement<'a>, b: &Statement<'a>) -> bool {
    enum Core<'p, 'a> {
        Decl(&'p Declaration<'a>),
        Default(&'p ExportDefaultDeclarationKind<'a>),
    }
    fn core<'p, 'a>(st: &'p Statement<'a>) -> Option<Core<'p, 'a>> {
        match st {
            Statement::ExportDeclaration(d) => Some(Core::Decl(&d.declaration)),
            Statement::ExportDefaultDeclaration(d) => Some(Core::Default(&d.declaration)),
            st => st.as_declaration().map(Core::Decl),
        }
    }
    use ExportDefaultDeclarationKind as Kind;
    match (core(a), core(b)) {
        (Some(Core::Decl(a)), Some(Core::Decl(b))) => a.content_eq(b),
        (Some(Core::Default(a)), Some(Core::Default(b))) => a.content_eq(b),
        (Some(Core::Decl(a)), Some(Core::Default(b))) | (Some(Core::Default(b)), Some(Core::Decl(a))) => match (a, b) {
            (Declaration::FunctionDeclaration(a), Kind::FunctionDeclaration(b)) => a.content_eq(b),
            (Declaration::ClassDeclaration(a), Kind::ClassDeclaration(b)) => a.content_eq(b),
            (Declaration::TSInterfaceDeclaration(a), Kind::TSInterfaceDeclaration(b)) => a.content_eq(b),
            _ => false,
        },
        _ => false,
    }
}

/// None when a version does not parse: `lines` stay as they are.
fn in_file(file: &str, was: &str, now: &str, hunks: &[Hunk], lines: &mut Vec<u32>) -> Option<(Vec<Added>, Top)> {
    let alloc = Allocator::default();
    let source = SourceType::from_path(Path::new(file)).unwrap_or_default();
    let (base, program) = (read(&alloc, source, was)?, read(&alloc, source, now)?);
    let line_starts: Vec<u32> = std::iter::once(0).chain(now.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let line = |pos: u32| line_starts.partition_point(|&s| s <= pos) as u32;
    let (before, after) = (by_name(&base), by_name(&program));

    let mut same: HashSet<&str> = HashSet::default();
    let mut gained: HashMap<&str, Added> = HashMap::default();
    for (name, sts) in &after {
        let Some(olds) = before.get(name) else { continue };
        if sts.len() == olds.len() && sts.iter().zip(olds).all(|(a, b)| a.content_eq(b) || same_but_export(a, b)) {
            same.insert(name);
        } else if let ([st], [old]) = (sts.as_slice(), olds.as_slice())
            && let Some(paths) = members::added(old, st)
        {
            let lines = (line(start(st)), line(st.span().end));
            gained.insert(name, Added { file: file.to_string(), name: name.clone(), paths, lines });
        }
    }
    let top = top_level::compare(was, &base, &program, line);
    // A line two declarations share stays when either changed.
    let spans: Vec<(u32, u32, bool)> = program
        .body
        .iter()
        .filter_map(|st| {
            let (first, last) = (line(start(st)), line(st.span().end));
            if top_level::is_code(st) {
                return Some((first, last, !top.now.contains(&(first, last))));
            }
            let names = names(st);
            (!names.is_empty()).then(|| (first, last, names.iter().all(|n| same.contains(n.as_str()))))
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
    Some((gained, top))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines left of a change to every line, and the members only added.
    fn left(was: &str, now: &str) -> (Vec<u32>, Vec<String>) {
        let mut lines: Vec<u32> = (1..=now.lines().count() as u32).collect();
        let added = in_file("a.tsx", was, now, &[], &mut lines).map(|x| x.0).unwrap_or_default();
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
    fn types_and_local_names_are_no_change() {
        let was = "export function price(n) {\n  const s = n.toFixed(2)\n  return { s, t: '$' + s }\n}";
        assert!(is_same(was, "export function price(n: number): Price {\n  const s: string = n.toFixed(2)\n  return { s, t: '$' + s }\n}"));
        assert!(is_same(was, "export function price(amount) {\n  const text = amount.toFixed(2)\n  return { s: text, t: '$' + text }\n}"));
        assert!(is_same("const A = ({ n }: Props) => <B>{n}</B>", "const A = ({ n: count }: CardProps) => <B>{count}</B>"));
        assert!(is_same("const f = (a, ...b) => { for (const c of b) a(c) }", "const f = (x, ...y: Z[]) => { for (const z of y) x(z) }"));
        // Another declaration's locals don't shift the numbers.
        assert_eq!(left("const a = (x) => x\nconst b = (y) => y", "const a = (x, z) => x + z\nconst b = (q) => q").0, [1]);
    }

    #[test]
    fn a_name_that_means_something_else_is_a_change() {
        for (was, now) in [
            // A key, a prop, a top-level name, a global, another local.
            ("const f = (s) => ({ s })", "const f = (t) => ({ t })"),
            ("const A = ({ n }) => <B>{n}</B>", "const A = ({ m }) => <B>{m}</B>"),
            ("const A = (n) => <B n={n} />", "const A = (n) => <B m={n} />"),
            ("const f = () => one", "const f = () => two"),
            ("const f = (one) => one", "const f = (two) => one"),
            ("const f = (a, b) => a - b", "const f = (a, b) => b - a"),
            ("const f = (a, b) => a - b", "const f = (b, a) => a - b"),
            ("const f = (o) => { let a; ({ a } = o); return a }", "const f = (o) => { let b; ({ b } = o); return b }"),
            ("const f = (a) => eval('a')", "const f = (b) => eval('a')"),
            ("const f = (a) => { { const a = 1; g(a) } }", "const f = (a) => { { const b = 1; g(a) } }"),
        ] {
            assert!(!is_same(was, now), "{now}");
        }
    }

    #[test]
    fn a_type_of_its_own_a_class_and_brackets_that_count() {
        for (was, now) in [
            ("type F = (n: number) => void", "type F = (n: string) => void"),
            ("interface P { f(n: number): void }", "interface P { f(n: string): void }"),
            ("class A { constructor(private b: B) {} }", "class A { constructor(private b: C) {} }"),
            ("const a = { b: 1 }", "const a = { b: 1 } as const"),
            ("const a = b - (c - d)", "const a = b - c - d"),
            ("const a = (b?.c).d", "const a = b?.c.d"),
            ("function f(a) { return a }", "const f = (a) => { return a }"),
            ("export default function f() {}", "function f() {}"),
        ] {
            assert!(!is_same(was, now), "{now}");
        }
        assert!(is_same("const a = 1", "export const a = 1"));
        assert!(is_same("const A = () => (\n  <B />\n)", "const A = () => <B />"));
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
