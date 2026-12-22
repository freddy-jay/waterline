//! `--review` of an edit that shows only where a caller passes some prop (#113).

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const FIELD: &str = "import { Text } from 'react-native'
export function Field({ value, warning, size = 'md' }: { value: string; warning?: string; size?: string }) {
  return <Text size={size === 'lg' ? 20 : 14}>{warning ?? value}</Text>
}
";

/// A repo with an Expo Router app: `files` besides `Field.tsx`, committed once.
fn repo(tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-props-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    write(&dir, "package.json", r#"{"name":"sample","dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write(&dir, "Field.tsx", FIELD);
    for (f, text) in files {
        write(&dir, f, text);
    }
    for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "base"]] {
        assert!(Command::new("git").args(args).current_dir(&dir).output().unwrap().status.success(), "git {args:?}");
    }
    dir
}

fn write(dir: &Path, file: &str, text: &str) {
    let p = dir.join(file);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A screen that draws `<Field value="Hello" {props} />`.
fn screen(props: &str) -> String {
    format!("import {{ Field }} from '../Field'\nexport default function Screen() {{ return <Field value=\"Hello\" {props} /> }}\n")
}

fn edit(dir: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(dir.join("Field.tsx")).unwrap();
    assert!(text.contains(from), "{from}");
    write(dir, "Field.tsx", &text.replace(from, to));
}

const WARNING: (&str, &str) = ("warning ?? value", "warning?.toUpperCase() ?? value");

fn review(dir: &Path) -> Value {
    let v = run_in(dir, &["--review", "--diff", "HEAD"]).0;
    assert_eq!(v["verify_same"], true, "{v}");
    v
}

fn picked(v: &Value) -> Vec<&str> {
    v["verify"]["web"].as_array().unwrap().iter().map(|p| p["screen"]["url"].as_str().unwrap()).collect()
}

fn text(dir: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(dir).args(["--review", "--diff", "HEAD"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn the_screen_that_passes_the_prop_is_picked_and_reach_stays() {
    for with in ["home", "profile", "stats"] {
        let of = |s: &str| screen(if s == with { "warning=\"Try Again\"" } else { "" });
        let dir = repo(&format!("pass-{with}"), &[("app/home.tsx", &of("home")), ("app/profile.tsx", &of("profile")), ("app/stats.tsx", &of("stats"))]);
        edit(&dir, WARNING.0, WARNING.1);
        let v = review(&dir);
        assert_eq!(picked(&v), [format!("/{with}")]);
        assert_eq!(v["changed"][0]["draws"], 3, "all three stay in reach");
        assert_eq!(v["changed"][0]["why"]["screen"]["url"], format!("/{with}"));
        assert_eq!(
            v["verify"]["web"][0]["passes"],
            json!([{ "id": "Field.tsx:Field", "component": "Field", "with": ["warning"], "shown": "yes", "file": format!("app/{with}.tsx"), "line": 2 }])
        );
        let t = text(&dir);
        assert!(t.contains(&format!("an edit shows only with warning: this screen's Field has it (app/{with}.tsx:2)")), "{t}");
        let c = run_in(&dir, &["--review", "--compact", "--diff", "HEAD"]).0;
        assert_eq!(c["verify"]["ios"][0]["passes"], v["verify"]["web"][0]["passes"]);
        let s = run_in(&dir, &["--scenarios", "--diff", "HEAD"]).0;
        assert!(s["scenarios"].as_array().unwrap().iter().all(|x| x["screen"]["url"] == format!("/{with}")), "{s}");
    }
}

#[test]
fn an_edit_every_caller_shows_picks_as_before() {
    let dir = repo("any", &[("app/home.tsx", &screen("")), ("app/profile.tsx", &screen("warning=\"Try Again\""))]);
    edit(&dir, "<Text size", "<Text bold size");
    let v = review(&dir);
    assert_eq!(picked(&v), ["/home"]);
    assert!(v["verify"]["web"][0].get("passes").is_none());
}

#[test]
fn spreads_wrappers_and_other_uses_are_unknown_never_a_yes() {
    let wrapper = "import { Field } from './Field'\nexport function Row({ warning }: { warning?: string }) { return <Field value=\"a\" warning={warning} /> }\n";
    let row = "import { Row } from '../Row'\nexport default function Screen() { return <Row warning=\"x\" /> }\n";
    let render = "import { FlatList } from 'react-native'\nimport { Field } from '../Field'\nexport default function Screen() { return <FlatList renderItem={Field} /> }\n";
    let unsure: [(&str, &str); 3] = [("spread", &screen("{...rest}")), ("wrapper", row), ("render", render)];
    for (tag, unsure) in unsure {
        // Known beats unknown, whatever the order of the URLs.
        let dir = repo(&format!("{tag}-known"), &[("Row.tsx", wrapper), ("app/a.tsx", unsure), ("app/b.tsx", &screen("warning=\"x\""))]);
        edit(&dir, WARNING.0, WARNING.1);
        assert_eq!(picked(&review(&dir)), ["/b"], "{tag}");
        // Unknown beats a caller that leaves it out, and says so.
        let dir = repo(&format!("{tag}-only"), &[("Row.tsx", wrapper), ("app/a.tsx", &screen("")), ("app/b.tsx", unsure)]);
        edit(&dir, WARNING.0, WARNING.1);
        let v = review(&dir);
        assert_eq!(picked(&v), ["/b"], "{tag}");
        assert_eq!(v["verify"]["web"][0]["passes"][0]["shown"], "unknown", "{tag}");
    }
}

#[test]
fn a_value_known_at_run_time_is_not_a_yes() {
    let dir = repo("value", &[("app/a.tsx", &screen("")), ("app/b.tsx", &screen("warning={errors.name}"))]);
    edit(&dir, WARNING.0, WARNING.1);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/b"]);
    assert_eq!(v["verify"]["web"][0]["passes"][0]["shown"], "value_unknown");
}

#[test]
fn a_prop_every_caller_must_pass_is_no_question() {
    let one = "import { Field } from '../Field'\nexport default function Screen() { return <Field value={name} /> }\n";
    let dir = repo("required", &[("app/a.tsx", one), ("app/b.tsx", one)]);
    edit(&dir, "warning ?? value", "value && <B>{value}</B>");
    let v = review(&dir);
    assert_eq!(picked(&v), ["/a"]);
    assert!(v["verify"]["web"][0].get("passes").is_none(), "{v}");
}

#[test]
fn a_prop_no_caller_passes_is_said() {
    let dir = repo("none", &[("app/a.tsx", &screen("")), ("app/b.tsx", &screen("warning={undefined}"))]);
    edit(&dir, WARNING.0, WARNING.1);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/a"]);
    let p = &v["verify"]["web"][0]["passes"][0];
    assert_eq!((&p["shown"], &p["file"]), (&json!("no"), &Value::Null));
    assert!(text(&dir).contains("an edit shows only with warning: no screen found whose Field has it"));
}

#[test]
fn two_branches_two_callers_two_screens() {
    let dir = repo("two", &[("app/a.tsx", &screen("")), ("app/b.tsx", &screen("size=\"lg\"")), ("app/c.tsx", &screen("size=\"sm\" warning=\"x\""))]);
    edit(&dir, "{size === 'lg' ? 20 : 14}>{warning ?? value}", "{size === 'lg' ? 20 : 14}>\n    {warning ?? value}\n  ");
    // Committed as the base: each edit then has a line of its own.
    Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qam", "lines"]).current_dir(&dir).output().unwrap();
    edit(&dir, WARNING.0, WARNING.1);
    edit(&dir, "? 20", "? 22");
    let v = review(&dir);
    let mut p = picked(&v);
    p.sort_unstable();
    assert_eq!(p, ["/b", "/c"], "a passes neither");
    assert_eq!(v["verify"]["web"].as_array().unwrap().iter().map(|p| p["passes"].as_array().unwrap().len()).sum::<usize>(), 2);
}

#[test]
fn a_changed_default_is_checked_where_the_prop_is_left_out() {
    let dir = repo("default", &[("app/a.tsx", &screen("size=\"sm\"")), ("app/b.tsx", &screen(""))]);
    edit(&dir, "size = 'md'", "size = 'lg'");
    let v = review(&dir);
    assert_eq!(picked(&v), ["/b"]);
    assert_eq!(v["verify"]["web"][0]["passes"][0]["with"], json!(["no size"]));
}

#[test]
fn callers_through_a_barrel_a_default_import_and_memo_are_read() {
    let field = FIELD.replace("export function Field", "function Field") + "const Quick = memo(Field)\nexport default Quick\n";
    let barrel = "export { default as Input } from './Field'\n";
    let call = |p: &str| format!("import {{ Input }} from '../ui'\nexport default function Screen() {{ return <Input value=\"a\" {p} /> }}\n");
    let direct = "import Named from '../Field'\nexport default function Screen() { return <Named value=\"a\" warning=\"x\" /> }\n";
    let dir = repo("barrel", &[("Field.tsx", &field), ("ui.ts", barrel), ("app/a.tsx", &call("")), ("app/b.tsx", &call("warning=\"x\""))]);
    edit(&dir, WARNING.0, WARNING.1);
    assert_eq!(picked(&review(&dir)), ["/b"]);
    let dir = repo("direct", &[("Field.tsx", &field), ("ui.ts", barrel), ("app/a.tsx", &call("")), ("app/b.tsx", direct)]);
    edit(&dir, WARNING.0, WARNING.1);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/b"]);
    assert_eq!(v["verify"]["web"][0]["passes"][0]["shown"], "yes");
}

#[test]
fn pass_keys_are_documented() {
    let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/json.md")).unwrap();
    for k in ["passes", "component", "with", "shown", "value_unknown"] {
        assert!(doc.contains(&format!("`{k}`")), "docs/json.md names `{k}`");
    }
}
