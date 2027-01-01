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
            ("receipt", &[("../../tools/types.ts", &types), ("../../tools/mark.ts", "import type { Order } from './types';\nexport const mark = (o: Order) => ({ ...o, receipt: 1 });\n")]),
            ("compare", &[("../../tools/check.ts", "import type { Order } from './types';\nexport const same = (a: Order, b: Order) => isEqual(a, b);\n")]),
        ],
    );
    let (found, _, text, _) = s.run("same");
    assert_eq!(found.len(), 1, "{text}");
    assert!(text.contains("compare relies on what receipt changes   Order.receipt"), "{text}");
}

#[test]
fn a_field_left_out_of_a_result_that_is_saved_as_complete() {
    let stamped = "import type { Order } from './orderTypes';\nexport function stamped(o: Order) {\n  return { ...o, at: 1 };\n}\n";
    let send = "import { stamped } from './order';\nexport async function closeOrder(o) {\n  return stamped(o).id;\n}\n";
    let s = Shop::new(
        "relies-left-out",
        &[("orderTypes.ts", TYPES), ("order.ts", stamped), ("send.ts", send)],
        &[
            (
                "later",
                &[
                    ("orderTypes.ts", &TYPES.replace("{ id: string };", "{ id: string; later?: Line[] };")),
                    ("order.ts", &stamped.replace("{ ...o, at", "{ ...o, lines: o.lines.map(({ later, ...l }) => l), at")),
                ],
            ),
            ("handover", &[("send.ts", &send.replace("  return stamped(o).id;", "  const whole = stamped(o);\n  await db.from('handovers').insert({ lines: whole.lines });\n  return whole.id;"))]),
        ],
    );
    let (found, order, text, _) = s.run("same");
    assert_eq!(
        found,
        [json!({
            "kind": "relies", "reason": "left_out", "set": "handover", "on": "later", "subject": "stamped()", "field": "later",
            "changed": { "file": "src/lib/order.ts", "line": 3 }, "relies": { "file": "src/lib/send.ts", "line": 4 }, "to": "insert", "part": "lines",
        })],
        "{text}"
    );
    assert_eq!(order["coordinate"], json!(["handover", "later"]), "no order brings the field back");
    assert!(text.contains("handover newly passes that result to insert as `lines` (src/lib/send.ts:4), so `later` is missing there"), "{text}");
}

#[test]
fn a_stored_shape_that_is_read_the_old_way() {
    let cart = "export function saveCart(lines) {\n  localStorage.setItem('cart', JSON.stringify(lines.map((l) => ({ id: l.id, qty: l.qty }))));\n}\n";
    let badge = "export const count = () => JSON.parse(localStorage.getItem('cart') ?? '[]')\n  .reduce((n, l) => n + l.qty, 0);\n";
    let s = Shop::new(
        "relies-stored",
        &[("cart.ts", cart), ("badge.ts", "export const count = () => 0;\n")],
        &[("shape", &[("cart.ts", &cart.replace("qty: l", "quantity: l"))]), ("badge", &[("badge.ts", badge)])],
    );
    let (found, order, text, _) = s.run("same");
    assert_eq!(
        found,
        [json!({
            "kind": "relies", "reason": "stored_shape", "set": "badge", "on": "shape", "subject": "'cart' in a store", "field": "qty",
            "changed": { "file": "src/lib/cart.ts", "line": 2 }, "relies": { "file": "src/lib/badge.ts", "line": 2 },
            "key": "cart", "new_fields": ["quantity"],
        })],
        "{text}"
    );
    assert_eq!(order["coordinate"], json!(["badge", "shape"]));
    assert!(text.contains("shape no longer stores `qty` under 'cart' (src/lib/cart.ts:2); new there: `quantity`"), "{text}");
}

#[test]
fn branches_that_hold_the_same_work_are_quiet() {
    let types = TYPES.replace("  serverId?", "  receipt?: number;\n  serverId?");
    let mark = ("mark.ts", "import type { Order } from './orderTypes';\nexport const mark = (o: Order) => ({ ...o, receipt: 1 });\n");
    let same = ("reopen.ts", "import type { Order } from './orderTypes';\nexport const same = (a: Order, b: Order) => isEqual(a, b);\n");
    let stamped = "import type { Order } from './orderTypes';\nexport function stamped(o: Order) {\n  return { ...o, at: 1 };\n}\n";
    let left = stamped.replace("(o: Order)", "({ serverId, ...o }: Order)");
    let send = ("send.ts", "import { stamped } from './order';\nexport const send = (o) => save(stamped(o));\n");
    let cart = |f: &str| format!("export const saveCart = (n) => localStorage.setItem('cart', JSON.stringify({{ {f}: n }}));\n");
    let badge = ("badge.ts", "export const count = () => JSON.parse(localStorage.getItem('cart')).qty;\n");
    let (now, was) = (cart("quantity"), cart("qty"));
    let changes = [("orderTypes.ts", types.as_str()), mark, ("order.ts", &left), ("cart.ts", &now)];
    let relies = [same, send, badge];
    let both: Vec<(&str, &str)> = changes.iter().chain(&relies).copied().collect();
    let s = Shop::new(
        "relies-same-work",
        &[("orderTypes.ts", TYPES), ("order.ts", stamped), ("cart.ts", &was)],
        &[("both", &both), ("again", &both), ("changes", &changes), ("relies", &relies)],
    );
    let (found, _, text, _) = s.run("builds-on");
    let pairs: Vec<(&str, &str)> = found.iter().map(|f| (f["set"].as_str().unwrap(), f["on"].as_str().unwrap())).collect();
    assert_eq!(pairs, [("relies", "changes"); 3], "{text}");
}

#[test]
fn a_result_that_waits_in_a_stored_list() {
    let order = "import { stamp } from './stamp';\nexport const stamped = (o: Order) => stamp({ ...o, endedAt: 1 });\n";
    let send = "import { stamped } from './order';\nimport { clean } from './clean';\nimport { useQueue } from './queue';\nexport function close(o: Order) {\n  const whole = clean(stamped(o));\n  useQueue.getState().add({ id: whole.id });\n}\n";
    let queue = "export const useQueue = create<Queue>()(persist((set) => ({ items: [], add: (i) => set((s) => ({ items: [...s.items, i] })) }), { name: 'queue' }));\n";
    let handover = send.replace("whole.id });", "whole.id, open: whole.lines });");
    let stamped = order.replace("{ ...o,", "{ ...o, lines: withoutLater(o.lines),").replace("import", "import { withoutLater } from './lines';\nimport");
    let lines = "export const withoutLater = (lines: Line[]): Line[] => lines.map(({ later: _later, ...l }) => l);\n";
    let run = |tag: &str, queue: &str, clean: &str| {
        let files = [("order.ts", order), ("send.ts", send), ("queue.ts", queue), ("clean.ts", clean), ("stamp.ts", "export const stamp = (o) => ({ ...o, at: 1 });\n")];
        Shop::new(tag, &files, &[("later", &[("order.ts", &stamped), ("lines.ts", lines)]), ("handover", &[("send.ts", &handover)])]).run("builds-on")
    };
    let clean = "export function clean<W extends object>(w: W): W {\n  return tidy(w);\n}\n";
    let (found, order, text, code) = run("relies-queue", queue, clean);
    assert_eq!(
        found,
        [json!({
            "kind": "relies", "reason": "left_out", "set": "handover", "on": "later", "subject": "stamped()", "field": "later", "to": "useQueue.add", "part": "open",
            "changed": { "file": "src/lib/order.ts", "line": 3 }, "relies": { "file": "src/lib/send.ts", "line": 6 },
        })]
    );
    assert_eq!((code, &order["coordinate"]), (2, &json!(["handover", "later"])));
    assert!(text.contains("handover newly passes that result to useQueue.add as `open` (src/lib/send.ts:6)"), "{text}");
    assert_eq!(run("relies-queue-memory", &queue.replace("persist(", "("), clean).0, [] as [Value; 0], "gone when the app closes");
    assert_eq!(run("relies-queue-other", queue, "export const clean = (o) => summary(o);\n").0, [] as [Value; 0], "no longer the order");
}

#[test]
fn a_clash_that_many_pairs_share_is_told_once() {
    let types = TYPES.replace("  serverId?", "  receipt?: number;\n  serverId?");
    let mark = "import type { Order } from './orderTypes';\nexport const mark = (o: Order) => ({ ...o, receipt: 1 });\n";
    let same = "import type { Order } from './orderTypes';\nexport const same = (a: Order, b: Order) => isEqual(a, b);\n";
    let relies: &[(&str, &str)] = &[("reopen.ts", same)];
    let s = Shop::new(
        "relies-once",
        &[("orderTypes.ts", TYPES)],
        &[("receipt", &[("orderTypes.ts", &types), ("mark.ts", mark)]), ("sync", relies), ("sync-more", relies)],
    );
    let (found, _, text, _) = s.run("same");
    assert_eq!(found.len(), 2, "{text}");
    assert_eq!(text.matches("relies on what receipt changes").count(), 1, "{text}");
    assert!(text.contains("\n      the same: sync-more on receipt\n"), "{text}");
    let at = |s: &str| text.find(s).unwrap();
    assert!(at("Each works alone") < at("Same declaration"), "{text}");
}
