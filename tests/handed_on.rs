//! A loader's value goes to a function that saves it: the screens that read what is saved are named, and no others.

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

const PULL: &str = "import { fetchOrders, other } from './api'\nimport { useOrders } from './store'\nimport { keep, keepAt } from './keep'\nimport * as kept from './keep'\n";
const KEEP: &str = "import { useOrders, useErrors } from './store'\n";
const DIRECT: &str = "export function keep(list) { useOrders.setState({ orders: list }) }\n";

impl App {
    /// `/cart` starts `pullOrders`; `/orders`, `/busy` and `/errors` each show one key of a store.
    fn new(tag: &str, pull: &str, keep: &str, files: &[(&str, &str)]) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-handed-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        let screen = |store: &str, key: &str| format!("import {{ {store} }} from '../store'\nexport default function Page() {{ return <p>{{{store}((s) => s.{key})}}</p> }}\n");
        let (pull, keep) = (format!("{PULL}{pull}\n"), format!("{KEEP}{keep}\n"));
        let (orders, busy, errors) = (screen("useOrders", "orders"), screen("useOrders", "busy"), screen("useErrors", "last"));
        let base = [
            ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#),
            ("store.ts", "import { create } from 'zustand'\nexport const useOrders = create((set) => ({ orders: [], busy: false, put: (orders) => set({ orders }) }))\nexport const useErrors = create(() => ({ last: null }))\n"),
            ("api.ts", "export const fetchOrders = () => fetch('/orders').then((r) => r.json())\nexport const other = () => fetch('/other')\n"),
            ("pull.ts", &pull),
            ("keep.ts", &keep),
            ("app/cart.tsx", "import { pullOrders } from '../pull'\nexport default function Cart() { return <button onClick={() => pullOrders()} /> }\n"),
            ("app/orders.tsx", &orders),
            ("app/busy.tsx", &busy),
            ("app/errors.tsx", &errors),
        ];
        for (f, t) in base.iter().chain(files) {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    /// The screens that show the result of a change to `fetchOrders`, for `--review`.
    fn review(&self) -> String {
        let v = run_in(&self.0, &["--review", "api.ts:fetchOrders"]).0;
        urls(v["verify"]["web"][0]["shows_result"].as_array().into_iter().flatten())
    }

    /// The same for `--impact`.
    fn impact(&self) -> String {
        let v = run_in(&self.0, &["--impact", "api.ts:fetchOrders"]).0;
        urls(v["fills"].as_array().unwrap().iter())
    }
}

fn urls<'a>(list: impl Iterator<Item = &'a Value>) -> String {
    let mut all: Vec<&str> = list.flat_map(|s| s["screens"].as_array().unwrap()).map(|s| s["screen"]["url"].as_str().unwrap()).collect();
    all.sort_unstable();
    all.dedup();
    all.join(" ")
}

fn check(tag: &str, cases: &[(&str, &str, &str)]) {
    for (i, (pull, keep, want)) in cases.iter().enumerate() {
        let app = App::new(&format!("{tag}{i}"), pull, keep, &[]);
        assert_eq!(app.review(), *want, "--review\n{pull}\n{keep}");
        assert_eq!(app.impact(), *want, "--impact\n{pull}\n{keep}");
    }
}

#[test]
fn what_is_loaded_is_followed_into_the_function_that_saves_it() {
    let pull = "export async function pullOrders() { const list = await fetchOrders(); keep(list) }";
    check(
        "saves",
        &[
            (pull, DIRECT, "/orders"),
            (pull, "export const keep = (list = []) => useOrders.getState().put(list)", "/orders"),
            (pull, "export const keep = debounce((list) => { const open = list.filter((o) => o.open); useOrders.setState((s) => ({ orders: [...s.orders, ...open] })) })", "/orders"),
            // Through one more function.
            (pull, "const store = (rows) => useOrders.setState({ orders: rows })\nexport function keep(list) { store(list.slice(0, 9)) }", "/orders"),
            ("export const pullOrders = () => fetchOrders().then(keep)", DIRECT, "/orders"),
            ("export async function pullOrders() { kept.keep(await fetchOrders()) }", DIRECT, "/orders"),
            ("export async function pullOrders() { const list = await fetchOrders(); keepAt(1, list) }", "export function keepAt(at, list) { useOrders.setState({ orders: list, busy: at }) }", "/orders"),
            ("export async function pullOrders() { const list = await fetchOrders(); keep({ list, at: 1 }) }", "export function keep({ list, at }) { useOrders.setState({ orders: list, busy: at }) }", "/orders"),
            ("export async function pullOrders() { const list = await fetchOrders(); keep({ list, at: 1 }) }", "export function keep(p) { const { list, at } = p; useOrders.setState({ orders: list, busy: p.at + at }) }", "/orders"),
            // It is put in a list first.
            ("export async function pullOrders() { const pages = []; for (let i = 0; i < 3; i++) { pages[i] = await fetchOrders(i) } keep(pages.flat()) }", DIRECT, "/orders"),
            ("export async function pullOrders() { const pages = new Array(3); await Promise.all([0, 1, 2].map(async (i) => { const { data } = await fetchOrders(i); pages[i] = data ?? [] })); const all = pages.flat(); keep(all) }", DIRECT, "/orders"),
            ("export async function pullOrders() { const all = []; while (true) { const rows = await fetchOrders(all.length); all.push(...rows); if (rows.length < 9) break } keep(all) }", DIRECT, "/orders"),
            ("export async function pullOrders() { const byId = {}; for (const o of await fetchOrders()) byId[o.id] = o; keep(byId) }", DIRECT, "/orders"),
            // What a function inside gives back.
            ("export async function pullOrders() { const load = async () => { const { data } = await fetchOrders(); return data ?? [] }; const list = await load(); keep(list) }", DIRECT, "/orders"),
            ("export async function pullOrders() { const list = await retry(async () => { const r = await fetchOrders(); return r }); keep(list) }", DIRECT, "/orders"),
            ("export async function pullOrders() { fetchOrders().then((list) => { keep(list) }) }", DIRECT, "/orders"),
            // One that hands it on and gives it back.
            ("const load = async () => { const list = await fetchOrders(); return list }\nexport async function pullOrders() { keep(await load()) }", DIRECT, "/orders"),
        ],
    );
}

#[test]
fn what_has_nothing_to_do_with_it_is_not_followed() {
    let pull = "export async function pullOrders() { const list = await fetchOrders(); keep(list) }";
    check(
        "other",
        &[
            // It is called with something else, or after it.
            ("export async function pullOrders() { await fetchOrders(); keep(await other()) }", DIRECT, ""),
            ("export async function pullOrders() { const list = await fetchOrders(); if (list.length) keep(1) }", DIRECT, ""),
            ("export async function pullOrders() { const list = await fetchOrders(); keepAt(1, list) }", "export function keepAt(at, list) { useOrders.setState({ busy: at }) }", ""),
            ("export async function pullOrders() { const list = await fetchOrders(); keep({ list, at: 1 }) }", "export function keep({ list, at }) { useOrders.setState({ busy: at }) }", ""),
            // It writes something else.
            (pull, "export function keep(list) { if (list.length) useOrders.setState({ busy: false }) }", ""),
            // A function of the same name that is not the saver.
            ("export async function pullOrders(keep) { const list = await fetchOrders(); keep(list) }", DIRECT, ""),
            ("export async function pullOrders(box) { const list = await fetchOrders(); box.keep(list) }\nexport const x = keep", DIRECT, ""),
            // Another list, a place in one, and a list of what went wrong.
            ("export async function pullOrders() { const pages = [], rest = []; pages[0] = await fetchOrders(); keep(rest) }", DIRECT, ""),
            ("export async function pullOrders() { const seen = []; const list = await fetchOrders(); seen[list.length] = 1; keep(seen) }", DIRECT, ""),
            ("export async function pullOrders() { const bad = []; const { error } = await fetchOrders(); if (error) bad.push(error); keep(bad) }", DIRECT, ""),
            // What went wrong is no data.
            ("export async function pullOrders() { const { data, error } = await fetchOrders(); if (error) return kept.report(error.message); keep(data) }", "export function report(e) { useErrors.setState({ last: e }) }\nexport function keep(list) { useOrders.setState({ orders: list }) }", "/orders"),
            ("export async function pullOrders() { const r = await fetchOrders(); const why = r.error; kept.report(why) }", "export function report(e) { useErrors.setState({ last: e }) }", ""),
            // It is only used while a function runs that has something else to do with what is saved, or it chooses.
            ("export function pullOrders() { const run = useCallback(async () => { log(await fetchOrders()); return 1 }, []); keep(run()) }", DIRECT, ""),
            ("export function pullOrders() { const talk = useTalk({ to: 1, onEnd: (x) => fetchOrders(x) }); keep(talk.list) }", DIRECT, ""),
            ("export async function pullOrders() { const list = await fetchOrders(); keep(list.length ? 1 : 2) }", DIRECT, ""),
            ("export async function pullOrders() { const list = await fetchOrders(); keep(later({ go: () => { log(list) } })) }", DIRECT, ""),
            // The saver gives it back to another caller, with other data.
            ("export async function pullOrders() { const list = await fetchOrders(); keep(list) }\nexport const later = () => useErrors.setState({ last: keep(1) })", "export function keep(list) { useOrders.setState({ orders: list }); return list }", "/orders"),
        ],
    );
}

#[test]
fn the_saver_is_found_through_other_files() {
    let pull = "import save from './save'\nimport { put as toStore } from './all'\nexport async function pullOrders() { const list = await fetchOrders(); NAME(list) }";
    let files = [
        ("save.ts", "import { useOrders } from './store'\nexport default function save(list) { useOrders.setState({ orders: list }) }\n"),
        ("all.ts", "export { keep as put } from './keep'\n"),
    ];
    for name in ["save", "toStore"] {
        let app = App::new(name, &pull.replace("NAME", name), DIRECT, &files);
        assert_eq!((app.review().as_str(), app.impact().as_str()), ("/orders", "/orders"), "{name}");
    }
}

#[test]
fn the_text_names_the_saver() {
    let app = App::new("text", "export async function pullOrders() { const list = await fetchOrders(); keep(list) }", DIRECT, &[]);
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&app.0).args(["--review", "api.ts:fetchOrders"]).output().unwrap();
    let t = String::from_utf8_lossy(&out.stdout);
    assert!(t.contains("shows the result (inferred): /orders, which reads orders of useOrders, written by keep from what fetchOrders gives\n"), "{t}");
}

#[test]
fn the_saver_is_not_told_to_get_the_value() {
    let app = App::new("own", "export async function pullOrders() { keep(keep(await fetchOrders())) }", "export function keep(list) { useOrders.setState({ orders: list }); return list }", &[]);
    let v = run_in(&app.0, &["--impact", "keep.ts:keep"]).0;
    let calls: Vec<_> = v["fills"].as_array().unwrap().iter().map(|f| f["calls"].as_u64().unwrap()).collect();
    assert_eq!(calls, [0]);
}

#[test]
fn many_savers_do_not_hide_what_a_caller_writes() {
    let store = |i: usize| format!("export const useS{i} = create(() => ({{ a: 0 }}))\n");
    let stores = format!("import {{ create }} from 'zustand'\n{}", (0..4).map(store).collect::<String>());
    let keep = |i: usize| format!("export const keep{i} = (x) => useS{i}.setState({{ a: x }})\n");
    let savers = format!("import {{ useS0, useS1, useS2, useS3 }} from './many'\n{}", (0..4).map(keep).collect::<String>());
    let pull = "import { keep0, keep1, keep2, keep3 } from './savers'\nexport async function pullOrders() { const l = await fetchOrders(); useOrders.setState({ orders: l }); keep0(l); keep1(l); keep2(l); keep3(l) }";
    let app = App::new("many", pull, DIRECT, &[("many.ts", &stores), ("savers.ts", &savers)]);
    assert_eq!(app.review(), "/orders");
}
