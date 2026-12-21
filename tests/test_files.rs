//! `--tests`: the test files that run a change, in three groups, with a command to run them.

mod common;
use common::*;
use serde_json::Value;

fn files(v: &Value, group: &str) -> Vec<String> {
    let mut f: Vec<String> = v["tests"][group].as_array().unwrap().iter().map(|h| h["file"].as_str().unwrap().to_string()).collect();
    f.sort();
    f
}

#[test]
fn groups_direct_integration_and_mocked() {
    let v = run("tests", &["src/components/ui/Button.tsx:Button", "--tests"]);
    assert_eq!(v["tests"]["test_files"], 10);
    // Imported by the test itself, through the barrel; a partial mock that keeps the other exports keeps Button.
    assert_eq!(files(&v, "direct"), ["test/Button.test.tsx", "test/Partial.test.tsx"]);
    // Through a component, a test helper, a screen, or only loaded by a mock factory's `import()`.
    assert_eq!(
        files(&v, "integration"),
        [
            "src/app/__tests__/home.test.tsx",
            "test/Card.test.tsx",
            "test/DirectUnderBarrelMock.test.tsx",
            "test/Factory.test.tsx",
            "test/Helper.test.tsx",
        ]
    );
    // Mocks the module Button lives in: the Card it renders never draws the real one.
    // A barrel mocked with no spread replaces every name it passes on.
    assert_eq!(files(&v, "mocked"), ["test/CardMocked.test.tsx", "test/WholeBarrelMock.test.tsx"]);
    assert_eq!(v["tests"]["mocked"][0]["mock"], "src/components/ui/Button.tsx:Button");
    // A type-only import runs nothing.
    assert!(!v["tests"].to_string().contains("Types.test"));
    let run = &v["tests"]["run"][0];
    assert_eq!(run["runner"], "npx vitest run");
    assert_eq!(run["files"].as_array().unwrap().len(), 7);
    assert!(run["command"].as_str().unwrap().starts_with("npx vitest run src/app/__tests__/home.test.tsx test/Button.test.tsx"));
}

#[test]
fn test_files_are_never_screens() {
    let with = run("tests", &["src/components/ui/Button.tsx", "--tests"]);
    let without = run("tests", &["src/components/ui/Button.tsx"]);
    assert_eq!(with["graph"]["screens"], 2);
    assert_eq!(urls(&with, "draws"), urls(&without, "draws"));
    assert!(without.get("tests").is_none());
}

#[test]
fn review_carries_the_tests() {
    let v = run("tests", &["src/components/ui/Card.tsx", "--review", "--tests", "--compact"]);
    // Mocking Button leaves Card real.
    // Mocking the barrel's Card leaves a direct import of Card.tsx real.
    assert_eq!(files(&v, "direct"), ["test/Card.test.tsx", "test/CardMocked.test.tsx", "test/DirectUnderBarrelMock.test.tsx"]);
    assert_eq!(files(&v, "integration"), ["src/app/__tests__/home.test.tsx"]);
    // Compact: files only, no chains.
    assert!(v["tests"]["direct"][0].get("chain").is_none());
}

#[test]
fn lookalikes_by_name_without_a_use() {
    let v = run("tests", &["src/components/ui/Button.tsx:Button", "--lookalikes"]);
    let g = &v["lookalikes"][0];
    assert_eq!(g["of"], "src/components/ui/Button.tsx:Button");
    let c = g["candidates"].as_array().unwrap();
    let names: Vec<&str> = c.iter().map(|x| x["name"].as_str().unwrap()).collect();
    // ToolbarButton uses Button; FancyButton only wraps StepButton. Same parts first, then name only.
    assert_eq!(names, ["StepButton", "LinkButton"]);
    assert_eq!(c[0]["strength"], "parts");
    assert_eq!(c[0]["shares"], serde_json::json!(["useTheme"]));
    assert_eq!(c[0]["screens"], 1);
    assert_eq!(c[0]["urls"], serde_json::json!(["/about"]));
    assert_eq!(c[0]["line"], 2);
    assert_eq!(c[1]["strength"], "name");
    // The flags compose: one answer with both sections.
    let both = run("tests", &["src/components/ui/Button.tsx:Button", "--lookalikes", "--tests"]);
    assert!(both["tests"].is_object() && both["lookalikes"].is_array());
}
