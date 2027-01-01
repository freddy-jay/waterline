//! The files git itself cannot merge, in the graph or not (a translation file, a table of data, a committed build). Two
//! worktrees are merged with each other as they are on disk. With a pull request or a named branch in the pair, each side is first merged
//! into the base as it is now, then the results with each other: what happens when one lands and the other follows. Two
//! that are built on the same compared branch are tried as if it had landed first, as the suggested order has it. An
//! old branch that clashes with the base alone is told apart, so it does not look like a clash with every newer branch.

use std::collections::BTreeSet;
use rustc_hash::FxHashMap as HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

use anyhow::{Result, bail};

use super::{Conflict, Repo, pool, snapshot};
use crate::{cache, diff};

/// A set's commit, and whether it lands on the base (a pull request, a branch named with `--branch`).
pub struct Side<'a> {
    pub set: usize,
    pub head: &'a str,
    pub lands: bool,
    /// The heads of the other sets that it is built on: they land first.
    pub below: Vec<&'a str>,
    /// The worktree and its untracked files, when it holds more than its commit.
    pub disk: Option<(&'a Path, &'a [String])>,
}

pub struct Found {
    /// The pairs that do not merge, in pair order.
    pub pairs: Vec<Conflict>,
    /// The sets that do not merge into the base, when a pull request is compared: each with the files.
    pub base: Vec<(usize, Vec<String>)>,
}

/// Each side as it is now: a commit that holds its uncommitted work too, and the files it changes.
pub struct Read {
    pub heads: Vec<String>,
    pub files: Vec<BTreeSet<String>>,
}

/// Reads one thing about each side or pair, in parallel.
fn all<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> Result<R> + Sync) -> Result<Vec<R>> {
    pool(items, |_, x| f(x), |_| {}).into_iter().collect()
}

pub fn read(repo: &Repo, sides: &[Side]) -> Result<Read> {
    let heads = all(sides, |s| match s.disk {
        Some((d, new)) => snapshot::take(d, s.head, new),
        None => Ok(s.head.to_string()),
    })?;
    let files = all(&heads, |h| changed(repo, h))?;
    Ok(Read { heads, files })
}

/// Compares every pair that `skip` does not leave out.
pub fn find(repo: &Repo, sides: &[Side], read: &Read, skip: impl Fn(usize, usize) -> bool) -> Result<Found> {
    let base = repo.base_rev();
    let Read { heads, files } = read;
    // A pair with no changed file in common merges: only the others are asked of git.
    let mut pairs = Vec::new();
    for (i, a) in sides.iter().enumerate() {
        for (j, b) in sides.iter().enumerate().skip(i + 1) {
            if heads[i] != heads[j] && !skip(a.set, b.set) && !files[i].is_disjoint(&files[j]) {
                pairs.push((i, j));
            }
        }
    }
    let land_any = sides.iter().any(|s| s.lands);
    let clash = all(heads, |h| {
        if !land_any {
            return Ok(Vec::new());
        }
        kept(repo, &[b"merge-base-clash", base.as_bytes(), h.as_bytes()], || Ok(merge(&repo.root, base, h)?.1))
    })?;
    // Each side as it would be on the base, made when a pair that is not kept needs it. One that clashes with the base
    // stays as it is.
    let landed: Vec<OnceLock<String>> = sides.iter().map(|_| OnceLock::new()).collect();
    let land = |i: usize| -> Result<&String> {
        if let Some(c) = landed[i].get() {
            return Ok(c);
        }
        let c = if clash[i].is_empty() { land(&repo.root, base, &heads[i], &sides[i].below)? } else { heads[i].clone() };
        Ok(landed[i].get_or_init(|| c))
    };
    let found = all(&pairs, |&(i, j)| {
        if !sides[i].lands && !sides[j].lands {
            return kept(repo, &[b"merge-worktrees", heads[i].as_bytes(), heads[j].as_bytes()], || Ok(merge(&repo.root, &heads[i], &heads[j])?.1));
        }
        let mut key: Vec<&[u8]> = vec![b"merge-pair", base.as_bytes()];
        for x in [i, j] {
            key.extend([b"side", heads[x].as_bytes()]);
            key.extend(sides[x].below.iter().map(|h| h.as_bytes()));
        }
        kept(repo, &key, || {
            let mut out = merge(&repo.root, land(i)?, land(j)?)?.1;
            // A file that clashes with the base, and that only one of them changed, does not clash with the other. Any
            // other is kept by the name git gives it: a file that one side moved has its new name, which only that side has.
            out.retain(|f| !(clash[i].contains(f) || clash[j].contains(f)) || (files[i].contains(f) && files[j].contains(f)));
            Ok(out)
        })
    })?;
    let made = generated(&repo.root, &found.iter().flatten().collect())?;
    let pairs = pairs
        .into_iter()
        .zip(found)
        .filter(|(_, files)| !files.is_empty())
        .map(|((i, j), files)| {
            let (generated, files) = files.into_iter().partition(|f| made.contains(f));
            Conflict::Merge { a: sides[i].set, b: sides[j].set, files, generated }
        })
        .collect();
    let base = sides.iter().zip(clash).filter(|(_, f)| !f.is_empty()).map(|(s, f)| (s.set, f)).collect();
    Ok(Found { pairs, base })
}

/// An answer that commits fix, kept in the cache.
fn kept(repo: &Repo, key: &[&[u8]], make: impl FnOnce() -> Result<Vec<String>>) -> Result<Vec<String>> {
    let key = cache::key(key);
    if let Some(v) = cache::get(&repo.cache, &key) {
        return Ok(v);
    }
    let v = make()?;
    let _ = cache::put(&repo.cache, &key, &v);
    Ok(v)
}

/// The files `head` changes since it forked from the base; a rename counts under both names.
fn changed(repo: &Repo, head: &str) -> Result<BTreeSet<String>> {
    let Some(from) = repo.merge_base(head) else { return Ok(BTreeSet::new()) };
    between(repo, &from, head)
}

/// The files that differ between two commits.
pub fn between(repo: &Repo, from: &str, to: &str) -> Result<BTreeSet<String>> {
    let text = diff::git(&repo.root, &["diff", "--no-renames", "--name-only", "-z", from, to])?;
    Ok(text.split('\0').filter(|f| !f.is_empty()).map(String::from).collect())
}

/// Merges two commits without a checkout: the merged tree, and the files left in conflict.
fn merge(root: &Path, a: &str, b: &str) -> Result<(String, Vec<String>)> {
    cache::count(&cache::GIT);
    let out = Command::new("git")
        .args(["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", a, b])
        .current_dir(root)
        .output()?;
    // 0: merges, 1: conflicts.
    if !matches!(out.status.code(), Some(0 | 1)) {
        bail!("git 2.38 or later is needed to check merges: git merge-tree: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split('\0').filter(|f| !f.is_empty()).map(String::from);
    Ok((parts.next().unwrap_or_default(), parts.collect()))
}

/// A side merged into the base, as a commit on it that no branch names (git drops it later). What the side is built on
/// is a parent too: git then compares two sides with the same one below them from the base plus that one. The side's own
/// head is not, as commits that two sides share without a set of their own land with each of them.
fn land(root: &Path, base: &str, head: &str, below: &[&str]) -> Result<String> {
    let (tree, _) = merge(root, base, head)?;
    snapshot::commit(root, &tree, &[&[base], below].concat())
}

/// Those of `files` that `.gitattributes` marks `linguist-generated`, as GitHub reads it.
fn generated(root: &Path, files: &BTreeSet<&String>) -> Result<BTreeSet<String>> {
    if files.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut args = vec!["check-attr", "-z", "linguist-generated", "--"];
    args.extend(files.iter().map(|f| f.as_str()));
    let text = diff::git(root, &args)?;
    let fields: Vec<&str> = text.split('\0').collect();
    let by_file: HashMap<&str, &str> = fields.chunks_exact(3).map(|c| (c[0], c[2])).collect();
    Ok(by_file.into_iter().filter(|(_, v)| matches!(*v, "set" | "true")).map(|(f, _)| f.to_string()).collect())
}
