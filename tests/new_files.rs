//! A new file in the diff: every declaration in it is a change of its own, and staging it changes nothing.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::run_in;
use serde_json::Value;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// Two screens that each draw one export of `field.tsx`, committed.
fn repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-new-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    for (file, text) in [
        ("package.json", r#"{"name":"sample","dependencies":{"expo-router":"*","react-native":"*"}}"#),
        ("app/one.tsx", "import {A} from '../field'; export default function One() {return <A/>}\n"),
        ("app/two.tsx", "import {B} from '../field'; export default function Two() {return <B/>}\n"),
        ("field.tsx", "export function A(){return null}\nexport function B(){return null}\n"),
        ("old.tsx", "export function OldA(){return null}\nexport function OldB(){return null}\n"),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "base"]);
    dir
}

/// The reviews of a new `field.ios.tsx`, before and after `git add`: files, rows and screens to check.
fn before_and_after(tag: &str, text: &str) -> [Value; 2] {
    let dir = repo(tag);
    std::fs::write(dir.join("field.ios.tsx"), text).unwrap();
    let review = || {
        let (v, code) = run_in(&dir, &["--review", "--diff", "HEAD"]);
        assert_eq!(code, 0, "{v}");
        serde_json::json!({ "files": v["files"], "changed": v["changed"], "verify": v["verify"] })
    };
    let untracked = review();
    git(&dir, &["add", "field.ios.tsx"]);
    let staged = review();
    std::fs::remove_dir_all(&dir).unwrap();
    [untracked, staged]
}

fn ids(v: &Value) -> Vec<&str> {
    let rows = v["changed"].as_array().unwrap().iter();
    let mut ids: Vec<&str> = rows.flat_map(|r| r["declarations"].as_array().unwrap()).map(|d| d["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    ids
}

fn ios(v: &Value) -> Vec<&str> {
    v["verify"]["ios"].as_array().unwrap().iter().map(|p| p["screen"]["url"].as_str().unwrap()).collect()
}

#[test]
fn an_unstaged_new_file_is_reviewed_by_declaration() {
    let [untracked, staged] = before_and_after("exports", "export function A(){return 'first'}\nexport function B(){return 'second'}\n");
    assert_eq!(ids(&untracked), ["field.ios.tsx:A", "field.ios.tsx:B"]);
    assert_eq!(ios(&untracked), ["/one", "/two"], "/one cannot show B");
    assert_eq!(untracked, staged);
}

#[test]
fn top_level_code_of_a_new_file_is_a_change() {
    let text = "console.log('loaded');\nexport function A(){return 'first'}\nexport function B(){return 'second'}\n";
    let [untracked, staged] = before_and_after("top", text);
    assert_eq!(ids(&untracked), ["field.ios.tsx", "field.ios.tsx:A", "field.ios.tsx:B"]);
    assert_eq!(ios(&untracked), ["/one", "/two"]);
    assert_eq!(untracked, staged);
}

#[test]
fn a_new_file_that_only_re_exports_reaches_its_screens() {
    let [untracked, staged] = before_and_after("barrel", "export {OldA as A, OldB as B} from './old'\n");
    assert_eq!(ios(&untracked), ["/one", "/two"], "{untracked}");
    assert_eq!(untracked, staged);
}
