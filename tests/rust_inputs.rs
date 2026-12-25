//! `waterline --review` when a file that Rust code reads changed, and not the code.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use serde_json::Value;

const LIB: &str = r#"pub const PRICES: &str = include_str!("../data/prices.csv");
pub fn total() -> usize {
    PRICES.lines().count()
}
pub fn title() -> &'static str {
    "shop"
}
"#;

const TESTS: &str = r#"#[test]
fn adds_up() {
    assert_eq!(shop::total(), 2);
}
#[test]
fn has_a_title() {
    assert_eq!(shop::title(), "shop");
}
fn load(name: &str) -> String {
    std::fs::read_to_string(format!("{}/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
#[test]
fn prices_end_with_a_line() {
    assert!(load("prices.csv").ends_with('\n'));
}
#[test]
fn orders_end_with_a_line() {
    assert!(load("orders.csv").ends_with('\n'));
}
"#;

/// A package in a new repo, committed, then with `change` written over.
fn shop(tag: &str, more: &[(&str, &str)], change: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-inputs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |files: &[(&str, &str)]| {
        for (f, text) in files {
            let at = dir.join(f);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }
    };
    write(&[("Cargo.toml", "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"), ("src/lib.rs", LIB), ("tests/prices.rs", TESTS)]);
    write(&[("data/prices.csv", "book,12\npen,3\n"), ("data/orders.csv", "1\n"), ("README.md", "A shop.\n")]);
    write(more);
    for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "start"]] {
        assert!(Command::new("git").args(args).current_dir(&dir).status().unwrap().success());
    }
    write(change);
    dir
}

fn text(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(dir).args(args).output().unwrap();
    String::from_utf8(out.stdout).unwrap() + &String::from_utf8_lossy(&out.stderr)
}

fn tests(v: &Value) -> Vec<&str> {
    let mut names: Vec<&str> = v["rust"]["tests"]["run"].as_array().unwrap().iter().flat_map(|r| r["tests"].as_array().unwrap()).map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    names
}

#[test]
fn a_changed_file_leads_to_the_code_and_the_tests_that_read_it() {
    let dir = shop("prices", &[], &[("data/prices.csv", "book,12\npen,4\n")]);
    let v = run_in(&dir, &["--review"]).0;
    let f = &v["rust"]["data_files"][0];
    assert_eq!(f["file"], "data/prices.csv");
    let by: Vec<String> = f["read_by"].as_array().unwrap().iter().map(|r| format!("{}:{} {}", r["id"].as_str().unwrap(), r["line"], r["sure"].as_str().unwrap())).collect();
    // The helper is told the name: only the test that gives this one counts.
    assert_eq!(by, ["src/lib.rs:PRICES:1 confirmed", "tests/prices.rs:prices_end_with_a_line:14 confirmed"]);
    assert_eq!(tests(&v), ["adds_up", "prices_end_with_a_line"]);
    // Named as a target, before the edit.
    let v = run_in(&dir, &["--review", "./data/prices.csv"]).0;
    assert_eq!(v["rust"]["data_files"][0]["file"], "data/prices.csv");
    assert_eq!(tests(&v), ["adds_up", "prices_end_with_a_line"]);
}

#[test]
fn files_that_no_code_reads_are_named_as_not_reviewed() {
    let dir = shop("unread", &[], &[("README.md", "The shop.\n"), ("Cargo.toml", "[package]\nname = \"shop\"\nversion = \"0.1.1\"\nedition = \"2024\"\n")]);
    let t = text(&dir, &["--review"]);
    assert!(t.contains("0 declarations changed"), "{t}");
    assert!(t.contains("not reviewed: Cargo.toml, which can change how all of it is built"), "{t}");
    assert!(t.contains("not reviewed: README.md: no Rust code found that reads it"), "{t}");
    assert!(!t.contains("What it reaches"), "{t}");
    assert!(text(&dir, &["--review", "data/none.csv"]).contains("data/none.csv: no such file"));
}

#[test]
fn a_file_of_that_name_in_an_unknown_folder_is_not_followed() {
    let code = "pub fn read(dir: &std::path::Path) -> String {\n    std::fs::read_to_string(dir.join(\"notes.txt\")).unwrap()\n}\n";
    let dir = shop("folder", &[("src/lib.rs", code), ("tests/prices.rs", ""), ("docs/notes.txt", "a\n")], &[("docs/notes.txt", "b\n")]);
    let v = run_in(&dir, &["--review"]).0;
    assert_eq!(v["rust"]["data_files"][0]["may_be_read_by"][0]["id"], "src/lib.rs:read");
    assert_eq!(v["rust"]["reaches"]["public"].as_array().unwrap().len(), 0);
    assert!(text(&dir, &["--review"]).contains("docs/notes.txt  may be read by read (src/lib.rs:2)"));
}

#[test]
fn beside_an_app_a_file_that_rust_code_reads_is_reviewed_too() {
    let app = [("package.json", "{\"dependencies\":{\"next\":\"15.0.0\",\"react\":\"19.0.0\"}}"), ("app/page.tsx", "export default function Page() {\n  return <p>shop</p>;\n}\n")];
    let v = run_in(&shop("beside", &app, &[("data/prices.csv", "book,1\n")]), &["--review"]).0;
    assert_eq!(v["rust"]["data_files"][0]["file"], "data/prices.csv");
    let v = run_in(&shop("beside-unread", &app, &[("README.md", "The shop.\n")]), &["--review"]).0;
    assert!(v.get("rust").is_none_or(Value::is_null), "{}", v["rust"]);
}
