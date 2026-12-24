//! Changes to code that is no declaration and runs when its file loads: a call in a `subscribe`, a listener.

mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const OUTBOX: &str = "import { useAccount } from '@/store/account';
import { useOrders } from '@/store/orders';

export function sendWaiting() {
  useOrders.setState((s) => ({ sent: [...s.sent, ...s.waiting], waiting: [] }));
}

export function countWaiting() {
  return useOrders.getState().waiting.length;
}

useAccount.subscribe((now, before) => {
  if (before.online || !now.online) return;
  countWaiting();
});
";
const FILE: &str = "src/lib/outbox.ts";
const QUIET: &str = "imports, comments, types, local names or removed declarations only";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A made-up shop that keeps orders until it is online, committed on `main`.
fn shop(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-top-level-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in [
        ("package.json", r#"{"name":"shop","dependencies":{"expo-router":"*","react":"*","react-native":"*","zustand":"*"}}"#),
        ("tsconfig.json", r#"{"compilerOptions":{"jsx":"react-jsx","baseUrl":".","paths":{"@/*":["./src/*"]}}}"#),
        ("src/store/orders.ts", "import { create } from 'zustand';\nexport const useOrders = create<{ sent: number[]; waiting: number[] }>(() => ({ sent: [], waiting: [] }));\n"),
        ("src/store/account.ts", "import { create } from 'zustand';\nexport const useAccount = create<{ online: boolean }>(() => ({ online: false }));\n"),
        (FILE, OUTBOX),
        ("src/app/_layout.tsx", "import { Slot } from 'expo-router';\nimport '@/lib/outbox';\nexport default function Layout() { return <Slot />; }\n"),
        ("src/app/orders.tsx", "import { Text } from 'react-native';\nimport { useOrders } from '@/store/orders';\nexport default function Orders() { return <Text>{useOrders((s) => s.sent.length)}</Text>; }\n"),
        ("src/app/cart.tsx", "import { Text } from 'react-native';\nimport { countWaiting } from '@/lib/outbox';\nexport default function Cart() { return <Text>{countWaiting()}</Text>; }\n"),
    ] {
        let path = dir.join(f);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["commit", "-qm", "base"]] {
        git(&dir, args);
    }
    dir
}

fn edit(dir: &Path, file: &str, from: &str, to: &str) {
    let was = std::fs::read_to_string(dir.join(file)).unwrap();
    assert!(was.contains(from), "{file}: {from}");
    std::fs::write(dir.join(file), was.replacen(from, to, 1)).unwrap();
}

fn text(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// The review of one edit, as text and as JSON.
fn review(tag: &str, file: &str, from: &str, to: &str) -> (String, Value) {
    let dir = shop(tag);
    edit(&dir, file, from, to);
    let args = ["--review", "--all", "--diff", "main"];
    let out = (text(&dir, &args), run_in(&dir, &args).0);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// The changed declarations, as `id:line`.
fn changed(v: &Value) -> Vec<String> {
    let rows = v["changed"].as_array().unwrap().iter().flat_map(|c| c["declarations"].as_array().unwrap());
    let mut out: Vec<String> = rows.map(|d| format!("{}:{}", d["id"].as_str().unwrap(), d["line"])).collect();
    out.sort();
    out
}

const SEND: (&str, &str) = ("  countWaiting();\n", "  countWaiting();\n  sendWaiting();\n");

#[test]
fn a_call_added_in_a_subscribe_is_a_change() {
    let (text, v) = review("call", FILE, SEND.0, SEND.1);
    assert!(!text.contains(QUIET), "{text}");
    assert!(text.contains("(top-level code)") && text.contains("outbox.ts:12"), "{text}");
    // The screen that shows what the call saves.
    assert!(text.contains("shows the result (inferred): /orders, which reads sent of useOrders, written by (top-level code)"), "{text}");
    assert_eq!(changed(&v), ["src/lib/outbox.ts:12"]);
}

#[test]
fn a_change_that_only_a_layout_runs() {
    let dir = shop("layout");
    std::fs::remove_file(dir.join("src/app/cart.tsx")).unwrap();
    git(&dir, &["commit", "-qam", "no cart"]);
    edit(&dir, FILE, SEND.0, SEND.1);
    let text = text(&dir, &["--review", "--all", "--diff", "HEAD"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(text.contains("outbox.ts:12") && text.contains("_layout.tsx"), "{text}");
}

#[test]
fn other_edits_of_top_level_code_are_changes() {
    for (i, (from, to, line)) in [
        ("  countWaiting();\n", "", "12"),
        ("before.online || !now", "before.online && !now", "12"),
        ("  countWaiting();\n});\n", "  countWaiting();\n});\nsendWaiting();\n", "16"),
    ]
    .into_iter()
    .enumerate()
    {
        let (text, v) = review(&format!("edit{i}"), FILE, from, to);
        assert!(!text.contains(QUIET), "{text}");
        assert_eq!(changed(&v), [format!("{FILE}:{line}")], "{text}");
    }
    let (text, v) = review("route", "src/app/cart.tsx", "export default", "countWaiting();\nexport default");
    assert!(!text.contains(QUIET) && text.contains("/cart"), "{text}");
    assert_eq!(changed(&v), ["src/app/cart.tsx:3"]);
}

#[test]
fn a_removed_statement_is_named() {
    let whole = &OUTBOX[OUTBOX.find("useAccount.subscribe").unwrap()..];
    let (text, v) = review("removed", FILE, whole, "");
    assert!(!text.contains(QUIET), "{text}");
    assert!(text.contains("Removed top-level code") && text.contains("useAccount.subscribe((now, before) => {…  src/lib/outbox.ts:12 before"), "{text}");
    assert!(v["files"][0]["note"].as_str().unwrap().starts_with("removes top-level code: useAccount.subscribe"), "{v}");
}

#[test]
fn a_function_and_top_level_code_are_both_listed() {
    let dir = shop("both");
    edit(&dir, FILE, SEND.0, SEND.1);
    edit(&dir, FILE, "waiting.length", "waiting.length + 1");
    let (v, _) = run_in(&dir, &["--review", "--all", "--diff", "main"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(changed(&v), ["src/lib/outbox.ts:12", "src/lib/outbox.ts:countWaiting:8"]);
}

#[test]
fn what_runs_the_same_stays_quiet() {
    for (i, (from, to)) in [
        ("  countWaiting();\n", "  // count them first\n  countWaiting();\n"),
        ("(now, before)", "(now: Account, before: Account)"),
        ("import { useAccount } from '@/store/account';\nimport { useOrders } from '@/store/orders';", "import { useOrders } from '@/store/orders';\nimport { useAccount } from '@/store/account';"),
    ]
    .into_iter()
    .enumerate()
    {
        let (text, v) = review(&format!("quiet{i}"), FILE, from, to);
        assert!(text.contains(QUIET), "{text}");
        assert!(changed(&v).is_empty(), "{v}");
    }
}

#[test]
fn a_test_plan_lists_it() {
    let dir = shop("plan");
    edit(&dir, FILE, "before.online || !now", "before.online && !now");
    let args = ["--test-plan", "--diff", "main"];
    let (out, (v, _)) = (text(&dir, &args), run_in(&dir, &args));
    // A plain call has no condition, but runs.
    edit(&dir, FILE, "before.online && !now", "before.online || !now");
    edit(&dir, FILE, "import { useAccount }", "import '@/store/orders';\nimport { useAccount }");
    std::fs::write(dir.join(FILE), format!("{}sendWaiting();\n", std::fs::read_to_string(dir.join(FILE)).unwrap())).unwrap();
    let plain = text(&dir, &args);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.contains("(top-level code)  src/lib/outbox.ts:12") && out.contains("if before.online && !now.online"), "{out}");
    assert!(plain.contains("(top-level code)  src/lib/outbox.ts:17") && !plain.contains("before.online"), "{plain}");
    let decl = v["plan"].as_array().unwrap();
    assert_eq!((decl.len(), decl[0]["id"].as_str().unwrap(), decl[0]["line"].as_u64()), (1, FILE, Some(12)));
}

#[test]
fn two_branches_that_edit_it_conflict() {
    let dir = shop("conflicts");
    let other = dir.with_extension("other");
    let _ = std::fs::remove_dir_all(&other);
    git(&dir, &["worktree", "add", "-q", "-b", "other", other.to_str().unwrap()]);
    git(&dir, &["checkout", "-q", "-b", "send"]);
    edit(&dir, FILE, SEND.0, SEND.1);
    edit(&other, FILE, "before.online || !now", "before.online && !now");
    let args = ["--conflicts", "--all-worktrees", "--diff", "main"];
    let same = text(&dir, &args);
    // The other branch removes it.
    std::fs::write(other.join(FILE), &OUTBOX[..OUTBOX.find("useAccount.subscribe").unwrap()]).unwrap();
    let removed = text(&dir, &args);
    let _ = std::fs::remove_dir_all(&other);
    let _ = std::fs::remove_dir_all(&dir);
    for out in [same, removed] {
        assert!(out.contains("Same declaration: 1") && out.contains("src/lib/outbox.ts@12"), "{out}");
    }
}
