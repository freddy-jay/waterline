//! A review names the callers of a changed function that its suggested screens do not draw (#208).

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;

struct App(PathBuf);

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const START: &str = "export function startAt() { return 1 }\n";
const MENU: &str = "import { startAt } from '../start'\nexport function RowMenu() { return <a>{startAt()}</a> }\n";
const PICKER: &str = "import { startAt } from '../start'\nexport function StartPicker() { return <b onClick={() => startAt()} /> }\n";
const ORDERS: &str = "import { RowMenu } from '../parts/RowMenu'\nexport default function Orders() { return <RowMenu /> }\n";
const HOME: &str = "import { StartPicker } from '../parts/StartPicker'\nexport default function Home() { return <StartPicker /> }\n";

impl App {
    /// `/a` draws RowMenu, `/b` draws StartPicker, and both use `startAt`; then `files`.
    fn new(tag: &str, files: &[(&str, &str)]) -> App {
        let dir = std::env::temp_dir().join(format!("waterline-callers-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = App(dir);
        let base = [
            ("package.json", r#"{"name":"sample","dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#),
            ("start.ts", START),
            ("parts/RowMenu.tsx", MENU),
            ("parts/StartPicker.tsx", PICKER),
            ("app/a.tsx", ORDERS),
            ("app/b.tsx", HOME),
        ];
        for (f, t) in base.iter().chain(files) {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    fn review(&self, target: &str) -> Value {
        run_in(&self.0, &["--review", target]).0
    }

    fn text(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

/// The callers named on a platform, each with its screen.
fn others(v: &Value, plat: &str) -> Vec<(String, String)> {
    let list = v["verify"][plat].as_array().unwrap().iter().filter_map(|p| p["other_callers"].as_array()).flatten();
    list.map(|o| (o["id"].as_str().unwrap().into(), o["screen"]["url"].as_str().unwrap().into())).collect()
}

#[test]
fn the_caller_on_another_screen_is_named() {
    let app = App::new("named", &[]);
    let v = app.review("start.ts:startAt");
    assert_eq!(v["verify"]["web"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["verify"]["web"][0]["screen"]["url"], "/a");
    assert_eq!(others(&v, "web"), [("parts/StartPicker.tsx:StartPicker".to_string(), "/b".to_string())]);
    assert_eq!(v["verify_same"], true);
    let t = app.text(&["--review", "start.ts:startAt"]);
    assert!(t.contains("not covered: StartPicker (parts/StartPicker.tsx:2) also uses startAt, on /b\n"), "{t}");
    let c = run_in(&app.0, &["--review", "start.ts:startAt", "--compact"]).0;
    assert_eq!(
        c["verify"]["web"][0]["other_callers"],
        json!([{ "id": "parts/StartPicker.tsx:StartPicker", "uses": ["start.ts:startAt"], "url": "/b", "screens_more": 0 }])
    );
    assert_eq!(c["verify"]["web"][0]["other_callers_more"], 0);
}

#[test]
fn a_caller_the_picked_screen_draws_is_not_named() {
    let both = "import { RowMenu } from '../parts/RowMenu'\nimport { StartPicker } from '../parts/StartPicker'\nexport default function A() { return <><RowMenu /><StartPicker /></> }\n";
    let v = App::new("both", &[("app/a.tsx", both)]).review("start.ts:startAt");
    assert_eq!(others(&v, "web"), []);
    // A caller that changed too has its own row, and so its own screen.
    let app = App::new("changed", &[]);
    let v = run_in(&app.0, &["--review", "start.ts:startAt", "parts/StartPicker.tsx:StartPicker"]).0;
    assert_eq!(others(&v, "web"), [("parts/RowMenu.tsx:RowMenu".to_string(), "/a".to_string())], "{v}");
}

#[test]
fn a_re_export_is_not_a_caller() {
    let app = App::new("barrel", &[("lib/index.ts", "export { startAt } from '../start'\n"), ("parts/StartPicker.tsx", &PICKER.replace("../start", "../lib"))]);
    assert_eq!(others(&app.review("start.ts:startAt"), "web"), [("parts/StartPicker.tsx:StartPicker".to_string(), "/b".to_string())]);
}

#[test]
fn a_platform_guard_limits_the_caller() {
    let guarded = "import { Platform } from 'react-native'\nimport { startAt } from '../start'\nexport function StartPicker() { return <b>{Platform.OS === 'web' ? startAt() : 0}</b> }\n";
    let v = App::new("platform", &[("parts/StartPicker.tsx", guarded)]).review("start.ts:startAt");
    assert_eq!(others(&v, "web").len(), 1, "{v}");
    assert_eq!(others(&v, "ios"), []);
}

#[test]
fn components_and_stores_get_no_line() {
    let shared = "export function Shared() { return <i /> }\n";
    let use_it = |n: &str| format!("import {{ Shared }} from '../parts/Shared'\nimport {{ useBag }} from '../bag'\nexport default function {n}() {{ return <Shared x={{useBag((s) => s.n)}} /> }}\n");
    let app = App::new(
        "component",
        &[
            ("parts/Shared.tsx", shared),
            ("bag.ts", "import { create } from 'zustand'\nexport const useBag = create(() => ({ n: 0 }))\n"),
            ("app/c.tsx", &use_it("C")),
            ("app/d.tsx", &use_it("D")),
        ],
    );
    for target in ["parts/Shared.tsx:Shared", "bag.ts:useBag"] {
        let v = app.review(target);
        assert_eq!(v["verify"]["web"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(others(&v, "web"), [], "{target}");
    }
}

#[test]
fn many_callers_are_counted() {
    let files: Vec<(String, String)> = (0..5).map(|i| (format!("app/s{i}.tsx"), format!("import {{ startAt }} from '../start'\nexport default function S{i}() {{ return <i>{{startAt()}}</i> }}\n"))).collect();
    let app = App::new("many", &files.iter().map(|(f, t)| (f.as_str(), t.as_str())).collect::<Vec<_>>());
    let t = app.text(&["--review", "start.ts:startAt"]);
    assert_eq!(t.matches("also uses startAt").count(), 3, "{t}");
    assert!(t.contains("not covered: +3 more callers (--all lists them)"), "{t}");
    assert_eq!(app.text(&["--review", "start.ts:startAt", "--all"]).matches("also uses startAt").count(), 6);
}

#[test]
fn functions_of_one_name_get_their_file() {
    let two = "import { startAt } from '../start'\nimport { startAt as other } from '../lib/start'\nexport function StartPicker() { return <b>{startAt()}{other()}</b> }\n";
    let app = App::new("same", &[("lib/start.ts", START), ("parts/StartPicker.tsx", two), ("parts/RowMenu.tsx", &two.replace("StartPicker", "RowMenu"))]);
    let t = app.text(&["--review", "start.ts:startAt", "lib/start.ts:startAt"]);
    assert!(t.contains("StartPicker (parts/StartPicker.tsx:3) also uses startAt (") && t.contains("startAt (lib/start.ts)") && t.contains("startAt (start.ts)"), "{t}");
}

#[test]
fn one_more_caller_is_singular() {
    let screen = |n: &str| format!("import {{ startAt }} from '../start'\nexport default function {n}() {{ return <i>{{startAt()}}</i> }}\n");
    let app = App::new("one", &[("app/c.tsx", &screen("C")), ("app/d.tsx", &screen("D")), ("app/e.tsx", &screen("E"))]);
    let t = app.text(&["--review", "start.ts:startAt"]);
    assert!(t.contains("not covered: +1 more caller (--all lists them)"), "{t}");
}
