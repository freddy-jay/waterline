//! `[translations]`: a changed key of a dictionary picks a screen that asks for it, and the review says what it could
//! not match.

mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

const CONFIG: &str = "[translations]\ndictionaries = [\"locales/**/*.json\"]\nfunctions = [\"t\"]\n";
const STRINGS: &str = "import en from './locales/en.json';\nexport function t(k: string, o?: object) { return en[k]; }\n";

fn git(dir: &Path, args: &[&str]) {
    let id = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    assert!(Command::new("git").args(id).args(args).current_dir(dir).status().unwrap().success());
}

fn put(dir: &Path, f: &str, text: &str) {
    let p = dir.join(f);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// An app with one screen per (name, JSX expression), committed.
fn app(tag: &str, config: &str, screens: &[(&str, &str)], more: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-copy-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    put(&dir, "package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#);
    put(&dir, "waterline.toml", config);
    put(&dir, "strings.ts", STRINGS);
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"Contacts","status":{"open":"Open","done":"Done"}}"#);
    for (name, body) in screens {
        put(&dir, &format!("app/{name}.tsx"), &format!("import {{ t }} from '../strings';\nexport default function Page({{ x }}) {{\n  return <Text>{{{body}}}</Text>;\n}}\n"));
    }
    for (f, text) in more {
        put(&dir, f, text);
    }
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);
    dir
}

const TWO: [(&str, &str); 2] = [("index", "t('home')"), ("contacts", "t('contacts')")];

fn review(dir: &Path) -> Value {
    run_in(dir, &["--review", "--diff", "HEAD"]).0
}

fn text(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn picked(v: &Value) -> Vec<&str> {
    v["verify"]["web"].as_array().unwrap().iter().map(|p| p["screen"]["url"].as_str().unwrap()).collect()
}

#[test]
fn the_screen_follows_the_key_that_changed() {
    let dir = app("follow", CONFIG, &TWO, &[]);
    for (dictionary, key, url, file) in [
        (r#"{"home":"Welcome","contacts":"People","status":{"open":"Open","done":"Done"}}"#, "contacts", "/contacts", "app/contacts.tsx"),
        (r#"{"home":"Hello","contacts":"Contacts","status":{"open":"Open","done":"Done"}}"#, "home", "/", "app/index.tsx"),
        // A removed key counts: its call has no text now.
        (r#"{"home":"Welcome","status":{"open":"Open","done":"Done"}}"#, "contacts", "/contacts", "app/contacts.tsx"),
    ] {
        put(&dir, "locales/en.json", dictionary);
        let v = review(&dir);
        assert_eq!(picked(&v), [url], "{v}");
        let copy = &v["verify"]["web"][0]["copy"];
        assert_eq!(copy, &json!([{ "id": "locales/en.json", "key": key, "language": "en", "match": "literal", "why": null, "call": format!("t('{key}')"), "file": file, "line": 3 }]));
        // The reach of the file is as wide as before.
        assert_eq!(v["changed"][0]["draws"], 2);
        assert_eq!(v["changed"][0]["changed_keys"], json!([key]));
        assert!(v.get("copy_to_verify").is_none(), "{v}");
    }
    // Both changed: both screens.
    put(&dir, "locales/en.json", r#"{"home":"Hello","contacts":"People","status":{"open":"Open","done":"Done"}}"#);
    assert_eq!(picked(&review(&dir)), ["/", "/contacts"]);
    let t = text(&dir, &["--review", "--diff", "HEAD"]);
    assert!(t.contains("changed keys: contacts, home") && t.contains("asks for changed key contacts [en]: t('contacts')  app/contacts.tsx:3"), "{t}");
    let c = run_in(&dir, &["--review", "--compact", "--diff", "HEAD"]).0;
    assert_eq!(c["verify"]["ios"][1]["copy"][0]["key"], "contacts", "{c}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_key_made_at_run_time_is_only_possible() {
    let screens = [("index", "t('home')"), ("any", "t(x)"), ("status", "t(`status.${x}`)")];
    let dir = app("dynamic", CONFIG, &screens, &[]);
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"Contacts","status":{"open":"Opened","done":"Done"}}"#);
    let v = review(&dir);
    // Part of the key is known: a better place to look than a call that says nothing.
    assert_eq!(picked(&v), ["/status"], "{v}");
    assert_eq!(v["verify"]["web"][0]["copy"][0]["match"], "possible");
    let t = text(&dir, &["--review", "--diff", "HEAD"]);
    assert!(t.contains("may ask for changed key status.open [en]: t(`status.${x}`)  app/status.tsx:3  (the key is made at run time)"), "{t}");
    assert!(!t.contains("  asks for changed key") && t.contains("some changed copy only maybe"), "{t}");
    // A call that may take any key is no reason to open its screen; the key stays to verify, with the call named.
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"People","status":{"open":"Open","done":"Done"}}"#);
    let v = review(&dir);
    assert_eq!(v["verify"]["web"][0]["file_only"], json!(["locales/en.json"]), "{v}");
    let open = &v["copy_to_verify"][0];
    assert_eq!((&open["keys"], &open["run_time_calls"], &open["run_time_call"]["file"]), (&json!(["contacts"]), &json!(1), &json!("app/any.tsx")), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn each_platform_gets_a_call_that_runs_on_it() {
    // The bar asks for the key on the web only; the phone's screen may, with a key partly made at run time.
    let more = [
        ("ui/Bar.web.tsx", "import { t } from '../strings';\nexport function Bar() { return <Text>{t('contacts')}</Text>; }\n"),
        ("ui/Bar.native.tsx", "export function Bar() { return null; }\n"),
        ("app/bar.tsx", "import { Bar } from '../ui/Bar';\nexport default function Page() { return <Bar />; }\n"),
    ];
    let dir = app("platform", CONFIG, &[("index", "t('home')"), ("part", "t(`con${x}`)")], &more);
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"People","status":{"open":"Open","done":"Done"}}"#);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/bar"], "{v}");
    let ios = &v["verify"]["ios"];
    assert_eq!((&ios[0]["screen"]["url"], &ios[0]["copy"][0]["match"]), (&json!("/part"), &json!("possible")), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_key_no_screen_asks_for_is_not_called_checked() {
    let dir = app("none", CONFIG, &TWO, &[]);
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"Contacts","status":{"open":"Opened","done":"Done"}}"#);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/"], "the file still reaches the screens: {v}");
    assert_eq!(v["verify"]["web"][0]["file_only"], json!(["locales/en.json"]));
    assert_eq!(v["copy_to_verify"], json!([{ "id": "locales/en.json", "keys": ["status.open"], "reason": null, "run_time_calls": 0, "run_time_call": null }]));
    let t = text(&dir, &["--review", "--diff", "HEAD"]);
    assert!(t.contains("but not all changed copy") && t.contains("checks only that locales/en.json loads") && t.contains("status.open  no call names it"), "{t}");
    let s = run_in(&dir, &["--scenarios", "--diff", "HEAD"]).0;
    assert_eq!(s["copy_to_verify"][0]["keys"], json!(["status.open"]), "{s}");
    // Only the format changed: there is no copy to check.
    put(&dir, "locales/en.json", "{\n \"home\":\"Welcome\",\"contacts\":\"Contacts\",\"status\":{\"done\":\"Done\",\"open\":\"Open\"}}\n");
    let v = review(&dir);
    assert!(v.get("copy_to_verify").is_none() && v["verify"]["web"][0].get("file_only").is_none(), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn without_the_setting_the_review_says_it_checks_the_file_only() {
    let dir = app("unset", "", &TWO, &[]);
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"People","status":{"open":"Open","done":"Done"}}"#);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/"]);
    assert_eq!(v["verify"]["web"][0]["file_only"], json!(["locales/en.json"]));
    assert!(v["copy_to_verify"][0]["reason"].as_str().unwrap().contains("[translations]"), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_dictionary_loaded_at_run_time_is_matched_too() {
    // Nothing imports the file by name, and two files of the language hold `save`.
    let more = [
        ("strings.ts", "export const t = (k: string) => k;\n"),
        ("locales/de/cart.json", r#"{"save":"Sichern","total":"Summe"}"#),
        ("locales/de/form.json", r#"{"save":"Speichern"}"#),
        ("locales/en/cart.json", r#"{"save":"Save","total":"Total"}"#),
    ];
    let screens = [("index", "t('home')"), ("cart", "t('total')"), ("form", "t('save')"), ("named", "t('cart:save')")];
    let dir = app("loose", CONFIG, &screens, &more);
    put(&dir, "locales/de/cart.json", r#"{"save":"Sichern","total":"Gesamt"}"#);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/cart"], "{v}");
    assert_eq!(v["skipped"], json!([]));
    assert_eq!(v["verify"]["web"][0]["copy"][0]["language"], "de");
    let s = run_in(&dir, &["--scenarios", "--diff", "HEAD"]).0;
    assert!(s["scenarios"].as_array().unwrap().iter().all(|x| x["locale"] == "de" && x["screen"]["url"] == "/cart"), "{s}");
    assert_eq!(s["uncovered"], json!([]));
    assert_eq!(run_in(&dir, &["--scenarios", "--diff", "HEAD", "--on", "/cart"]).1, 0);

    // `cart:save` names the file; a bare `save` does not.
    put(&dir, "locales/de/cart.json", r#"{"save":"Merken","total":"Summe"}"#);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/named"], "{v}");
    assert_eq!(v["verify"]["web"][0]["copy"][0]["match"], "literal");
    put(&dir, "locales/de/cart.json", r#"{"save":"Sichern","total":"Summe"}"#);
    put(&dir, "locales/de/form.json", r#"{"save":"Merken"}"#);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/form"], "{v}");
    assert_eq!(v["verify"]["web"][0]["copy"][0]["why"], "another dictionary has this key too");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_key_a_layout_asks_for_is_checked_under_it() {
    let more = [("app/tabs/_layout.tsx", "import { t } from '../../strings';\nexport default function Tabs() {\n  return <Bar title={t('contacts')} />;\n}\n"), ("app/tabs/one.tsx", "export default function One() { return <Text>1</Text>; }\n")];
    let dir = app("layout", CONFIG, &[("index", "t('home')")], &more);
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"People","status":{"open":"Open","done":"Done"}}"#);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/tabs/one"], "{v}");
    assert_eq!(v["verify"]["web"][0]["copy"][0]["file"], "app/tabs/_layout.tsx");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_rewritten_dictionary_is_not_matched_key_by_key() {
    let dir = app("many", CONFIG, &TWO, &[]);
    let all: serde_json::Map<String, Value> = (0..60).map(|i| (format!("k{i}"), json!("x"))).collect();
    put(&dir, "locales/en.json", &Value::Object(all).to_string());
    let v = review(&dir);
    assert!(v["copy_to_verify"][0]["reason"].as_str().unwrap().contains("keys changed"), "{v}");
    assert_eq!(v["verify"]["web"][0]["file_only"], json!(["locales/en.json"]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_changed_store_action_and_a_changed_key_each_get_their_screen() {
    let store = |by: u32| format!("import {{ create }} from 'zustand';\nexport const useBag = create((set) => ({{\n  n: 0,\n  add: () => set((s) => ({{ n: s.n + {by} }})),\n}}));\n");
    let base = store(1);
    let more = [
        ("store.ts", base.as_str()),
        ("app/edit.tsx", "import { useBag } from '../store';\nexport default function Edit() {\n  const add = useBag((s) => s.add);\n  return <Button onPress={add} />;\n}\n"),
        ("app/show.tsx", "import { useBag } from '../store';\nexport default function Show() {\n  return <Text>{useBag((s) => s.n)}</Text>;\n}\n"),
    ];
    let dir = app("action", CONFIG, &TWO, &more);
    put(&dir, "store.ts", &store(2));
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"People","status":{"open":"Open","done":"Done"}}"#);
    let v = review(&dir);
    assert_eq!(picked(&v), ["/edit", "/contacts"], "{v}");
    assert_eq!(v["verify"]["web"][0]["runs"], json!(["store.ts:useBag.add"]));
    assert_eq!(v["verify"]["web"][1]["copy"][0]["key"], "contacts");
    let s = run_in(&dir, &["--scenarios", "--diff", "HEAD"]).0;
    let urls: std::collections::BTreeSet<&str> = s["scenarios"].as_array().unwrap().iter().map(|x| x["screen"]["url"].as_str().unwrap()).collect();
    assert_eq!(urls.into_iter().collect::<Vec<_>>(), ["/contacts", "/edit"], "{s}");
    std::fs::remove_dir_all(&dir).unwrap();
}
