//! The default branch in a clone that does not record it (no `origin/HEAD`): from waterline.toml, else asked of the
//! remote once.

#![cfg(unix)]

mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn waterline(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_waterline")).args(args).current_dir(dir).stdin(std::process::Stdio::null()).output().unwrap()
}

fn out(dir: &Path, args: &[&str]) -> String {
    let o = waterline(dir, args);
    assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

fn err(dir: &Path, args: &[&str]) -> String {
    let o = waterline(dir, args);
    assert_eq!(o.status.code(), Some(1), "{args:?}: {}", String::from_utf8_lossy(&o.stdout));
    String::from_utf8(o.stderr).unwrap()
}

/// A remote whose default branch is `trunk`, and a clone of it that has `origin/trunk` but no `origin/HEAD`, on a
/// branch that changes one screen.
fn cloned(tag: &str) -> (PathBuf, PathBuf) {
    let top = std::env::temp_dir().join(format!("waterline-default-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let (remote, clone) = (top.join("remote"), top.join("clone"));
    copy_dir(&fixture("broad"), &remote);
    git(&remote, &["init", "-q", "-b", "trunk"]);
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-qm", "base"]);
    std::fs::create_dir_all(&clone).unwrap();
    git(&clone, &["init", "-q", "-b", "feature"]);
    git(&clone, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&clone, &["fetch", "-q", "origin", "+refs/heads/trunk:refs/remotes/origin/trunk"]);
    // Git 2.48 and later may record origin/HEAD on fetch.
    let _ = Command::new("git").args(["symbolic-ref", "-d", "refs/remotes/origin/HEAD"]).current_dir(&clone).output();
    git(&clone, &["reset", "-q", "--hard", "origin/trunk"]);
    let s = clone.join("src/screens/Screen01.tsx");
    std::fs::write(&s, std::fs::read_to_string(&s).unwrap().replace("<div>", "<div data-x>")).unwrap();
    (top, clone)
}

/// Makes `origin` a remote that notes each call in `asked` and then runs `then`.
fn remote_runs(clone: &Path, then: &str) {
    let sh = clone.parent().unwrap().join("remote.sh");
    std::fs::write(&sh, format!("echo x >> '{}'\n{then}\n", clone.parent().unwrap().join("asked").display())).unwrap();
    git(clone, &["config", "protocol.ext.allow", "always"]);
    git(clone, &["config", "remote.origin.url", &format!("ext::sh {}", sh.display())]);
}

fn asked(clone: &Path) -> usize {
    std::fs::read_to_string(clone.parent().unwrap().join("asked")).map_or(0, |t| t.lines().count())
}

#[test]
fn the_remote_is_asked_once_per_clone() {
    let (top, clone) = cloned("once");
    remote_runs(&clone, &format!("exec git-upload-pack '{}'", top.join("remote").display()));
    let brief = out(&clone, &["--brief"]);
    assert!(brief.starts_with("Waterline · vs origin/trunk · 1 file changed"), "{brief}");
    assert_eq!(asked(&clone), 1);
    // The other commands, the hook and another worktree use the kept answer.
    assert!(out(&clone, &["--review"]).contains("Screen01"));
    assert!(out(&clone, &["--review", "--diff"]).contains("Screen01"));
    assert!(out(&clone, &["base"]).starts_with("origin/trunk (the repo's default branch"));
    assert!(out(&clone, &["hook", "stop"]).contains("vs origin/trunk"));
    out(&clone, &["--conflicts", "--mine"]);
    let wt = top.join("wt");
    git(&clone, &["worktree", "add", "-q", "-b", "other", wt.to_str().unwrap()]);
    assert!(out(&wt, &["base"]).starts_with("origin/trunk "));
    assert_eq!(asked(&clone), 1);
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn a_configured_base_wins_without_asking() {
    let (top, clone) = cloned("config");
    remote_runs(&clone, "exit 1");
    std::fs::write(clone.join("waterline.toml"), "base = \"trunk\"\n").unwrap();
    assert!(out(&clone, &["base"]).starts_with("origin/trunk (`base` in waterline.toml"));
    assert!(out(&clone, &["--brief"]).contains("vs origin/trunk"));
    // It wins over a default branch the clone does record.
    git(&clone, &["branch", "main"]);
    assert!(out(&clone, &["base"]).starts_with("origin/trunk "));
    // The worktree's own base still wins over it, and so does --diff BASE.
    assert!(out(&clone, &["base", "main"]).starts_with("main (set for this worktree"));
    assert!(out(&clone, &["base", "--clear"]).starts_with("origin/trunk "));
    assert!(out(&clone, &["--brief", "--diff", "main"]).contains("vs main"));
    // A file given with --config is the one read.
    let other = top.join("other.toml");
    std::fs::write(&other, "base = \"main\"\n").unwrap();
    assert!(out(&clone, &["--config", other.to_str().unwrap(), "--brief"]).contains("vs main"));
    // A branch that is not here, or not a branch name, is said, not guessed around.
    std::fs::write(clone.join("waterline.toml"), "base = \"next\"\n").unwrap();
    let e = err(&clone, &["--review"]);
    assert!(e.contains("git fetch origin next:refs/remotes/origin/next"), "{e}");
    std::fs::write(clone.join("waterline.toml"), "base = \"--output=x\"\n").unwrap();
    assert!(err(&clone, &["--review"]).contains("write a branch name"));
    assert_eq!(asked(&clone), 0);
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn a_remote_that_hangs_delays_a_hook_once() {
    let (top, clone) = cloned("hang");
    remote_runs(&clone, "exec sleep 12");
    let t0 = Instant::now();
    assert!(out(&clone, &["hook", "stop"]).is_empty());
    assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
    // The next hooks do not ask again; a command run by hand does.
    assert!(out(&clone, &["hook", "stop"]).is_empty());
    out(&clone, &["hook", "warm"]);
    assert_eq!(asked(&clone), 1);
    remote_runs(&clone, "exit 1");
    assert!(err(&clone, &["--review"]).contains("no default branch found; pass one: --diff <base>"));
    assert_eq!(asked(&clone), 2);
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn a_default_branch_missing_from_the_clone_names_the_fetch() {
    let (top, clone) = cloned("missing");
    git(&clone, &["update-ref", "-d", "refs/remotes/origin/trunk"]);
    remote_runs(&clone, &format!("exec git-upload-pack '{}'", top.join("remote").display()));
    // The hooks ask once, not on every event.
    assert!(out(&clone, &["hook", "stop"]).is_empty());
    assert!(out(&clone, &["hook", "stop"]).is_empty());
    assert_eq!(asked(&clone), 1);
    let e = err(&clone, &["--review"]);
    assert!(e.contains("the default branch is trunk") && e.contains("git fetch origin trunk:refs/remotes/origin/trunk"), "{e}");
    git(&clone, &["fetch", "-q", "origin", "trunk:refs/remotes/origin/trunk"]);
    assert!(out(&clone, &["--review"]).contains("Screen01"));
    std::fs::remove_dir_all(&top).unwrap();
}

/// Writes a remote-tracking `main` that is behind `trunk`: against it, one more file has changed.
fn with_an_old_main(top: &Path, clone: &Path) {
    let remote = top.join("remote");
    git(&remote, &["branch", "main"]);
    let s = remote.join("src/screens/Screen02.tsx");
    std::fs::write(&s, std::fs::read_to_string(&s).unwrap().replace("<div>", "<div data-y>")).unwrap();
    git(&remote, &["commit", "-qam", "on trunk"]);
    git(clone, &["stash", "-q"]);
    git(clone, &["fetch", "-q", "origin", "+refs/heads/trunk:refs/remotes/origin/trunk", "+refs/heads/main:refs/remotes/origin/main"]);
    let _ = Command::new("git").args(["symbolic-ref", "-d", "refs/remotes/origin/HEAD"]).current_dir(clone).output();
    git(clone, &["reset", "-q", "--hard", "origin/trunk"]);
    git(clone, &["stash", "pop", "-q"]);
}

#[test]
fn a_main_that_is_not_the_default_branch_is_not_guessed() {
    let (top, clone) = cloned("old-main");
    with_an_old_main(&top, &clone);
    remote_runs(&clone, &format!("exec git-upload-pack '{}'", top.join("remote").display()));
    let brief = out(&clone, &["--brief"]);
    assert!(brief.starts_with("Waterline · vs origin/trunk · 1 file changed"), "{brief}");
    assert!(out(&clone, &["hook", "stop"]).contains("vs origin/trunk"));
    assert_eq!(asked(&clone), 1);
    // The answer stands when the branch goes missing, also for a hook that does not ask again: never `main`.
    git(&clone, &["update-ref", "-d", "refs/remotes/origin/trunk"]);
    assert!(out(&clone, &["hook", "stop"]).is_empty());
    assert_eq!(asked(&clone), 1);
    remote_runs(&clone, "exit 1");
    let e = err(&clone, &["--review"]);
    assert!(e.contains("the default branch is trunk"), "{e}");
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn offline_main_is_used_and_the_remote_asked_rarely() {
    let (top, clone) = cloned("offline");
    with_an_old_main(&top, &clone);
    remote_runs(&clone, "exit 1");
    assert!(out(&clone, &["--brief"]).contains("vs origin/main · 2 files changed"));
    assert_eq!(asked(&clone), 1);
    let tried = clone.join(".git/waterline/default-branch-tried");
    let aged = |secs: u64| {
        let at = std::time::SystemTime::now() - Duration::from_secs(secs);
        std::fs::File::options().write(true).open(&tried).unwrap().set_modified(at).unwrap();
    };
    // A minute later nothing waits for the remote again, by hand or in a hook; after ten minutes it is asked.
    aged(60);
    assert!(out(&clone, &["--brief"]).contains("vs origin/main"));
    assert!(out(&clone, &["hook", "stop"]).contains("vs origin/main"));
    assert_eq!(asked(&clone), 1);
    aged(601);
    remote_runs(&clone, &format!("exec git-upload-pack '{}'", top.join("remote").display()));
    assert!(out(&clone, &["--brief"]).contains("vs origin/trunk"));
    assert_eq!(asked(&clone), 2);
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn before_the_first_commit_there_is_nothing_to_sum_up() {
    let top = std::env::temp_dir().join(format!("waterline-default-unborn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    copy_dir(&fixture("broad"), &top);
    git(&top, &["init", "-q", "-b", "main"]);
    git(&top, &["add", "-A"]);
    // A pre-commit hook that runs `--brief` neither fails nor prints, with a configured base too.
    let config = std::fs::read_to_string(top.join("waterline.toml")).unwrap_or_default();
    for toml in [config.clone(), format!("base = \"main\"\n{config}")] {
        std::fs::write(top.join("waterline.toml"), toml).unwrap();
        let o = waterline(&top, &["--brief"]);
        assert!(o.status.success() && o.stdout.is_empty() && o.stderr.is_empty(), "{o:?}");
        // A command that was asked for a comparison says why there is none.
        for args in [&["--review"][..], &["--tests", "--diff"], &["base"]] {
            assert!(err(&top, args).contains("this repo has no commits yet"), "{args:?}");
        }
    }
    // With a commit but no branch to compare with, `--brief` still says so.
    git(&top, &["commit", "-qm", "first"]);
    assert!(out(&top, &["base"]).starts_with("main "));
    std::fs::write(top.join("waterline.toml"), config).unwrap();
    git(&top, &["branch", "-m", "work"]);
    assert!(err(&top, &["--brief"]).contains("no default branch found; pass one: --diff <base>"));
    std::fs::remove_dir_all(&top).unwrap();
}
