//! The base a worktree's branch is checked against: the repo's default branch, or the parent branch this worktree
//! set with `waterline base REF`, for a branch built on another one. Kept in the worktree's own git directory, so
//! each worktree has its own and nothing is committed.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::default_branch::{self, Ask};
use crate::diff;

/// Where the base came from: said with it, so a reader knows what the counts are against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Set for this worktree with `waterline base REF`.
    Worktree,
    /// `base` in waterline.toml.
    Config,
    /// The repo's default branch.
    Default,
}

fn file(root: &Path) -> Result<PathBuf> {
    Ok(crate::hook::state_dir(root)?.join("base"))
}

/// The base this worktree set, if any.
pub fn get(root: &Path) -> Result<Option<String>> {
    Ok(std::fs::read_to_string(file(root)?).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
}

/// The base to check this worktree's branch against, and where it came from: the worktree's own, else the repo's
/// default branch. `config`: the file given with `--config`.
pub fn resolve(root: &Path, config: Option<&Path>, ask: Ask) -> Result<(String, Source)> {
    match get(root)? {
        Some(b) => Ok((b, Source::Worktree)),
        None => Ok(match default_branch::find(root, config, ask)? {
            (b, default_branch::From::Config) => (b, Source::Config),
            (b, default_branch::From::Repo) => (b, Source::Default),
        }),
    }
}

/// `base`, or the worktree's base when it is empty (as `--diff` with no value gives).
pub fn or_resolved(root: &Path, base: &str, config: Option<&Path>, ask: Ask) -> Result<String> {
    if base.is_empty() { Ok(resolve(root, config, ask)?.0) } else { Ok(base.to_string()) }
}

/// Whether `rev` can go to git as a revision: git would read one that starts with `-` as an option.
pub fn is_revision(rev: &str) -> bool {
    !rev.is_empty() && !rev.starts_with('-') && !rev.chars().any(char::is_whitespace)
}

/// Sets this worktree's base. `rev` must name a commit.
pub fn set(root: &Path, rev: &str) -> Result<()> {
    if !is_revision(rev) {
        bail!("{rev:?}: not a revision");
    }
    if diff::git(root, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")]).is_err() {
        bail!("{rev}: no such commit or branch here");
    }
    let f = file(root)?;
    std::fs::create_dir_all(f.parent().expect("the state dir"))?;
    std::fs::write(f, format!("{rev}\n"))?;
    Ok(())
}

/// Forgets this worktree's base: back to the repo's default branch.
pub fn clear(root: &Path) -> Result<()> {
    match std::fs::remove_file(file(root)?) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// `waterline base [REF] [--clear]`: set, clear or show this worktree's base.
pub fn run(root: &Path, config: Option<&Path>, rev: Option<&str>, clear_it: bool) -> Result<()> {
    if clear_it {
        clear(root)?;
    } else if let Some(rev) = rev {
        set(root, rev)?;
    }
    let (b, from) = resolve(root, config, Ask::Always)?;
    match from {
        Source::Worktree => println!("{b} (set for this worktree; `waterline base --clear` to use the default branch)"),
        Source::Config => println!("{b} (`base` in waterline.toml; `waterline base REF` to check this worktree against another)"),
        Source::Default => println!("{b} (the repo's default branch; `waterline base REF` to check this worktree against another)"),
    }
    Ok(())
}
