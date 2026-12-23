//! A review names the screens that show what a changed function writes to a store, not only one that runs it (#209).

mod common;
use common::run_in;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

struct App(PathBuf);

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const STORE: &str = "\
import { create } from 'zustand'
export const useRecords = create((set, get) => ({
  records: [],
  theme: 'dark',
  open: null,
  replace: (records) => set({ records }),
  reset: () => { get().replace([]) },
  darken: () => set((s) => ({ ...s, theme: 'dark' })),
}))
";
const SYNC: &str = "import { useRecords } from './store'\nexport async function sync() {\n  useRecords.setState({ records: ['a'] })\n}\n";
const REFRESH: &str = "import { sync } from '../sync'\nexport default function Refresh() { return <button onClick={() => sync()} /> }\n";
const HISTORY: &str = "import { useRecords } from '../store'\nexport default function History() { const r = useRecords((s) => s.records); return <p>{r.length}</p> }\n";
const THEME: &str = "import { useRecords } from '../store'\nexport default function Theme() { return <p>{useRecords((s) => s.theme)}</p> }\n";

impl App {
    /// `/refresh` starts `sync`, `/history` reads `records`, `/theme` reads another key of the store.
    fn new(tag: &str, files: &[(&str, &str)]) -> App {
        let dir = std::env::temp_dir().join(format!("waterline-result-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = App(dir);
        let base = [
            ("package.json", r#"{"name":"sample","dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#),
            ("store.ts", STORE),
            ("sync.ts", SYNC),
            ("app/refresh.tsx", REFRESH),
            ("app/history.tsx", HISTORY),
            ("app/theme.tsx", THEME),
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

    fn text(&self, target: &str) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(["--review", target]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

/// The screens named as showing the result on the web.
fn shows(v: &Value) -> Vec<&str> {
    let picks = v["verify"]["web"].as_array().unwrap();
    let list = picks.iter().filter_map(|p| p["shows_result"].as_array()).flatten();
    list.flat_map(|s| s["screens"].as_array().unwrap()).map(|s| s["screen"]["url"].as_str().unwrap()).collect()
}

/// The screens named when `sync.ts` is `code`.
fn with_sync(tag: &str, code: &str) -> Vec<String> {
    let app = App::new(tag, &[("sync.ts", &format!("import {{ useRecords }} from './store'\n{code}"))]);
    shows(&app.review("sync.ts:sync")).into_iter().map(String::from).collect()
}

#[test]
fn the_screen_that_reads_what_was_written_is_named() {
    let app = App::new("named", &[]);
    let v = app.review("sync.ts:sync");
    let pick = &v["verify"]["web"][0];
    assert_eq!(pick["screen"]["url"], "/refresh");
    assert_eq!(pick["later"], true);
    let s = &pick["shows_result"][0];
    assert_eq!((s["store"].as_str(), s["any_key"].as_bool()), (Some("store.ts:useRecords"), Some(false)), "{s}");
    assert_eq!(s["keys"], serde_json::json!(["records"]));
    assert_eq!(s["written_by"], serde_json::json!(["sync.ts:sync"]));
    assert_eq!(s["screens"][0]["reader"], "app/history.tsx:History");
    assert_eq!(shows(&v), ["/history"]);
    assert_eq!(v["verify_same"], true);
    let t = app.text("sync.ts:sync");
    assert!(t.contains("shows the result (inferred): /history, which reads records of useRecords, written by sync\n"), "{t}");
    assert!(t.contains("runs the change only on an event or effect"), "{t}");
    let c = run_in(&app.0, &["--review", "sync.ts:sync", "--compact"]).0;
    assert_eq!(c["verify"]["web"][0]["shows_result"][0]["screens"][0]["url"], "/history");
}

#[test]
fn ways_to_write() {
    let cases = [
        ("export function sync() { useRecords.setState((s) => ({ ...s, records: [] })) }", "/history"),
        ("export function sync() { useRecords.setState((s) => { s.records.push(1) }) }", "/history"),
        ("export function sync() { useRecords.setState((s) => { if (s.records) { s.theme = 'a' } }) }", "/theme"),
        ("export function sync() { useRecords.getState().replace([]) }", "/history"),
        ("export function sync() { useRecords.getState().reset() }", "/history"),
        ("export function sync() { const { darken } = useRecords.getState(); darken() }", "/theme"),
        ("function save() { useRecords.setState({ records: [] }) }\nexport function sync() { save() }", "/history"),
    ];
    for (i, (code, url)) in cases.into_iter().enumerate() {
        assert_eq!(with_sync(&format!("write{i}"), code), [url], "{code}");
    }
    // The keys are not known: every reader may show it.
    assert_eq!(with_sync("any", "export function sync(patch) { useRecords.setState(patch) }"), ["/history", "/theme"]);
}

#[test]
fn what_no_screen_shows_is_not_claimed() {
    assert_eq!(with_sync("unread", "export function sync() { useRecords.setState({ open: 1 }) }"), [] as [&str; 0]);
    // Reading the store writes nothing.
    assert_eq!(with_sync("reads", "export function sync() { return useRecords.getState().records }"), [] as [&str; 0]);
}

#[test]
fn ways_to_read() {
    for (i, code) in [
        "const { records } = useRecords(); return <p>{records}</p>",
        "const s = useRecords(); return <p>{s.records}</p>",
        "return <p>{useRecords().records}</p>",
        "const { records } = useRecords(useShallow((s) => ({ records: s.records }))); return <p>{records}</p>",
        "const r = useRecords(({ records }) => records); return <p>{r}</p>",
    ]
    .into_iter()
    .enumerate()
    {
        let code = format!("import {{ useRecords }} from '../store'\nimport {{ useShallow }} from 'zustand/react/shallow'\nexport default function History() {{ {code} }}\n");
        let app = App::new(&format!("read{i}"), &[("app/history.tsx", &code)]);
        assert_eq!(shows(&app.review("sync.ts:sync")), ["/history"], "{code}");
    }
    // Read only when a button is pressed: the screen does not draw it.
    let code = "import { useRecords } from '../store'\nexport default function History() { return <button onClick={() => send(useRecords.getState().records)} /> }\n";
    let app = App::new("press", &[("app/history.tsx", code)]);
    assert_eq!(shows(&app.review("sync.ts:sync")), [] as [&str; 0]);
}

#[test]
fn a_picked_screen_that_shows_it_is_enough() {
    let both = "import { sync } from '../sync'\nimport { useRecords } from '../store'\nexport default function Refresh() { const r = useRecords((s) => s.records); return <button onClick={() => sync()}>{r}</button> }\n";
    let v = App::new("both", &[("app/refresh.tsx", both)]).review("sync.ts:sync");
    assert_eq!(shows(&v), [] as [&str; 0]);
    assert!(v["verify"]["web"][0].get("later").is_none(), "{v}");
}

#[test]
fn a_changed_action_and_a_hook_between() {
    let run = "import { useRecords } from '../store'\nexport default function Refresh() { const replace = useRecords((s) => s.replace); return <button onClick={() => replace([])} /> }\n";
    let app = App::new(
        "action",
        &[
            ("app/refresh.tsx", run),
            ("use-rows.ts", "import { useRecords } from './store'\nexport const useRows = () => useRecords((s) => s.records)\n"),
            ("app/history.tsx", "import { useRows } from '../use-rows'\nexport default function History() { return <p>{useRows()}</p> }\n"),
        ],
    );
    let v = app.review("store.ts:useRecords.replace");
    assert_eq!(v["verify"]["web"][0]["screen"]["url"], "/refresh", "{v}");
    assert_eq!(shows(&v), ["/history"]);
}
