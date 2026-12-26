//! `waterline record`: each test runs once, and `--review` then names the tests that ran a change.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use serde_json::{Value, json};

/// A package without dependencies, with tests that call it and tests that start its program.
fn repo(tag: &str) -> PathBuf {
    let dir = git_repo("rust-record", tag);
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["record", "--json", "--limit", "60"]).current_dir(&dir).env_remove("CARGO_TARGET_DIR").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v.as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>(), [
        "schema", "waterline", "build", "commit", "total", "recorded", "failed", "slow", "ignored", "unseen", "functions", "unmarked", "file", "ms"
    ]);
    assert_eq!((&v["total"], &v["recorded"]), (&json!(9), &json!(7)), "{v}");
    assert_eq!(v["failed"], json!(["|--test program|needs_a_file_git_does_not_have"]));
    assert_eq!(v["ignored"], json!(["|--lib|tests::slow_words"]));
    dir
}

/// The tests listed for a change: those that ran it, and the others.
fn listed(dir: &Path, args: &[&str]) -> (Vec<String>, Vec<String>) {
    let v = run_in(dir, &[&["--review"], args].concat()).0;
    let tests: Vec<&Value> = v["rust"]["tests"]["run"].as_array().unwrap().iter().flat_map(|r| r["tests"].as_array().unwrap()).collect();
    let of = |ran: bool| {
        let mut v: Vec<String> = tests.iter().filter(|t| t["ran"] == ran).map(|t| t["name"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    };
    (of(true), of(false))
}

fn edit(dir: &Path, file: &str, from: &str, to: &str) {
    let text = std::fs::read_to_string(dir.join(file)).unwrap();
    assert!(text.contains(from), "{file} has {from}");
    std::fs::write(dir.join(file), text.replacen(from, to, 1)).unwrap();
}

#[test]
fn a_record_names_the_tests_that_ran_a_change() {
    let dir = repo("record");
    let status = Command::new("git").args(["status", "--porcelain"]).current_dir(&dir).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&status.stdout), "", "the repo is as it was");
    // The program picks by the length of a word, which the source does not say of a test.
    let not_recorded = || vec!["needs_a_file_git_does_not_have".to_string()];
    assert_eq!(listed(&dir, &["src/lib.rs:long"]), (vec!["a_long_word".into()], not_recorded()));
    assert_eq!(listed(&dir, &["src/lib.rs:short"]), (vec!["a_short_word".into(), "tests::short_words".into()], [not_recorded(), vec!["tests::slow_words".into()]].concat()));
    // It is known that no test ran this one.
    let text = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--review", "src/lib.rs:unused"]).current_dir(&dir).output().unwrap();
    let text = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(text.contains("No recorded test ran it, of 9 (recorded at "), "{text}");
    // A constant is what the functions that use it do.
    assert_eq!(listed(&dir, &["src/lib.rs:MARK"]).0, ["a_long_word"]);
    // So is a `const fn`, which can run while the code is built.
    assert_eq!(listed(&dir, &["src/lib.rs:twice"]), (vec!["tests::doubles".into()], vec![]));
    // A test can run what the source does not lead to: there is no way to show.
    let v = run_in(&dir, &["--review", "src/lib.rs:Tally::and"]).0;
    let test = &v["rust"]["tests"]["run"][0]["tests"][0];
    assert_eq!((&test["name"], &test["ran"], &test["chain"]), (&json!("tests::counts_letters"), &json!(true), &Value::Null), "{v}");
    // A package inside the repo that is asked about on its own has no part in that record.
    copy_dir(&fixture("rust-record"), &dir.join("inner"));
    let v = run_in(&dir.join("inner"), &["--review", "src/lib.rs:long"]).0;
    assert_eq!(v["rust"]["tests"]["recorded"], Value::Null);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slow_tests_bring_up_a_release_build() {
    let dir = git_repo("rust-record", "record-slow");
    std::fs::write(dir.join("tests/program.rs"), "#[test]\nfn waits() {\n    std::thread::sleep(std::time::Duration::from_secs(30));\n}\n").unwrap();
    for args in [&["add", "-A"][..], &["commit", "-qm", "slow"]] {
        assert!(Command::new("git").args(args).current_dir(&dir).status().unwrap().success());
    }
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["record", "--limit", "2"]).current_dir(&dir).env_remove("CARGO_TARGET_DIR").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("1 took too long (--limit): waits\n") && text.contains("  Tests are built without optimisation. If that is what makes them slow, run `waterline record -- --release`."), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Whether a process runs.
#[cfg(unix)]
fn runs(pid: &str) -> bool {
    Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().unwrap().success()
}

#[cfg(unix)]
#[test]
fn stopping_record_stops_the_tests_and_what_they_started() {
    use std::time::{Duration, Instant};
    let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("waterline-record-stop-{}", std::process::id()));
    copy_dir(&fixture("rust-record"), &dir.join("repo"));
    let (repo, pids) = (dir.join("repo"), dir.join("pids"));
    let test = format!("#[test]\nfn waits() {{\n    let mut c = std::process::Command::new(\"sleep\").arg(\"300\").spawn().unwrap();\n    std::fs::write({pids:?}, format!(\"{{}} {{}} \", std::process::id(), c.id())).unwrap();\n    c.wait().unwrap();\n}}\n");
    std::fs::write(repo.join("tests/program.rs"), test).unwrap();
    for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "base"]] {
        assert!(Command::new("git").args(args).current_dir(&repo).status().unwrap().success());
    }
    let mut record = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("record").current_dir(&repo).env_remove("CARGO_TARGET_DIR").stderr(std::process::Stdio::null()).spawn().unwrap();
    let wait = |what: &dyn Fn() -> bool, secs: u64| {
        let t0 = Instant::now();
        while !what() && t0.elapsed() < Duration::from_secs(secs) {
            std::thread::sleep(Duration::from_millis(50));
        }
        what()
    };
    let started = || std::fs::read_to_string(&pids).is_ok_and(|t| t.ends_with(' '));
    assert!(wait(&started, 120), "the test did not start");
    let all = std::fs::read_to_string(&pids).unwrap();
    assert!(all.split_whitespace().all(runs), "{all}");
    record.kill().unwrap();
    record.wait().unwrap();
    assert!(wait(&|| !all.split_whitespace().any(runs), 20), "still running: {all}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_changed_since_the_record_is_asked_of_the_source() {
    let dir = repo("record-old");
    // `pick` now sends other words to `long`: each test that ran it may run `long`.
    edit(&dir, "src/lib.rs", "word.len() > 5", "word.len() > 1");
    let (ran, can) = listed(&dir, &["src/lib.rs:long"]);
    assert_eq!(ran, ["a_long_word"]);
    assert!(can.contains(&"a_short_word".to_string()), "{can:?}");
    assert!(!can.contains(&"nothing_to_show".to_string()), "{can:?}");
    // A new test is not in the record.
    edit(&dir, "src/lib.rs", "    fn doubles()", "    fn new_one() {\n        assert_eq!(twice(1), 2);\n    }\n\n    #[test]\n    fn doubles()");
    assert_eq!(listed(&dir, &["src/lib.rs:twice"]), (vec!["tests::doubles".into()], vec!["tests::new_one".into()]));
    let v = run_in(&dir, &["--review", "src/lib.rs:twice"]).0;
    assert_eq!(v["rust"]["tests"]["recorded"]["behind"], 0);
    let text = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--review", "src/lib.rs:twice"]).current_dir(&dir).output().unwrap();
    let text = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(text.contains("Tests that ran it: 1 of 10 (recorded at "), "{text}");
    assert!(text.contains("  1 more can run it: "), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_commands_use_the_profile_of_the_record() {
    let dir = repo("record-profile");
    let file = dir.join(".git/waterline/rust-tests.json");
    let mut rec: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(rec["cargo"], json!([]));
    let command = || run_in(&dir, &["--review", "src/lib.rs:twice"]).0["rust"]["tests"]["run"][0]["command"].as_str().unwrap().to_string();
    assert!(command().starts_with("cargo test --lib "), "{}", command());
    // As `waterline record -- --release` keeps it, without the time that such a build takes.
    rec["cargo"] = json!(["--release"]);
    std::fs::write(&file, rec.to_string()).unwrap();
    assert!(command().starts_with("cargo test --release --lib "), "{}", command());
    // A record of an older waterline does not say.
    rec.as_object_mut().unwrap().remove("cargo");
    std::fs::write(&file, rec.to_string()).unwrap();
    assert!(command().starts_with("cargo test --lib "), "{}", command());
}
