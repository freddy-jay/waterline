//! `--conflicts` on Rust: worktrees and planned changes that touch the same code, or build on each other's.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use serde_json::{Value, json};

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap().status.success();
    assert!(ok, "git {args:?}");
}

fn edit(dir: &Path, file: &str, from: &str, to: &str) {
    let f = dir.join(file);
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(text.contains(from), "{file} has no {from}");
    std::fs::write(&f, text.replacen(from, to, 1)).unwrap();
}

/// A repo with a worktree for each name.
struct Trees(PathBuf, Vec<PathBuf>);

impl Trees {
    fn new(tag: &str, names: &[&str]) -> Trees {
        Trees::of("rust", tag, names)
    }

    fn of(fixture: &str, tag: &str, names: &[&str]) -> Trees {
        let main = git_repo(fixture, tag);
        let trees = names
            .iter()
            .map(|n| {
                let dir = main.with_extension(n);
                let _ = std::fs::remove_dir_all(&dir);
                git(&main, &["worktree", "add", "-q", "-b", n, dir.to_str().unwrap()]);
                dir
            })
            .collect();
        Trees(main, trees)
    }

    fn compare(&self) -> Value {
        run_in(&self.0, &["--conflicts", "--diff", "main", "--all-worktrees"]).0
    }
}

impl Drop for Trees {
    fn drop(&mut self) {
        for d in self.1.iter().chain([&self.0]) {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

fn plan(fx: &str, a: &str, b: &str) -> Value {
    let (a, b) = (format!("a={a}"), format!("b={b}"));
    run(fx, &["--conflicts", "--diff", "HEAD", "--set", &a, "--set", &b])
}

/// `set > on: declaration [note]` per finding.
fn builds(v: &Value) -> Vec<String> {
    let all = v["conflicts"].as_array().unwrap().iter().filter(|c| c["kind"] == "builds_on");
    all.map(|c| {
        let s = |k: &str| c[k].as_str().unwrap_or("sure").to_string();
        format!("{} > {}: {} [{}]", s("set"), s("on"), c["declaration"]["id"].as_str().unwrap(), s("note"))
    })
    .collect()
}

#[test]
fn a_worktree_builds_on_the_function_another_changes() {
    let t = Trees::new("rust-builds", &["price", "invoice"]);
    edit(&t.1[0], "pricing/src/lib.rs", "fold(Money(0)", "fold(Money(1)");
    edit(&t.1[1], "orders/src/cart.rs", "apply(price_of(&self.lines), &self.rules)", "apply(price_of(&self.lines), &[])");
    let v = t.compare();
    assert_eq!(v["sets"][1]["changed"], json!(["pricing/src/lib.rs:total"]));
    assert_eq!(builds(&v), ["invoice > price: pricing/src/lib.rs:total [sure]"]);
    let chain: Vec<&str> = v["conflicts"][0]["chain"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap()).collect();
    assert_eq!(chain, ["orders/src/cart.rs:Cart::total", "pricing/src/lib.rs:total"]);
    assert_eq!(v["order"]["layers"], json!([["price"], ["invoice"]]));
    // Read again from the cache, and again after one more edit.
    assert_eq!(t.compare()["conflicts"], v["conflicts"]);
    edit(&t.1[1], "orders/src/cart.rs", "price_of(&self.lines)", "Money(0)");
    assert!(builds(&t.compare()).is_empty());
}

#[test]
fn the_same_function_is_named_once_and_comments_are_no_change() {
    let t = Trees::new("rust-same", &["one", "two", "words"]);
    edit(&t.1[0], "pricing/src/lib.rs", "    1\n", "    2\n");
    edit(&t.1[1], "pricing/src/lib.rs", "    1\n", "    3\n");
    edit(&t.1[2], "pricing/src/lib.rs", "/// Used by nothing.", "/// Nothing uses it.");
    let v = t.compare();
    let all = v["conflicts"].as_array().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0]["kind"], "same");
    assert_eq!(all[0]["declarations"][0]["id"], "pricing/src/lib.rs:unused");
    assert_eq!(clashes(&v), [json!([["one", "two"], ["pricing/src/lib.rs"]])]);
}

#[test]
fn a_type_that_gets_a_trait_builds_on_what_the_trait_asks() {
    let t = Trees::new("rust-trait", &["asks", "gives"]);
    edit(&t.1[0], "pricing/src/discount.rs", "    fn label(", "    fn code(&self) -> u32;\n\n    fn label(");
    edit(&t.1[1], "orders/src/export.rs", "use crate::Cart;", "use crate::Cart;\nuse pricing::{Money, discount::Discount};\n\npub struct Half;\n\nimpl Discount for Half {\n    fn off(&self, m: Money) -> Money {\n        m\n    }\n}");
    let v = t.compare();
    assert_eq!(builds(&v), ["gives > asks: pricing/src/discount.rs:Discount [sure]"]);
}

#[test]
fn a_removed_function_breaks_new_code_that_calls_it() {
    let t = Trees::new("rust-gone", &["drops", "calls"]);
    edit(&t.1[0], "pricing/src/lib.rs", "/// Used by nothing.\npub fn unused() -> u32 {\n    1\n}\n", "");
    edit(&t.1[1], "orders/src/lib.rs", "    sum!(lines)", "    pricing::unused();\n    sum!(lines)");
    let v = t.compare();
    assert_eq!(builds(&v), ["calls > drops: pricing/src/lib.rs:unused [sure]"]);
}

#[test]
fn planned_changes_meet_through_types_and_traits() {
    let v = plan("rust", "pricing/src/lib.rs:Line", "orders/src/cart.rs:Cart");
    assert_eq!(builds(&v), ["b > a: pricing/src/lib.rs:Line [sure]"]);
    // `Carts` holds a `Cart`, and that holds the lines: too far to say who goes first.
    let v = plan("rust", "pricing/src/lib.rs:Line", "orders/src/cart.rs:Carts");
    assert_eq!(builds(&v), ["b > a: pricing/src/lib.rs:Line [types only]"]);
    // An impl must match its trait. Which impl a trait call runs is not known, so that sets no order.
    let v = plan("rust", "pricing/src/discount.rs:Discount::off", "pricing/src/discount.rs:<Percent as Discount>::off");
    assert_eq!(builds(&v), ["a > b: pricing/src/discount.rs:<Percent as Discount>::off [inferred]", "b > a: pricing/src/discount.rs:Discount::off [sure]"]);
    assert_eq!(v["order"]["layers"], json!([["a"], ["b"]]));
    let v = plan("rust", "pricing/src/discount.rs:Percent", "pricing/src/discount.rs:Flat");
    assert_eq!(v["conflicts"], json!([]));
}

#[test]
fn a_reader_meets_the_code_that_saves_its_table() {
    let v = plan("rust-server", "src/db.rs:orders", "src/db.rs:add_order");
    assert_eq!(builds(&v), ["a > b: src/db.rs:add_order [through a saved file or table]"]);
    let v = plan("rust-server", "src/report.rs:load", "src/report.rs:write");
    assert_eq!(builds(&v), ["a > b: src/report.rs:write [through a saved file or table]"]);
}

#[test]
fn the_edit_hook_names_the_worktree_that_changes_the_method() {
    let t = Trees::new("rust-hook", &["other"]);
    edit(&t.1[0], "orders/src/cart.rs", "&self.rules)", "&[])");
    let ran = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).args(["hook", "warm", "--repo"]).arg(&t.0).status().unwrap();
    assert!(ran.success());
    let kept = std::fs::read_to_string(t.0.join(".git/waterline/others.json")).unwrap();
    let v: Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(v["others"][0]["changed"], json!(["orders/src/cart.rs:Cart::total"]));
    assert!(v["others"][0]["dependents"].as_array().unwrap().contains(&json!("shop-cli/src/main.rs")));

    use std::io::Write;
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_waterline"));
    let mut c = c.args(["hook", "edit"]).current_dir(&t.0).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let input = json!({ "session_id": "s", "tool_input": { "file_path": t.0.join("orders/src/cart.rs") } });
    c.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
    let out = String::from_utf8(c.wait_with_output().unwrap().stdout).unwrap();
    assert!(out.contains("other also changes Cart::total"), "{out}");
}

/// The pairs that git cannot merge, each with the files.
fn clashes(v: &Value) -> Vec<Value> {
    v["conflicts"].as_array().unwrap().iter().filter(|c| c["kind"] == "merge").map(|c| json!([c["sets"], c["files"]])).collect()
}

#[test]
fn files_that_git_cannot_merge_between_worktrees() {
    let t = Trees::new("rust-files", &["up", "down", "new", "docs"]);
    // Every worktree starts with this file.
    std::fs::create_dir(t.0.join("data")).unwrap();
    std::fs::write(t.0.join("data/prices.csv"), "book,12\npen,3\n").unwrap();
    std::fs::write(t.0.join("README.md"), "A shop.\n").unwrap();
    std::fs::write(t.0.join("NOTES.md"), "None.\n").unwrap();
    git(&t.0, &["add", "-A"]);
    git(&t.0, &["commit", "-qm", "prices"]);
    for d in &t.1 {
        git(d, &["merge", "-q", "--ff-only", "main"]);
    }
    // One is committed, one is only edited, and neither is in the graph.
    edit(&t.1[0], "data/prices.csv", "pen,3", "pen,4");
    git(&t.1[0], &["commit", "-qam", "up"]);
    edit(&t.1[1], "data/prices.csv", "pen,3", "pen,2");
    // A new file clashes with one of the same name.
    edit(&t.1[2], "NOTES.md", "None", "Two");
    edit(&t.1[3], "README.md", "shop", "store");
    std::fs::write(t.1[2].join("data/costs.csv"), "1\n").unwrap();
    std::fs::write(t.1[3].join("data/costs.csv"), "2\n").unwrap();
    let before: Vec<String> = t.1.iter().map(|d| status(d)).collect();
    let v = t.compare();
    assert_eq!(clashes(&v), [json!([["docs", "new"], ["data/costs.csv"]]), json!([["down", "up"], ["data/prices.csv"]])]);
    assert_eq!(v["order"]["layers"].as_array().unwrap().len(), 1, "a clash sets no order");
    // The worktrees are as they were, and nothing is left behind.
    assert_eq!(t.1.iter().map(|d| status(d)).collect::<Vec<_>>(), before);
    let left = std::fs::read_dir(t.0.join(".git/worktrees")).unwrap().flat_map(|w| std::fs::read_dir(w.unwrap().path()).unwrap());
    let left: Vec<_> = left.map(|e| e.unwrap().file_name()).filter(|n| n.to_string_lossy().contains("waterline")).collect();
    assert!(left.is_empty(), "{left:?}");
    // Edited again: the lines agree now.
    edit(&t.1[1], "data/prices.csv", "pen,2", "pen,4");
    std::fs::remove_file(t.1[2].join("data/costs.csv")).unwrap();
    let v = t.compare();
    assert_eq!(clashes(&v), Vec::<Value>::new());
    // Without a clash, a worktree with nothing in the graph is left out by name.
    let mut out: Vec<&str> = v["outside"].as_array().unwrap().iter().map(|o| o["name"].as_str().unwrap()).collect();
    out.sort_unstable();
    assert_eq!(out, ["docs", "down", "new", "up"]);
    let text = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--conflicts", "--diff", "main", "--all-worktrees"]).current_dir(&t.0).output().unwrap();
    assert!(!String::from_utf8_lossy(&text.stdout).contains("Git cannot merge"));
}

fn status(dir: &Path) -> String {
    let out = std::process::Command::new("git").args(["status", "--porcelain=v2", "--branch"]).current_dir(dir).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn commands_added_to_one_main_set_no_order() {
    let t = Trees::of("rust-server", "rust-commands", &["bill", "undo", "show"]);
    let add = |i: usize, name: &str, code: &str| {
        edit(&t.1[i], "src/main.rs", "    Serve,\n", &format!("    Serve,\n    {name},\n"));
        edit(&t.1[i], "src/main.rs", "        Some(Cmd::Serve) => {", &format!("        Some(Cmd::{name}) => println!(\"{{:?}}\", {code}),\n        Some(Cmd::Serve) => {{"));
    };
    // Two that add a command, and each changes what another command of the same `main` runs.
    add(0, "Bill", "report::heading(\"May\")");
    edit(&t.1[0], "src/report.rs", "pub fn heading(month: &str) -> String {", "pub fn heading(month: &str) -> String {\n    let month = month.trim();");
    add(1, "Undo", "db::open().is_ok()");
    edit(&t.1[1], "src/db.rs", "pub fn add_order(", "pub fn undo() {}\n\npub fn add_order(");
    edit(&t.1[1], "src/report.rs", "pub fn load(", "/// Reads it.\npub fn load(");
    edit(&t.1[1], "src/prices.rs", "pub fn version() -> ", "#[inline]\npub fn version() -> ");
    let v = t.compare();
    let of = |v: &Value, kind: &str| v["conflicts"].as_array().unwrap().iter().filter(|c| c["kind"] == kind).cloned().collect::<Vec<_>>();
    let same = of(&v, "same");
    assert_eq!(same.len(), 1, "{v}");
    assert_eq!(same[0]["note"], "a choice of command or route");
    assert_eq!(same[0]["declarations"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect::<Vec<_>>(), ["src/main.rs:Cmd", "src/main.rs:main"]);
    assert_eq!(builds(&v), ["bill > undo: src/prices.rs:version [only through a choice of command or route]", "undo > bill: src/report.rs:heading [only through a choice of command or route]"]);
    assert_eq!((&v["order"]["coordinate"], &v["order"]["layers"]), (&json!([]), &json!([["bill", "undo"]])));
    // A command that runs what `main` did not use before builds on it.
    add(2, "Show", "report::load(\"May\").is_ok()");
    edit(&t.1[0], "src/report.rs", "pub fn load(", "#[inline]\npub fn load(");
    let v = t.compare();
    assert!(builds(&v).contains(&"show > bill: src/report.rs:load [sure]".to_string()), "{:?}", builds(&v));
    assert_eq!(v["order"]["layers"], json!([["bill", "undo"], ["show"]]));
}
