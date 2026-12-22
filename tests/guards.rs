//! `[[guard]]`: rules that tie a text on a changed line to the tests that must run.

mod common;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use serde_json::{Value, json};

const FLAG: &str = "process.env.EXPO_PUBLIC_BADGE";

fn write(dir: &Path, file: &str, text: &str) {
    let p = dir.join(file);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let ident = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
    assert!(Command::new("git").args(ident).args(args).current_dir(dir).output().unwrap().status.success(), "git {args:?}");
}

/// An app whose settings test scans `app/` for build variables, with a rule that says so. Two of its files read one.
fn repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-guards-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write(&dir, "package.json", r#"{"dependencies":{"expo-router":"*"},"devDependencies":{"vitest":"*"}}"#);
    write(
        &dir,
        "waterline.toml",
        "[[guard]]\nname = \"Public build variables\"\nfiles = [\"app/**/*.tsx\"]\ncontains = [\"process.env.EXPO_PUBLIC_\"]\ntests = [\"test/settings.test.ts\"]\n",
    );
    write(&dir, "app/index.tsx", &format!("export default function Home() {{\n  return {FLAG};\n}}\nexport const title = 'Home';\n"));
    write(&dir, "app/old.tsx", &format!("export default function Old() {{\n  return {FLAG};\n}}\n"));
    write(&dir, "app/about.tsx", "export default function About() {\n  return 'About';\n}\n");
    write(&dir, "test/settings.test.ts", "import { readdirSync } from 'node:fs';\ntest('flags', () => readdirSync('app'));\n");
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);
    dir
}

fn matched(dir: &Path, args: &[&str]) -> Value {
    let (v, code) = run_in(dir, args);
    assert_eq!(code, 0, "{v}");
    v["tests"]["guards"]["matched"].clone()
}

fn at(file: &str, line: u32, change: &str) -> Value {
    json!({ "file": file, "line": line, "change": change, "contains": "process.env.EXPO_PUBLIC_" })
}

const DIFF: [&str; 3] = ["--diff", "main", "--tests"];

#[test]
fn an_added_line_requires_the_test_and_runs_it() {
    let dir = repo("added");
    write(&dir, "app/about.tsx", &format!("export default function About() {{\n  return {FLAG};\n}}\n"));
    for args in [&DIFF[..], &["--review", "--tests"], &["--review", "--tests", "--compact"]] {
        let (v, _) = run_in(&dir, args);
        assert_eq!(
            v["tests"]["guards"],
            json!({
                "declared": 1,
                "matched": [{
                    "rule": "Public build variables",
                    "tests": ["test/settings.test.ts"],
                    "matches": [at("app/about.tsx", 2, "added")],
                    "matches_more": 0,
                }],
                "missing": [],
            }),
            "{args:?}"
        );
        assert_eq!(v["tests"]["run"][0]["command"], "npx vitest run test/settings.test.ts");
        // Required is not reached: the test stays out of the groups that say it runs the change.
        assert_eq!(v["tests"]["direct"], json!([]));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn removed_lines_and_deleted_files_count() {
    let dir = repo("removed");
    write(&dir, "app/index.tsx", "export default function Home() {\n  return 'on';\n}\nexport const title = 'Home';\n");
    std::fs::remove_file(dir.join("app/old.tsx")).unwrap();
    let m = matched(&dir, &DIFF);
    assert_eq!(m[0]["matches"], json!([at("app/index.tsx", 2, "removed"), at("app/old.tsx", 2, "removed")]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_file_moved_out_of_the_globs_counts_as_removed() {
    let dir = repo("moved");
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    git(&dir, &["mv", "app/old.tsx", "lib/old.tsx"]);
    assert_eq!(matched(&dir, &DIFF)[0]["matches"], json!([at("app/old.tsx", 2, "removed")]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_untracked_file_counts_whole() {
    let dir = repo("untracked");
    write(&dir, "app/new.tsx", &format!("export default function New() {{\n  return {FLAG};\n}}\n"));
    // Outside the globs: no match.
    write(&dir, "lib/new.tsx", &format!("export const a = {FLAG};\n"));
    assert_eq!(matched(&dir, &DIFF)[0]["matches"], json!([at("app/new.tsx", 2, "added")]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_unchanged_line_does_not_count() {
    let dir = repo("unchanged");
    // Another line of a file that holds the text, even in the same declaration.
    write(&dir, "app/index.tsx", &format!("export default function Home() {{\n  // shown on start\n  return {FLAG};\n}}\nexport const title = 'Start';\n"));
    let (v, _) = run_in(&dir, &DIFF);
    assert_eq!(v["tests"]["guards"]["matched"], json!([]));
    assert_eq!(v["tests"]["run"], json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_named_target_is_checked_itself() {
    let dir = repo("named");
    for target in ["app/index.tsx", "app/index.tsx:Home"] {
        assert_eq!(matched(&dir, &[target, "--tests"])[0]["matches"], json!([at("app/index.tsx", 2, "named")]), "{target}");
    }
    // Another declaration of the same file does not hold the text.
    assert_eq!(matched(&dir, &["app/index.tsx:title", "--tests"]), json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_test_that_is_not_there_is_reported_and_not_run() {
    let dir = repo("missing");
    git(&dir, &["mv", "test/settings.test.ts", "test/flags.test.ts"]);
    write(&dir, "app/about.tsx", &format!("export const a = {FLAG};\n"));
    let (v, _) = run_in(&dir, &DIFF);
    assert_eq!(v["tests"]["guards"]["missing"], json!([{ "rule": "Public build variables", "test": "test/settings.test.ts" }]));
    assert!(!v["tests"]["run"].to_string().contains("settings.test.ts"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn impact_runs_the_guard_with_the_configured_command() {
    let dir = repo("impact");
    let toml = std::fs::read_to_string(dir.join("waterline.toml")).unwrap();
    write(&dir, "waterline.toml", &format!("{toml}\n[system.run]\n\"test/*.test.ts\" = \"pnpm test {{files}}\"\n"));
    write(&dir, "app/about.tsx", &format!("export default function About() {{\n  return {FLAG};\n}}\n"));
    let (v, _) = run_in(&dir, &["--impact", "--diff", "main"]);
    assert_eq!(v["verify"]["guards"]["matched"][0]["matches"], json!([at("app/about.tsx", 2, "added")]));
    assert_eq!(v["verify"]["tests"], json!([]));
    assert_eq!(v["verify"]["run"], json!([{ "command": "pnpm test test/settings.test.ts", "files": ["test/settings.test.ts"] }]));
    let (c, _) = run_in(&dir, &["--impact", "--diff", "main", "--compact"]);
    assert_eq!(c["verify"]["guards"], v["verify"]["guards"]);
    assert_eq!(c["verify"]["run"], json!([{ "command": "pnpm test test/settings.test.ts" }]));
    std::fs::remove_dir_all(&dir).unwrap();
}
