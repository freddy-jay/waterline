#![allow(dead_code)]
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Runs waterline on a repo with `--json` and returns the parsed output and the exit code.
pub fn run_in(repo: &Path, args: &[&str]) -> (Value, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .arg("--repo")
        .arg(repo)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let v = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("{e}: {text}\n{}", String::from_utf8_lossy(&out.stderr)));
    (v, out.status.code().unwrap())
}

pub fn run(fx: &str, args: &[&str]) -> Value {
    run_in(&fixture(fx), args).0
}

/// The URLs in one section of the output, sorted.
pub fn urls(v: &Value, key: &str) -> Vec<String> {
    let mut u: Vec<String> = v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["url"].as_str().unwrap().to_string())
        .collect();
    u.sort();
    u
}

/// A chain as `file:a>b` hops.
pub fn chain(hit: &Value) -> Vec<String> {
    hit["chain"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            let names: Vec<&str> = h["declarations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["name"].as_str().unwrap())
                .collect();
            let f = h["file"].as_str().unwrap();
            if names.is_empty() {
                f.to_string()
            } else {
                format!("{f}:{}", names.join(">"))
            }
        })
        .collect()
}

/// A git repo holding the expo fixture, committed once.
pub fn temp_repo(tag: &str) -> std::path::PathBuf {
    git_repo("expo", tag)
}

/// A git repo holding a fixture, committed once.
pub fn git_repo(name: &str, tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture(name), &dir);
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    // Tests commit in the repo and its worktrees: give it an identity, as CI machines have none.
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&["add", "-A"]);
    git(&["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "base"]);
    dir
}

pub fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &p)
        } else {
            std::fs::copy(e.path(), p).unwrap();
        }
    }
}

/// What a hook tells the agent; empty when it is quiet.
pub fn hook(dir: &std::path::Path, action: &str, session: &str) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_waterline"))
        .args(["hook", action])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = serde_json::json!({ "session_id": session, "tool_input": { "command": "git commit -m x" } });
    c.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(out.status.success());
    if out.stdout.is_empty() {
        return String::new();
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
}
