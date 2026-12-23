//! What one screen keeps on the device and another reads, one line each way to write it.

mod common;
use common::run_in;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

const HEAD: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';\nimport * as SecureStore from 'expo-secure-store';\nimport { getItemAsync } from 'expo-secure-store';\n\
    import { DRAFT, KEYS, keyOf } from './keys';\nimport { keep, kept, disk } from './disk';\n";
const KEYS: &str = "export const DRAFT = 'draft';\nexport const KEYS = { draft: 'draft', other: 'other' };\nexport const keyOf = (id) => `draft:${id}`;\n";
const DISK: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';\n\
    export const keep = (key, value) => AsyncStorage.setItem(key, JSON.stringify(value));\n\
    export async function kept(key) { return JSON.parse(await AsyncStorage.getItem(key)); }\n\
    export const disk = { get: (k) => AsyncStorage.getItem(k), set: (k, v) => AsyncStorage.setItem(k, v) };\n";

/// (what, how it is saved, how the screen reads it)
type Shape = (&'static str, &'static str, &'static str);

const SAME: &[Shape] = &[
    ("the same text", "AsyncStorage.setItem('draft', v)", "AsyncStorage.getItem('draft')"),
    ("a constant", "AsyncStorage.setItem(DRAFT, v)", "AsyncStorage.getItem('draft')"),
    ("a member of an object", "AsyncStorage.setItem(KEYS.draft, v)", "AsyncStorage.getItem(DRAFT)"),
    ("removed", "AsyncStorage.removeItem('draft')", "AsyncStorage.getItem('draft')"),
    ("several at once", "AsyncStorage.multiSet([['draft', v], ['more', v]])", "AsyncStorage.multiGet(['a', 'draft'])"),
    ("the browser", "localStorage.setItem('draft', v)", "window.localStorage.getItem('draft')"),
    ("the session", "sessionStorage.setItem('draft', v)", "sessionStorage.getItem('draft')"),
    ("the secure store", "SecureStore.setItemAsync('draft', v)", "getItemAsync('draft')"),
    ("functions of your own", "keep('draft', v)", "kept(DRAFT)"),
    ("an object of your own", "disk.set('draft', v)", "disk.get('draft')"),
];

const MAYBE: &[Shape] = &[
    ("a key with an id", "AsyncStorage.setItem(keyOf(v), v)", "AsyncStorage.getItem(`draft:${1 + 1}`)"),
    ("one of many", "keep(keyOf(v), v)", "kept('draft:7')"),
];

const NOT: &[Shape] = &[
    ("another key", "AsyncStorage.setItem('draft', v)", "AsyncStorage.getItem('other')"),
    ("another storage", "sessionStorage.setItem('draft', v)", "localStorage.getItem('draft')"),
    ("a key that is not known", "AsyncStorage.setItem('draft', v)", "AsyncStorage.getItem(props.name)"),
    ("not a storage", "AsyncStorage.setItem('draft', v)", "form.getItem('draft')"),
];

struct App(PathBuf);

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl App {
    fn new(tag: &str, save: &str, load: &str) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-device-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        let files = [
            ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#.to_string()),
            ("lib/keys.ts", KEYS.to_string()),
            ("lib/disk.ts", DISK.to_string()),
            ("lib/save.ts", format!("{HEAD}export const save = (v) => {save};\n")),
            ("lib/load.ts", format!("{HEAD}export const load = (props) => {load};\n")),
            ("app/edit.tsx", "import { save } from '../lib/save';\nexport default function Edit() { return <Button title=\"Save\" onPress={() => save(1)} />; }\n".to_string()),
            ("app/show.tsx", "import { load } from '../lib/load';\nexport default function Show(props) { return <Text>{use(load(props))}</Text>; }\n".to_string()),
            ("app/later.tsx", "import { load } from '../lib/load';\nexport default function Later() { useEffect(() => { load(); }, []); return <Text>hi</Text>; }\n".to_string()),
            ("app/none.tsx", "import AsyncStorage from '@react-native-async-storage/async-storage';\nexport default function None() { return <Text>{use(AsyncStorage.getItem('none'))}</Text>; }\n".to_string()),
        ];
        for (f, t) in files {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    /// `storage key: screen (known) (later)` of each screen that reads what `target` saves.
    fn kept(&self, target: &str) -> Vec<String> {
        let v = run_in(&self.0, &["--impact", target]).0;
        let on = |k: &Value, s: &Value| {
            let flag = |f: &str| if s[f] == true { format!(" {f}") } else { String::new() };
            format!("{} {}: {}{}{}", k["storage"].as_str().unwrap(), k["key"].as_str().unwrap(), s["screen"]["url"].as_str().unwrap(), flag("key_known"), flag("later"))
        };
        v["kept"].as_array().unwrap().iter().flat_map(|k| k["screens"].as_array().unwrap().iter().map(move |s| on(k, s))).collect()
    }
}

fn check(tag: &str, shapes: &[Shape], want: &[(&str, bool, bool)]) {
    let mut wrong = Vec::new();
    for (i, (what, save, load)) in shapes.iter().enumerate() {
        let got = App::new(&format!("{tag}{i}"), save, load).kept("lib/save.ts");
        let short: Vec<(String, bool, bool)> = got.iter().map(|g| (g.split(": ").nth(1).unwrap().split(' ').next().unwrap().to_string(), g.contains("key_known"), g.contains("later"))).collect();
        if short.iter().map(|s| (s.0.as_str(), s.1, s.2)).collect::<Vec<_>>() != want {
            wrong.push(format!("{what}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_key_that_is_saved_reaches_the_screens_that_read_it() {
    check("same", SAME, &[("/later", true, true), ("/show", true, false)]);
}

#[test]
fn a_key_that_may_be_the_same_says_so() {
    check("maybe", MAYBE, &[("/later", false, true), ("/show", false, false)]);
}

#[test]
fn another_key_reaches_nothing() {
    check("not", NOT, &[]);
}

#[test]
fn the_text_and_the_way_to_it() {
    let app = App::new("text", "keep(DRAFT, v)", "kept('draft')");
    assert_eq!(app.kept("app/edit.tsx"), app.kept("lib/save.ts"));
    // The function that takes the key saves none of its own.
    assert!(app.kept("lib/disk.ts:keep").is_empty());
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&app.0).args(["--impact", "lib/save.ts"]).output().unwrap();
    let t = String::from_utf8_lossy(&out.stdout);
    assert!(t.contains("What it keeps on the device (inferred)\n  AsyncStorage 'draft'  in lib/save.ts:6\n    read on /later, /show\n"), "{t}");
}

#[test]
fn the_key_as_one_piece_of_data() {
    let app = App::new("data", "keep(DRAFT, v)", "kept('draft')");
    let rows = run_in(&app.0, &["--data"]).0;
    let row = |r: &Value| format!("{} {} {} {}", r["kind"].as_str().unwrap(), r["name"].as_str().unwrap(), r["saved_by"], r["read_by"]);
    assert_eq!(rows["list"].as_array().unwrap().iter().map(row).collect::<Vec<_>>(), ["device AsyncStorage 'draft' 1 1", "device AsyncStorage 'none' 0 1"]);
    let v = run_in(&app.0, &["--data", "draft"]).0;
    let d = &v["data"][0];
    assert_eq!((d["kind"].as_str(), d["name"].as_str()), (Some("device"), Some("AsyncStorage 'draft'")));
    let saver = &d["saved_by"][0];
    assert_eq!((saver["id"].as_str(), saver["does"][0].as_str()), (Some("lib/save.ts:save"), Some("write")));
    assert_eq!((saver["started_by"][0]["label"].as_str(), saver["started_by"][0]["screens"][0].as_str()), (Some("Save"), Some("/edit")));
    assert_eq!((d["read_by"][0]["id"].as_str(), d["read_by"][0]["screens"].as_array().unwrap().len()), (Some("lib/load.ts:load"), 2));
    assert_eq!(run_in(&app.0, &["--data", "AsyncStorage 'draft'"]).0["data"], v["data"]);
}

#[test]
fn the_test_plan_names_who_else_uses_the_key() {
    let app = App::new("plan", "AsyncStorage.setItem('draft', v)", "AsyncStorage.getItem('draft')");
    std::fs::write(app.0.join("lib/clear.ts"), "import AsyncStorage from '@react-native-async-storage/async-storage';\nexport const clear = () => AsyncStorage.removeItem('draft');\n").unwrap();
    let v = run_in(&app.0, &["--test-plan", "lib/save.ts"]).0;
    let same = &v["same_data"][0];
    assert_eq!((same["kind"].as_str(), same["name"].as_str()), (Some("device"), Some("AsyncStorage 'draft'")));
    assert_eq!((same["saved_by"][0]["id"].as_str(), same["saved_by"][0]["does"][0].as_str()), (Some("lib/clear.ts:clear"), Some("remove")));
    assert_eq!(same["read_by"][0]["id"], "lib/load.ts:load");
}
