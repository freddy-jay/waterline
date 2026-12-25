//! `waterline --review` on Rust: the commands, routes, public functions, files and tables that a change reaches.

mod common;

use common::*;
use serde_json::Value;

fn reaches(target: &str) -> Value {
    run("rust-server", &["--review", target])["rust"]["reaches"].take()
}

fn list(v: &Value, what: &str, key: &str) -> Vec<String> {
    v[what].as_array().unwrap().iter().map(|x| x[key].as_str().unwrap().to_string()).collect()
}

fn ids(v: &Value) -> Vec<&str> {
    v.as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect()
}

#[test]
fn a_price_reaches_commands_routes_and_a_table() {
    let v = reaches("src/prices.rs:with_tax");
    // `report` and `--price-version` run no price.
    assert_eq!(list(&v, "commands", "command"), ["shop import", "shop price", "shop serve"]);
    assert_eq!(list(&v, "endpoints", "endpoint"), ["GET /price/{cents}", "POST /orders/{cents}"]);
    // `secret::salt` is `pub` in a module that no other crate sees.
    assert_eq!(list(&v, "public", "name"), ["shop_server::prices::with_tax", "shop_server::db::add_order", "shop_server::routes::all"]);
    // The same function also saves a visit, which holds nothing of the price.
    assert_eq!(list(&v, "tables", "table"), ["orders"]);
    assert_eq!(ids(&v["tables"][0]["saved_by"]), ["src/db.rs:add_order"]);
    // The query is a constant, in small letters.
    assert_eq!(ids(&v["tables"][0]["read_by"]), ["src/db.rs:orders"]);
}

#[test]
fn a_file_is_followed_through_the_functions_that_carry_its_text() {
    let v = reaches("src/report.rs:line");
    assert_eq!(list(&v, "commands", "command"), ["shop report"]);
    // The path comes from `file()`, the text from `sales()` through `main`, and `.tmp` is renamed at the end.
    assert_eq!(list(&v, "files", "file"), ["out/sales-{month}.txt"]);
    assert_eq!(ids(&v["files"][0]["saved_by"]), ["src/report.rs:write"]);
    assert_eq!(ids(&v["files"][0]["read_by"]), ["src/report.rs:load"]);
}

#[test]
fn text_written_to_an_open_file_counts() {
    let v = reaches("src/report.rs:heading");
    assert_eq!(list(&v, "files", "file"), ["out/last.txt"]);
    assert_eq!(list(&v, "commands", "command"), ["shop report", "shop report --dry-run"]);
    assert!(list(&v, "tables", "table").is_empty());
}

#[test]
fn a_flag_is_a_command_of_its_own() {
    let v = reaches("src/prices.rs:version");
    assert_eq!(list(&v, "commands", "command"), ["shop --price-version"]);
}

#[test]
fn a_program_without_commands_is_named_alone() {
    let v = run("rust", &["--review", "orders/src/cart.rs:Cart::total"]);
    assert_eq!(list(&v["rust"]["reaches"], "commands", "command"), ["shop-cli"]);
}

#[test]
fn a_function_with_the_name_of_its_module_is_found() {
    let dir = git_repo("rust-server", "rust-same-name");
    std::fs::write(dir.join("src/price.rs"), "pub fn price() -> i64 {\n    1\n}\n").unwrap();
    std::fs::write(dir.join("src/lib.rs"), "mod price;\npub use price::price;\n\npub fn twice() -> i64 {\n    price() * 2\n}\n").unwrap();
    let v = run_in(&dir, &["src/price.rs:price"]).0;
    assert_eq!(ids(&v["users"]), ["src/lib.rs:twice"]);
}

/// The crate `shop`, which saves `data/orders.txt`, with one more file.
fn shop(tag: &str, file: &str, text: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, t: &str| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    };
    write("Cargo.toml", "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    write("src/main.rs", "fn main() -> std::io::Result<()> { shop::export() }\n");
    let lib = r#"pub fn total() -> u32 { 40 }
pub fn save(name: &str, text: &str) -> std::io::Result<()> { std::fs::write(format!("{}/data/{name}", env!("CARGO_MANIFEST_DIR")), text) }
pub fn export() -> std::io::Result<()> { save("orders.txt", &total().to_string()) }
"#;
    match file {
        "src/lib.rs" => write(file, &format!("{lib}{text}")),
        _ => {
            write("src/lib.rs", &format!("{lib}{}", if file == "src/checks.rs" { "#[cfg(test)]\nmod checks;\n" } else { "" }));
            write(file, text);
        }
    }
    dir
}

/// Who reads `data/orders.txt`: other code, then tests, each with its line; and the line of the text report.
fn readers(dir: &std::path::Path) -> (Vec<String>, Vec<String>, String) {
    let mut v = run_in(dir, &["--review", "src/lib.rs:total"]).0;
    let f = v["rust"]["reaches"]["files"][0].take();
    assert_eq!(f["file"], "data/orders.txt");
    let list = |k: &str| f[k].as_array().unwrap().iter().map(|r| format!("{}:{}", r["id"].as_str().unwrap(), r["line"])).collect();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--review", "src/lib.rs:total"]).current_dir(dir).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let line = text.lines().skip_while(|l| !l.contains("saves file")).nth(1).unwrap().trim().to_string();
    (list("read_by"), list("read_by_tests"), line)
}

#[test]
fn a_test_that_reads_the_saved_file_is_named() {
    let literal = "#[test]\nfn matches() {\n    let text = std::fs::read_to_string(\"data/orders.txt\").unwrap();\n    assert_eq!(text, shop::total().to_string());\n}\n";
    let (code, tests, line) = readers(&shop("reads-literal", "tests/orders.rs", literal));
    assert!(code.is_empty());
    assert_eq!(tests, ["tests/orders.rs:matches:3"]);
    assert_eq!(line, "in Rust only tests read it: matches (tests/orders.rs:3)");

    let (_, tests, _) = readers(&shop("reads-included", "tests/orders.rs", "#[test]\nfn matches() {\n    assert_eq!(include_str!(\"../data/orders.txt\"), \"40\");\n}\n"));
    assert_eq!(tests, ["tests/orders.rs:matches:3"]);
}

#[test]
fn a_helper_that_builds_the_path_leads_to_the_tests_that_call_it() {
    // The helper is told the name: only the test that gives this one counts.
    let told = r#"fn read(name: &str) -> String {
    std::fs::read_to_string(format!("{}/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
#[test]
fn matches() {
    assert_eq!(read("orders.txt"), "40");
}
#[test]
fn another_file() {
    assert_eq!(read("prices.txt"), "7");
}
"#;
    assert_eq!(readers(&shop("reads-told", "tests/orders.rs", told)).1, ["tests/orders.rs:matches:6"]);

    // The helper only makes the path.
    let path = r#"fn path(name: &str) -> String {
    format!("{}/data/{name}", env!("CARGO_MANIFEST_DIR"))
}
#[test]
fn matches() {
    assert_eq!(std::fs::read_to_string(path("orders.txt")).unwrap(), "40");
}
"#;
    assert_eq!(readers(&shop("reads-path", "tests/orders.rs", path)).1, ["tests/orders.rs:matches:6"]);

    // The helper knows the whole path.
    let whole = r#"fn orders() -> String {
    std::fs::read_to_string(format!("{}/data/orders.txt", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
#[test]
fn matches() {
    assert_eq!(orders(), "40");
}
"#;
    assert_eq!(readers(&shop("reads-whole", "tests/orders.rs", whole)).1, ["tests/orders.rs:matches:6"]);
}

#[test]
fn tests_inside_the_crate_that_read_the_file_are_named() {
    let test = "    #[test]\n    fn matches() {\n        assert_eq!(std::fs::read_to_string(\"data/orders.txt\").unwrap(), \"40\");\n    }\n";
    assert_eq!(readers(&shop("reads-inside", "src/lib.rs", &format!("#[cfg(test)]\nmod tests {{\n{test}}}\n"))).1, ["src/lib.rs:tests::matches:8"]);
    assert_eq!(readers(&shop("reads-checks", "src/checks.rs", test)).1, ["src/checks.rs:matches:3"]);
}

#[test]
fn other_code_that_reads_the_file_is_named_without_the_tests() {
    let both = "pub fn load() -> String { std::fs::read_to_string(\"data/orders.txt\").unwrap() }\n#[test]\nfn matches() { assert_eq!(std::fs::read_to_string(\"data/orders.txt\").unwrap(), \"40\"); }\n";
    let (code, tests, line) = readers(&shop("reads-both", "src/lib.rs", both));
    assert_eq!(code, ["src/lib.rs:load:4"]);
    assert!(tests.is_empty());
    assert_eq!(line, "read by load (src/lib.rs:4)");
}

#[test]
fn a_test_that_saves_the_file_or_reads_another_is_not_a_reader() {
    let text = "#[test]\nfn other() {\n    std::fs::write(\"data/orders.txt\", \"1\").unwrap();\n    std::fs::read_to_string(\"data/prices.txt\").unwrap();\n}\n";
    let (_, tests, line) = readers(&shop("reads-none", "tests/orders.rs", text));
    assert!(tests.is_empty());
    assert_eq!(line, "no Rust code found that reads it");
}

#[test]
fn a_function_named_as_an_attribute_or_a_macro_is_not_called_by_it() {
    let lib = "pub mod audit {\n    pub fn test() -> bool { true }\n    pub fn matches() -> bool { true }\n    pub fn text() -> bool { true }\n}\n";
    let tests = r#"use shop::audit::{matches, test, text};
#[test]
fn audit_passes() {
    assert!(test());
}
#[test]
#[should_panic(expected = "text")]
fn others() {
    assert!(matches!(1, 2), "text");
}
#[cfg_attr(test, allow(unused))]
fn helper() -> bool {
    matches() && text()
}
"#;
    let dir = shop("reads-names", "tests/audit.rs", tests);
    let all = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap() + lib;
    std::fs::write(dir.join("src/lib.rs"), all).unwrap();
    let users = |name: &str| {
        let v = run_in(&dir, &[&format!("shop::audit::{name}")]).0;
        ids(&v["users"]).into_iter().map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(users("test"), ["tests/audit.rs:audit_passes"]);
    assert_eq!(users("matches"), ["tests/audit.rs:helper"]);
    assert_eq!(users("text"), ["tests/audit.rs:helper"]);
}

#[test]
fn a_closure_that_reads_what_it_is_told_leads_to_the_test() {
    let told = r#"#[test]
fn matches() {
    let path = |name: &str| format!("{}/data/{name}", env!("CARGO_MANIFEST_DIR"));
    let read = |name: &str| std::fs::read_to_string(path(name)).unwrap();
    let twice = |name| (read(name), read(name));
    assert_eq!(read("prices.txt"), "7");
    assert_eq!(read("orders.txt"), "40");
    twice("bills.txt");
}
#[test]
fn another_file() {
    let load = |name: &str| std::fs::read_to_string(format!("data/{name}")).unwrap();
    assert_eq!(load("prices.txt"), "7");
}
fn load(name: &str) -> String {
    std::fs::read_to_string(format!("data/{name}")).unwrap()
}
#[test]
fn hands_it_on() {
    let both = |name: &str| load(name) + &load("prices.txt");
    assert_eq!(both("orders.txt"), "407");
}
"#;
    let (_, tests, _) = readers(&shop("reads-closure", "tests/orders.rs", told));
    assert_eq!(tests, ["tests/orders.rs:matches:7", "tests/orders.rs:hands_it_on:20"]);
}
