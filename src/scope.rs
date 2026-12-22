//! The first line of `--review`: how many files changed, how many of them the review read, and what became of the
//! rest, so that this line alone never passes a part of the change off as all of it.

/// Changed files a review has no row for, besides those outside the graph.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Left {
    pub deleted: usize,
    /// Files git lists with no text to map: binary, empty, or only renamed or given another mode.
    pub no_text: usize,
    /// Test files, which `--tests` reports in its own section.
    pub tests: usize,
}

impl Left {
    /// Counts the files of a `git diff` that name no new side (`+++ b/`), which `diff::parse_diff` leaves out.
    pub fn of_diff(text: &str) -> Left {
        let mut left = Left::default();
        // The file being read, while no new side was seen: whether it is deleted.
        let mut open: Option<bool> = None;
        let mut close = |open: Option<bool>| match open {
            Some(true) => left.deleted += 1,
            Some(false) => left.no_text += 1,
            None => {}
        };
        // Lines of the files' own text start with `+`, `-` or `\`, so they never look like these headers.
        for ln in text.lines() {
            if ln.starts_with("diff --git ") {
                close(open.replace(false));
            } else if ln.starts_with("deleted file mode ") {
                open = Some(true);
            } else if ln.starts_with("+++ b/") {
                open = None;
            }
        }
        close(open);
        left
    }
}

/// `Review · 3 files changed since main (1a2b3c4) · 1 reviewed · 2 outside the graph`. The counts after the total add
/// up to it, and are left out when every changed file was reviewed.
pub fn head(reviewed: usize, outside: usize, left: Left, base: Option<(&str, &str)>) -> String {
    let rest = [
        (outside, "outside the graph"),
        (left.tests, if left.tests == 1 { "test file" } else { "test files" }),
        (left.deleted, "deleted"),
        (left.no_text, "without a text diff"),
    ];
    let total = reviewed + rest.iter().map(|(n, _)| n).sum::<usize>();
    let mut head = format!("Review · {total} {} changed", if total == 1 { "file" } else { "files" });
    if let Some((b, m)) = base {
        head += &format!(" since {b} ({})", m.get(..7).unwrap_or(m));
    }
    if total > reviewed {
        head += &format!(" · {reviewed} reviewed");
        for (n, what) in rest.iter().filter(|(n, _)| *n > 0) {
            head += &format!(" · {n} {what}");
        }
    }
    head
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_files_with_no_new_side() {
        let d = "diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1 +1 @@\n-x\n+diff --git a/n b/n\n\
                 diff --git a/gone.ts b/gone.ts\ndeleted file mode 100644\n--- a/gone.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n\
                 diff --git a/i.png b/i.png\nindex 1..2 100644\nBinary files a/i.png and b/i.png differ\n\
                 diff --git a/old.ts b/new.ts\nsimilarity index 100%\nrename from old.ts\nrename to new.ts\n";
        assert_eq!(Left::of_diff(d), Left { deleted: 1, no_text: 2, tests: 0 });
        assert_eq!(Left::of_diff(""), Left::default());
    }

    #[test]
    fn head_adds_up() {
        assert_eq!(head(1, 0, Left::default(), None), "Review · 1 file changed");
        assert_eq!(head(2, 0, Left::default(), Some(("main", "1a2b3c4d5"))), "Review · 2 files changed since main (1a2b3c4)");
        let left = Left { deleted: 1, no_text: 1, tests: 1 };
        assert_eq!(
            head(0, 2, left, None),
            "Review · 5 files changed · 0 reviewed · 2 outside the graph · 1 test file · 1 deleted · 1 without a text diff"
        );
    }
}
