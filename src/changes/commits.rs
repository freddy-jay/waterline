//! The commits that changed a declaration since the base, read with `git log -L`, which also finds one that only
//! removed lines.

use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use crate::diff::git;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Commit {
    pub id: String,
    pub subject: String,
}

/// Who changed one place, the newest first.
#[derive(Debug, Default, Clone)]
pub struct Commits {
    pub list: Vec<Commit>,
    /// It also has edits that are not committed.
    pub uncommitted: bool,
}

pub struct History<'r> {
    root: &'r Path,
    /// The commit the change is read against.
    since: &'r str,
    /// Files that differ from HEAD.
    edited: HashSet<String>,
}

impl<'r> History<'r> {
    pub fn new(root: &'r Path, since: &'r str) -> Self {
        let edited = git(root, &["-c", "core.quotePath=false", "diff", "--name-only", "--no-renames", "HEAD"]).unwrap_or_default();
        History { root, since, edited: edited.lines().map(String::from).collect() }
    }

    fn log(&self, more: &[&str]) -> Vec<Commit> {
        let range = format!("{}..HEAD", self.since);
        let mut args = vec!["log", "--no-color", "-s", "--format=%h%x09%s"];
        args.push(&range);
        args.extend(more);
        let out = git(self.root, &args).unwrap_or_default();
        out.lines().filter_map(|l| l.split_once('\t')).map(|(id, s)| Commit { id: id.into(), subject: s.into() }).collect()
    }

    /// Who changed `lines` of the file as it is now; the whole file with None.
    pub fn of(&self, file: &str, lines: Option<(u32, u32)>) -> Commits {
        let edited = self.edited.contains(file);
        let at_head = match lines {
            Some(l) if edited => {
                let diff = git(self.root, &["diff", "-U0", "--no-color", "--no-ext-diff", "HEAD", "--", file]).unwrap_or_default();
                back(&diff, l)
            }
            Some(l) => (Some(l), false),
            None => (None, edited),
        };
        let list = match at_head {
            (Some((a, b)), _) => self.log(&[&format!("-L{a},{b}:{file}")]),
            // All of it is new.
            (None, _) if lines.is_some() => Vec::new(),
            (None, _) => self.log(&["--", file]),
        };
        // A file git does not know yet has no commit and is in no diff.
        Commits { uncommitted: at_head.1 || (list.is_empty() && !edited), list }
    }
}

/// Where the lines `a..=b` of the edited file are at HEAD (None when all are new), and whether an edit touches them.
/// `diff`: from HEAD, without context.
fn back(diff: &str, (a, b): (u32, u32)) -> (Option<(u32, u32)>, bool) {
    let mut touched = false;
    // How far lines have moved before `a`, and up to `b`.
    let (mut from, mut to) = (a as i64, b as i64);
    for h in diff.lines().filter_map(|l| l.strip_prefix("@@ -")) {
        let pair = |s: &str| -> Option<(i64, i64)> {
            let (at, n) = s.split_once(',').unwrap_or((s, "1"));
            Some((at.parse().ok()?, n.parse().ok()?))
        };
        let mut it = h.split(' ');
        let (Some((_, old)), Some((at, new))) = (it.next().and_then(pair), it.next().and_then(|p| pair(p.trim_start_matches('+')))) else { continue };
        // A hunk that only removes lines sits after line `at`.
        let (first, last) = if new == 0 { (at + 1, at) } else { (at, at + new - 1) };
        let (a, b) = (a as i64, b as i64);
        if first > b {
            break;
        }
        if last < a {
            from += old - new;
            to += old - new;
            continue;
        }
        touched = true;
        // Of a hunk that starts above `a`, the old lines cannot be told apart: all of them count.
        from -= (a - first).max(0);
        to += old - (last.min(b) - first + 1).max(0);
    }
    ((from <= to && from > 0).then_some((from as u32, to as u32)), touched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_go_back_to_head() {
        // Two lines added above, one line changed inside, one removed inside.
        assert_eq!(back("@@ -0,0 +1,2 @@", (5, 9)), (Some((3, 7)), false));
        assert_eq!(back("@@ -6 +6 @@", (5, 9)), (Some((5, 9)), true));
        assert_eq!(back("@@ -7,2 +6,0 @@", (5, 9)), (Some((5, 11)), true));
        // Below it.
        assert_eq!(back("@@ -20,3 +20 @@", (5, 9)), (Some((5, 9)), false));
        // All new.
        assert_eq!(back("@@ -4,0 +5,5 @@", (5, 9)), (None, true));
        assert!(back("@@ -4,0 +4,8 @@", (5, 9)).1);
        // Removed just above.
        assert_eq!(back("@@ -3,2 +2,0 @@", (5, 9)), (Some((7, 11)), false));
    }
}
