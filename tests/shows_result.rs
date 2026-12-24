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
fn a_picked_screen_that_reads_it_does_not_hide_the_others() {
    let both = "import { sync } from '../sync'\nimport { useRecords } from '../store'\nexport default function Refresh() { const r = useRecords((s) => s.records); return <button onClick={() => sync()}>{r}</button> }\n";
    // It may read the key for a detail only, such as a disabled button.
    let app = App::new("both", &[("app/refresh.tsx", both)]);
    let v = app.review("sync.ts:sync");
    assert_eq!(shows(&v), ["/history"]);
    assert_eq!(v["verify"]["web"][0]["shows_result"][0]["on_suggested"], true);
    assert!(v["verify"]["web"][0].get("later").is_none(), "{v}");
    let t = app.text("sync.ts:sync");
    assert!(t.contains("      also shows the result (inferred): /history, which reads records of useRecords, written by sync\n"), "{t}");
    // No other screen shows it.
    std::fs::remove_file(app.0.join("app/history.tsx")).unwrap();
    assert_eq!(shows(&app.review("sync.ts:sync")), [] as [&str; 0]);
}

#[test]
fn a_helper_that_works_out_what_is_written() {
    let sync = |code: &str| format!("import {{ useRecords }} from './store'\nimport {{ merged, tidy }} from './merged'\n{code}");
    let merged = "export const merged = (a, b) => [...a, ...b]\nexport const tidy = (rows) => merged(rows, [])\n";
    let write = "export async function sync() { useRecords.setState((s) => ({ records: merged(s.records, ['a']) })) }\n";
    let app = App::new("helper", &[("sync.ts", &sync(write)), ("merged.ts", merged)]);
    let v = app.review("merged.ts:merged");
    assert_eq!(v["verify"]["web"][0]["screen"]["url"], "/refresh");
    assert_eq!(shows(&v), ["/history"]);
    let t = app.text("merged.ts:merged");
    assert!(t.contains("shows the result (inferred): /history, which reads records of useRecords, written by sync, which calls merged\n"), "{t}");
    // Through a function between them, and with an action of the store.
    let far = "export async function sync() { const rows = tidy(['a']); useRecords.getState().replace(rows) }\n";
    let app = App::new("helper-far", &[("sync.ts", &sync(far)), ("merged.ts", merged)]);
    assert_eq!(shows(&app.review("merged.ts:merged")), ["/history"]);
    let t = app.text("merged.ts:merged");
    assert!(t.contains("written by sync from what merged gives\n"), "{t}");
    // What it gives does not go to the store.
    let beside = "export async function sync() { log(merged([], [])); useRecords.setState({ records: [] }) }\n";
    let app = App::new("helper-beside", &[("sync.ts", &sync(beside)), ("merged.ts", merged)]);
    assert_eq!(shows(&app.review("merged.ts:merged")), [] as [&str; 0]);
}

#[test]
fn a_mark_that_half_of_the_app_reads_is_not_the_result() {
    let mut files = vec![
        ("state/busy.ts".to_string(), "import { create } from 'zustand'\nexport const useBusy = create(() => ({ busy: false }))\n".to_string()),
        ("mark.tsx".to_string(), "import { useBusy } from './state/busy'\nexport function Mark() { return <p>{useBusy((s) => s.busy)}</p> }\n".to_string()),
        ("sync.ts".to_string(), "import { useRecords } from './store'\nimport { useBusy } from './state/busy'\nexport async function sync() { useBusy.setState({ busy: true }); useRecords.setState({ records: ['a'] }) }\n".to_string()),
        ("only.ts".to_string(), "import { useBusy } from './state/busy'\nexport async function rest() { useBusy.setState({ busy: false }) }\n".to_string()),
        ("app/stop.tsx".to_string(), "import { rest } from '../only'\nexport default function Stop() { return <button onClick={() => rest()} /> }\n".to_string()),
    ];
    files.extend((0..8).map(|i| (format!("app/m{i}.tsx"), "import { Mark } from '../mark'\nexport default function M() { return <Mark /> }\n".to_string())));
    let app = App::new("mark", &files.iter().map(|(f, t)| (f.as_str(), t.as_str())).collect::<Vec<_>>());
    let t = app.text("sync.ts:sync");
    assert!(t.contains("shows the result (inferred): /history,") && !t.contains("busy of useBusy"), "{t}");
    assert!(t.contains("shows the result: +1 more store (--all lists them)\n"), "{t}");
    // When it is all that is written, it is the result.
    assert!(app.text("only.ts:rest").contains("which read busy of useBusy, written by rest"));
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

/// Five more stores, each with a screen that reads it, and a sync that can clear them all.
fn with_clear(tag: &str, clear: &str, sync: &str) -> App {
    let mut files = vec![("clear.ts".to_string(), clear.to_string()), ("sync.ts".to_string(), sync.to_string())];
    for i in 0..5 {
        files.push((format!("state/s{i}.ts"), format!("import {{ create }} from 'zustand'\nexport const useS{i} = create(() => ({{ v: 0 }}))\nexport function reset{i}() {{ useS{i}.setState({{ v: 0 }}) }}\n")));
        files.push((format!("app/s{i}.tsx"), format!("import {{ useS{i} }} from '../state/s{i}'\nexport default function S() {{ return <p>{{useS{i}((s) => s.v)}}</p> }}\n")));
    }
    App::new(tag, &files.iter().map(|(f, t)| (f.as_str(), t.as_str())).collect::<Vec<_>>())
}

#[test]
fn a_function_that_clears_every_store_is_not_followed() {
    let all = |f: &dyn Fn(usize) -> String| (0..5).map(f).collect::<String>();
    // It writes to them itself, or calls one function for each.
    let direct = all(&|i| format!("import {{ useS{i} }} from './state/s{i}'\n")) + "export function clearAll() {" + &all(&|i| format!(" useS{i}.setState({{ v: 0 }});")) + " }\n";
    let through = all(&|i| format!("import {{ reset{i} }} from './state/s{i}'\n")) + "export function clearAll() {" + &all(&|i| format!(" reset{i}();")) + " }\n";
    let writes = "import { clearAll } from './clear'\nimport { useRecords } from './store'\nexport function sync(other) { if (other) clearAll(); useRecords.setState({ records: [] }) }\n";
    let only = "import { clearAll } from './clear'\nexport function sync(other) { if (other) clearAll() }\n";
    for (i, clear) in [direct, through].iter().enumerate() {
        assert_eq!(shows(&with_clear(&format!("clear{i}"), clear, writes).review("sync.ts:sync")), ["/history"], "{clear}");
        let app = with_clear(&format!("only{i}"), clear, only);
        let v = app.review("sync.ts:sync");
        assert_eq!(shows(&v), [] as [&str; 0], "{clear}");
        assert_eq!(v["verify"]["web"][0]["later"], true);
        // When it is what changed, its stores are the result.
        assert_eq!(app.review("clear.ts:clearAll")["verify"]["web"][0]["shows_result"].as_array().unwrap().len(), 5, "{clear}");
    }
}

#[test]
fn the_nearest_write_comes_first() {
    let sync = "import { reset0 } from './state/s0'\nimport { useRecords } from './store'\nexport function sync() { reset0(); useRecords.setState({ records: [] }) }\n";
    let app = with_clear("near", "", sync);
    let v = app.review("sync.ts:sync");
    assert_eq!(shows(&v), ["/history", "/s0"]);
    let calls: Vec<_> = v["verify"]["web"][0]["shows_result"].as_array().unwrap().iter().map(|s| s["calls"].as_u64().unwrap()).collect();
    assert_eq!(calls, [0, 1]);
    let t = app.text("sync.ts:sync");
    assert!(t.contains("(inferred): /history") && !t.contains("(inferred): /s0"), "{t}");
    assert!(t.contains("shows the result: +1 more store, read on /s0 (--all lists them)\n"), "{t}");
}

#[test]
fn only_distant_writes_left_name_their_screens() {
    let sync = "import { reset0 } from './state/s0'\nimport { reset1 } from './state/s1'\nimport { useRecords } from './store'\nexport function sync() { reset0(); reset1(); useRecords.setState({ records: [] }) }\n";
    let app = with_clear("distant", "", sync);
    // The suggested screen shows the nearest write itself.
    let both = "import { sync } from '../sync'\nimport { useRecords } from '../store'\nexport default function Refresh() { const r = useRecords((s) => s.records); return <button onClick={() => sync()}>{r}</button> }\n";
    std::fs::write(app.0.join("app/refresh.tsx"), both).unwrap();
    std::fs::remove_file(app.0.join("app/history.tsx")).unwrap();
    let t = app.text("sync.ts:sync");
    assert!(t.contains("      may also show on /s0, /s1: they read 2 other stores (--all lists them)\n"), "{t}");
    assert!(!t.contains("shows the result"), "{t}");
    // Three at most, one of each store first.
    let more = "import { useS0 } from '../state/s0'\nexport default function S() { return <p>{useS0((s) => s.v)}</p> }\n";
    std::fs::write(app.0.join("app/b0.tsx"), more).unwrap();
    std::fs::write(app.0.join("app/b1.tsx"), more).unwrap();
    let t = app.text("sync.ts:sync");
    assert!(t.contains("      may also show on /b0, /s1, /b1 +1 more: they read 2 other stores (--all lists them)\n"), "{t}");
}

#[test]
fn a_distant_store_that_half_of_the_app_reads_names_no_screen() {
    let app = with_clear("distant-many", "", "import { reset0 } from './state/s0'\nimport { useRecords } from './store'\nexport function sync() { reset0(); useRecords.setState({ records: [] }) }\n");
    let many = "import { useS0 } from '../state/s0'\nexport default function S() { return <p>{useS0((s) => s.v)}</p> }\n";
    for i in 0..9 {
        std::fs::write(app.0.join(format!("app/m{i}.tsx")), many).unwrap();
    }
    let t = app.text("sync.ts:sync");
    assert!(t.contains("(inferred): /history") && t.contains("shows the result: +1 more store (--all lists them)\n"), "{t}");
}
