//! Edits that change nothing on a screen: comments, spacing, and members of a shared object that nothing reads yet.

mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::Command;

const TOKENS: &str = "export const size = { small: 12, large: 20 } as const\nexport const color = { ink: '#111' }\n";
const CART: &str = "import { size } from '../ui'\nimport { Text } from 'react-native'\nexport default function Cart() {\n  const label = 'Cart'\n  return <Text style={{ fontSize: size.small }}>{label}</Text>\n}\n";
const ORDERS: &str = "import { size } from '../ui/tokens'\nimport { Text } from 'react-native'\nexport default function Orders() {\n  const { small } = size\n  return <Text style={{ fontSize: small }}>Orders</Text>\n}\n";
const HELP: &str = "import * as tokens from '../ui/tokens'\nimport { Text } from 'react-native'\nexport default function Help() {\n  return <Text style={{ fontSize: tokens.size.small, color: tokens.color.ink }}>Help</Text>\n}\n";

/// A made-up shop, committed, with `edits` (file, from, to) on top.
fn shop(tag: &str, edits: &[(&str, &str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-same-code-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["app", "ui"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    for (f, text) in [
        ("package.json", r#"{"name":"shop","dependencies":{"expo-router":"*","react-native":"*"}}"#),
        ("ui/tokens.ts", TOKENS),
        ("ui/index.ts", "export * from './tokens'\n"),
        ("app/cart.tsx", CART),
        ("app/orders.tsx", ORDERS),
        ("app/help.tsx", HELP),
    ] {
        std::fs::write(dir.join(f), text).unwrap();
    }
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-qm", "base"]] {
        let git = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).current_dir(&dir).status();
        assert!(git.unwrap().success(), "git {args:?}");
    }
    for (f, from, to) in edits {
        let was = std::fs::read_to_string(dir.join(f)).unwrap();
        assert!(was.contains(from), "{f}: {from}");
        std::fs::write(dir.join(f), was.replacen(from, to, 1)).unwrap();
    }
    dir
}

/// The screens a change draws on, and the notes of the changed files.
fn reach(tag: &str, edits: &[(&str, &str, &str)]) -> (Vec<String>, Vec<String>) {
    let dir = shop(tag, edits);
    let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
    let notes = v["changed"].as_array().unwrap().iter().filter_map(|c| c["note"].as_str().map(String::from)).collect();
    let _ = std::fs::remove_dir_all(&dir);
    (urls(&v, "draws"), notes)
}

fn review(dir: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(dir).args(["--review", "--diff", "HEAD"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

const HUGE: (&str, &str, &str) = ("ui/tokens.ts", "large: 20 }", "large: 20, huge: 40 }");
const ALL: [&str; 3] = ["/cart", "/help", "/orders"];

#[test]
fn a_comment_reaches_no_screen() {
    let dir = shop("comment", &[("app/cart.tsx", "  return", "  // keep the label short\n  return")]);
    let text = review(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!text.contains("What to check") && !text.contains("/cart "), "{text}");
    assert!(text.contains("cart.tsx  imports, comments, types, local names or removed declarations only"), "{text}");
}

#[test]
fn a_comment_beside_a_change_leaves_only_the_change() {
    let edits = [("app/cart.tsx", "  return", "  // short\n  return"), ("app/orders.tsx", ">Orders<", ">Your orders<")];
    assert_eq!(reach("beside", &edits).0, ["/orders"]);
}

#[test]
fn a_member_nothing_reads_reaches_no_screen() {
    let dir = shop("member", &[HUGE]);
    let text = review(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!text.contains("What to check"), "{text}");
    assert!(text.contains("tokens.ts  adds members that no unchanged code reads: size.huge"), "{text}");
}

#[test]
fn a_changed_member_still_reaches_every_reader() {
    assert_eq!(reach("changed", &[("ui/tokens.ts", "small: 12", "small: 13")]).0, ALL);
    // Beside an added one too.
    assert_eq!(reach("both", &[HUGE, ("ui/tokens.ts", "small: 12", "small: 13")]).0, ALL);
}

#[test]
fn a_member_only_changed_code_reads_reaches_that_code() {
    let (urls, notes) = reach("reader", &[HUGE, ("app/cart.tsx", "size.small", "size.huge")]);
    assert_eq!(urls, ["/cart"]);
    assert_eq!(notes, ["adds members that no unchanged code reads: size.huge"]);
}

#[test]
fn an_object_that_may_be_read_whole_reaches_every_reader() {
    for (i, to) in ["{ ...size }", "{ fontSize: (({ small, ...rest }) => rest)(size) }", "{ fontSize: Object.keys(size).length }", "{ fontSize: size[label] }", "{ fontSize: size.hasOwnProperty(label) ? 1 : 2 }"].iter().enumerate() {
        // The use is in the base version, so only the object changes.
        let dir = shop(&format!("whole{i}"), &[("app/cart.tsx", "{ fontSize: size.small }", to)]);
        let commit = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qam", "use"]).current_dir(&dir).status();
        assert!(commit.unwrap().success());
        std::fs::write(dir.join(HUGE.0), TOKENS.replace(HUGE.1, HUGE.2)).unwrap();
        let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(urls(&v, "draws"), ALL, "{to}");
    }
}

#[test]
fn a_test_plan_still_lists_an_added_member() {
    let dir = shop("plan", &[HUGE]);
    let (v, _) = run_in(&dir, &["--test-plan", "--diff", "HEAD"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(v["changed"][0]["names"].as_array().unwrap().iter().any(|n| n == "size"), "{v}");
}
