//! `waterline --review` on Rust: the tests that can run a change, the commands that run them, and what none runs.

mod common;

use common::*;
use serde_json::Value;

fn tests(fixture: &str, target: &str) -> Value {
    run(fixture, &["--review", target])["rust"]["tests"].take()
}

fn commands(v: &Value) -> Vec<&str> {
    v["run"].as_array().unwrap().iter().map(|r| r["command"].as_str().unwrap()).collect()
}

#[test]
fn tests_that_call_it_and_a_program_started_with_its_command() {
    let v = tests("rust-server", "src/prices.rs:with_tax");
    assert_eq!(v["total"], 5);
    // One is written by a macro. Of the tests that start the program, only `shop price` prints a price.
    assert_eq!(commands(&v), ["cargo test --lib", "cargo test --test program -- --exact a_price_has_tax"]);
    let lib = v["run"][0]["tests"].as_array().unwrap();
    let named: Vec<_> = lib.iter().map(|t| (t["name"].as_str().unwrap(), t["how"].as_str().unwrap(), t["ignored"].as_bool().unwrap())).collect();
    assert_eq!(named, [("prices::tests::nothing", "calls", false), ("prices::tests::a_big_price", "calls", true)]);
    assert_eq!(v["run"][1]["tests"][0]["how"], "program");
}

#[test]
fn a_flag_and_a_subcommand_with_a_flag() {
    assert_eq!(commands(&tests("rust-server", "src/prices.rs:version")), ["cargo test --test program -- --exact the_version_is_a_flag"]);
    assert_eq!(commands(&tests("rust-server", "src/report.rs:heading")), ["cargo test --test program -- --exact a_dry_run_prints_the_heading"]);
}

#[test]
fn a_change_without_a_test_is_said() {
    let v = tests("rust-server", "src/db.rs:visits");
    assert_eq!(commands(&v), Vec::<&str>::new());
    assert_eq!(v["untested"], serde_json::json!(["src/db.rs:visits"]));
}

#[test]
fn each_package_of_a_workspace_has_its_command() {
    let v = tests("rust", "pricing::total");
    assert_eq!(commands(&v), ["cargo test -p pricing --lib -- --exact tests::adds_every_line", "cargo test -p orders --test checkout", "cargo test -p orders --test invoices"]);
    assert_eq!(v["untested"], serde_json::json!([]));
}

/// The tests that can run a function of `rust-words`, by name.
fn who_runs(function: &str) -> Vec<String> {
    let v = tests("rust-words", &format!("src/main.rs:{function}"));
    let mut names: Vec<String> = v["run"].as_array().unwrap().iter().flat_map(|r| r["tests"].as_array().unwrap()).map(|t| t["name"].as_str().unwrap().to_string()).collect();
    names.sort();
    names
}

#[test]
fn what_a_test_types_decides_what_it_can_run() {
    // `all(|f| is_table(f))`, no other flag, and the file in a constant, in a variable or given without the helper.
    assert_eq!(who_runs("tables"), ["a_table", "a_table_from_a_constant", "a_table_in_a_variable", "a_text_then_a_table_without_the_helper"]);
    assert_eq!(who_runs("names"), ["a_list"]);
    assert_eq!(who_runs("joined"), ["joined_tables"]);
}

#[test]
fn code_after_an_early_return_is_not_run_by_what_returned() {
    let all = who_runs("texts");
    assert!(["a_text", "a_text_then_a_table_without_the_helper"].iter().all(|t| all.iter().any(|n| n == t)), "{all:?}");
    assert!(!all.iter().any(|t| t == "joined_tables"), "{all:?}");
}

#[test]
fn a_function_is_found_on_less_plain_ways() {
    let names = |target: &str| {
        let v = tests("rust-ways", target);
        v["run"].as_array().unwrap().iter().flat_map(|r| r["tests"].as_array().unwrap()).map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    // `use crate::prices;` inside a function, and a `use` that starts from it.
    assert_eq!(names("src/prices.rs:tax::with"), ["tests::local_import"]);
    assert_eq!(names("src/prices.rs:tax::rounded"), ["tests::local_import"]);
    // The type is that of what `fold` starts from, or of the branch that names one.
    assert_eq!(names("src/lib.rs:Bag::add"), ["tests::all_bags"]);
    assert_eq!(names("src/lib.rs:Bag::label"), ["tests::one_branch"]);
    // `#[serde(with = "dates")]`.
    assert_eq!(names("src/dates.rs:serialize"), ["tests::a_day_as_text"]);
}

#[test]
fn reading_the_source_alone_does_not_say_that_no_test_runs_it() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(fixture("rust-server")).args(["--review", "src/db.rs:visits"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("No test found in the source that runs it, among 5. One may in a way the source does not show: `waterline record`"), "{text}");
}
