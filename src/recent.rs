//! The newest part of a long change: what is not committed yet, else the last commit. A review of a branch with weeks
//! of work hides the edit just made among the rest, so it says how much of it is new and how to review that alone.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};

use crate::diff::git;

/// With no more changes than this, the newest are easy to find in the list.
pub const MANY: usize = 12;

#[derive(Debug, PartialEq)]
pub struct Recent {
    /// What `--diff` takes to review it alone: `HEAD`, or `HEAD~1` when everything is committed.
    pub rev: &'static str,
    /// Its files, new and deleted ones included.
    pub files: BTreeSet<String>,
}

/// None when it is all that changed since the commit `since`, or when git cannot tell. A last commit that merges
/// another branch is no edit of its own.
pub fn find(root: &Path, since: &str) -> Option<Recent> {
    let names = |rev: &str| git(root, &["-c", "core.quotePath=false", "diff", "--name-only", "--no-renames", "--no-ext-diff", rev]).ok();
    let set = |t: &str| t.lines().filter(|l| !l.is_empty()).map(String::from).collect::<BTreeSet<_>>();
    let untracked = || git(root, &["-c", "core.quotePath=false", "ls-files", "--others", "--exclude-standard"]).ok();
    // HEAD, then its parents.
    let parents = || git(root, &["rev-list", "--parents", "-n1", "HEAD"]).ok();
    let (line, (open, new)) = rayon::join(parents, || rayon::join(|| names("HEAD"), untracked));
    let line = line?;
    let commits: Vec<&str> = line.split_whitespace().collect();
    if commits.first() == Some(&since) {
        return None;
    }
    let mut files = set(&open?);
    files.extend(set(&new?));
    if !files.is_empty() {
        return Some(Recent { rev: "HEAD", files });
    }
    match commits[..] {
        [_, parent] if parent != since => Some(Recent { rev: "HEAD~1", files: set(&names("HEAD~1")?) }),
        _ => None,
    }
}

impl Recent {
    /// With the files of `changed` it holds. None when that is none or all of them.
    pub fn part<'a>(self, changed: impl Iterator<Item = &'a String>) -> Option<(Recent, Vec<String>)> {
        let (new, old): (Vec<&String>, Vec<&String>) = changed.partition(|f| self.files.contains(*f));
        (!new.is_empty() && !old.is_empty()).then(|| (self, new.into_iter().cloned().collect()))
    }

    pub fn text(&self, n: usize) -> String {
        let when = if self.rev == "HEAD" { "since your last commit" } else { "in your last commit" };
        format!("{n} of them {when}; to review only that: {}", self.command())
    }

    fn command(&self) -> String {
        format!("waterline --review --diff {}", self.rev)
    }

    pub fn json(&self, changed: &[impl serde::Serialize]) -> Value {
        json!({ "diff": self.rev, "changed": changed })
    }
}
