//! The repo's default branch, as a ref to diff against. `base` in waterline.toml wins; then what the clone records
//! (`origin/HEAD`). A clone that records none (a cloud session's, a single-branch one) asks the remote for its default
//! branch, once: the answer is kept in the git common directory, for every worktree. `main` or `master` is a guess, for
//! a repo with no remote or one that does not answer: a clone can hold a `main` that is not the default branch.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use crate::diff::{common_dir, git};

/// Where the default branch came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    /// `base` in waterline.toml.
    Config,
    /// The clone or its remote.
    Repo,
}

/// Whether to ask a remote that did not answer a moment ago.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// A command run by hand: the person may have just fixed the connection. Spaced too when there is a `main` or
    /// `master` to use instead.
    Always,
    /// A hook: not again for `RETRY`, so an unreachable remote does not slow every event.
    Spaced,
}

/// The repo has no commit yet, so there is no branch to compare with. Its own type: a summary then has nothing to say,
/// which is not a failure (a pre-commit hook runs before the first commit too).
#[derive(Debug)]
pub struct NoCommits;

impl std::fmt::Display for NoCommits {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("this repo has no commits yet, so there is no branch to compare with")
    }
}

impl std::error::Error for NoCommits {}

/// The longest wait for the remote.
const LIMIT: Duration = Duration::from_secs(4);
const RETRY: Duration = Duration::from_secs(600);
const KEPT: &str = "default-branch";
const TRIED: &str = "default-branch-tried";

/// The default branch as a ref that exists here, and where it came from. `config`: the file given with `--config`.
pub fn find(root: &Path, config: Option<&Path>, ask: Ask) -> Result<(String, From)> {
    if let Some(name) = crate::config::base(root, config)? {
        return match local(root, &name) {
            Some(r) => Ok((r, From::Config)),
            None if no_commits(root) => Err(NoCommits.into()),
            None => bail!("base = {name:?} in waterline.toml: {}", not_here(&name)),
        };
    }
    if let Ok(r) = git(root, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]) {
        return Ok((r, From::Repo));
    }
    let state = common_dir(root)?.join("waterline");
    let kept = std::fs::read_to_string(state.join(KEPT)).ok().map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
    if let Some(r) = kept.as_deref().and_then(|n| local(root, n)) {
        return Ok((r, From::Repo));
    }
    let guess = ["origin/main", "origin/master", "main", "master"].into_iter().find(|r| exists(root, r));
    // A kept name whose branch is not here may be out of date: ask again. Without an answer it still stands: the
    // guess is then known to be another branch.
    match (ask_once(root, &state, ask, guess.is_some()).or(kept), guess) {
        (Some(name), _) => match local(root, &name) {
            Some(r) => Ok((r, From::Repo)),
            None => bail!("the default branch is {name}: {}", not_here(&name)),
        },
        (None, Some(r)) => Ok((r.to_string(), From::Repo)),
        (None, None) if no_commits(root) => Err(NoCommits.into()),
        (None, None) => bail!("no default branch found; pass one: --diff <base>, or set base = \"<branch>\" in waterline.toml"),
    }
}

fn not_here(name: &str) -> String {
    let name = name.strip_prefix("origin/").unwrap_or(name);
    format!("no such branch in this clone; get it with `git fetch origin {name}:refs/remotes/origin/{name}`")
}

/// Whether no branch, tag or HEAD here names a commit. False when git cannot tell.
fn no_commits(root: &Path) -> bool {
    git(root, &["rev-list", "--all", "--max-count=1"]).is_ok_and(|o| o.trim().is_empty())
}

fn exists(root: &Path, rev: &str) -> bool {
    git(root, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")]).is_ok()
}

/// `name` as a ref here: the remote's copy first, which a stale local branch does not hide.
fn local(root: &Path, name: &str) -> Option<String> {
    if !crate::base::is_revision(name) {
        return None;
    }
    [format!("origin/{name}"), name.to_string()].into_iter().find(|r| exists(root, r))
}

/// The remote's default branch, kept in `state` once known. A state directory that cannot be written costs only the
/// memory of it. `guess`: there is a branch to use without an answer, so offline work does not wait on every command.
fn ask_once(root: &Path, state: &Path, ask: Ask, guess: bool) -> Option<String> {
    let tried = state.join(TRIED);
    let age = std::fs::metadata(&tried).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
    let wait = match ask {
        Ask::Spaced => age.is_some_and(|a| a < RETRY),
        // A mark this new may be a hook still asking in the background: it is no failure yet.
        Ask::Always => guess && age.is_some_and(|a| a > LIMIT + Duration::from_secs(1) && a < RETRY),
    };
    if wait {
        return None;
    }
    // Nothing to ask: no remote.
    git(root, &["config", "--get", "remote.origin.url"]).ok()?;
    // Marked before asking, so a hook killed meanwhile counts as a try. The mark stays after an answer: when the
    // branch itself is not in the clone, hooks do not ask on every event.
    let _ = std::fs::create_dir_all(state);
    let _ = std::fs::write(&tried, "");
    let name = answer(root)?;
    let tmp: PathBuf = state.join(format!("{KEPT}.{}", std::process::id()));
    if std::fs::write(&tmp, format!("{name}\n")).is_ok() {
        let _ = std::fs::rename(&tmp, state.join(KEPT));
    }
    Some(name)
}

/// The remote's answer. A run asks it once, also when it looks for its base again (`ahead`).
fn answer(root: &Path) -> Option<String> {
    static ASKED: Mutex<BTreeMap<PathBuf, Option<String>>> = Mutex::new(BTreeMap::new());
    ASKED.lock().unwrap().entry(root.to_path_buf()).or_insert_with(|| remote_head(root)).clone()
}

/// `git ls-remote --symref origin HEAD`, stopped after `LIMIT`. It never asks for a password: a prompt would hang a
/// hook, so a remote that needs one counts as unreachable.
fn remote_head(root: &Path) -> Option<String> {
    let mut child = Command::new("git")
        .args(["ls-remote", "--symref", "origin", "HEAD"])
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_ASKPASS", "false")
        .env("SSH_ASKPASS", "false")
        .env("SSH_ASKPASS_REQUIRE", "force")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let t0 = Instant::now();
    // The answer is two short lines, so it fits the pipe: read it after git ends.
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if t0.elapsed() < LIMIT => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let mut text = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut text).ok()?;
    if ok { parse(&text) } else { None }
}

/// The branch in `ref: refs/heads/trunk\tHEAD`.
fn parse(text: &str) -> Option<String> {
    let name = text.lines().find_map(|l| l.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD"))?;
    crate::base::is_revision(name).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_symref_line() {
        assert_eq!(parse("ref: refs/heads/team/trunk\tHEAD\n0a1b\tHEAD\n").as_deref(), Some("team/trunk"));
        // A detached remote HEAD, or a server too old to say: no name.
        assert_eq!(parse("0a1b\tHEAD\n"), None);
        assert_eq!(parse("ref: refs/heads/--output=x\tHEAD\n"), None);
    }
}
