//! The lines of a diff that hold only comments or nothing. Beside a real edit in the same declaration, they are no
//! change of their own. A line of code that became a comment still is one.

use rustc_hash::FxHashSet as HashSet;

use oxc_ast::ast::{Program, TemplateLiteral};
use oxc_ast_visit::{Visit, walk};

use crate::props::Hunk;

/// The touched lines of the current version that only comments or blank lines account for.
pub fn of(was: (&str, &Program), now: (&str, &Program), hunks: &[Hunk]) -> HashSet<u32> {
    let (before, after) = (quiet(was.0, was.1), quiet(now.0, now.1));
    let (mut out, mut code) = (HashSet::default(), HashSet::default());
    // Lines the hunks so far added and removed.
    let (mut added, mut removed) = (0, 0);
    for h in hunks {
        // A pure deletion sits after line `start`, and touches the lines on both sides.
        let first = if h.count == 0 { h.start + 1 } else { h.start };
        let old = first + removed - added;
        let was_code = (old..old + h.old.len()).any(|l| !before.contains(&(l as u32)));
        let lines = if h.count == 0 { h.start..h.start + 2 } else { h.start..h.start + h.count };
        for l in lines.map(|l| l as u32) {
            let is_quiet = !was_code && (h.count == 0 || after.contains(&l));
            if is_quiet { &mut out } else { &mut code }.insert(l);
        }
        added += h.count;
        removed += h.old.len();
    }
    out.retain(|l| !code.contains(l));
    out
}

/// The lines with only a comment, `{/* one in JSX */}` too, or with nothing.
fn quiet(text: &str, program: &Program) -> HashSet<u32> {
    let starts: Vec<usize> = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1)).collect();
    let line = |pos: u32| starts.partition_point(|&s| s <= pos as usize);
    let end = |l: usize| starts.get(l).copied().unwrap_or(text.len());
    let mut out: HashSet<u32> = (1..=starts.len()).filter(|&l| text[starts[l - 1]..end(l)].trim().is_empty()).map(|l| l as u32).collect();
    for c in &program.comments {
        let (a, b) = (line(c.span.start), line(c.span.end));
        let around = (text[starts[a - 1]..c.span.start as usize].trim(), text[c.span.end as usize..end(b)].trim());
        if matches!(around, ("", "") | ("{", "}")) {
            out.extend(a as u32..=b as u32);
        }
    }
    // A blank line inside a template string is part of the string.
    let mut texts = Texts(Vec::new());
    texts.visit_program(program);
    for (a, b) in texts.0 {
        for l in line(a)..=line(b) {
            out.remove(&(l as u32));
        }
    }
    out
}

struct Texts(Vec<(u32, u32)>);

impl<'a> Visit<'a> for Texts {
    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        self.0.extend(it.quasis.iter().map(|q| (q.span.start, q.span.end)));
        walk::walk_template_literal(self, it);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    use super::*;

    fn lines(was: &str, now: &str, diff: &str) -> Vec<u32> {
        let alloc = Allocator::default();
        let read = |t| Parser::new(&alloc, t, SourceType::from_path(Path::new("a.tsx")).unwrap()).parse().program;
        let hunks = crate::props::hunks(&format!("--- a/a.tsx\n+++ b/a.tsx\n{diff}"));
        assert_eq!(crate::props::undo(now, &hunks["a.tsx"]).as_deref(), Some(was));
        let mut out: Vec<u32> = of((was, &read(was)), (now, &read(now)), &hunks["a.tsx"]).into_iter().collect();
        out.sort();
        out
    }

    #[test]
    fn added_removed_and_reworded_comments() {
        assert_eq!(lines("a();\nb();\n", "a();\n// why\n\nb();\n", "@@ -1,0 +2,2 @@\n+// why\n+\n"), [2, 3]);
        assert_eq!(lines("a();\n/* why\n   so */\nb();\n", "a();\nb();\n", "@@ -2,2 +1,0 @@\n-/* why\n-   so */\n"), [1, 2]);
        assert_eq!(lines("// a\na();\n", "// b\na();\n", "@@ -1 +1 @@\n-// a\n+// b\n"), [1]);
        assert_eq!(lines("<A>\n  <B />\n</A>;\n", "<A>\n  {/* why */}\n  <B />\n</A>;\n", "@@ -1,0 +2 @@\n+  {/* why */}\n"), [2]);
    }

    #[test]
    fn code_is_a_change() {
        // Code that became a comment, and code added with one.
        assert_eq!(lines("a();\nb();\n", "a();\n// b();\n", "@@ -2 +2 @@\n-b();\n+// b();\n"), [0u32; 0]);
        assert_eq!(lines("a();\n", "a();\n// why\nb();\n", "@@ -1,0 +2,2 @@\n+// why\n+b();\n"), [2]);
        // A line beside a removed comment that changed too.
        assert_eq!(lines("a();\n// why\nb();\nc();\n", "a();\nb();\nd();\n", "@@ -2 +1,0 @@\n-// why\n@@ -4 +3 @@\n-c();\n+d();\n"), [1, 2]);
        assert_eq!(lines("// why\na();\nb();\n", "a(1);\nb();\n", "@@ -1,2 +1 @@\n-// why\n-a();\n+a(1);\n"), [0u32; 0]);
        // Text that looks like a comment or a blank line.
        assert_eq!(lines("f(`a\nb`);\n", "f(`a\n\n// c\nb`);\n", "@@ -1,0 +2,2 @@\n+\n+// c\n"), [0u32; 0]);
    }
}
