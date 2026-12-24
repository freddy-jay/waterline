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
