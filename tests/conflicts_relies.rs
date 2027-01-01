//! `--conflicts`: one branch relies on what another changes, git merges both, and no merge order helps.

mod common;
use common::*;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A repo with these files on `main`, and a worktree for each branch, with its own text of some files.
struct Shop(std::path::PathBuf, Vec<std::path::PathBuf>);

impl Shop {
    fn new(tag: &str, files: &[(&str, &str)], branches: &[(&str, &[(&str, &str)])]) -> Shop {
        let main = temp_repo(tag);
        let put = |dir: &Path, files: &[(&str, &str)]| {
            for (f, text) in files {
                let f = dir.join("src/lib").join(f);
                std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                std::fs::write(f, text).unwrap();
            }
            git(dir, &["add", "-A"]);
            git(dir, &["commit", "-qm", "x"]);
        };
        put(&main, files);
        let mut dirs = Vec::new();
        for (name, files) in branches {
            let dir = main.with_extension(name);
            let _ = std::fs::remove_dir_all(&dir);
            git(&main, &["worktree", "add", "-q", "-b", name, dir.to_str().unwrap()]);
            put(&dir, files);
            dirs.push(dir);
        }
        Shop(main, dirs)
    }

    /// The findings of this kind, the order, and the text report.
    fn run(&self, fail: &str) -> (Vec<Value>, Value, String, i32) {
        let args = ["--conflicts", "--diff", "main", "--all-worktrees", "--fail-on", fail];
        let (v, code) = run_in(&self.0, &args);
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--repo", self.0.to_str().unwrap()]).args(args).output().unwrap();
        let found = v["conflicts"].as_array().unwrap().iter().filter(|c| c["kind"] == "relies").cloned().collect();
        (found, v["order"].clone(), String::from_utf8(out.stdout).unwrap(), code)
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        for d in self.1.iter().chain([&self.0]) {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

const TYPES: &str = "export type Line = { id: string };\nexport type Order = {\n  id: string;\n  lines: Line[];\n  serverId?: string;\n};\n";

#[test]
fn a_new_field_and_a_comparison_of_whole_objects() {
    let orders = "import type { Order } from './orderTypes';\nexport async function upload(o: Order) {\n  return o;\n}\n";
    let s = Shop::new(
        "relies-whole",
        &[("orderTypes.ts", TYPES), ("orders.ts", orders), ("reopen.ts", "export const reopen = 1;\n")],
        &[
            (
                "receipt",
                &[
                    ("orderTypes.ts", &TYPES.replace("  serverId?", "  receipt?: { at: number };\n  serverId?")),
                    ("orders.ts", &orders.replace("return o;", "return { ...o, receipt: { at: 1 } };")),
                ],
            ),
            (
                "compare",
                &[(
                    "reopen.ts",
                    "import type { Order } from './orderTypes';\nconst content = ({ serverId, ...o }: Order) => JSON.stringify(o);\nexport const reopen = (stored: Order, copy: Order) => content(stored) === content(copy);\n",
                )],
            ),
        ],
    );
    let (found, order, text, code) = s.run("builds-on");
    assert_eq!(
        found,
        [json!({
            "kind": "relies", "reason": "whole_object", "set": "compare", "on": "receipt", "subject": "Order.receipt", "field": "receipt",
            "changed": { "file": "src/lib/orderTypes.ts", "line": 5 }, "relies": { "file": "src/lib/reopen.ts", "line": 3 },
            "written": { "file": "src/lib/orders.ts", "line": 3 }, "without": ["serverId"],
        })],
        "{text}"
    );
    assert_eq!((code, &order["coordinate"], &order["independent"]), (2, &json!(["compare", "receipt"]), &json!([])));
    assert!(text.contains("it leaves out `serverId`: should `receipt` be left out too?"), "{text}");
    assert_eq!(s.run("same").3, 0);
}

#[test]
fn files_outside_the_graph_are_compared() {
    let types = TYPES.replace("  serverId?", "  receipt?: number;\n  serverId?");
    let s = Shop::new(
        "relies-outside",
        &[("../../tools/types.ts", TYPES), ("../../tools/check.ts", "export const same = 1;\n")],
        &[
            ("receipt", &[("../../tools/types.ts", &types), ("../../tools/mark.ts", "export const mark = (o) => ({ ...o, receipt: 1 });\n")]),
            ("compare", &[("../../tools/check.ts", "import type { Order } from './types';\nexport const same = (a: Order, b: Order) => isEqual(a, b);\n")]),
        ],
    );
    let (found, _, text, _) = s.run("same");
    assert_eq!(found.len(), 1, "{text}");
    assert!(text.contains("compare relies on what receipt changes   Order.receipt"), "{text}");
}
