//! `--set` without `--conflicts`: the reach of each step of a plan.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-plan-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, text: &str| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    let screen = |uses: &[&str]| {
        let imports: String = uses.iter().map(|u| format!("import {{ {u} }} from '../ui/{u}';\n")).collect();
        let draws: String = uses.iter().map(|u| format!("<{u} />")).collect();
        format!("{imports}export default function Screen() {{ return <>{draws}</>; }}\n")
    };
    write("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write("app/_layout.tsx", "import { Slot } from 'expo-router';\nimport { Banner } from '../ui/Banner';\nexport default function Layout() { return <><Banner /><Slot /></>; }\n");
    write("app/a.tsx", &screen(&["Row"]));
    write("app/b.tsx", &screen(&["Row"]));
    write("app/c.tsx", &screen(&["Row", "List"]));
    write("app/d.tsx", &screen(&["List"]));
    for c in ["Row", "List", "Banner"] {
        write(&format!("ui/{c}.tsx"), &format!("export function {c}() {{ return <View />; }}\n"));
    }
    write("plan.json", r#"{ "list": ["ui/List.tsx", "ui/Row.tsx:Row"], "top": "ui/Banner.tsx" }"#);
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    dir
}

#[test]
fn a_set_lists_its_screens_and_what_one_target_brings() {
    let dir = app("sets");
    let (v, code) = run_in(&dir, &["--set", "list=ui/List.tsx", "--set", "list=ui/Row.tsx:Row", "--set", "top=ui/Banner.tsx"]);
    assert_eq!(code, 0);
    let list = &v["sets"][0];
    assert_eq!((&list["name"], &list["screens"], &list["urls"]), (&json!("list"), &json!(4), &json!(["/a", "/b", "/c", "/d"])));
    let targets: Vec<[&Value; 3]> =
        list["targets"].as_array().unwrap().iter().map(|t| [&t["target"], &t["screens"], &t["only"]]).collect();
    assert_eq!(
        targets,
        [[&json!("ui/Row.tsx:Row"), &json!(3), &json!(["/a", "/b"])], [&json!("ui/List.tsx"), &json!(2), &json!(["/d"])]]
    );
    // Drawn in a layout: no screen of its own, and the layout says how many it is around.
    let top = &v["sets"][1];
    assert_eq!((&top["screens"], &top["layouts"]), (&json!(0), &json!([{ "file": "app/_layout.tsx", "wraps": 4 }])));

    // The same plan from a file.
    assert_eq!(run_in(&dir, &["--sets", "plan.json"]).0["sets"], v["sets"]);
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).current_dir(&dir).args(["--sets", "plan.json"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("list  2 targets, draws on 4 screens\n  widest: ui/Row.tsx:Row 3 · ui/List.tsx 2\n  only ui/Row.tsx:Row brings 2: /a, /b\n"), "{text}");
    assert!(text.contains("top   1 target, draws on 0 screens\n  layout app/_layout.tsx wraps 4 screens  from ui/Banner.tsx\n"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_target_that_is_not_there_names_its_set() {
    let dir = app("wrong");
    let (v, code) = run_in(&dir, &["--set", "list=ui/Gone.tsx"]);
    assert_eq!(code, 1);
    let error = v["error"].as_str().unwrap();
    assert!(error.starts_with("set list: ui/Gone.tsx is not in the graph"), "{error}");
    std::fs::remove_dir_all(&dir).unwrap();
}
