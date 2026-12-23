//! Rust code: a made-up shop of three crates in one workspace and a fourth outside it. Each case is a shape of code that
//! a change must be followed through.

mod common;

use common::{fixture, run, run_in};
use serde_json::Value;

/// `path sure` of what uses a declaration directly.
fn direct(v: &Value) -> Vec<String> {
    v["users"].as_array().unwrap().iter().filter(|u| u["distance"] == 1).map(|u| format!("{} {}", u["path"].as_str().unwrap(), u["sure"].as_str().unwrap())).collect()
}

fn sure(v: &Value, path: &str) -> Option<String> {
    v["users"].as_array().unwrap().iter().find(|u| u["path"] == path).map(|u| u["sure"].as_str().unwrap().to_string())
}

#[test]
fn callers_across_crates() {
    let v = run("rust", &["pricing/src/lib.rs:total"]);
    // A renamed import, a crate renamed with `use pricing as money` inside a macro, a path from a crate outside the
    // workspace, and `use super::*` in a test module.
    assert_eq!(direct(&v), ["importer::main confirmed", "orders::cart::Cart::total confirmed", "orders::sum confirmed", "pricing::tests::adds_every_line confirmed"]);
    // Through a method on a value from `Cart::default()`, a `HashMap` and a closure, up to the program.
    for path in ["orders::cart::Carts::due", "orders::cart::Carts::largest", "orders::invoice", "invoices::an_invoice_is_the_sum", "shop_cli::main", "checkout::main"] {
        assert_eq!(sure(&v, path).as_deref(), Some("confirmed"), "{path}");
    }
    // Not the method with the same name, and nothing that only shares its file.
    assert_eq!(sure(&v, "pricing::Line::total"), None);
    assert_eq!(sure(&v, "pricing::tests::unused_is_one"), None);
}

#[test]
fn a_chain_names_each_step_and_its_line() {
    let v = run("rust", &["pricing::total"]);
    let main = v["users"].as_array().unwrap().iter().find(|u| u["path"] == "shop_cli::main").unwrap();
    let steps: Vec<String> = main["chain"].as_array().unwrap().iter().map(|s| format!("{} {}", s["id"].as_str().unwrap(), s["line"])).collect();
    assert_eq!(steps, ["shop-cli/src/main.rs:main 11", "shop-cli/src/main.rs:quote 7", "orders/src/cart.rs:Cart::total 23", "pricing/src/lib.rs:total null"]);
}

#[test]
fn code_behind_a_feature_or_a_platform_counts() {
    let v = run("rust", &["orders::cart::Cart::total"]);
    assert_eq!(sure(&v, "orders::export::csv").as_deref(), Some("confirmed"));
    assert_eq!(sure(&v, "orders::receipts::print").as_deref(), Some("confirmed"));
}

#[test]
fn a_trait_object_can_run_any_implementation() {
    let v = run("rust", &["pricing/src/discount.rs:Percent::off"]);
    // The test calls it on a `Percent`. `apply` calls it on `dyn Discount`, which may be another rule.
    assert_eq!(direct(&v), ["discounts::ten_percent confirmed", "pricing::discount::Discount::off inferred"]);
    assert_eq!(sure(&v, "pricing::discount::apply").as_deref(), Some("inferred"));
}

#[test]
fn an_operator_runs_the_function_that_defines_it() {
    let v = run("rust", &["pricing/src/money.rs:<Money as Add>::add"]);
    assert_eq!(v["changed"][0]["path"], "pricing::money::Money::add");
}

#[test]
fn a_whole_file_and_an_unknown_name() {
    let v = run("rust", &["pricing/src/discount.rs"]);
    assert_eq!(v["changed"].as_array().unwrap().len(), 9, "{:#}", v["changed"]);
    let (v, code) = run_in(&fixture("rust"), &["pricing/src/lib.rs:nothing"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("no such Rust declaration"), "{v}");
}
