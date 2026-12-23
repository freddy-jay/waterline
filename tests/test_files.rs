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

#[test]
fn source_guards_are_their_own_group() {
    let v = run("reads-source", &["src/ui/Field.tsx:Field", "--tests"]);
    // The guards import nothing from the change: they stay out of the import groups.
    assert_eq!(files(&v, "direct"), ["test/render.test.ts"]);
    assert!(v["tests"]["integration"].as_array().unwrap().is_empty());
    let reads = v["tests"]["reads_source"].as_array().unwrap();
    // A path read by the reader call itself is certain; a list of paths read in a loop is a possible guard.
    // A bare file name, a path in a comment, and a path in a test that reads nothing do not count.
    assert_eq!(reads.len(), 2, "{reads:?}");
    assert_eq!(reads[0]["file"], "test/direct-read.test.ts");
    assert_eq!(reads[0]["reads"], "src/ui/Field.tsx");
    assert_eq!(reads[0]["path"], "../src/ui/Field.tsx");
    assert_eq!(reads[0]["line"], 5);
    assert_eq!(reads[0]["certain"], true);
    assert_eq!(reads[1]["file"], "test/key.test.ts");
    assert_eq!(reads[1]["line"], 2);
    assert_eq!(reads[1]["certain"], false);
    // They run with the others.
    assert_eq!(v["tests"]["run"][0]["files"], serde_json::json!(["test/direct-read.test.ts", "test/key.test.ts", "test/render.test.ts"]));
}

#[test]
fn source_guards_of_another_file_stay_out() {
    let v = run("reads-source", &["src/ui/Other.tsx", "--tests"]);
    // direct-read.test.ts names Other.tsx only in a comment.
    assert!(v["tests"]["reads_source"].as_array().unwrap().is_empty());
}

#[test]
fn a_run_command_from_the_config_replaces_the_runner_found() {
    let dir = std::env::temp_dir().join(format!("waterline-tests-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*"},"devDependencies":{"vitest":"*"}}"#),
        ("waterline.toml", "sources = [\"app\", \"lib\", \"spec\"]\n[system.run]\n\"spec/*.test.ts\" = \"npx vitest run --config extra.ts {files}\"\n"),
        ("app/index.tsx", "import { greet } from '../lib/greet';\nexport default function Home() { return greet(); }\n"),
        ("lib/greet.ts", "export function greet() { return 'hi'; }\n"),
        ("lib/greet.test.ts", "import { greet } from './greet';\ntest('greets', () => greet());\n"),
        ("spec/greet.test.ts", "import { greet } from '../lib/greet';\ntest('greets', () => greet());\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    // A test no glob matches keeps the runner of its package.
    let want = serde_json::json!([
        {
            "dir": "",
            "runner": "npx vitest run --config extra.ts {files}",
            "command": "npx vitest run --config extra.ts spec/greet.test.ts",
            "files": ["spec/greet.test.ts"],
        },
        { "dir": "", "runner": "npx vitest run", "command": "npx vitest run lib/greet.test.ts", "files": ["lib/greet.test.ts"] },
    ]);
    for args in [&["lib/greet.ts", "--tests"][..], &["lib/greet.ts", "--review", "--tests"]] {
        let (v, code) = run_in(&dir, args);
        assert_eq!(code, 0, "{v}");
        assert_eq!(v["tests"]["run"], want, "{args:?}");
    }
    // The same command as `--impact`.
    let (v, _) = run_in(&dir, &["--impact", "lib/greet.ts"]);
    assert_eq!(v["verify"]["run"][0]["command"], want[0]["command"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An import that names an existing file with its extension loads that file, not its platform twins.
#[test]
fn an_exact_file_import_does_not_run_the_platform_twin() {
    let web = run("exact-import", &["ui/Frame.web.tsx:Frame", "--tests"]);
    assert_eq!(files(&web, "direct"), ["test/web.test.tsx"]);
    assert!(files(&web, "integration").is_empty());
    // `./Frame` and `./Frame.js` (no such file: TS ESM style) still reach the twin.
    assert_eq!(urls(&web, "draws"), ["/", "/esm"]);
    let plain = run("exact-import", &["ui/Frame.tsx:Frame", "--tests"]);
    assert_eq!(files(&plain, "direct"), ["test/native.test.tsx"]);
}

/// The plain file named exactly runs on every platform its importer runs on, twins or not.
#[test]
fn an_exact_file_import_has_no_platform_limit() {
    let platforms = |file: &str| -> Vec<(String, Value)> {
        let v = run("exact-import", &[file]);
        v["draws"].as_array().unwrap().iter().map(|h| (h["url"].as_str().unwrap().to_string(), h["platform"].clone())).collect()
    };
    let frame = platforms("ui/Frame.tsx:Frame");
    assert!(frame.contains(&("/".into(), "native".into())), "{frame:?}");
    assert!(frame.contains(&("/plain".into(), Value::Null)), "{frame:?}");
    // Twins cover every platform, so only an exact import runs the plain file.
    assert_eq!(platforms("ui/Badge.tsx:Badge"), [("/shadowed".into(), Value::Null)]);
}

#[test]
fn a_whole_module_import_runs_its_values_not_its_types() {
    let both = ["test/captions.test.ts", "test/namespace.test.ts"];
    let ran = |v: &Value| {
        let mut f = [files(v, "direct"), files(v, "integration")].concat();
        f.sort();
        f
    };
    // The type alias, and the barrel's entry for it.
    for target in ["models.ts:Choice", "index.ts:Choice"] {
        let v = run("erased-types", &[target, "--tests"]);
        assert!(ran(&v).is_empty(), "{target}: {}", v["tests"]);
        assert_eq!(v["tests"]["run"], serde_json::json!([]));
        assert_eq!(v["tests"]["types_only"], true);
        let i = run("erased-types", &[target, "--impact"]);
        assert_eq!(i["verify"]["tests"], serde_json::json!([]), "{target}");
    }
    // The value beside it, and the whole file, still run in both tests.
    for target in ["models.ts:captions", "models.ts"] {
        let v = run("erased-types", &[target, "--tests"]);
        assert_eq!(ran(&v), both, "{target}");
        assert_eq!(v["tests"]["types_only"], false);
        let i = run("erased-types", &[target, "--impact"]);
        assert_eq!(i["verify"]["tests"].as_array().unwrap().len(), 2, "{target}");
    }
}

#[test]
fn impact_runs_a_changed_test_too() {
    let tests = |target: &str| {
        let v = run("tests", &["--impact", target]);
        assert!(v["could_break"].as_array().unwrap().is_empty(), "{v}");
        let mut f: Vec<String> = v["verify"]["tests"].as_array().unwrap().iter().map(|t| format!("{} {}", t["file"].as_str().unwrap(), t["sure"].as_str().unwrap())).collect();
        f.sort();
        f
    };
    assert_eq!(tests("test/Card.test.tsx"), ["test/Card.test.tsx confirmed"]);
}
