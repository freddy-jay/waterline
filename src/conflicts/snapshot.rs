//! A worktree as it is on disk, as a commit that no branch names: git can then merge work that is not committed yet. It
//! is made with an index of its own, so the worktree, its index and its branch stay as they are, and git drops the
//! commit later.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Result, bail};

use crate::{cache, diff};

/// A commit of `tree` on `parents`, the same one every time, so a second run adds nothing; and no identity is needed.
pub fn commit(root: &Path, tree: &str, parents: &[&str]) -> Result<String> {
    let mut c = Command::new("git");
    c.args(["-c", "commit.gpgSign=false", "commit-tree", tree, "-m", "waterline"]).current_dir(root);
    c.args(parents.iter().flat_map(|h| ["-p", h]));
    for who in ["AUTHOR", "COMMITTER"] {
        c.env(format!("GIT_{who}_NAME"), "waterline").env(format!("GIT_{who}_EMAIL"), "waterline@localhost");
        c.env(format!("GIT_{who}_DATE"), "2000-01-01T00:00:00Z");
    }
    said(c)
}

/// The worktree at `wroot`, on `head`, with its edits and those of the untracked files that are no larger than
/// what a review reads.
pub fn take(wroot: &Path, head: &str, untracked: &[String]) -> Result<String> {
    let index = Index::copy(wroot)?;
    let git = |args: &[&str]| {
        let mut c = Command::new("git");
        c.args(args).current_dir(wroot).env("GIT_INDEX_FILE", &index.0).stdin(Stdio::null());
        c
    };
    said(git(&["-c", "core.fsmonitor=false", "add", "-u", "."]))?;
    let small = |f: &&String| std::fs::symlink_metadata(wroot.join(f)).is_ok_and(|m| m.is_file() && m.len() <= super::BIG);
    let new: Vec<&str> = untracked.iter().filter(small).map(String::as_str).collect();
    if !new.is_empty() {
        let mut c = git(&["--literal-pathspecs", "add", "--pathspec-from-file=-", "--pathspec-file-nul"]);
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        if let Some(mut to) = child.stdin.take() {
            let _ = to.write_all(new.join("\0").as_bytes());
        }
        // One that is gone by now, or cannot be read, is only left out.
        child.wait()?;
    }
    let tree = said(git(&["write-tree"]))?;
    commit(wroot, &tree, &[head])
}

/// A copy of the worktree's index, removed at the end.
struct Index(PathBuf);

impl Index {
    fn copy(wroot: &Path) -> Result<Index> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let from = wroot.join(diff::git(wroot, &["rev-parse", "--git-path", "index"])?);
        let to = Index(from.with_file_name(format!("waterline-index-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))));
        std::fs::copy(&from, &to.0)?;
        // Git reads a file again when it is as new as the index: with the time of the copy, it would miss an edit made
        // right after a checkout.
        let time = std::fs::metadata(&from)?.modified()?;
        std::fs::File::options().write(true).open(&to.0)?.set_modified(time)?;
        Ok(to)
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Runs git and gives what it prints.
fn said(mut c: Command) -> Result<String> {
    cache::count(&cache::GIT);
    let out = c.output()?;
    if !out.status.success() {
        let args: Vec<_> = c.get_args().map(|a| a.to_string_lossy()).collect();
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
