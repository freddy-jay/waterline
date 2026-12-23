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
fn a_screen_that_asks_for_a_key_comes_before_one_under_a_layout_that_does() {
    // The root layout is around every screen, and `+not-found` is the first of them.
    let layout = "import { t } from '../strings';\nexport default function Root() {\n  return <Bar title={t('contacts')} />;\n}\n";
    let more = [("app/_layout.tsx", layout), ("app/+not-found.tsx", "export default function Lost() { return <Text>?</Text>; }\n")];
    let dir = app("own", CONFIG, &TWO, &more);
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"People","status":{"open":"Open","done":"Done"}}"#);
    let v = review(&dir);
    for platform in ["ios", "android", "web"] {
        let picks = v["verify"][platform].as_array().unwrap();
        assert_eq!(picks.len(), 1, "{v}");
        // The call named is the screen's own, not the layout's.
        assert_eq!((&picks[0]["screen"]["url"], &picks[0]["copy"][0]["file"]), (&json!("/contacts"), &json!("app/contacts.tsx")), "{v}");
    }
    // Only the layout is certain to ask for it: a certain call still comes first.
    put(&dir, "app/contacts.tsx", "import { t } from '../strings';\nexport default function Page({ x }) {\n  return <Text>{t(`con${x}`)}</Text>;\n}\n");
    git(&dir, &["commit", "-qm", "may ask", "app/contacts.tsx"]);
    let v = review(&dir);
    assert_eq!(v["verify"]["web"][0]["copy"][0]["file"], "app/_layout.tsx", "{v}");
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

/// Twelve screens, each with its own text, all through `strings.ts`.
fn twelve(tag: &str, config: &str) -> PathBuf {
    let bodies: Vec<(String, String)> = (0..12).map(|i| (format!("page{i}"), format!("t('page{i}')"))).collect();
    let screens: Vec<(&str, &str)> = bodies.iter().map(|(n, b)| (n.as_str(), b.as_str())).collect();
    app(tag, config, &screens, &[("locales/en.json", &dictionary(&[])), ("locales/it.json", &dictionary(&[]))])
}

fn dictionary(changed: &[(&str, &str)]) -> String {
    let mut d: serde_json::Map<String, Value> = (0..12).map(|i| (format!("page{i}"), json!(format!("Page {i}")))).collect();
    d.extend(changed.iter().map(|(k, v)| (k.to_string(), json!(v))));
    Value::Object(d).to_string()
}

#[test]
fn the_brief_counts_the_screens_that_ask_for_a_changed_text() {
    let dir = twelve("brief", CONFIG);
    let brief = || text(&dir, &["--brief", "--diff", "HEAD"]);
    put(&dir, "locales/en.json", &dictionary(&[("page3", "New")]));
    assert_eq!(brief(), "Waterline · vs HEAD · 1 text changed · asked for on 1 screen: /page3\n");
    // The commit hook has nothing broad to warn of; the finish summary says the same as the brief.
    assert_eq!(hook(&dir, "commit", "a"), "");
    let stop = hook(&dir, "stop", "a");
    assert!(stop.starts_with("Waterline · vs main · 1 text changed · asked for on 1 screen: /page3\nFull report: "), "{stop}");
    // The same key in another language is the same text.
    put(&dir, "locales/it.json", &dictionary(&[("page3", "Nuovo")]));
    assert_eq!(brief(), "Waterline · vs HEAD · 1 text changed · asked for on 1 screen: /page3\n");
    // Keys that no call names are said, not counted as every screen.
    put(&dir, "locales/en.json", &dictionary(&[("page3", "New"), ("spare", "x"), ("other", "y")]));
    assert_eq!(brief(), "Waterline · vs HEAD · 3 texts changed · asked for on 1 screen: /page3 · 2 changed keys not matched to a screen for certain\n");
    // Another order of the same texts changes none.
    put(&dir, "locales/en.json", &format!("\n{}", dictionary(&[])));
    put(&dir, "locales/it.json", &dictionary(&[]));
    assert_eq!(brief(), "");
    // Too many to match: said, still not broad.
    let many: Vec<String> = (0..60).map(|i| format!("k{i}")).collect();
    put(&dir, "locales/en.json", &dictionary(&many.iter().map(|k| (k.as_str(), "x")).collect::<Vec<_>>()));
    assert_eq!(brief(), "Waterline · vs HEAD · locales/en.json: 60 keys changed, more than the 50 matched one by one\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_text_in_the_frame_around_the_tabs_does_not_count_every_tab_screen() {
    let bodies: Vec<(String, String)> = (0..12).map(|i| (format!("(tabs)/page{i}"), if i < 2 { "t('search')".into() } else { format!("t('page{i}')") })).collect();
    let mut screens: Vec<(&str, &str)> = bodies.iter().map(|(n, b)| (n.as_str(), b.as_str())).collect();
    screens.push(("help", "t('help')"));
    let more = [
        ("app/(tabs)/_layout.tsx", "import { Bar } from '../../bar';\nexport default function Tabs() {\n  return <Bar />;\n}\n"),
        ("bar.tsx", "import { t } from './strings';\nexport function Bar() {\n  return <Text>{t('search')}{t('menu')}</Text>;\n}\n"),
    ];
    let dir = app("frame", CONFIG, &screens, &more);
    let brief = |changed: &[(&str, &str)]| {
        put(&dir, "locales/en.json", &dictionary(changed));
        git(&dir, &["add", "-A"]);
        text(&dir, &["--brief", "--diff", "HEAD"])
    };
    put(&dir, "locales/en.json", &dictionary(&[]));
    git(&dir, &["commit", "-qam", "texts"]);
    // The screens that ask for it themselves, and the frame on its own.
    assert_eq!(
        brief(&[("search", "Find")]),
        "Waterline · vs HEAD · 1 text changed · asked for on 2 screens: /page0, /page1 · asked for in 1 shared layout: app/(tabs)/_layout.tsx (wraps 12)\n"
    );
    // Only the frame asks: known, and no screen is counted.
    assert_eq!(brief(&[("menu", "Menu")]), "Waterline · vs HEAD · 1 text changed · asked for in 1 shared layout: app/(tabs)/_layout.tsx (wraps 12)\n");
    assert_eq!(hook(&dir, "commit", "a"), "");
    // The review still opens one screen under the frame.
    let v = review(&dir);
    assert_eq!(picked(&v).len(), 1, "{v}");
    assert_eq!(v["verify"]["web"][0]["copy"][0]["file"], "bar.tsx");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_dictionary_loaded_at_run_time_names_the_frame_apart() {
    let strings = "export async function load(l) { return (await import(`./locales/${l}.json`)).default; }\nexport const t = (k) => k;\n";
    let more = [
        ("app/(tabs)/_layout.tsx", "import { t } from '../../strings';\nexport default function Tabs() {\n  return <Bar title={t('contacts')} />;\n}\n"),
        ("strings.ts", strings),
    ];
    let dir = app("frame-loose", CONFIG, &[("(tabs)/one", "t('contacts')"), ("(tabs)/two", "t('home')"), ("(tabs)/three", "t('home')")], &more);
    put(&dir, "locales/en.json", r#"{"home":"Welcome","contacts":"People","status":{"open":"Open","done":"Done"}}"#);
    let out = text(&dir, &["--review", "--diff", "HEAD"]);
    assert!(out.contains("calls that may ask for its changed keys are on 1 screen and in 1 shared layout"), "{out}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_brief_keeps_the_reach_of_code_changed_with_a_text() {
    let dir = twelve("brief-code", CONFIG);
    put(&dir, "locales/en.json", &dictionary(&[("page3", "New")]));
    let page = std::fs::read_to_string(dir.join("app/page5.tsx")).unwrap();
    put(&dir, "app/page5.tsx", &page.replace("<Text>", "<Text bold>"));
    let brief = text(&dir, &["--brief", "--diff", "HEAD"]);
    assert_eq!(
        brief,
        "Waterline · vs HEAD · 1 file changed · 1 screen draws it\n/page5\nNo shared layouts draw it.\n1 text changed · asked for on 1 screen: /page3\n"
    );
    // Broad code still is, and the commit hook still warns.
    put(&dir, "strings.ts", &STRINGS.replace("return en[k]", "return en[k] ?? k"));
    let brief = text(&dir, &["--brief", "--diff", "HEAD"]);
    assert!(brief.starts_with("Waterline ⚠ · vs HEAD · 2 files changed · 12 screens draw it · broad"), "{brief}");
    assert!(hook(&dir, "commit", "a").starts_with("Waterline ⚠ · vs main · 2 files changed"));
    // A dictionary named by hand: what does it reach?
    assert!(text(&dir, &["--brief", "locales/en.json"]).starts_with("Waterline ⚠ · 1 file changed · 12 screens draw it"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_broad_json_file_names_the_setting_once() {
    let dir = twelve("brief-hint", "");
    put(&dir, "locales/en.json", &dictionary(&[("page3", "New")]));
    let brief = text(&dir, &["--brief", "--diff", "HEAD"]);
    assert!(brief.starts_with("Waterline ⚠ · vs HEAD · 1 file changed · 12 screens draw it · broad"), "{brief}");
    assert_eq!(brief.matches("set [translations] in waterline.toml").count(), 1, "{brief}");
    assert!(hook(&dir, "commit", "a").contains("If locales/en.json holds translations"));
    // The next summary of the session does not say it again.
    let page = std::fs::read_to_string(dir.join("app/page5.tsx")).unwrap();
    put(&dir, "app/page5.tsx", &page.replace("<Text>", "<Text bold>"));
    let next = hook(&dir, "commit", "a");
    assert!(next.starts_with("Waterline ⚠") && !next.contains("[translations]"), "{next}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Tab titles kept in a table that the bar reads: `t(TABS[id].labelKey)`.
fn tabs(tag: &str) -> PathBuf {
    let more = [
        ("app/(tabs)/_layout.tsx", "import { TabBar } from '../../bar';\nexport default function Tabs() {\n  return <TabBar />;\n}\n"),
        (
            "bar.tsx",
            "import { t } from './strings';\nconst TABS = {\n  cart: { labelKey: 'tabs.cart' },\n  home: { labelKey: 'tabs.home' },\n};\nexport function TabBar() {\n  return Object.keys(TABS).map((id) => <Trigger>{t(TABS[id].labelKey)}</Trigger>);\n}\n",
        ),
        ("locales/en.json", r#"{"tabs":{"cart":"Cart","home":"Home"},"title":"Title"}"#),
    ];
    app(tag, CONFIG, &[("(tabs)/cart", "t('tabs.cart')"), ("(tabs)/home", "t('title')"), ("help", "t('title')")], &more)
}

#[test]
fn a_tab_title_names_the_tab_bar_beside_the_screen_that_asks_for_it() {
    let dir = tabs("tab-title");
    put(&dir, "locales/en.json", r#"{"tabs":{"cart":"Bag","home":"Home"},"title":"Title"}"#);
    assert_eq!(
        text(&dir, &["--brief", "--diff", "HEAD"]),
        "Waterline · vs HEAD · 1 text changed · asked for on 1 screen: /cart · may also be asked for in 1 shared layout: app/(tabs)/_layout.tsx (wraps 2)\n"
    );
    let v = review(&dir);
    assert_eq!(picked(&v), ["/cart"], "{v}");
    let copy = &v["verify"]["web"][0]["copy"][0];
    assert_eq!(copy["match"], "literal");
    let also = json!([{ "layout": { "file": "app/(tabs)/_layout.tsx", "wraps": 2 }, "match": "possible", "why": "the key is written here and read elsewhere", "call": "'tabs.cart'", "file": "bar.tsx", "line": 3 }]);
    assert_eq!(copy["also"], also, "{v}");
    // A key changed in two languages says it once.
    put(&dir, "locales/it.json", r#"{"tabs":{"cart":"Borsa"}}"#);
    git(&dir, &["add", "-A"]);
    let t = text(&dir, &["--review", "--diff", "HEAD"]);
    let line = "tabs.cart may also be asked for in 1 shared layout: app/(tabs)/_layout.tsx (wraps 2)  'tabs.cart'  bar.tsx:3  (the key is written here and read elsewhere)";
    assert_eq!(t.matches(line).count(), 1, "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_tab_title_only_the_bar_shows_names_the_bar() {
    let dir = tabs("tab-only");
    put(&dir, "locales/en.json", r#"{"tabs":{"cart":"Cart","home":"Start"},"title":"Title"}"#);
    assert_eq!(
        text(&dir, &["--brief", "--diff", "HEAD"]),
        "Waterline · vs HEAD · 1 text changed · may be asked for in 1 shared layout: app/(tabs)/_layout.tsx (wraps 2) · 1 changed key not matched to a screen for certain\n"
    );
    // The call is already on the line above, so only the bar is added.
    let t = text(&dir, &["--review", "--diff", "HEAD"]);
    assert!(t.contains("bar.tsx:4  (the key is written here and read elsewhere)\n      tabs.home may be asked for in 1 shared layout: app/(tabs)/_layout.tsx (wraps 2)\n"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_key_under_a_guessed_prefix_is_not_named_beside_a_certain_one() {
    let dir = app("guess", CONFIG, &[("cart", "t('cart.title')"), ("other", "t('title')")], &[("locales/en.json", r#"{"cart":{"title":"Cart"}}"#)]);
    put(&dir, "locales/en.json", r#"{"cart":{"title":"Bag"}}"#);
    assert_eq!(text(&dir, &["--brief", "--diff", "HEAD"]), "Waterline · vs HEAD · 1 text changed · asked for on 1 screen: /cart\n");
    assert!(review(&dir)["verify"]["web"][0]["copy"][0].get("also").is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn code_that_reads_another_field_of_the_table_is_not_named() {
    let title = "import { t } from '../strings';\nimport { TABS } from '../tabs';\n";
    let page = |read: &str| format!("{title}export default function Page({{ id }}) {{\n  {read}\n}}\n");
    let (link, member, pulled) = (page("return <Link href={TABS[id].href} />;"), page("return <Text>{t(TABS[id].labelKey)}</Text>;"), page("const { labelKey } = TABS[id];\n  return <Text>{t(labelKey)}</Text>;"));
    let entry = page("return <Row tab={TABS[id]} />;");
    let table = |field: &str| format!("export const TABS = {{\n  cart: {{ {field}: 'tabs.cart', href: '/cart' }},\n}} as const;\n");
    let (all, unread) = (table("labelKey"), table("nameKey"));
    let base = r#"{"tabs":{"cart":"Cart"}}"#;
    let brief = |tag: &str, tabs: &str| {
        let more = [("tabs.ts", tabs), ("app/link.tsx", &link), ("app/member.tsx", &member), ("app/pulled.tsx", &pulled), ("app/entry.tsx", &entry), ("locales/en.json", base)];
        let dir = app(tag, CONFIG, &[], &more);
        put(&dir, "locales/en.json", r#"{"tabs":{"cart":"Bag"}}"#);
        let out = text(&dir, &["--brief", "--diff", "HEAD"]);
        std::fs::remove_dir_all(&dir).unwrap();
        out
    };
    assert!(brief("field", &all).contains(" · may be asked for on 2 screens: /member, /pulled · "));
    // No code reads the field by name where it uses the table: any of its users may show the text.
    assert!(brief("no-field", &unread).contains(" · may be asked for on 4 screens: /entry, /link, /member, /pulled · "));
}

#[test]
fn an_uncertain_call_that_runs_on_an_event_is_not_named() {
    let table = "export const TABS = {\n  cart: { labelKey: 'tabs.cart' },\n};\n";
    let title = "import { t } from './strings';\nimport { TABS } from './tabs';\nexport function titleOf(id) {\n  return t(TABS[id].labelKey);\n}\n";
    let ask = "import { titleOf } from '../title';\nexport default function Page({ id }) {\n  return <Button onPress={() => share(titleOf(id))} />;\n}\n";
    let more = [("tabs.ts", table), ("title.ts", title), ("app/share.tsx", ask), ("locales/en.json", r#"{"tabs":{"cart":"Cart"}}"#)];
    let dir = app("event", CONFIG, &[("cart", "t('tabs.cart')")], &more);
    put(&dir, "locales/en.json", r#"{"tabs":{"cart":"Bag"}}"#);
    assert_eq!(text(&dir, &["--brief", "--diff", "HEAD"]), "Waterline · vs HEAD · 1 text changed · asked for on 1 screen: /cart\n");
    std::fs::remove_dir_all(&dir).unwrap();
}
