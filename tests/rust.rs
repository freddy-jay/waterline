//! Rust code: a made-up shop of three crates in one workspace and a fourth outside it. Each case is a shape of code that
//! a change must be followed through.

mod common;

use common::{fixture, git_repo, run, run_in};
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

#[test]
fn a_report_about_screens_points_to_the_review() {
    for args in [&["--impact", "pricing/src/lib.rs:total"][..], &["--test-plan"], &["--diff", "HEAD"]] {
        let (v, code) = run_in(&fixture("rust"), args);
        assert_eq!(code, 1);
        assert!(v["error"].as_str().unwrap().starts_with("this repository is Rust alone, and this report is about the screens of an app. `waterline --review`"), "{v}");
    }
    assert!(run("rust", &["--doctor"])["warnings"][0].as_str().unwrap().contains("`waterline --review`"));
    // Beside an app, for a target that is Rust code.
    let (v, code) = run_in(&fixture("expo"), &["--impact", "server/src/lib.rs:total"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().starts_with("server/src/lib.rs:total is Rust code"), "{v}");
    assert!(v["error"].as_str().unwrap().contains("`waterline --review server/src/lib.rs:total`"), "{v}");
}

fn builds(v: &Value) -> Vec<String> {
    v["rust"]["builds_skipped"].as_array().unwrap().iter().map(|b| b["command"].as_str().unwrap().to_string()).collect()
}

/// The fixture in a git repo, with one edit after its first commit.
fn edited(tag: &str, file: &str, from: &str, to: &str) -> std::path::PathBuf {
    let dir = git_repo("rust", tag);
    let at = dir.join(file);
    let text = std::fs::read_to_string(&at).unwrap();
    assert!(text.contains(from), "{file}: {from}");
    std::fs::write(at, text.replacen(from, to, 1)).unwrap();
    dir
}

#[test]
fn review_names_the_builds_that_the_usual_check_skips() {
    let dir = edited("rust-builds", "pricing/src/lib.rs", "fold(Money(0)", "fold(Money(5)");
    let v = run_in(&dir, &["--review"]).0;
    assert_eq!(v["rust"]["changed"][0]["path"], "pricing::total");
    assert_eq!(v["rust"]["changed"].as_array().unwrap().len(), 1, "{:#}", v["rust"]["changed"]);
    assert_eq!(v["rust"]["usual_check"], "cargo test");
    let b = builds(&v);
    // Outside the workspace; behind a feature, with the benchmark in one command.
    assert_eq!(b[..2], ["cargo check --manifest-path importer/Cargo.toml", "cargo check -p orders --features export --benches"]);
    let export = &v["rust"]["builds_skipped"][1];
    let holds: Vec<&str> = export["holds"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap()).collect();
    assert_eq!(holds, ["orders/benches/checkout.rs:main", "orders/src/export.rs:csv"]);
    // For another platform, with what to install.
    if !cfg!(windows) {
        assert_eq!(b[2..], ["cargo check -p orders --target x86_64-pc-windows-msvc"]);
        assert!(v["rust"]["builds_skipped"][2]["note"].as_str().unwrap().contains("rustup target add"));
    }
}

#[test]
fn no_build_is_named_when_the_usual_check_has_them_all() {
    let v = run("rust", &["--review", "pricing::unused"]);
    assert_eq!(builds(&v), Vec::<String>::new());
}

#[test]
fn a_comment_the_layout_and_moved_code_change_nothing() {
    let dir = edited("rust-quiet", "pricing/src/lib.rs", "    lines.iter()", "    // Every line.\n    lines\n        .iter()");
    // `round` moves to another file, word for word.
    let from = dir.join("pricing/src/discount.rs");
    let text = std::fs::read_to_string(&from).unwrap();
    let at = text.find("fn round").unwrap();
    std::fs::write(&from, format!("use crate::money::round;\n{}", &text[..at])).unwrap();
    let to = dir.join("pricing/src/money.rs");
    std::fs::write(&to, format!("{}\n{}", std::fs::read_to_string(&to).unwrap(), &text[at..])).unwrap();
    let v = run_in(&dir, &["--review"]).0;
    assert_eq!(v["rust"]["changed"].as_array().unwrap().len(), 0, "{:#}", v["rust"]["changed"]);
    assert_eq!(v["rust"]["removed"].as_array().unwrap().len(), 0);
    assert_eq!(v["rust"]["no_code_change"].as_array().unwrap().len(), 3);
}

#[test]
fn new_and_removed_declarations() {
    let dir = edited("rust-new", "pricing/src/lib.rs", "pub fn unused() -> u32 {\n    1\n}", "pub fn spare() -> u32 {\n    2\n}");
    let v = run_in(&dir, &["--review"]).0;
    assert_eq!(v["rust"]["changed"][0]["path"], "pricing::spare");
    assert_eq!(v["rust"]["changed"][0]["new"], true);
    assert_eq!(v["rust"]["removed"][0], "pricing/src/lib.rs:unused");
}

#[test]
fn an_app_with_a_crate_beside_it_gets_both_reviews() {
    let dir = git_repo("expo", "rust-mixed");
    let v = run_in(&dir, &["--review"]).0;
    assert!(v.get("rust").is_none());
    std::fs::create_dir_all(dir.join("native/src")).unwrap();
    std::fs::write(dir.join("native/Cargo.toml"), "[package]\nname = \"native\"\n").unwrap();
    std::fs::write(dir.join("native/src/lib.rs"), "pub fn open() {}\n").unwrap();
    let v = run_in(&dir, &["--review"]).0;
    assert!(v["verify"].is_object());
    assert_eq!(v["rust"]["changed"][0]["path"], "native::open");
    assert_eq!(v["rust"]["usual_check"], "cd native && cargo test");
}

#[test]
fn a_range_is_compared_with_its_start() {
    let dir = edited("rust-range", "pricing/src/lib.rs", "fold(Money(0)", "fold(Money(5)");
    assert!(std::process::Command::new("git").args(["commit", "-qam", "second"]).current_dir(&dir).status().unwrap().success());
    for range in ["HEAD^", "HEAD^..HEAD", "HEAD^..", "HEAD^...HEAD"] {
        let v = run_in(&dir, &["--review", "--diff", range]).0;
        let changed: Vec<&str> = v["rust"]["changed"].as_array().unwrap().iter().map(|c| c["path"].as_str().unwrap()).collect();
        assert_eq!(changed, ["pricing::total"], "{range}");
        assert_eq!(v["rust"]["changed"][0]["new"], false, "{range}");
    }
    // The code at the end of the range is not what is checked out.
    let (v, code) = run_in(&dir, &["--review", "--diff", "HEAD..HEAD^"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("checked out"), "{v}");
    let (v, code) = run_in(&dir, &["--review", "--diff", "nowhere"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("no commit"), "{v}");
}
