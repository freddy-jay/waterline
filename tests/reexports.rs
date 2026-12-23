//! Changed re-exports: a name handed on from the same declaration as before is no change to any screen.

mod common;
use common::*;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

const FORMAT: &str = "export const formatPrice = (cents) => `${cents / 100}`\nexport const formatDay = (d) => d.toString()\n";
const OLD: &str = "export const formatPrice = (cents) => `old ${cents}`\n";
const LIST: &str = "import { formatPrice } from '../money/format'\nexport const orderLine = (c) => formatPrice(c)\n";
const CART: &str = "import { formatPrice } from '../features/money/format'\nexport default function Cart() { return <Text>{formatPrice(100)}</Text> }\n";
const ORDERS: &str = "import { orderLine } from '../features/orders/list'\nexport default function Orders() { return <Text>{orderLine(100)}</Text> }\n";
const HOME: &str = "import { formatPrice } from '../features'\nexport default function Home() { return <Text>{formatPrice(100)}</Text> }\n";
const BARREL: &str = "features/index.ts";
const MONEY: &str = "features/money/index.ts";
const HANDS_ON: &str = "export { formatPrice } from './format'\n";

/// A made-up shop, committed, then changed: each file gets its text, or is deleted.
fn shop(tag: &str, edits: &[(&str, Option<&str>)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-reexports-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, text: &str| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    for (f, text) in [
        ("package.json", r#"{"name":"shop","dependencies":{"expo-router":"*","react-native":"*"}}"#),
        ("features/money/format.ts", FORMAT),
        ("features/money/old.ts", OLD),
        (BARREL, "export { formatPrice } from './money/format'\n"),
        ("features/orders/list.ts", LIST),
        ("app/cart.tsx", CART),
        ("app/orders.tsx", ORDERS),
        ("app/home.tsx", HOME),
    ] {
        write(f, text);
    }
    let git = |args: &[&str]| {
        let s = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).current_dir(&dir).status();
        assert!(s.unwrap().success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    for (f, text) in edits {
        match text {
            Some(t) => write(f, t),
            None => std::fs::remove_file(dir.join(f)).unwrap(),
        }
    }
    // Staged, so git sees a move as one.
    git(&["add", "-A"]);
    dir
}

/// The screens a change draws on, and the re-exports listed as no change, as `file:name <- from`.
fn reach(tag: &str, edits: &[(&str, Option<&str>)]) -> (Vec<String>, Vec<String>) {
    let dir = shop(tag, edits);
    let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
    let _ = std::fs::remove_dir_all(&dir);
    let s = |v: &Value| v.as_str().unwrap().to_string();
    let rows = v["reexports"].as_array().into_iter().flatten().map(|r| format!("{}:{} <- {}", s(&r["file"]), s(&r["name"]), s(&r["from"][0]))).collect();
    (urls(&v, "draws"), rows)
}

fn through_money() -> [(&'static str, Option<String>); 2] {
    [("app/cart.tsx", Some(CART.replace("money/format", "money"))), ("features/orders/list.ts", Some(LIST.replace("money/format", "money")))]
}

#[test]
fn a_new_barrel_over_unchanged_code_reaches_no_screen() {
    for (tag, text, names) in [("named", HANDS_ON, "formatPrice"), ("star", "export * from './format'\n", "formatDay, formatPrice")] {
        let [a, b] = through_money();
        let dir = shop(tag, &[(MONEY, Some(text)), (a.0, a.1.as_deref()), (b.0, b.1.as_deref())]);
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--review", "--diff", "HEAD"]).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!text.contains("What to check") && !text.contains("What could change"), "{text}");
        assert!(text.contains(&format!("Re-exports only (no change of their own)\n  features/money/index.ts:1  {names}  from features/money/format.ts")), "{text}");
    }
}

#[test]
fn a_moved_file_behind_a_barrel_reaches_no_screen() {
    let (urls, rows) = reach(
        "moved",
        &[
            ("features/money/format.ts", None),
            ("features/money/text/format.ts", Some(FORMAT)),
            (BARREL, Some("export * from './money/text/format'\n")),
            ("app/cart.tsx", Some(&CART.replace("money/format", "money/text/format"))),
            ("features/orders/list.ts", Some(&LIST.replace("money/format", "money/text/format"))),
        ],
    );
    assert!(urls.is_empty(), "{urls:?}");
    assert_eq!(rows[1..], ["features/index.ts:formatPrice <- features/money/text/format.ts"]);
}

#[test]
fn a_name_that_now_stands_for_other_code_is_a_change() {
    let (urls, rows) = reach("other", &[(BARREL, Some("export { formatPrice } from './money/old'\n"))]);
    assert_eq!(urls, ["/home"]);
    assert!(rows.is_empty(), "{rows:?}");
    // Through a star, and through a second barrel.
    let edits = [(BARREL, Some("export * from './money'\n")), (MONEY, Some("export * from './old'\n"))];
    assert_eq!(reach("other-star", &edits).0, ["/home"]);
}

#[test]
fn changed_code_behind_a_barrel_is_reported_at_its_own_file() {
    let changed = FORMAT.replace("cents / 100", "cents / 10");
    let dir = shop("changed", &[("features/money/format.ts", Some(&changed)), (BARREL, Some("export * from './money/format'\n"))]);
    let (v, _) = run_in(&dir, &["--review", "--compact", "--diff", "HEAD"]);
    let _ = std::fs::remove_dir_all(&dir);
    let rows: Vec<&str> = v["changed"].as_array().unwrap().iter().map(|r| r["file"].as_str().unwrap()).collect();
    assert_eq!(rows, ["features/money/format.ts"], "{v}");
    assert_eq!(v["changed"][0]["draws"], 3, "{v}");
}

#[test]
fn a_new_file_with_code_and_a_re_export_keeps_its_code() {
    let text = format!("{HANDS_ON}export const formatTax = (c) => c\n");
    let cart = CART.replace("money/format", "money").replace("{ formatPrice }", "{ formatPrice, formatTax }").replace("formatPrice(100)", "formatPrice(formatTax(100))");
    let dir = shop("mixed", &[(MONEY, Some(&text)), ("app/cart.tsx", Some(&cart))]);
    let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
    let _ = std::fs::remove_dir_all(&dir);
    let of = v["changed"].as_array().unwrap().iter().find(|c| c["file"] == MONEY).unwrap();
    assert_eq!(of["note"], "new file");
    assert_eq!(of["declarations"].as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect::<Vec<_>>(), ["formatTax"]);
    assert_eq!(urls(&v, "draws"), ["/cart"]);
}

#[test]
fn a_new_file_that_takes_the_place_of_another_is_a_change() {
    // The imports stay as they are, and find the new file now.
    let (urls, rows) = reach("twin", &[("features/money/format.ios.ts", Some("export { formatPrice } from './old'\n"))]);
    assert_eq!(urls, ["/cart", "/home", "/orders"]);
    assert!(rows.is_empty(), "{rows:?}");
    // `format.ts` becomes the folder `format/`, with the same code.
    let edits = [("features/money/format.ts", None), ("features/money/format/price.ts", Some(FORMAT)), ("features/money/format/index.ts", Some("export * from './price'\n"))];
    let (urls, rows) = reach("folder", &edits);
    assert!(urls.is_empty(), "{urls:?}");
    assert!(rows.iter().any(|r| r == "features/money/format/index.ts:formatPrice <- features/money/format/price.ts"), "{rows:?}");
    // The folder's file hands on other code.
    let edits = [("features/money/format.ts", None), ("features/money/format/index.ts", Some("export { formatPrice } from '../old'\n"))];
    assert_eq!(reach("folder-other", &edits).0, ["/cart", "/home", "/orders"]);
}
