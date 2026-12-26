//! `waterline --review` on Rust: the command that writes each saved file, and what to run before the tests.

mod common;

use common::*;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

const LIB: &str = r#"pub fn price(cents: u32) -> u32 { cents * 2 }
pub fn save(name: &str, text: String) { std::fs::write(format!("{}/data/{name}", env!("CARGO_MANIFEST_DIR")), text).unwrap() }
pub mod cart { pub fn text() -> String { crate::price(3).to_string() } pub fn run() { crate::save("cart.txt", text()) } }
pub mod orders { pub fn text() -> String { crate::price(5).to_string() } pub fn run() { crate::save("orders.txt", text()) } }
#[cfg(feature = "stock")]
pub mod stock { pub fn run() { crate::save("stock.txt", crate::price(7).to_string()) } }
"#;

const MAIN: &str = r#"fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("cart") => shop::cart::run(),
        Some("orders") => shop::orders::run(),
        #[cfg(feature = "stock")]
        Some("stock") => shop::stock::run(),
        Some("bills") => shop::save("bills.txt", shop::price(9).to_string()),
        Some("draft") => shop::save("draft.txt", shop::price(9).to_string()),
        Some("all") => {
            shop::cart::run();
            shop::orders::run();
        }
        Some("copy") => std::fs::write(format!("{}/data/cart.txt", std::env::args().nth(2).unwrap()), shop::price(1).to_string()).unwrap(),
        _ => {}
    }
}
"#;

/// The crate `shop`, with every file it saves in git but `data/draft.txt`.
fn shop(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("Cargo.toml", "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\nstock = []\n"),
        ("src/lib.rs", LIB),
        ("src/main.rs", MAIN),
        ("data/cart.txt", "6"),
        ("data/orders.txt", "10"),
        ("data/stock.txt", "14"),
        ("data/bills.txt", "18"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    for args in [&["init", "-q"][..], &["add", "-A"]] {
        assert!(Command::new("git").args(args).current_dir(&dir).status().unwrap().success());
    }
    std::fs::write(dir.join("data/draft.txt"), "18").unwrap();
    dir
}

fn words(v: &Value, key: &str) -> Vec<String> {
    v.as_array().unwrap().iter().map(|w| w[key].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_saved_file_names_the_commands_that_write_it() {
    let v = run_in(&shop("writers"), &["--review", "src/lib.rs:price"]).0;
    let files = v["rust"]["reaches"]["files"].as_array().unwrap();
    let by = |name: &str| words(&files.iter().find(|f| f["file"] == name).unwrap()["written_by"], "command");
    assert_eq!(by("data/cart.txt"), ["shop all", "shop cart", "shop copy"]);
    assert_eq!(by("data/orders.txt"), ["shop all", "shop orders"]);
    // `main` saves it, in one of its arms.
    assert_eq!(by("data/bills.txt"), ["shop bills"]);
    assert_eq!(by("data/stock.txt"), ["shop stock"]);
}

#[test]
fn the_files_of_the_repo_are_written_again_before_the_tests() {
    let dir = shop("again");
    let v = run_in(&dir, &["--review", "src/lib.rs:price"]).0;
    // Each by the command that runs the least code. Git does not know the draft, and only a run knows where `copy` writes.
    assert_eq!(words(&v["rust"]["write_again"], "command"), ["cargo run -- bills", "cargo run -- cart", "cargo run -- orders", "cargo run --features stock -- stock"]);
    assert_eq!(v["rust"]["write_again"][1]["files"], serde_json::json!(["data/cart.txt"]));
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--review", "src/lib.rs:orders::text"]).current_dir(&dir).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("data/orders.txt  written by shop all, shop orders, in save (src/lib.rs:2)\n"), "{text}");
    assert!(text.contains("\nBefore the tests, write again the saved files that can change\n  cargo run -- orders\n    data/orders.txt\n"), "{text}");
}

/// `price` ends up in the files of eleven commands, and `bill` reads what `orders` writes.
fn many(tag: &str) -> PathBuf {
    let dir = shop(tag);
    let carts: String = (1..10).map(|i| format!("pub fn cart{i}() {{ save(\"cart{i}.txt\", price({i}).to_string()) }}\n")).collect();
    let load = "pub fn load(name: &str) -> String { std::fs::read_to_string(format!(\"{}/data/{name}\", env!(\"CARGO_MANIFEST_DIR\"))).unwrap() }\n";
    let bill = "pub fn orders() { save(\"orders.txt\", price(5).to_string()) }\npub fn bill() { let all = load(\"orders.txt\"); save(\"bill.txt\", format!(\"{all} {}\", price(1))) }\n";
    let two: String = LIB.lines().take(2).map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.join("src/lib.rs"), format!("{two}{load}{bill}{carts}")).unwrap();
    let arms: String = (1..10).map(|i| format!("cart{i}")).chain(["orders".into(), "bill".into()]).map(|c| format!("Some(\"{c}\") => shop::{c}(),\n")).collect();
    std::fs::write(dir.join("src/main.rs"), format!("fn main() {{ match std::env::args().nth(1).as_deref() {{\n{arms}_ => {{}}\n}} }}\n")).unwrap();
    for f in (1..10).map(|i| format!("cart{i}")).chain(["bill".into()]) {
        std::fs::write(dir.join(format!("data/{f}.txt")), "1").unwrap();
    }
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());
    dir
}

#[test]
fn a_command_comes_after_the_one_that_writes_what_it_reads_and_none_is_left_out() {
    let dir = many("order");
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--review", "src/lib.rs:price"]).current_dir(&dir).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let runs: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("  cargo run -- ")).collect();
    let carts: Vec<String> = (1..10).map(|i| format!("cart{i}")).collect();
    assert_eq!(runs, carts.iter().map(String::as_str).chain(["orders", "bill"]).collect::<Vec<_>>(), "{text}");
    assert!(text.contains("\n  Only Rust code was searched for who reads these files.\n"), "{text}");
}
