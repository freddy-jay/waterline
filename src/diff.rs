//! A git diff to changed declarations: hunks are mapped onto declaration line ranges, a new file (staged
//! or not) is every declaration in it, and a hunk that touches only imports or comments reaches nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::scope::Left;

/// Changed files and their touched lines (None: a new file, staged or not).
pub type Touched = BTreeMap<String, Option<Vec<u32>>>;

pub fn git(root: &Path, args: &[&str]) -> Result<String> {
    crate::cache::count(&crate::cache::GIT);
    let t0 = std::time::Instant::now();
    // Git's parallel index preload costs more than it saves on these small reads (30 ms to under 10 for a status of
    // a 9,000-file checkout on macOS), above all with several worktrees read at once.
    let out = Command::new("git")
        .args(["-c", "core.preloadIndex=false"])
        .args(args)
        .current_dir(root)
        .output()
        .context("running git")?;
    crate::cache::since(&crate::cache::GIT_US, t0);
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// The checkout's git directory (`.git`, or the one a linked worktree's `.git` file names), read without running git
/// when `root` is the top of the checkout.
pub fn git_dir(root: &Path) -> Result<PathBuf> {
    let dot = root.join(".git");
    if dot.is_dir() {
        return Ok(dot.canonicalize()?);
    }
    if let Some(d) = std::fs::read_to_string(&dot).ok().and_then(|t| t.trim().strip_prefix("gitdir: ").map(PathBuf::from)) {
        return Ok(root.join(d).canonicalize()?);
    }
    Ok(root.join(git(root, &["rev-parse", "--git-dir"])?).canonicalize()?)
}

/// The repo's git common directory: the same for every worktree of it.
pub fn common_dir(root: &Path) -> Result<PathBuf> {
    let gd = git_dir(root)?;
    match std::fs::read_to_string(gd.join("commondir")) {
        Ok(c) => Ok(gd.join(c.trim()).canonicalize()?),
        Err(_) if gd.join("HEAD").exists() => Ok(gd),
        Err(_) => Ok(root.join(git(root, &["rev-parse", "--git-common-dir"])?.trim()).canonicalize()?),
    }
}

/// The repo's default branch as a ref to diff against: `origin/HEAD`'s target, else `origin/main`, `main`, `master`.
pub fn default_base(root: &Path) -> Result<String> {
    if let Ok(r) = git(
        root,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        return Ok(r);
    }
    for r in ["origin/main", "origin/master", "main", "master"] {
        if git(root, &["rev-parse", "--verify", "--quiet", r]).is_ok() {
            return Ok(r.to_string());
        }
    }
    bail!("no default branch found; pass one: --diff <base>")
}

/// The commit HEAD forked from `base` at: what a branch's changes are read against (`base` itself when git cannot
/// tell).
pub fn merge_base(root: &Path, base: &str) -> String {
    git(root, &["merge-base", base, "HEAD"]).unwrap_or_else(|_| base.to_string())
}

/// Changed files since `merge_base` and their touched lines (`None`: a new file, staged or not).
/// Untracked files count only under `sources` and only code or asset files: a checkout can hold thousands of
/// untracked files that are not the app.
pub fn touched(root: &Path, merge_base: &str, sources: &[String]) -> Result<Touched> {
    touched_and_left(root, merge_base, sources).map(|(t, _)| t)
}

/// `touched`, and a count of the changed files it has no entry for.
pub fn touched_and_left(root: &Path, merge_base: &str, sources: &[String]) -> Result<(Touched, Left)> {
    let text = git(
        root,
        &["diff", "-U0", "--no-color", "--no-ext-diff", merge_base],
    )?;
    let mut out = parse_diff(&text);
    let left = Left::of_diff(&text);
    if sources.is_empty() {
        return Ok((out, left));
    }
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "--"];
    args.extend(sources.iter().map(String::as_str));
    let wanted = |f: &str| {
        let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
        crate::resolve::CODE_EXT.contains(&ext) || crate::resolve::ASSET_EXT.contains(&ext) || ext == "sql"
    };
    for f in git(root, &args)?
        .lines()
        .filter(|l| !l.is_empty() && wanted(l))
    {
        out.insert(f.to_string(), None);
    }
    Ok((out, left))
}

pub fn parse_diff(text: &str) -> BTreeMap<String, Option<Vec<u32>>> {
    let mut out: BTreeMap<String, Option<Vec<u32>>> = BTreeMap::new();
    let mut cur: Option<String> = None;
    let mut new = false;
    for ln in text.lines() {
        if ln == "--- /dev/null" {
            new = true;
        } else if let Some(rest) = ln.strip_prefix("+++ ") {
            cur = rest.strip_prefix("b/").map(String::from);
            if let Some(c) = &cur {
                out.entry(c.clone()).or_insert_with(|| (!new).then(Vec::new));
            }
            new = false;
        } else if ln.starts_with("@@") {
            let (Some(c), Some(plus)) = (&cur, ln.split(' ').find(|p| p.starts_with('+'))) else {
                continue;
            };
            let mut it = plus[1..].split(',');
            let start: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let count: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(1);
            if let Some(Some(lines)) = out.get_mut(c) {
                if count == 0 {
                    lines.extend([start, start + 1]); // a pure deletion sits between two lines
                } else {
                    lines.extend(start..start + count);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunk_lines() {
        let d = "+++ b/a.ts\n@@ -3,0 +4,2 @@\n+x\n+y\n@@ -7 +6,0 @@\n-z\n+++ /dev/null\n";
        let t = parse_diff(d);
        assert_eq!(t["a.ts"], Some(vec![4, 5, 6, 7]));
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn a_staged_new_file_has_no_lines() {
        let d = "--- /dev/null\n+++ b/new.ts\n@@ -0,0 +1,2 @@\n+x\n+y\n--- a/old.ts\n+++ b/old.ts\n@@ -1 +1 @@\n-x\n+y\n";
        let t = parse_diff(d);
        assert_eq!(t["new.ts"], None);
        assert_eq!(t["old.ts"], Some(vec![1]));
    }
}
