//! The base a branch is checked against: named in the brief and the hook, and settable per worktree for a branch
//! built on another one (`waterline base REF`).

mod common;
use common::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

/// The broad fixture on `main`; `feature` changes the strings nine of eleven screens draw; `child`, checked out, is
/// built on `feature` and changes nothing itself.
fn stacked(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-base-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture("broad"), &dir);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);
    git(&dir, &["checkout", "-qb", "feature"]);
    let en = dir.join("src/i18n/en.ts");
    std::fs::write(&en, std::fs::read_to_string(&en).unwrap().replace("Hello", "Hi")).unwrap();
    git(&dir, &["commit", "-qam", "feature"]);
    git(&dir, &["checkout", "-qb", "child"]);
    dir
}

fn out(dir: &Path, args: &[&str], stdin: &str) -> String {
    use std::io::Write;
    let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

fn hook_text(dir: &Path) -> String {
    let o = out(dir, &["hook", "stop"], "{}");
    if o.is_empty() {
        return o;
    }
    let v: Value = serde_json::from_str(&o).unwrap();
    v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
}

#[test]
fn brief_names_its_base_and_keeps_to_three_lines() {
    let dir = stacked("brief");
    let brief = out(&dir, &["--brief"], "");
    let lines: Vec<&str> = brief.lines().collect();
    assert!(lines[0].starts_with("Waterline ⚠ · vs main · 1 file changed · 9 screens draw it"), "{brief}");
    assert!(lines[0].ends_with("broad: review regression coverage"), "{brief}");
    assert!(lines.len() <= 3, "the brief is three lines at most: {brief}");
    // An explicit base is the one named; a clean branch against itself says nothing.
    assert!(out(&dir, &["--brief", "--diff", "feature"], "").is_empty());
    // The hook says the same, base included.
    let hook = hook_text(&dir);
    assert!(hook.starts_with("Waterline ⚠ · vs main · "), "{hook}");
    // Files given by name are not read against a base: none is named.
    let named = out(&dir, &["--brief", "src/i18n/en.ts"], "");
    assert!(named.starts_with("Waterline ⚠ · 1 file changed"), "{named}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_worktree_checks_against_the_base_it_set() {
    let dir = stacked("worktree");
    assert!(out(&dir, &["base"], "").starts_with("main (the repo's default branch"));
    assert!(out(&dir, &["base", "feature"], "").starts_with("feature (set for this worktree"));
    // The parent's change is not this branch's: the brief and the hook are quiet.
    assert!(out(&dir, &["--brief"], "").is_empty());
    assert!(hook_text(&dir).is_empty());
    // A change of its own is read against the parent, and says so.
    let s = dir.join("src/screens/Screen01.tsx");
    std::fs::write(&s, std::fs::read_to_string(&s).unwrap().replace("<div>", "<div data-x>")).unwrap();
    let brief = out(&dir, &["--brief"], "");
    assert!(brief.starts_with("Waterline · vs feature · 1 file changed · 1 screens draw it"), "{brief}");
    // The whole branch is still one --diff away.
    assert!(out(&dir, &["--brief", "--diff", "main"], "").starts_with("Waterline ⚠ · vs main · 2 files changed"));
    // Another worktree of the repo keeps the default.
    let wt = dir.with_extension("wt");
    let _ = std::fs::remove_dir_all(&wt);
    git(&dir, &["worktree", "add", "-q", "-b", "other", wt.to_str().unwrap(), "feature"]);
    assert!(out(&wt, &["base"], "").starts_with("main (the repo's default branch"));
    // Cleared: back to the default branch.
    assert!(out(&dir, &["base", "--clear"], "").starts_with("main (the repo's default branch"));
    assert!(out(&dir, &["--brief"], "").starts_with("Waterline ⚠ · vs main · 2 files changed"));
    // A base that names no commit is refused and changes nothing.
    let bad = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["base", "nope"]).current_dir(&dir).output().unwrap();
    assert!(!bad.status.success());
    assert!(out(&dir, &["base"], "").starts_with("main "));
    git(&dir, &["worktree", "remove", "--force", wt.to_str().unwrap()]);
    std::fs::remove_dir_all(&dir).unwrap();
}
