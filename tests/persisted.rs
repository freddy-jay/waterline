//! Stores that `persist` keeps on the device: marked in `--data`, found by the name there, and named in `--test-plan`.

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

const HEAD: &str = "import { create } from 'zustand';\nimport { persist, createJSONStorage, devtools } from 'zustand/middleware';\nimport AsyncStorage from '@react-native-async-storage/async-storage';\n\
    import * as SecureStore from 'expo-secure-store';\nimport { KEYS, disk, own, fast, base, kept, pick } from './disk';\nconst creator = (set) => ({ moves: [], add: (m) => set({ moves: [m] }) });\n";
const DISK: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';\nimport { persist, createJSONStorage } from 'zustand/middleware';\nimport { MMKV } from 'react-native-mmkv';\n\
    export const KEYS = { moves: 'waiting-moves' };\nexport const disk = () => AsyncStorage;\nconst mmkv = new MMKV();\n\
    export const own = { getItem: (k) => AsyncStorage.getItem(k), setItem: (k, v) => AsyncStorage.setItem(k, v) };\n\
    export const fast = { getItem: (k) => mmkv.getString(k), setItem: (k, v) => mmkv.set(k, v) };\n\
    export const base = { name: KEYS.moves, storage: createJSONStorage(disk) };\n\
    export const kept = (name, creator) => persist(creator, { name, storage: createJSONStorage(disk) });\n\
    export function pick() { return createJSONStorage(() => AsyncStorage); }\n";

impl App {
    fn new(tag: &str, store: &str) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-persisted-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        let files = [
            ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*"}}"#.to_string()),
            ("store/disk.ts", DISK.to_string()),
            ("store/moves.ts", format!("{HEAD}export const useMoves = {store};\n")),
            ("app/index.tsx", "import { useMoves } from '../store/moves';\nexport default function Home() { const moves = useMoves((s) => s.moves); const add = useMoves((s) => s.add); return <Button title={moves.length} onPress={() => add(1)} />; }\n".to_string()),
        ];
        for (f, t) in files {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    fn kept(&self) -> Value {
        run_in(&self.0, &["--data"]).0["list"][0]["on_device"].clone()
    }

    fn text(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

/// How the store is made, and `names (storages) version migrate`.
const SHAPES: &[(&str, &str)] = &[
    ("create()(persist(creator, { name: 'waiting-moves', storage: createJSONStorage(() => AsyncStorage) }))", "'waiting-moves' (AsyncStorage) 0 false"),
    ("create(devtools(persist(creator, { name: KEYS.moves, storage: createJSONStorage(disk), version: 2, migrate: (s) => s })))", "'waiting-moves' (AsyncStorage) 2 true"),
    ("create()(persist(creator, { name: `${KEYS.moves}-v1`, storage: createJSONStorage(() => disk()) }))", "'waiting-moves-v1' (AsyncStorage) 0 false"),
    ("create()(persist(creator, { name: 'a', storage: pick() }))", "'a' (AsyncStorage) 0 false"),
    ("create()(persist(creator, { name: 'a', getStorage: () => AsyncStorage }))", "'a' (AsyncStorage) 0 false"),
    ("create()(persist(creator, { name: 'a', storage: createJSONStorage(() => own) }))", "'a' (AsyncStorage) 0 false"),
    ("create()(persist(creator, { name: 'a', storage: createJSONStorage(() => ({ getItem: SecureStore.getItemAsync, setItem: SecureStore.setItemAsync })) }))", "'a' (SecureStore) 0 false"),
    ("create()(persist(creator, { name: 'a', storage: createJSONStorage(() => (WEB ? window.localStorage : AsyncStorage)) }))", "'a' (localStorage, AsyncStorage) 0 false"),
    ("create()(persist(creator, { name: 'a', storage: createJSONStorage(() => sessionStorage) }))", "'a' (sessionStorage) 0 false"),
    // Zustand's own default.
    ("create()(persist(creator, { name: 'a' }))", "'a' (localStorage) 0 false"),
    // A storage waterline does not know keeps the name the code gives it.
    ("create()(persist(creator, { name: 'a', storage: createJSONStorage(() => fast) }))", "'a' (fast) 0 false"),
    ("create()(persist(creator, { ...base, version: 1 }))", "'waiting-moves' (AsyncStorage) 1 false"),
    ("create()(persist(creator, base))", "'waiting-moves' (AsyncStorage) 0 false"),
    ("create()(kept('a', creator))", "'a' (AsyncStorage) 0 false"),
    // Not known.
    ("create()(persist(creator, options()))", " () null null"),
    ("create()(persist(creator, { name: name(), version: next() }))", " (localStorage) null false"),
    ("create()(persist(creator, { ...rest(), name: 'a' }))", "'a' () null null"),
    // Not kept.
    ("create()(devtools(creator, { name: 'a' }))", "null"),
];

#[test]
fn how_a_store_is_kept() {
    let mut wrong = Vec::new();
    for (i, (store, want)) in SHAPES.iter().enumerate() {
        let k = App::new(&format!("shape{i}"), store).kept();
        let list = |f: &str| k[f].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect::<Vec<_>>().join(", ");
        let got = if k.is_null() { "null".into() } else { format!("{} ({}) {} {}", list("names"), list("storages"), k["version"].as_str().unwrap_or("null"), k["migrate"]) };
        if got != *want {
            wrong.push(format!("{store}\n  got  {got}\n  want {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_store_is_found_by_its_name_on_the_device() {
    let app = App::new("find", SHAPES[1].0);
    for name in ["waiting-moves", "'waiting-moves'", "AsyncStorage 'waiting-moves'", "useMoves"] {
        let v = run_in(&app.0, &["--data", name]).0;
        assert_eq!((v["data"].as_array().unwrap().len(), &v["data"][0]["name"]), (1, &json!("useMoves")), "{name}");
        assert_eq!(v["data"][0]["on_device"]["version"], "2");
    }
    assert!(app.text(&["--data"]).contains("  useMoves  saved by 1, read by 1, kept on the device as 'waiting-moves' (AsyncStorage)\n"));
    assert!(app.text(&["--data", "waiting-moves"]).contains("store useMoves  store/moves.ts:7\n  Kept on the device as 'waiting-moves' (AsyncStorage)\n  Saved by 1 declaration\n"));
}

#[test]
fn a_plan_says_what_an_old_copy_meets() {
    let plan = |tag: &str, more: &str| App::new(tag, &format!("create()(persist(creator, {{ name: 'a', storage: createJSONStorage(disk){more} }}))"));
    for (tag, more, want) in [
        ("none", "", "no version and no migrate, so an old copy is loaded as it is"),
        ("version", ", version: 1", "a version but no migrate, so a copy with another version is dropped"),
        ("both", ", version: 1, migrate: (s) => s", "a version and a migrate, which runs on a copy with another version"),
        ("migrate", ", migrate: (s) => s", "migrate but no version, so migrate does not run on a copy without one"),
        ("merge", ", merge: (old, now) => now", "no version and no migrate, so its own merge decides what is loaded from an old copy"),
        ("unknown", ", version: next()", "its version or migrate could not be read"),
    ] {
        let t = plan(tag, more).text(&["--test-plan", "store/moves.ts"]);
        assert!(t.contains(&format!("  Old copies of this stay on devices\n    store/moves.ts:useMoves  kept as 'a' (AsyncStorage)  {want}\n")), "{t}");
    }
    // Another change says nothing about it, and neither does a store that is not kept.
    let app = plan("other", "");
    assert_eq!(run_in(&app.0, &["--test-plan", "app/index.tsx"]).0["old_copies"], json!([]));
    assert_eq!(run_in(&app.0, &["--test-plan", "store/moves.ts"]).0["old_copies"][0]["on_device"]["names"], json!(["'a'"]));
    assert_eq!(run_in(&App::new("plain", "create(creator)").0, &["--test-plan", "store/moves.ts"]).0["old_copies"], json!([]));
}

/// The store with its state on lines of its own, and what each edit of it says.
#[test]
fn only_a_change_to_what_is_saved_counts() {
    const STORE: &str = "import { create } from 'zustand';\nimport { persist } from 'zustand/middleware';\nimport type { Move } from './types';\n\
        interface State {\n  moves: Move[];\n  add: (m: Move) => void;\n}\n\
        export const useMoves = create<State>()(\n  persist(\n    (set) => ({\n      moves: [],\n      add: (m) =>\n        set({ moves: [m] }),\n    }),\n    {\n      name: 'moves',\n    },\n  ),\n);\n";
    const TYPES: &str = "export interface Move {\n  id: string;\n}\nexport interface Other {\n  id: number;\n}\n";
    let app = App::new("edits", "create(creator)");
    let git = |args: &[&str]| {
        let set = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"];
        assert!(Command::new("git").args(set).args(args).current_dir(&app.0).output().unwrap().status.success(), "{args:?}");
    };
    let write = |store: &str, types: &str| {
        std::fs::write(app.0.join("store/moves.ts"), store).unwrap();
        std::fs::write(app.0.join("store/types.ts"), types).unwrap();
    };
    write(STORE, TYPES);
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "one"]);
    for (what, from, to, want) in [
        ("an action", "[m] }", "[m, m] }", 0),
        ("the state", "moves: [],", "moves: [], sent: [],", 1),
        ("the options", "name: 'moves',", "name: 'moves', partialize: (s) => s,", 1),
        ("a type of the state", "id: string;", "id: string;\n  at: number;", 1),
        ("the type of an action", "add: (m: Move) => void;", "add: (m: Move, n: number) => void;", 0),
        ("another type", "id: number;", "id: number;\n  at: number;", 0),
    ] {
        assert!(STORE.contains(from) || TYPES.contains(from), "{from}");
        write(&STORE.replace(from, to), &TYPES.replace(from, to));
        let v = run_in(&app.0, &["--test-plan", "--diff", "main"]).0;
        assert_eq!(v["old_copies"].as_array().map(Vec::len), Some(want), "{what}: {v}");
    }
    assert_eq!(run_in(&app.0, &["--test-plan", "store/moves.ts:useMoves.add"]).0["old_copies"], json!([]));
}
