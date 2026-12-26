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

/// Each command is linked to the next by a file alone: `orders`, `bill`, `post`. `refresh` adds to the file it reads,
/// `total` reads it too, and nothing writes what `note` reads.
fn chain(tag: &str) -> PathBuf {
    let dir = shop(tag);
    let lib = r#"pub fn path(name: &str) -> String { format!("{}/data/{name}", env!("CARGO_MANIFEST_DIR")) }
pub fn load(name: &str) -> String { std::fs::read_to_string(path(name)).unwrap() }
pub fn save(name: &str, text: String) { std::fs::write(path(name), text).unwrap() }
pub mod orders { pub fn text() -> String { "5".into() } pub fn run() { crate::save("orders.txt", text()) } }
pub mod bill { pub fn text() -> String { crate::load("orders.txt") + "!" } pub fn run() { crate::save("bill.txt", text()) } }
pub mod post { pub fn text() -> String { crate::load("bill.txt") + "?" } pub fn run() { crate::save("post.txt", text()) } }
pub mod show { pub fn run() { println!("{}", crate::load("orders.txt")) } }
pub mod refresh { pub fn text(old: String) -> String { old + "+" } pub fn run() { let old = crate::load("rates.txt"); crate::save("rates.txt", text(old)) } }
pub mod total { pub fn text() -> String { crate::load("rates.txt").len().to_string() } pub fn run() { crate::save("total.txt", text()) } }
pub mod draft { pub fn text() -> String { "1".into() } pub fn run() { crate::save("draft.txt", text()) } }
pub mod note { pub fn text() -> String { crate::load("draft.txt") } pub fn run() { crate::save("note.txt", text()) } }
"#;
    let commands = ["orders", "bill", "post", "show", "refresh", "total", "draft", "note"];
    let arms: String = commands.iter().map(|c| format!("Some(\"{c}\") => shop::{c}::run(),\n")).collect();
    std::fs::write(dir.join("src/lib.rs"), lib).unwrap();
    std::fs::write(dir.join("src/main.rs"), format!("fn main() {{ match std::env::args().nth(1).as_deref() {{\n{arms}_ => {{}}\n}} }}\n")).unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(dir.join("tests/files.rs"), "#[test]\nfn bill() { assert_eq!(shop::load(\"bill.txt\"), shop::bill::text()) }\n#[test]\nfn orders() { assert_eq!(shop::load(\"orders.txt\"), shop::orders::text()) }\n#[test]\nfn note() { assert_eq!(shop::load(\"note.txt\"), shop::note::text()) }\n").unwrap();
    for f in ["bill", "post", "rates", "total", "note"] {
        std::fs::write(dir.join(format!("data/{f}.txt")), "1").unwrap();
    }
    assert!(Command::new("git").args(["add", "-A", ":!data/draft.txt"]).current_dir(&dir).status().unwrap().success());
    dir
}

#[test]
fn a_command_whose_only_link_to_the_change_is_a_file_is_listed_with_its_tests() {
    let dir = chain("chain");
    let of = |target: &str| run_in(&dir, &["--review", target]).0["rust"].clone();
    let v = of("src/lib.rs:orders::text");
    assert_eq!(words(&v["write_again"], "command"), ["cargo run -- orders", "cargo run -- bill", "cargo run -- post"]);
    assert_eq!(words(&v["reaches"]["commands"], "command"), ["shop bill", "shop orders", "shop post", "shop show"]);
    assert_eq!(v["tests"]["run"][0]["command"], "cargo test --test files -- --exact bill orders");
    // Only what changed can be without a test.
    assert_eq!(v["tests"]["untested"], serde_json::json!([]));
    // It writes its own file: what reads that comes after.
    assert_eq!(words(&of("src/lib.rs:refresh::text")["write_again"], "command"), ["cargo run -- refresh", "cargo run -- total"]);
    // The changed file itself is not written over, unless the code that writes it changed too.
    assert_eq!(words(&of("data/rates.txt")["write_again"], "command"), ["cargo run -- total"]);
    let v = run_in(&dir, &["--review", "data/rates.txt", "src/lib.rs:refresh::text"]).0;
    assert_eq!(words(&v["rust"]["write_again"], "command"), ["cargo run -- refresh", "cargo run -- total"]);
    // A changed file that no command writes back leads on like any other.
    assert_eq!(words(&of("data/orders.txt")["write_again"], "command"), ["cargo run -- bill", "cargo run -- post"]);
    // Nobody writes again a file that Git does not know, so its readers stay as they are.
    let v = of("src/lib.rs:draft::text");
    assert_eq!((words(&v["write_again"], "command"), words(&v["reaches"]["commands"], "command")), (vec![], vec!["shop draft".to_string()]));
}
