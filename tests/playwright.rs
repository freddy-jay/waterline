//! Existing Playwright specs suggested for a change: inferred from the URLs they open, or mapped in the config, and
//! never counted with the tests that run the change.

mod common;
use std::path::PathBuf;

use common::*;
use serde_json::{Value, json};

const PICKER: &str = "import { Pressable } from 'react-native';\nexport function Picker() { return <Pressable />; }\n";
const HOME: &str = "import { Link } from 'expo-router';\nexport default function Home() { return <Link href=\"/session\" />; }\n";

/// An app with `Picker` on /session and /post/[id], and a root page without it.
fn app(tag: &str, extra: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-playwright-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let base = [
        ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"},"devDependencies":{"@playwright/test":"*","vitest":"*"}}"#),
        ("ui/Picker.tsx", PICKER),
        ("app/index.tsx", HOME),
        ("app/session.tsx", "import { Picker } from '../ui/Picker';\nexport default function Session() { return <Picker />; }\n"),
        ("app/post/[id].tsx", "import { Picker } from '../../ui/Picker';\nexport default function Post() { return <Picker />; }\n"),
        ("app/post/new.tsx", "export default function New() { return null; }\n"),
    ];
    for (f, text) in base.iter().chain(extra) {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

fn spec(body: &str) -> String {
    format!("import {{ expect, test }} from '@playwright/test';\ntest('it', async ({{ page }}) => {{\n  {body}\n}});\n")
}

/// The answer of `--tests` and of `--impact`, which must agree.
fn suggested(dir: &std::path::Path, target: &str) -> Value {
    let (t, code) = run_in(dir, &[target, "--tests"]);
    assert_eq!(code, 0, "{t}");
    let (i, code) = run_in(dir, &["--impact", target]);
    assert_eq!(code, 0, "{i}");
    assert_eq!(t["tests"]["playwright"], i["verify"]["playwright"]);
    let (r, _) = run_in(dir, &[target, "--review", "--tests", "--compact"]);
    assert_eq!(t["tests"]["playwright"], r["tests"]["playwright"]);
    t["tests"]["playwright"].clone()
}

fn names(v: &Value) -> Vec<&str> {
    v["suggested"].as_array().unwrap().iter().map(|s| s["file"].as_str().unwrap()).collect()
}

fn text(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(dir).args(args).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_spec_that_opens_an_affected_screen_is_inferred_and_not_counted() {
    let dir = app(
        "inferred",
        &[
            ("e2e/session.spec.ts", &spec("await page.goto('/session?tab=1');")),
            ("e2e/post.spec.ts", &spec("await page.goto('http://localhost:8081/post/7');")),
            // Not affected: another route, the literal sibling of a dynamic one, the home page, another site.
            ("e2e/other.spec.ts", &spec("await page.goto('/post/new'); await page.goto('/'); await page.goto('https://example.com/session');")),
            // Not known which route, or only in a comment.
            ("e2e/built.spec.ts", &spec("await page.goto('/session' + q); await page.goto(`/session${q}`); // page.goto('/session')")),
            // Opens the URL, but Playwright does not run it.
            ("e2e/unit.test.ts", "import { test } from 'vitest';\ntest('it', async () => { await page.goto('/session'); });\n"),
        ],
    );
    let p = suggested(&dir, "ui/Picker.tsx:Picker");
    assert_eq!(names(&p), ["e2e/post.spec.ts", "e2e/session.spec.ts"]);
    let s = &p["suggested"][1];
    assert_eq!(s["coverage"], "inferred");
    assert_eq!(s["visits"], json!([{ "line": 3, "url": "/session?tab=1", "by": "goto", "screens": ["/session"], "skipped": false }]));
    assert_eq!(p["run"], json!([{
        "dir": "",
        "runner": "npx playwright test",
        "command": "npx playwright test e2e/post.spec.ts e2e/session.spec.ts",
        "files": ["e2e/post.spec.ts", "e2e/session.spec.ts"],
    }]));
    // The confirmed groups and their command do not change.
    let (v, _) = run_in(&dir, &["ui/Picker.tsx:Picker", "--tests"]);
    assert_eq!(v["tests"]["direct"], json!([]));
    assert_eq!(v["tests"]["integration"], json!([]));
    assert_eq!(v["tests"]["run"], json!([]));

    for args in [&["ui/Picker.tsx:Picker", "--tests"][..], &["--impact", "ui/Picker.tsx:Picker"]] {
        let t = text(&dir, args);
        assert!(t.contains("Playwright: 2 existing specs may visit it, not confirmed"), "{t}");
        assert!(t.contains("e2e/session.spec.ts  inferred: opens /session?tab=1 at line 3"), "{t}");
        assert!(t.contains("run: npx playwright test e2e/post.spec.ts e2e/session.spec.ts"), "{t}");
        assert!(!t.contains("vitest"), "{t}");
    }
    // Nothing to suggest: nothing printed.
    assert!(!text(&dir, &["app/index.tsx", "--tests", "--review"]).contains("session.spec.ts"));
    // Quiet everywhere else.
    assert!(!text(&dir, &["ui/Picker.tsx", "--brief"]).contains("spec"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_url_with_a_runtime_value_opens_the_dynamic_route() {
    let dir = app(
        "runtime",
        &[
            ("e2e/post.spec.ts", &spec("await page.goto(`/post/${post.id}?tab=${tab}`);")),
            ("app/post/draft.tsx", "import { Picker } from '../../ui/Picker';\nexport default function Draft() { return <Picker />; }\n"),
        ],
    );
    let p = suggested(&dir, "ui/Picker.tsx:Picker");
    // Not its literal sibling.
    assert_eq!(p["suggested"][0]["visits"], json!([{ "line": 3, "url": "/post/${post.id}?tab=${tab}", "by": "goto", "screens": ["/post/[id]"], "skipped": false }]));
    let (v, _) = run_in(&dir, &["--test-plan", "ui/Picker.tsx:Picker"]);
    let mut none: Vec<&str> = v["end_to_end"]["unopened"].as_array().unwrap().iter().map(|u| u.as_str().unwrap()).collect();
    none.sort();
    assert_eq!(none, ["/post/draft", "/session"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_page_reached_by_a_click_counts_when_its_address_is_checked() {
    let page = |up: &str| format!("import {{ Picker }} from '{up}/ui/Picker';\nexport default function Page() {{ return <Picker />; }}\n");
    let click = |more: &str| spec(&format!("await page.goto('/post/new'); await page.click('a'); {more}"));
    let dir = app(
        "clicks",
        &[
            ("app/(tabs)/cart.tsx", &page("../..")),
            ("app/orders/index.tsx", &page("../..")),
            ("app/orders/[id].tsx", &page("../..")),
            ("app/help.tsx", &page("..")),
            ("e2e/cart.spec.ts", &click("await expect(page).toHaveURL(/\\/cart$/);")),
            ("e2e/post.spec.ts", &click("await page.waitForURL('**/post/*');")),
            // Its `goto` says it already.
            ("e2e/session.spec.ts", &spec("await page.goto('/session'); await expect(page).toHaveURL('/session');")),
            // Not on it, or on one of two.
            ("e2e/not.spec.ts", &click("await expect(page).not.toHaveURL('/help');")),
            ("e2e/orders.spec.ts", &click("await expect(page).toHaveURL(/\\/orders/);")),
            ("e2e/unread.spec.ts", &click("await page.waitForURL((u) => u.pathname === '/help');")),
            ("e2e/off.spec.ts", &format!("{}test.skip(!process.env.OFF);\n", click("await expect(page).toHaveURL('/help');"))),
        ],
    );
    let p = suggested(&dir, "ui/Picker.tsx:Picker");
    let mut files = names(&p);
    files.sort();
    assert_eq!(files, ["e2e/cart.spec.ts", "e2e/post.spec.ts", "e2e/session.spec.ts"]);
    let visits = |f: &str| p["suggested"].as_array().unwrap().iter().find(|s| s["file"] == f).unwrap()["visits"].clone();
    let cart = visits("e2e/cart.spec.ts");
    assert_eq!(cart, json!([{ "line": 3, "url": "/\\/cart$/", "by": "address", "screens": [cart[0]["screens"][0]], "skipped": false }]));
    assert!(cart[0]["screens"][0].as_str().unwrap().ends_with("/cart"));
    assert_eq!(visits("e2e/session.spec.ts").as_array().unwrap().len(), 1);
    assert_eq!(p["skipped"][0]["file"], "e2e/off.spec.ts");

    let (v, _) = run_in(&dir, &["--test-plan", "ui/Picker.tsx:Picker"]);
    let e = &v["end_to_end"];
    let sorted = |v: &Value| {
        let mut l: Vec<String> = v.as_array().unwrap().iter().map(|u| u.as_str().unwrap().to_string()).collect();
        l.sort();
        l
    };
    assert_eq!(sorted(&e["unopened"]), ["/help", "/orders", "/orders/[id]"]);
    assert_eq!(e["unclear"].as_array().unwrap().len(), 2, "{e}");
    assert_eq!((&e["unclear"][0]["file"], sorted(&e["unclear"][0]["fits"])), (&json!("e2e/orders.spec.ts"), vec!["/orders".to_string(), "/orders/[id]".into()]));
    assert_eq!((&e["unclear"][1]["file"], &e["unclear"][1]["fits"]), (&json!("e2e/unread.spec.ts"), &json!([])));
    let t = text(&dir, &["--test-plan", "ui/Picker.tsx:Picker"]);
    assert!(t.contains("e2e/cart.spec.ts  inferred: checks the address /\\/cart$/ at line 3"), "{t}");
    assert!(t.contains("a click may: e2e/orders.spec.ts:3 checks the address /\\/orders/, which fits /orders"), "{t}");
    assert!(t.contains("1 address check could not be read: e2e/unread.spec.ts:3"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn checks_of_another_website_are_left_out() {
    let config = "const PORT = Number(process.env.APP_PORT ?? 4000);\nexport default defineConfig({ testDir: 'e2e', use: { baseURL: `http://127.0.0.1:${PORT}` } });\n";
    let docs = "const DOCS = `http://127.0.0.1:${process.env.DOCS_PORT ?? 4001}`;\n";
    let dir = app(
        "sites",
        &[
            ("playwright.config.ts", config),
            ("e2e/docs.spec.ts", &format!("{docs}{}", spec("await page.goto(`${DOCS}/session`); await expect(page).toHaveURL(`${DOCS}${prefix}/session`);"))),
        ],
    );
    let plan = |dir: &std::path::Path| run_in(dir, &["--test-plan", "ui/Picker.tsx:Picker"]).0;
    let v = plan(&dir);
    assert_eq!(v["playwright"]["suggested"], json!([]));
    assert_eq!(v["end_to_end"]["unclear"], json!([]));
    assert_eq!(v["end_to_end"]["unopened"].as_array().unwrap().len(), 2);
    // Where the app is, is not known.
    std::fs::write(dir.join("playwright.config.ts"), "export default defineConfig({ testDir: 'e2e' });\n").unwrap();
    assert_eq!(plan(&dir)["end_to_end"]["unclear"].as_array().unwrap().len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_skipped_spec_is_listed_apart_and_not_run() {
    let dir = app(
        "skipped",
        &[
            ("e2e/pay.spec.ts", &spec("await page.goto('/session');")),
            ("e2e/pictures.spec.ts", &format!("{}test.skip(!process.env.PICTURES, 'PICTURES=1 makes the pictures');\n", spec("await page.goto('/session');"))),
            // One of its two visits runs.
            ("e2e/half.spec.ts", &format!("{}test.fixme('old', async ({{ page }}) => {{ await page.goto('/post/1'); }});\n", spec("await page.goto('/session');"))),
            ("e2e/mapped.spec.ts", &format!("{}test.fixme();\n", spec("await open(page);"))),
            ("waterline.toml", "[[playwright]]\nspec = \"e2e/mapped.spec.ts\"\nroutes = [\"/session\"]\n"),
        ],
    );
    let p = suggested(&dir, "ui/Picker.tsx:Picker");
    assert_eq!(names(&p), ["e2e/half.spec.ts", "e2e/pay.spec.ts"]);
    assert_eq!(p["run"][0]["files"], json!(["e2e/half.spec.ts", "e2e/pay.spec.ts"]));
    let visits: Vec<_> = p["suggested"][0]["visits"].as_array().unwrap().iter().map(|v| v["skipped"].as_bool().unwrap()).collect();
    assert_eq!(visits, [false, true]);
    let s = &p["skipped"];
    assert_eq!((&s[0]["file"], &s[1]["file"]), (&json!("e2e/mapped.spec.ts"), &json!("e2e/pictures.spec.ts")));
    assert_eq!(s[1]["skips"], json!([{ "line": 5, "when": "!process.env.PICTURES", "reason": "PICTURES=1 makes the pictures", "covers": "file", "sometimes": false }]));
    let t = text(&dir, &["--test-plan", "ui/Picker.tsx:Picker"]);
    assert!(t.contains("Playwright: 2 existing specs may visit it"), "{t}");
    assert!(t.contains("opens /post/1 at line 5, always skipped (line 5)"), "{t}");
    assert!(t.contains("Playwright, skipped: 2 specs that may visit it, no cover in a default run"), "{t}");
    assert!(t.contains("e2e/pictures.spec.ts  skipped when !process.env.PICTURES (line 5: PICTURES=1 makes the pictures); inferred: opens /session at line 3"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_home_page_and_only_what_a_browser_draws() {
    let dir = app(
        "home",
        &[
            ("e2e/home.spec.ts", &spec("await page.goto('/');")),
            ("ui/Native.ios.tsx", "export function Native() { return null; }\n"),
            ("ui/Native.tsx", "export function Native() { return null; }\n"),
            ("app/native.tsx", "import { Native } from '../ui/Native';\nexport default function N() { return <Native />; }\n"),
            ("e2e/native.spec.ts", &spec("await page.goto('/native');")),
        ],
    );
    assert_eq!(names(&suggested(&dir, "app/index.tsx")), ["e2e/home.spec.ts"]);
    assert_eq!(names(&suggested(&dir, "ui/Native.tsx")), ["e2e/native.spec.ts"]);
    // The iOS file never runs in a browser.
    assert!(names(&suggested(&dir, "ui/Native.ios.tsx")).is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_spec_that_imports_the_change_is_confirmed_and_runs_with_playwright() {
    let dir = app(
        "confirmed",
        &[
            ("ui/Picker.test.tsx", "import { Picker } from './Picker';\nimport { test } from 'vitest';\ntest('it', () => { Picker(); });\n"),
            ("e2e/session.spec.ts", &format!("import {{ Picker }} from '../ui/Picker';\n{}", spec("await page.goto('/session'); Picker;"))),
            // A wide glob for vitest does not take Playwright's specs.
            ("waterline.toml", "[system.run]\n\"**/*.{test,spec}.ts*\" = \"npx vitest run {files}\"\n"),
        ],
    );
    let (v, _) = run_in(&dir, &["ui/Picker.tsx:Picker", "--tests"]);
    assert_eq!(v["tests"]["direct"].as_array().unwrap().len(), 2);
    let run: Vec<&str> = v["tests"]["run"].as_array().unwrap().iter().map(|r| r["command"].as_str().unwrap()).collect();
    assert_eq!(run, ["npx vitest run ui/Picker.test.tsx", "npx playwright test e2e/session.spec.ts"]);
    // Confirmed: not a suggestion too.
    assert!(names(&suggested(&dir, "ui/Picker.tsx:Picker")).is_empty());
    let (i, _) = run_in(&dir, &["--impact", "ui/Picker.tsx:Picker"]);
    assert_eq!(i["verify"]["run"][1]["command"], "npx playwright test e2e/session.spec.ts");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_mapped_spec_is_configured_by_route_or_journey() {
    let config = r#"
[[playwright]]
spec = "e2e/clicks.spec.ts"
routes = ["/session", "/post/new"]

[[playwright]]
spec = "e2e/walk.spec.ts"
journeys = ["reader/Start a session"]

[[playwright]]
spec = "e2e/elsewhere.spec.ts"
routes = ["/post/new"]

[[playwright]]
spec = "e2e/gone.spec.ts"
routes = ["/sesion"]
journeys = ["Nope"]

[system.run]
"e2e/*.spec.ts" = "npm run e2e -- {files}"
"#;
    let click = spec("await openSession(page);");
    let dir = app(
        "configured",
        &[
            ("waterline.toml", config),
            ("waterline.journeys.json", r#"{ "reader": [{ "name": "Start a session", "steps": ["screen:/", "screen:/session"] }] }"#),
            ("e2e/clicks.spec.ts", &click),
            ("e2e/walk.spec.ts", &click),
            ("e2e/elsewhere.spec.ts", &click),
        ],
    );
    let p = suggested(&dir, "ui/Picker.tsx:Picker");
    assert_eq!(names(&p), ["e2e/clicks.spec.ts", "e2e/walk.spec.ts"]);
    assert!(p["suggested"].as_array().unwrap().iter().all(|s| s["coverage"] == "configured"));
    // Only the mapped route the change reaches.
    assert_eq!(p["suggested"][0]["routes"], json!(["/session"]));
    assert_eq!(p["suggested"][1]["journeys"], json!([{ "journey": "reader/Start a session", "step": "screen:/session" }]));
    assert_eq!(p["run"][0]["command"], "npm run e2e -- e2e/clicks.spec.ts e2e/walk.spec.ts");
    // A stale entry does not go quiet.
    let bad: Vec<(&str, &str)> = p["unresolved"].as_array().unwrap().iter().map(|u| (u["kind"].as_str().unwrap(), u["name"].as_str().unwrap())).collect();
    assert_eq!(bad, [("spec", "e2e/gone.spec.ts"), ("route", "/sesion"), ("journey", "Nope")]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn specs_outside_the_sources_are_found_by_their_config() {
    let dir = app(
        "outside",
        &[
            ("waterline.toml", "sources = [\"app\", \"ui\"]\n"),
            ("e2e/playwright.config.ts", "export default { testDir: './journeys' };\n"),
            ("e2e/lib/fixtures.ts", "import { test as base } from '@playwright/test';\nexport const test = base.extend({});\nexport { expect } from '@playwright/test';\n"),
            ("e2e/journeys/[id].spec.ts", "import { expect, test } from '../lib/fixtures';\ntest('it', async ({ page }) => { await page.goto('/post/1'); });\n"),
            ("e2e/old/session.spec.ts", &spec("await page.goto('/session');")),
        ],
    );
    let p = suggested(&dir, "ui/Picker.tsx:Picker");
    // `old/` is not in testDir.
    assert_eq!(names(&p), ["e2e/journeys/[id].spec.ts"]);
    assert_eq!(p["run"][0]["dir"], "e2e");
    assert_eq!(p["run"][0]["command"], r"cd e2e && npx playwright test 'journeys/\[id\].spec.ts'");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn no_command_without_a_runner() {
    let dir = app(
        "no-runner",
        &[("package.json", r#"{"dependencies":{"expo-router":"*"}}"#), ("e2e/session.spec.ts", &spec("await page.goto('/session');"))],
    );
    let p = suggested(&dir, "ui/Picker.tsx:Picker");
    assert_eq!(names(&p), ["e2e/session.spec.ts"]);
    assert_eq!(p["run"], json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}
