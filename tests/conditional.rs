//! Tests that reach a change only behind a branch: `--impact`, `--tests` and `--scenarios` say what must hold.

mod common;
use common::{chain, fixture, run};
use serde_json::{Value, json};

const BADGE: &str = "components/Badge.tsx:Badge";

fn row<'v>(rows: &'v Value, file: &str) -> &'v Value {
    rows.as_array().unwrap().iter().find(|t| t["file"] == file).unwrap_or_else(|| panic!("no {file} in {rows}"))
}

/// What must hold on the home screen, with the build flag behind the constant.
fn when_on() -> Value {
    json!([{
        "test": "showBadge", "holds": true, "file": "app/index.tsx", "line": 5,
        "flags": [{ "name": "showBadge", "value": "process.env.EXPO_PUBLIC_BADGE === '1'", "line": 4 }],
    }])
}

#[test]
fn a_test_behind_a_flag_is_conditional_not_confirmed() {
    let v = run("flags", &["--impact", BADGE]);
    let tests = &v["verify"]["tests"];
    let home = row(tests, "test/home.test.tsx");
    assert_eq!(home["sure"], "conditional");
    assert_eq!(home["needs"], when_on());
    // The control: a test that draws the change itself.
    assert_eq!(row(tests, "test/badge.test.tsx")["sure"], "confirmed");
    assert_eq!(row(tests, "test/badge.test.tsx")["needs"], json!([]));
}

#[test]
fn one_way_free_of_branches_is_enough() {
    // The shortest way, `big && <Badge/>`, is behind a test. The one through Header is not, and is the one shown.
    let v = run("flags", &["--impact", BADGE]);
    let about = row(&v["verify"]["tests"], "test/about.test.tsx");
    assert_eq!(about["sure"], "confirmed");
    assert!(chain(about).iter().any(|h| h.contains("Header")), "{about}");
}

#[test]
fn an_element_a_hook_returns_is_followed_to_where_it_is_drawn() {
    let v = run("flags", &["--impact", BADGE]);
    let later = row(&v["verify"]["tests"], "test/later.test.tsx");
    assert_eq!(later["sure"], "conditional");
    assert_eq!(later["needs"][0]["test"], "later");
    assert_eq!(later["needs"][0]["flags"][0]["value"], "process.env.EXPO_PUBLIC_LATER === '1'");
}

#[test]
fn tests_say_what_must_hold() {
    let v = run("flags", &[BADGE, "--tests"]);
    let rows = &v["tests"]["integration"];
    assert_eq!(row(rows, "test/home.test.tsx")["needs"], when_on());
    assert!(row(rows, "test/about.test.tsx").get("needs").is_none());
    // Still worth running.
    assert_eq!(v["tests"]["run"][0]["files"].as_array().unwrap().len(), 4);
}

#[test]
fn a_visit_names_the_build_flag() {
    let v = run("flags", &["--scenarios", BADGE, "--on", "/"]);
    for s in v["scenarios"].as_array().unwrap() {
        assert_eq!(s["needs"], when_on());
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline"))
        .env("EXPO_PUBLIC_BADGE", "from-the-environment")
        .arg("--repo")
        .arg(fixture("flags"))
        .args(["--impact", BADGE])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("build flag: showBadge = process.env.EXPO_PUBLIC_BADGE === '1'  app/index.tsx:4"), "{text}");
    assert!(!text.contains("from-the-environment"));
}
