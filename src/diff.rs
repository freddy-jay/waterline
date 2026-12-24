//! A git diff to changed declarations: hunks are mapped onto declaration line ranges, a new file (staged
//! or not) is every declaration in it, and a hunk that touches only imports or comments reaches nothing (`same_code`).

use std::collections::BTreeMap;
use rustc_hash::FxHashMap as HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result, anyhow, bail};

use crate::deletions::{self, Deletion, Deletions};
use crate::members::Added;
use crate::graph::Built;
use crate::scope::Left;
use crate::top_level::Tops;

/// What a diff against the merge base says.
#[derive(Default)]
pub struct Diffed {
    pub touched: Touched,
    /// The changed files `touched` has no entry for.
    pub left: Left,
    /// The top-level code that changed in the files of `touched`.
    pub top: Tops,
    /// The objects that only gained members.
    pub added: Vec<Added>,
    /// What `git diff` printed.
    pub text: String,
}

/// Changed files and their touched lines (None: a new file, staged or not).
pub type Touched = BTreeMap<String, Option<Vec<u32>>>;

pub fn git(root: &Path, args: &[&str]) -> Result<String> {
    let Some(kept) = KEPT.get() else { return run_git(root, args) };
    let key = (root.to_path_buf(), args.iter().map(|a| a.to_string()).collect());
    let answer = kept.lock().unwrap().entry(key).or_default().clone();
    answer.get_or_init(|| run_git(root, args).map_err(|e| format!("{e:#}"))).clone().map_err(|e| anyhow!(e))
}

type Kept = HashMap<(PathBuf, Vec<String>), Arc<OnceLock<Result<String, String>>>>;

/// The answers of git, once `keep` is called.
static KEPT: OnceLock<Mutex<Kept>> = OnceLock::new();

/// From here on, `git` asks each question once: for a run that reads one state of the repository and ends.
pub fn keep() {
    KEPT.get_or_init(Mutex::default);
}

fn run_git(root: &Path, args: &[&str]) -> Result<String> {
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

/// The commit checked out, short. Empty when there is none.
pub fn head(root: &Path) -> String {
    git(root, &["rev-parse", "--short", "HEAD"]).unwrap_or_default()
}

/// The diff of the checkout against a commit, without context.
pub fn text(root: &Path, since: &str) -> Result<String> {
    git(root, &["diff", "-U0", "--inter-hunk-context=0", "--no-color", "--no-ext-diff", since])
}

/// The files under `dirs` that git does not know, one a line.
pub fn untracked(root: &Path, dirs: &[String]) -> Result<String> {
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "--"];
    args.extend(dirs.iter().map(String::as_str));
    git(root, &args)
}

/// The commit HEAD forked from `base` at: what a branch's changes are read against (`base` itself when git cannot
/// tell).
pub fn merge_base(root: &Path, base: &str) -> String {
    git(root, &["merge-base", base, "HEAD"]).unwrap_or_else(|_| base.to_string())
}

/// The commit to compare the checkout with, for a base or a range (`A..B`, `A...B`) that ends at the commit checked out.
/// An error when the code of the end is not here to read, or `base` is no commit.
pub fn start(root: &Path, base: &str) -> Result<String> {
    let commit = |rev: &str| git(root, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{rev}^{{commit}}")]).map(|s| s.trim().to_string()).map_err(|_| anyhow!("--diff {base}: git knows no commit {rev}"));
    let Some((from, to)) = base.split_once("..") else {
        // `merge_base` gives `base` itself when git cannot tell.
        let since = merge_base(root, base);
        return if since == base { commit(base) } else { Ok(since) };
    };
    let (three, to) = to.strip_prefix('.').map_or((false, to), |t| (true, t));
    let named = |r: &str| if r.is_empty() { "HEAD".to_string() } else { r.to_string() };
    let (from, to) = (commit(&named(from))?, commit(&named(to))?);
    if to != commit("HEAD")? {
        bail!("--diff {base}: the Rust review reads the code that is checked out, and that is another commit. Check out the end of the range first.");
    }
    Ok(if three { merge_base(root, &from) } else { from })
}

/// Each file's text at `rev`, through one `git cat-file --batch`: one process, not one per file. `None` when missing.
pub fn blobs(root: &Path, rev: &str, files: &[&str]) -> Result<Vec<Option<String>>> {
    use std::io::{BufRead, Read, Write};
    if files.is_empty() {
        return Ok(Vec::new());
    }
    crate::cache::count(&crate::cache::GIT);
    let mut child = std::process::Command::new("git")
        .args(["--no-optional-locks", "cat-file", "--batch"])
        .current_dir(root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let input: String = files.iter().map(|f| format!("{rev}:{f}\n")).collect();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let mut r = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut out = Vec::with_capacity(files.len());
    for _ in files {
        let mut head = String::new();
        r.read_line(&mut head)?;
        // `<sha> blob <size>`, or `<name> missing`.
        let size = head.trim_end().rsplit(' ').next().and_then(|n| n.parse::<usize>().ok());
        match size.filter(|_| head.contains(" blob ")) {
            Some(n) => {
                let mut buf = vec![0; n + 1];
                r.read_exact(&mut buf)?;
                buf.pop();
                out.push(Some(String::from_utf8_lossy(&buf).into_owned()));
            }
            None => out.push(None),
        }
    }
    writer.join().unwrap()?;
    child.wait()?;
    Ok(out)
}

/// Changed files since `merge_base` and their touched lines (`None`: a new file, staged or not).
/// Untracked files count only under `sources` and only code or asset files: a checkout can hold thousands of
/// untracked files that are not the app. `built` holds the current declarations: lines that were only removed touch the
/// declarations that held them.
pub fn read(root: &Path, merge_base: &str, sources: &[String], built: &Built) -> Result<Diffed> {
    let text = text(root, merge_base)?;
    let (mut out, deleted) = parse_diff(&text);
    deletions::add(root, merge_base, &built.ranges, &deleted, &mut out)?;
    let (added, top) = crate::same_code::leave_out(root, &text, built, &mut out);
    let left = Left::of_diff(&text);
    if sources.is_empty() {
        return Ok(Diffed { touched: out, top, left, added, text });
    }
    let wanted = |f: &str| {
        let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
        crate::resolve::CODE_EXT.contains(&ext) || crate::resolve::ASSET_EXT.contains(&ext) || ext == "sql"
    };
    for f in untracked(root, sources)?
        .lines()
        .filter(|l| !l.is_empty() && wanted(l))
    {
        out.insert(f.to_string(), None);
    }
    Ok(Diffed { touched: out, top, left, added, text })
}

/// Changed files with their added or replaced lines, and the hunks that only remove lines. Hunk sizes are counted, so a
/// changed line that itself starts with `--` or `++` (an SQL comment) is not read as a file header.
pub fn parse_diff(text: &str) -> (Touched, BTreeMap<String, Deletions>) {
    let mut out = Touched::new();
    let mut deleted: BTreeMap<String, Deletions> = BTreeMap::new();
    let mut old = "";
    let mut cur: Option<String> = None;
    let mut new = false;
    // Old and new lines still to come in the hunk.
    let (mut old_left, mut new_left) = (0u32, 0u32);
    let range = |p: &str| -> (u32, u32) {
        let mut it = p[1..].split(',').map(|s| s.parse().ok());
        (it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(1))
    };
    for ln in text.lines() {
        if old_left > 0 && ln.starts_with('-') {
            old_left -= 1;
        } else if new_left > 0 && ln.starts_with('+') {
            new_left -= 1;
        } else if ln.starts_with(' ') {
            // Context, which `diff.interHunkContext` can leave between joined hunks.
            (old_left, new_left) = (old_left.saturating_sub(1), new_left.saturating_sub(1));
        } else if ln == "--- /dev/null" {
            new = true;
        } else if let Some(rest) = ln.strip_prefix("--- a/") {
            old = rest;
        } else if let Some(rest) = ln.strip_prefix("+++ ") {
            cur = rest.strip_prefix("b/").map(String::from);
            if let Some(c) = &cur {
                out.entry(c.clone()).or_insert_with(|| (!new).then(Vec::new));
            }
            new = false;
        } else if ln.starts_with("@@") {
            let mut parts = ln.split(' ').skip(1);
            let (Some(minus), Some(plus)) = (parts.next(), parts.next()) else {
                continue;
            };
            let ((from, n), (start, count)) = (range(minus), range(plus));
            (old_left, new_left) = (n, count);
            let Some(c) = &cur else { continue };
            if count == 0 {
                let d = deleted.entry(c.clone()).or_insert_with(|| Deletions { old: old.to_string(), hunks: Vec::new() });
                d.hunks.push(Deletion { after: start, removed: (from, from + n.max(1) - 1) });
            } else if let Some(Some(lines)) = out.get_mut(c) {
                lines.extend(start..start + count);
            }
        }
    }
    (out, deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunk_lines() {
        let d = "--- a/old.ts\n+++ b/a.ts\n@@ -3,0 +4,2 @@\n+x\n+y\n@@ -7 +6,0 @@\n-z\n@@ -9,3 +7,0 @@ f() {\n-a\n-b\n-c\n--- a/old.ts\n+++ /dev/null\n";
        let (t, gone) = parse_diff(d);
        assert_eq!(t["a.ts"], Some(vec![4, 5]));
        assert_eq!(t.len(), 1);
        let hunks = vec![Deletion { after: 6, removed: (7, 7) }, Deletion { after: 7, removed: (9, 11) }];
        assert_eq!(gone["a.ts"], Deletions { old: "old.ts".into(), hunks });
        assert_eq!(gone.len(), 1);
    }

    #[test]
    fn a_staged_new_file_has_no_lines() {
        let d = "--- /dev/null\n+++ b/new.ts\n@@ -0,0 +1,2 @@\n+x\n+y\n--- a/old.ts\n+++ b/old.ts\n@@ -1 +1 @@\n-x\n+y\n";
        let (t, _) = parse_diff(d);
        assert_eq!(t["new.ts"], None);
        assert_eq!(t["old.ts"], Some(vec![1]));
    }

    #[test]
    fn changed_lines_are_not_file_headers() {
        // `-- a/x` removed and `++ b/x` added print as `--- a/x` and `+++ b/x`.
        let d = "--- a/db/shop.sql\n+++ b/db/shop.sql\n@@ -2 +2 @@\n--- a/other.sql\n+++ b/other.sql\n@@ -5 +4,0 @@\n-x\n@@ -9,0 +9 @@\n+y\n";
        let (t, gone) = parse_diff(d);
        assert_eq!(t, Touched::from([("db/shop.sql".to_string(), Some(vec![2, 9]))]));
        let hunks = vec![Deletion { after: 4, removed: (5, 5) }];
        assert_eq!(gone, BTreeMap::from([("db/shop.sql".to_string(), Deletions { old: "db/shop.sql".into(), hunks })]));
    }

    #[test]
    fn a_removed_dev_null_comment_does_not_make_the_next_file_new() {
        let d = "--- a/a.sql\n+++ b/a.sql\n@@ -1 +0,0 @@\n--- /dev/null\n--- a/b.sql\n+++ b/b.sql\n@@ -1 +1 @@\n-x\n+y\n";
        let (t, _) = parse_diff(d);
        assert_eq!(t["b.sql"], Some(vec![1]));
    }

    #[test]
    fn context_lines_count_toward_the_hunk() {
        // `diff.interHunkContext` joins hunks, with context between them, even under `-U0`.
        let d = "--- a/a.ts\n+++ b/a.ts\n@@ -1,3 +1,3 @@\n-x\n+y\n same\n-z\n\\ No newline at end of file\n+w\n--- a/b.ts\n+++ b/b.ts\n@@ -1 +1 @@\n-x\n+y\n";
        let (t, _) = parse_diff(d);
        assert_eq!(t["a.ts"], Some(vec![1, 2, 3]));
        assert_eq!(t["b.ts"], Some(vec![1]));
    }
}
