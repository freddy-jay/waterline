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
/// another branch is no edit of its own. `only`: the files to ask about, so that git need not look at all the others of
/// a large app. Empty: every file.
pub fn find(root: &Path, since: &str, only: &[&str]) -> Option<Recent> {
    // A command line holds so many. The names are no patterns.
    let only = if only.len() > 500 { &[] } else { only };
    let ask = |args: &[&str], only: &[&str]| {
        let v: Vec<&str> = ["--literal-pathspecs", "-c", "core.quotePath=false"].iter().chain(args).chain(["--"].iter().filter(|_| !only.is_empty())).chain(only).copied().collect();
        git(root, &v).ok()
    };
    const NAMES: [&str; 4] = ["diff", "--name-only", "--no-renames", "--no-ext-diff"];
    let set = |t: &str| t.lines().filter(|l| !l.is_empty()).map(String::from).collect::<BTreeSet<_>>();
    // HEAD, then its parents.
    let parents = || git(root, &["rev-list", "--parents", "-n1", "HEAD"]).ok();
    // Not `diff HEAD -- FILES`: over a large index that takes git seconds. The two halves of it are quick.
    let edited = || ask(&NAMES, only);
    let staged = || ask(&[&NAMES[..], &["--cached", "HEAD"]].concat(), &[]);
    let new = || ask(&["ls-files", "--others", "--exclude-standard"], only);
    let ((line, edited), (staged, new)) = rayon::join(|| rayon::join(parents, edited), || rayon::join(staged, new));
    let line = line?;
    let commits: Vec<&str> = line.split_whitespace().collect();
    if commits.first() == Some(&since) {
        return None;
    }
    let files: BTreeSet<String> = [edited?, staged?, new?].iter().flat_map(|t| set(t)).collect();
    if !files.is_empty() {
        return Some(Recent { rev: "HEAD", files });
    }
    match commits[..] {
        [_, parent] if parent != since => Some(Recent { rev: "HEAD~1", files: set(&ask(&[&NAMES[..], &["HEAD~1", "HEAD"]].concat(), &[])?) }),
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
