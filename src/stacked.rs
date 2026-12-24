//! Whether the branch is built on another one that is not in the base: its changes are then counted as this branch's.
//! Only said, with the command that sets the parent as the base (`waterline base`): choosing it unasked could be wrong.

use rustc_hash::FxHashMap as HashMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::diff::git;

#[derive(Debug, PartialEq)]
pub struct Stacked {
    /// The nearest branch below this one: `parent`, or `origin/parent` when there is no local one there.
    pub on: String,
    /// Its commits that are not in the base.
    pub commits: usize,
}

/// The nearest local or `origin/` branch whose tip HEAD contains and `base` does not. A branch at HEAD itself is left
/// out: git does not say which of the two is the parent.
pub fn find(root: &Path, base: &str) -> Option<Stacked> {
    let format = "--format=%(HEAD)%09%(symref)%09%(objectname)%09%(refname:short)";
    let refs = git(root, &["for-each-ref", "--merged=HEAD", &format!("--no-merged={base}"), format, "refs/heads", "refs/remotes/origin"]).ok()?;
    let rows: Vec<Vec<&str>> = refs.lines().map(|l| l.split('\t').collect()).filter(|r: &Vec<&str>| r.len() == 4).collect();
    let current = rows.iter().find(|r| r[0] == "*").map(|r| r[3]);
    // The default branch, with work that is not pushed: it is built on no other.
    if current.is_some_and(|c| c == base.strip_prefix("origin/").unwrap_or(base)) {
        return None;
    }
    let pushed = current.map(|c| format!("origin/{c}"));
    let mut tips: HashMap<&str, &str> = HashMap::default();
    for r in &rows {
        // `symref`: `origin/HEAD`, another name of a listed branch.
        if r[0] != "*" && r[1].is_empty() && Some(r[3]) != pushed.as_deref() && is_plain(r[3]) {
            // Local branches are listed first.
            tips.entry(r[2]).or_insert(r[3]);
        }
    }
    if tips.is_empty() {
        return None;
    }
    // Every commit comes before its parents, so the first tip is the nearest. The first line is HEAD.
    let not_base = format!("^{base}");
    let commits = git(root, &["rev-list", "--topo-order", "HEAD", &not_base]).ok()?;
    let (tip, on) = commits.lines().skip(1).find_map(|c| tips.get_key_value(c))?;
    let commits = git(root, &["rev-list", "--count", tip, &not_base]).ok()?.parse().ok()?;
    Some(Stacked { on: on.to_string(), commits })
}

/// The name goes into a command to run, and a branch may be called `$(...)`: such a name is not suggested.
fn is_plain(name: &str) -> bool {
    !name.starts_with('-') && name.chars().all(|c| c.is_alphanumeric() || "/._-+@#=".contains(c))
}

impl Stacked {
    pub fn text(&self) -> String {
        let Stacked { on, commits } = self;
        format!("Includes {commits} {} of {on}; to check this branch alone: waterline base {on}", if *commits == 1 { "commit" } else { "commits" })
    }

    pub fn json(&self) -> Value {
        json!({ "on": self.on, "commits": self.commits })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_names_go_into_the_command() {
        assert!(is_plain("feat/cards-2") && is_plain("origin/user_1/fix.x"));
        assert!(!is_plain("x$(touch${IFS}y)") && !is_plain("a;b") && !is_plain("a`b`") && !is_plain("-x"));
    }
}
