//! `waterline --review` on a long branch: what changed since the last commit, or in it, and the branch below.

mod common;
use common::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn write(dir: &Path, f: &str, t: &str) {
    let p = dir.join(f);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, t).unwrap();
}

fn repo(tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-recent-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    files.iter().for_each(|(f, t)| write(&dir, f, t));
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);
    dir
}

fn text(dir: &Path, args: &[&str]) -> Vec<String> {
    let o = Command::new(env!("CARGO_BIN_EXE_waterline")).args(args).current_dir(dir).output().unwrap();
    String::from_utf8(o.stdout).unwrap().lines().map(String::from).collect()
}

fn review(dir: &Path) -> Value {
    run_in(dir, &["--review"]).0
}

const PRICE: &str = "pub fn price(cents: u32) -> u32 { cents * 2 }\n";

/// `main`, `first` with 14 new functions, and `second`, checked out, which changes `price` and has not committed it.
fn shop(tag: &str) -> PathBuf {
    let dir = repo(tag, &[("Cargo.toml", "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"), ("src/lib.rs", PRICE)]);
    let more: String = (0..14).map(|i| format!("pub fn extra{i}() -> u32 {{ {i} }}\n")).collect();
    git(&dir, &["checkout", "-qb", "first"]);
    // The new functions stand above `price`, so that it is last in the file.
    write(&dir, "src/lib.rs", &format!("{more}{PRICE}"));
    git(&dir, &["commit", "-qam", "first"]);
    git(&dir, &["checkout", "-qb", "second"]);
    write(&dir, "src/lib.rs", &format!("{more}{}", PRICE.replace("* 2", "* 3")));
    dir
}

#[test]
fn a_rust_review_leads_with_what_is_not_committed() {
    let dir = shop("rust");
    let t = text(&dir, &["--review"]);
    assert!(t[0].starts_with("Rust review · 15 declarations changed since main"), "{t:?}");
    assert_eq!(t[1], "1 of them since your last commit; to review only that: waterline --review --diff HEAD");
    assert_eq!(t[2], "  shop::price  src/lib.rs:15");
    let v = review(&dir);
    assert_eq!(v["rust"]["recent"], json!({ "diff": "HEAD", "changed": ["src/lib.rs:price"] }));

    // Committed, it is the last commit, and the branch below is known.
    git(&dir, &["commit", "-qam", "second"]);
    let t = text(&dir, &["--review"]);
    assert_eq!(t[1], "Includes 1 commit of first; to check this branch alone: waterline base first");
    assert_eq!(t[2], "1 of them in your last commit; to review only that: waterline --review --diff HEAD~1");
    let v = review(&dir);
    assert_eq!(v["rust"]["recent"]["diff"], "HEAD~1");
    assert_eq!(v["stacked"], json!({ "on": "first", "commits": 1 }));
    // The command it names answers for that one alone, and adds nothing more.
    let t = text(&dir, &["--review", "--diff", "HEAD~1"]);
    assert!(t[0].starts_with("Rust review · 1 declaration changed since HEAD~1") && t[1] == "  shop::price  src/lib.rs:15", "{t:?}");
}

#[test]
fn nothing_is_said_when_it_is_all_new_or_a_merge() {
    let dir = shop("merge");
    // The branch below is the only commit: all of it is the last one.
    git(&dir, &["checkout", "-q", "src/lib.rs"]);
    assert_eq!(review(&dir)["rust"].get("recent"), None);
    git(&dir, &["checkout", "-q", "main"]);
    write(&dir, "notes.txt", "x");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "notes"]);
    git(&dir, &["checkout", "-q", "second"]);
    git(&dir, &["merge", "-q", "--no-edit", "main"]);
    assert_eq!(review(&dir)["rust"].get("recent"), None);
}

#[test]
fn an_app_review_counts_files() {
    let page = "export default function Page() { return <p>hi</p> }\n";
    let dir = repo("app", &[("package.json", "{\"dependencies\":{\"next\":\"15\",\"react\":\"19\"}}"), ("app/page.tsx", page)]);
    git(&dir, &["checkout", "-qb", "long"]);
    for i in 0..13 {
        write(&dir, &format!("app/p{i}/page.tsx"), page);
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "pages"]);
    assert_eq!(review(&dir).get("recent"), None);
    write(&dir, "app/page.tsx", &page.replace("hi", "hello"));
    write(&dir, "app/new/page.tsx", page);
    let t = text(&dir, &["--review"]);
    assert!(t[0].starts_with("Review · 15 files changed since main"), "{t:?}");
    assert_eq!(t[1], "2 of them since your last commit; to review only that: waterline --review --diff HEAD");
    assert_eq!(review(&dir)["recent"], json!({ "diff": "HEAD", "changed": ["app/new/page.tsx", "app/page.tsx"] }));
}
