//! A git diff to changed declarations: hunks are mapped onto declaration line ranges, untracked files count whole,
//! and a hunk that touches only imports or comments reaches nothing.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

pub fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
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

/// Changed files and their touched lines (`None`: the whole file, as for a new untracked file). Untracked files count
/// only under `sources` and only code or asset files: a checkout can hold thousands of untracked files that are not
/// the app.
pub fn touched(root: &Path, base: &str, sources: &[String]) -> Result<BTreeMap<String, Option<Vec<u32>>>> {
    let merge_base = git(root, &["merge-base", base, "HEAD"]).unwrap_or_else(|_| base.to_string());
    let text = git(
        root,
        &["diff", "-U0", "--no-color", "--no-ext-diff", &merge_base],
    )?;
    let mut out = parse_diff(&text);
    if sources.is_empty() {
        return Ok(out);
    }
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "--"];
    args.extend(sources.iter().map(String::as_str));
    let wanted = |f: &str| {
        let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
        crate::resolve::CODE_EXT.contains(&ext) || crate::resolve::ASSET_EXT.contains(&ext)
    };
    for f in git(root, &args)?
        .lines()
        .filter(|l| !l.is_empty() && wanted(l))
    {
        out.insert(f.to_string(), None);
    }
    Ok(out)
}

pub fn parse_diff(text: &str) -> BTreeMap<String, Option<Vec<u32>>> {
    let mut out: BTreeMap<String, Option<Vec<u32>>> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for ln in text.lines() {
        if let Some(rest) = ln.strip_prefix("+++ ") {
            cur = rest.strip_prefix("b/").map(String::from);
            if let Some(c) = &cur {
                out.entry(c.clone()).or_insert_with(|| Some(Vec::new()));
            }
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
}
