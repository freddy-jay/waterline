//! Changes to top-level code: the statements of a file that declare nothing and run when it loads, such as
//! `store.subscribe(...)`, a listener or a plain call. They have no name to compare by, so the statements of both
//! versions are matched in order (`compare`).

use std::collections::BTreeMap;

use oxc_ast::ast::{Program, Statement};
use oxc_span::{ContentEq, GetSpan};

/// What a diff changes in the top-level code of one file.
#[derive(Debug, Default, PartialEq)]
pub struct Top {
    /// The first and last line of each new or changed statement.
    pub now: Vec<(u32, u32)>,
    /// The removed statements: the line in the base version, and how each starts.
    pub gone: Vec<(u32, String)>,
}

/// By file. A file whose top-level code runs as before has no entry.
pub type Tops = BTreeMap<String, Top>;

/// For a report on no diff.
pub static NONE: Tops = BTreeMap::new();

/// The start of the note on a file that lost top-level code.
const GONE: &str = "removes top-level code: ";
/// Longest text of a removed statement.
const MAX: usize = 60;
/// Statements to match, one side times the other. Past it, all between the first and the last change count as changed.
const MOST: usize = 1 << 20;

/// The removed statements of all files.
pub fn text(rep: &crate::report::Report) {
    let gone: Vec<_> = rep.top.iter().flat_map(|(f, t)| t.gone.iter().map(move |g| (f, g))).collect();
    if gone.is_empty() {
        return;
    }
    println!("\n{}", rep.b("Removed top-level code: what it did is not followed"));
    for (f, (line, text)) in gone {
        println!("  {text}  {}", rep.d(&format!("{}:{line} before", rep.short(f))));
    }
}

/// Whether a statement is top-level code: no import, no export and no declaration.
pub fn is_code(st: &Statement) -> bool {
    use Statement as S;
    let other = matches!(
        st,
        S::ImportDeclaration(_)
            | S::ExportAllDeclaration(_)
            | S::ExportDeclaration(_)
            | S::ExportNamedDeclaration(_)
            | S::ExportFromDeclaration(_)
            | S::ExportDefaultDeclaration(_)
            | S::TSExportAssignment(_)
            | S::TSImportEqualsDeclaration(_)
            | S::EmptyStatement(_)
    );
    !other && st.as_declaration().is_none()
}

impl Top {
    /// Without a base version to compare with: the statements (`ranges`) that hold a touched line.
    pub fn touched(ranges: &[(u32, u32)], lines: &[u32]) -> Top {
        let now = ranges.iter().copied().filter(|(a, b)| lines.iter().any(|l| (a..=b).contains(&l))).collect();
        Top { now, gone: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.now.is_empty() && self.gone.is_empty()
    }

    /// What the file lost, for its note. The graph is of the current code, so what a removed statement did is not in it.
    pub fn gone_note(&self) -> Option<String> {
        let (line, text) = self.gone.first()?;
        let more = if self.gone.len() > 1 { format!(" and {} more", self.gone.len() - 1) } else { String::new() };
        Some(format!("{GONE}{text} (line {line} before){more}; what it did is not followed"))
    }
}

/// The top-level code that differs between two versions of a file, both in their plain form. `was`: the text of the base
/// version.
pub fn compare(was: &str, base: &Program, program: &Program, line: impl Fn(u32) -> u32) -> Top {
    let olds: Vec<&Statement> = base.body.iter().filter(|s| is_code(s)).collect();
    let news: Vec<&Statement> = program.body.iter().filter(|s| is_code(s)).collect();
    let mut out = Top::default();
    for (o, n) in gaps(&olds, &news) {
        out.now.extend(news[n.clone()].iter().map(|s| (line(s.span().start), line(s.span().end))));
        // Beside a new statement, an old one is what that one was.
        if n.is_empty() {
            for s in &olds[o] {
                // One that only moved is not gone.
                if !news.iter().any(|n| n.content_eq(s)) {
                    out.gone.push((was[..s.span().start as usize].matches('\n').count() as u32 + 1, first_line(was, s)));
                }
            }
        }
    }
    out
}

fn first_line(text: &str, s: &Statement) -> String {
    let full = text[s.span().start as usize..s.span().end as usize].trim_end_matches(';');
    let line = full.lines().next().unwrap_or_default().trim_end();
    if line.chars().count() > MAX || line.len() < full.len() { format!("{}…", line.chars().take(MAX).collect::<String>()) } else { line.to_string() }
}

type Gap = (std::ops::Range<usize>, std::ops::Range<usize>);

/// Where two lists differ, by their longest common subsequence: the places in each between two matches.
fn gaps(olds: &[&Statement], news: &[&Statement]) -> Vec<Gap> {
    let head = olds.iter().zip(news).take_while(|(a, b)| a.content_eq(b)).count();
    let tail = olds[head..].iter().rev().zip(news[head..].iter().rev()).take_while(|(a, b)| a.content_eq(b)).count();
    let (n, m) = (olds.len() - tail - head, news.len() - tail - head);
    if n == 0 && m == 0 {
        return Vec::new();
    }
    if n == 0 || m == 0 || n * m > MOST {
        return vec![(head..head + n, head..head + m)];
    }
    let same: Vec<bool> = (0..n * m).map(|i| olds[head + i / m].content_eq(news[head + i % m])).collect();
    // The longest match of what is left from each place on.
    let mut left = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            left[at(i, j)] = if same[i * m + j] { left[at(i + 1, j + 1)] + 1 } else { left[at(i + 1, j)].max(left[at(i, j + 1)]) };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j, mut from) = (0, 0, (0, 0));
    let mut close = |from: (usize, usize), to: (usize, usize)| {
        if from != to {
            out.push((head + from.0..head + to.0, head + from.1..head + to.1));
        }
    };
    while i < n && j < m {
        if same[i * m + j] {
            close(from, (i, j));
            (i, j) = (i + 1, j + 1);
            from = (i, j);
        } else if left[at(i + 1, j)] >= left[at(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    close(from, (n, m));
    out
}

#[cfg(test)]
mod tests {
    use oxc_allocator::Allocator;
    use oxc_span::SourceType;

    use super::*;

    fn top(was: &str, now: &str) -> Top {
        let alloc = Allocator::default();
        let read = |t| crate::same_code::read(&alloc, SourceType::tsx(), t).unwrap();
        let line = |pos: u32| now[..pos as usize].matches('\n').count() as u32 + 1;
        compare(was, &read(was), &read(now), line)
    }

    fn now(was: &str, now: &str) -> Vec<(u32, u32)> {
        let t = top(was, now);
        assert!(t.gone.is_empty(), "{t:?}");
        t.now
    }

    #[test]
    fn a_changed_or_added_statement() {
        assert_eq!(now("on(() => {\n  a();\n});", "on(() => {\n  a();\n  b();\n});"), [(1, 4)]);
        assert_eq!(now("on(() => {\n  a();\n  b();\n});", "on(() => {\n  a();\n});"), [(1, 3)]);
        assert_eq!(now("a();\nb();", "a();\nc();\nb();"), [(2, 2)]);
        assert_eq!(now("if (x || y) a();", "if (x && y) a();"), [(1, 1)]);
        // Two changes, with one between them that stays.
        assert_eq!(now("a();\nb();\nc();\nd();", "a(1);\nb();\nc(1);\nd();"), [(1, 1), (3, 3)]);
        // The order they run in.
        assert_eq!(now("a();\nb();", "b();\na();"), [(2, 2)]);
    }

    #[test]
    fn what_runs_the_same() {
        for (was, is) in [
            ("on(() => {\n  a();\n});", "// why\non(() => {\n  // because\n  a();\n});"),
            ("on((n) => a(n));", "on((m: number) => a(m));"),
            ("import { a } from 'a';\nimport { b } from 'b';\na(b);", "import { b } from 'b';\nimport { a } from 'a';\na(b);"),
            ("a();\ntype A = 1;\nconst b = 1;", "type A = 2;\nconst b = 2;\na();"),
            ("a();", ";a();"),
        ] {
            assert!(top(was, is).is_empty(), "{is}");
        }
    }

    #[test]
    fn removed_statements() {
        let t = top("const x = 1;\n\nstore.subscribe(() => {\n  a();\n});\nb();", "const x = 1;\nb();");
        assert_eq!(t, Top { now: vec![], gone: vec![(3, "store.subscribe(() => {…".into())] });
        assert_eq!(t.gone_note().unwrap(), "removes top-level code: store.subscribe(() => {… (line 3 before); what it did is not followed");
        assert_eq!(top("a();\nb();\nc();", "b();").gone, [(1, "a()".to_string()), (3, "c()".to_string())]);
    }

    #[test]
    fn without_a_base_the_touched_statements_count() {
        assert_eq!(Top::touched(&[(1, 3), (5, 5)], &[2, 4]).now, [(1, 3)]);
    }
}
