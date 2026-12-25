//! Declarations moved to another file: word for word they change nothing, edited ones say where they came from.

mod common;
use common::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

const PRICE: &str = "export const priceOf = (cents: number): string => (cents / 100).toFixed(2);\n";
const DAY: &str = "export function dayOf(iso: string): string {\n  return iso.slice(0, 10);\n}\n";
const LOAD: &str = "export async function loadOrders() { return fetch('/orders') }\n";
const CART: &str = "import { priceOf } from '../lib/orders'\nexport default function Cart() { return <Text>{priceOf(3)}</Text> }\n";
const ORDERS: &str = "import { dayOf, loadOrders } from '../lib/orders'\nexport default function Orders() { loadOrders(); return <Text>{dayOf('x')}</Text> }\n";
const LIB: &str = "lib/orders.ts";
const FORMAT: &str = "lib/format.ts";

type Edit<'a> = (&'a str, Option<&'a str>);

fn git(dir: &Path, args: &[&str]) {
    let s = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).status();
    assert!(s.unwrap().success(), "git {args:?}");
}

fn write(dir: &Path, edits: &[Edit]) {
    for (f, text) in edits {
        let p = dir.join(f);
        match text {
            Some(t) => {
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, t).unwrap();
            }
            None => std::fs::remove_file(p).unwrap(),
        }
    }
}

/// A made-up shop with `base` on top, committed on `main`, then changed by `edits`.
fn shop(tag: &str, base: &[Edit], edits: &[Edit]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-moved-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let lib = format!("{PRICE}{DAY}{LOAD}");
    write(
        &dir,
        &[
            ("package.json", Some(r#"{"name":"shop","dependencies":{"expo-router":"*","react-native":"*"}}"#)),
            (LIB, Some(&lib)),
            ("app/cart.tsx", Some(CART)),
            ("app/orders.tsx", Some(ORDERS)),
        ],
    );
    write(&dir, base);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);
    write(&dir, edits);
    git(&dir, &["add", "-A"]);
    dir
}

/// The screens a change draws on, and what came from another file, as `name change`.
fn reach(tag: &str, base: &[Edit], edits: &[Edit]) -> (Vec<String>, Vec<String>) {
    let dir = shop(tag, base, edits);
    let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
    let _ = std::fs::remove_dir_all(&dir);
    let row = |r: &Value| format!("{} {}", r["name"].as_str().unwrap(), r["change"].as_str().unwrap_or("none"));
    (urls(&v, "draws"), v["moved"].as_array().into_iter().flatten().map(row).collect())
}

fn text(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_review_lists_moved_code_apart_from_edited_code() {
    let edited = format!("// Text.\n{PRICE}\n// The day.\n{}", DAY.replace("(0, 10)", "(5, 10)"));
    let handed = format!("export {{ dayOf, priceOf }} from './format';\n{LOAD}");
    let dir = shop("review", &[], &[(FORMAT, Some(&edited)), (LIB, Some(&handed))]);
    let review = text(&dir, &["--review", "--diff", "HEAD"]);
    let brief = text(&dir, &["--brief", "--diff", "HEAD"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(review.contains("/orders  covers dayOf") && !review.contains("/cart"), "{review}");
    assert!(review.contains("  dayOf  lib/format.ts:5  moved from lib/orders.ts and edited\n"), "{review}");
    assert!(review.contains("Moved only (no change of their own)\n  lib/format.ts:2  priceOf  from lib/orders.ts\n"), "{review}");
    assert!(brief.contains("1 screen draws it") && !brief.contains("/cart"), "{brief}");
}

#[test]
fn code_moved_with_its_importers_or_its_file_reaches_no_screen() {
    // The importers follow, and the helper it reads moves too, no longer exported.
    let rates = "export const rate = 3\nexport const priceOf = (cents) => cents * rate\n";
    let base = [("lib/rates.ts", Some(rates)), ("app/cart.tsx", Some(&*CART.replace("orders", "rates")))];
    let (cart, moved) = (CART.replace("orders", "format"), rates.replace("export const rate", "const rate"));
    let edits = [(FORMAT, Some(&*moved)), ("lib/rates.ts", None), ("app/cart.tsx", Some(&*cart))];
    let (urls, rows) = reach("importers", &base, &edits);
    assert!(urls.is_empty(), "{urls:?}");
    // Git may see this as a renamed file, whose unchanged lines are in no diff.
    assert!(rows.iter().all(|r| r.ends_with("none")), "{rows:?}");
    // A file split in two.
    let (cart, orders) = (CART.replace("orders'", "a'"), ORDERS.replace("lib/orders", "lib/b"));
    let edits = [("lib/a.ts", Some(PRICE)), ("lib/b.ts", Some(&*format!("{DAY}{LOAD}"))), (LIB, None), ("app/cart.tsx", Some(&*cart)), ("app/orders.tsx", Some(&*orders))];
    assert!(reach("split", &[], &edits).0.is_empty());
}

#[test]
fn a_default_export_that_becomes_a_named_one_is_the_same_code() {
    let line = "export default function Line() { return <Text>one</Text> }\n";
    let base = [("ui/line.tsx", Some(line)), ("app/cart.tsx", Some("import Line from '../ui/line'\nexport default function Cart() { return <Line /> }\n"))];
    let two = format!("export const two = 2\n{}", line.replace("default ", ""));
    let edits = [("ui/line.tsx", None), ("ui/all.tsx", Some(&*two)), ("app/cart.tsx", Some("import { Line } from '../ui/all'\nexport default function Cart() { return <Line /> }\n"))];
    let (urls, rows) = reach("default", &base, &edits);
    assert!(urls.is_empty(), "{urls:?}");
    assert_eq!(rows, ["Line none"]);
}

#[test]
fn the_same_words_that_read_something_else_are_a_change() {
    let taxed = "import { rate } from './rates'\nexport const priceOf = (cents) => cents * rate\n";
    let base = [("lib/rates.ts", Some("export const rate = 3\n")), ("lib/more/rates.ts", Some("export const rate = 4\n")), (LIB, Some(&*format!("{taxed}{DAY}{LOAD}")))];
    let rest = format!("{DAY}{LOAD}");
    let cart = CART.replace("lib/orders", "lib/more/format");
    let to = |text: &str| reach("reads", &base, &[(LIB, Some(&rest)), ("lib/more/format.ts", Some(text)), ("app/cart.tsx", Some(&cart))]);
    assert_eq!(to(taxed), (vec!["/cart".into()], vec!["priceOf reads".into()]));
    assert!(to(&taxed.replace("./rates", "../rates")).0.is_empty());
    // A global in one file, a declaration in the other.
    let own = "const fetch = () => 1\n".to_string() + LOAD;
    let edits = [(LIB, Some(&*format!("{PRICE}{DAY}"))), (FORMAT, Some(&*own)), ("app/orders.tsx", Some("import { loadOrders } from '../lib/format'\nimport { dayOf } from '../lib/orders'\nexport default function Orders() { loadOrders(); return <Text>{dayOf('x')}</Text> }\n"))];
    assert_eq!(reach("global", &[], &edits), (vec!["/orders".into()], vec!["loadOrders reads".into()]));
}

#[test]
fn a_relative_path_is_read_from_the_new_place() {
    let icon = format!("export const icon = () => import('./star')\n{DAY}{LOAD}");
    let rest = format!("{DAY}{LOAD}");
    let base = [("ui/icon.ts", Some(&*icon)), ("ui/star.ts", Some("export default 1\n")), ("ui/more/star.ts", Some("export default 2\n")), ("app/cart.tsx", Some("import { icon } from '../ui/icon'\nexport default function Cart() { icon(); return <Text /> }\n"))];
    let cart = "import { icon } from '../ui/more/all'\nexport default function Cart() { icon(); return <Text /> }\n";
    let edits = [("ui/icon.ts", Some(&*rest)), ("ui/more/all.ts", Some("export const other = 1\nexport const icon = () => import('./star')\n")), ("app/cart.tsx", Some(cart))];
    assert_eq!(reach("path", &base, &edits), (vec!["/cart".into()], vec!["icon reads".into()]));
}

#[test]
fn an_importer_that_used_another_one_before_is_a_change() {
    // `cart` used the shop's own `priceOf`, and now gets the one that moved.
    let base = [("lib/shop.ts", Some("export const priceOf = (cents) => `old ${cents}`\n")), ("app/cart.tsx", Some(&*CART.replace("orders", "shop"))), ("app/orders.tsx", Some(&*CART.replace("Cart", "Orders")))];
    let (cart, orders) = (CART.replace("orders", "format"), CART.replace("Cart", "Orders").replace("lib/orders", "lib/format"));
    let edits = [(LIB, Some(DAY)), (FORMAT, Some(PRICE)), ("app/cart.tsx", Some(&*cart)), ("app/orders.tsx", Some(&*orders))];
    assert_eq!(reach("importer", &base, &edits), (vec!["/cart".into(), "/orders".into()], vec!["priceOf replaces".into()]));
    // A platform file that takes the place of another, for imports that stay as they are.
    let base = [("lib/shop.ts", Some("export const priceOf = (cents) => `old ${cents}`\n")), ("app/cart.tsx", Some(&*CART.replace("orders", "shop")))];
    let edits = [(LIB, Some(&*format!("{DAY}{LOAD}"))), ("lib/shop.ios.ts", Some(PRICE))];
    assert_eq!(reach("twin", &base, &edits), (vec!["/cart".into()], vec!["priceOf replaces".into()]));
}

#[test]
fn a_directive_or_a_new_route_is_a_change() {
    let client = format!("'use client'\n{PRICE}");
    let cart = CART.replace("orders", "format");
    let edits = [(LIB, Some(&*format!("{DAY}{LOAD}"))), (FORMAT, Some(&*client)), ("app/cart.tsx", Some(&*cart))];
    assert_eq!(reach("directive", &[], &edits), (vec!["/cart".into()], vec!["priceOf directive".into()]));
    let edits = [("app/basket.tsx", Some(&*format!("export const note = 1\n{CART}"))), ("app/cart.tsx", None)];
    assert_eq!(reach("route", &[], &edits).0, ["/basket"]);
}

#[test]
fn a_copy_is_new_code() {
    let cart = CART.replace("orders", "format");
    assert_eq!(reach("copy", &[], &[(FORMAT, Some(PRICE)), ("app/cart.tsx", Some(&cart))]), (vec!["/cart".into()], Vec::new()));
}

#[test]
fn no_branch_builds_on_one_that_only_moves_code() {
    let dir = shop("conflicts", &[], &[]);
    let (mover, other) = (dir.with_extension("mover"), dir.with_extension("other"));
    for d in [&mover, &other] {
        let _ = std::fs::remove_dir_all(d);
        git(&dir, &["worktree", "add", "-q", "-b", d.extension().unwrap().to_str().unwrap(), d.to_str().unwrap()]);
    }
    let kinds = |mover_edits: &[Edit], other_edits: &[Edit]| -> Vec<String> {
        for d in [&mover, &other] {
            git(d, &["reset", "-q", "--hard"]);
            git(d, &["clean", "-fdq"]);
        }
        write(&mover, mover_edits);
        write(&other, other_edits);
        let (v, _) = run_in(&dir, &["--conflicts", "--all-worktrees", "--diff", "main"]);
        v["conflicts"].as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap().to_string()).collect()
    };
    let rest = format!("{DAY}{LOAD}");
    let handed = format!("export {{ priceOf }} from './format'\n{rest}");
    let bold = CART.replace("<Text>", "<Text bold>");
    let by_name = [(FORMAT, Some(PRICE)), (LIB, Some(&*handed))];
    assert!(kinds(&by_name, &[("app/cart.tsx", Some(&bold))]).is_empty());
    // It may be gone from its old place, when the file that imports it follows.
    let cart = CART.replace("orders", "format");
    let gone = [(FORMAT, Some(PRICE)), (LIB, Some(&*rest)), ("app/cart.tsx", Some(&*cart))];
    // The import and the edit are on lines that touch, which git cannot merge.
    assert_eq!(kinds(&gone, &[("app/cart.tsx", Some(&bold))]), ["merge"]);
    // A new import of the old place would break.
    let total = "import { priceOf } from '../lib/orders'\nexport default function Total() { return <Text>{priceOf(9)}</Text> }\n";
    assert_eq!(kinds(&gone, &[("app/total.tsx", Some(total))]), ["builds_on"]);
    // Both touch the code that moved, and so the same lines.
    let changed = format!("{}{rest}", PRICE.replace("(2)", "(1)"));
    assert_eq!(kinds(&by_name, &[(LIB, Some(&changed))]), ["same", "merge"]);
    for d in [&mover, &other, &dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}
