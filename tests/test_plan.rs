//! `--test-plan`: what a test author needs to know about a change, by test level.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const PLAYLIST: &str = "import { usePlayer } from './store';
import { clamp } from './math';

export function moveTrack(tracks: string[], from: number, to: number) {
  if (to < 0 || to >= tracks.length) return tracks;
  const next: string[] = [];
  for (const t of tracks) next.push(t);
  usePlayer.getState().add(clamp(from));
  return next;
}

export const shuffle = (tracks: string[], seed = 1) => (seed ? tracks : []);
";

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-plan-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","zustand":"*"},"devDependencies":{"vitest":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\nhubs = [\"lib/store.ts\"]\n"),
        ("lib/playlist.ts", PLAYLIST),
        ("lib/math.ts", "export const clamp = (n: number) => (n > 0 ? n : 0);\n"),
        (
            "lib/store.ts",
            "import { create } from 'zustand';\nexport const usePlayer = create((set) => ({\n  at: 0,\n  add: (n: number) => {\n    if (n > 9) return;\n    set({ at: n });\n  },\n  clear: () => set({ at: 0 }),\n}));\n",
        ),
        ("components/Row.tsx", "import { moveTrack } from '../lib/playlist';\nexport const Row = () => <View onPress={() => moveTrack([], 0, 1)} />;\n"),
        ("app/index.tsx", "import { Row } from '../components/Row';\nexport default function Home() { return <Row />; }\n"),
        (
            "test/playlist.test.ts",
            "import { moveTrack } from '../lib/playlist';\nvi.mock('../lib/store', () => ({ usePlayer: {} }));\ndescribe('moveTrack', () => {\n  const run = () => moveTrack(['a'], 0, 0);\n  it('moves a track up', () => expect(run()));\n  it.skip('moves a track down', () => moveTrack([], 0, 1));\n  it('is about nothing', () => {});\n});\n",
        ),
        ("test/Row.test.tsx", "import { Row } from '../components/Row';\nimport { setup } from './helpers';\nit('draws', () => setup(<Row />));\n"),
        ("test/helpers.tsx", "export const setup = (x) => (x ? x : null);\n"),
        ("test/store.test.ts", "import { usePlayer } from '../lib/store';\nit('adds', () => usePlayer.getState().add(1));\nit('clears', () => usePlayer.getState().clear());\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

fn plan(dir: &Path, args: &[&str]) -> Value {
    let mut all = vec!["--test-plan"];
    all.extend(args);
    let (v, code) = run_in(dir, &all);
    assert_eq!(code, 0, "{v}");
    v
}

fn list(v: &Value, key: &str) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x[key].as_str().unwrap().to_string()).collect()
}

#[test]
fn paths_cases_and_what_the_tests_mock() {
    let dir = app("symbol");
    let v = plan(&dir, &["lib/playlist.ts:moveTrack"]);
    let p = &v["plan"][0];
    assert_eq!((&p["id"], &p["form"], &p["level"]), (&json!("lib/playlist.ts:moveTrack"), &json!("code"), &json!("unit")));
    assert_eq!(list(&p["paths"], "kind"), ["if", "loop"]);
    assert_eq!(p["paths"][0]["parts"], json!(["to < 0", "to >= tracks.length"]));
    assert_eq!((&p["paths"][0]["ends"], &p["paths"][0]["returns"]), (&json!("returns"), &json!("tracks")));
    assert_eq!(p["paths"][0]["changed"], Value::Null);
    // The cases that use it, by a helper too; not the one that does not.
    let t = &p["tests"][0];
    assert_eq!((&t["file"], &t["reach"]), (&json!("test/playlist.test.ts"), &json!("direct")));
    assert_eq!(t["cases"], json!([
        { "title": "moveTrack > moves a track up", "line": 5, "skipped": false },
        { "title": "moveTrack > moves a track down", "line": 6, "skipped": true },
    ]));
    let t = &p["tests"][1];
    assert_eq!((&t["file"], &t["reach"], &t["via"]), (&json!("test/Row.test.tsx"), &json!("integration"), &json!("components/Row.tsx:Row")));
    // `clamp` is plain code that no test mocks: nothing to say about it.
    assert_eq!(list(&p["meets"], "id"), ["lib/store.ts:usePlayer"]);
    assert_eq!(p["meets"][0]["kind"], "shared state");
    assert_eq!(p["meets"][0]["mocked"], json!(["test/playlist.test.ts"]));
    assert_eq!(p["meets"][0]["unmocked"], json!(["test/Row.test.tsx"]));
    assert_eq!(v["screens"], json!([{ "url": "/", "later": true }]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_untested_declaration_names_the_test_beside_it() {
    let dir = app("beside");
    let v = plan(&dir, &["lib/playlist.ts:shuffle"]);
    let p = &v["plan"][0];
    assert_eq!(p["tests"], json!([]));
    assert_eq!(p["beside"], json!(["test/playlist.test.ts"]));
    assert_eq!(list(&p["paths"], "text"), ["seed = 1", "seed"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_action_is_planned_alone() {
    let dir = app("action");
    let v = plan(&dir, &["lib/store.ts:usePlayer.add"]);
    let p = v["plan"].as_array().unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0]["id"], "lib/store.ts:usePlayer.add");
    assert_eq!(list(&p[0]["paths"], "text"), ["n > 9"]);
    assert_eq!(list(&p[0]["tests"][0]["cases"], "title"), ["adds"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_diff_leaves_unchanged_paths_and_test_helpers_out() {
    let dir = app("diff");
    let git = |args: &[&str]| {
        let id = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
        assert!(std::process::Command::new("git").args(id).args(args).current_dir(&dir).output().unwrap().status.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    std::fs::write(dir.join("lib/playlist.ts"), PLAYLIST.replace("to < 0", "to <= 0")).unwrap();
    std::fs::write(dir.join("test/helpers.tsx"), "export const setup = (x) => (x ? x : undefined);\n").unwrap();
    // Alone, it checks the branch.
    let v = plan(&dir, &[]);
    assert_eq!(list(&v["plan"], "id"), ["lib/playlist.ts:moveTrack"]);
    let p = &v["plan"][0];
    assert_eq!(list(&p["paths"], "kind"), ["if"]);
    assert_eq!((&p["paths"][0]["changed"], &p["paths_unchanged"]), (&json!(true), &json!(1)));
    let all = plan(&dir, &["--all"]);
    assert_eq!(list(&all["plan"][0]["paths"], "kind"), ["if", "loop"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_table_is_one_item_and_json_is_data() {
    let dir = app("sql");
    for (f, t) in [
        ("waterline.toml", "adapter = \"expo-router\"\n[system]\nmigrations = [\"migrations\"]\nsql_tests = [\"db\"]\n"),
        ("migrations/1_old.sql", "create table public.old (id uuid);\n"),
        ("db/total.test.sql", "select plan(1);\nselect order_total();\n"),
        ("locales/en.json", "{ \"a\": \"b\" }"),
        ("app/index.tsx", "import en from '../locales/en.json';\nexport default function Home() { return <Text>{en.a}</Text>; }\n"),
    ] {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), t).unwrap();
    }
    let git = |args: &[&str]| {
        let id = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
        assert!(std::process::Command::new("git").args(id).args(args).current_dir(&dir).output().unwrap().status.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    std::fs::write(dir.join("locales/en.json"), "{ \"a\": \"c\" }").unwrap();
    std::fs::write(
        dir.join("migrations/2_orders.sql"),
        "create table public.orders (id uuid, total numeric);
create policy \"own\" on public.orders for select to authenticated using (true);
grant select on public.orders to authenticated;
alter table public.old add column extra text;
create function public.order_total() returns numeric language plpgsql as $$
begin
  if not exists (select 1 from public.orders) then return 0; end if;
  return (select sum(total) from public.orders);
end $$;
grant execute on function public.order_total() to authenticated;
",
    )
    .unwrap();
    git(&["add", "-A"]);
    let v = plan(&dir, &["--diff", "HEAD"]);
    let row = |id: &str| v["plan"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap_or_else(|| panic!("{id}: {v}")).clone();
    assert_eq!(v["plan"].as_array().unwrap().len(), 4, "{v}");
    let t = row("migrations/2_orders.sql:table orders");
    assert_eq!((&t["form"], &t["level"], &t["parts_only"]), (&json!("sql"), &json!("database"), &json!(false)));
    assert_eq!(t["parts"].as_array().unwrap().len(), 4, "{t}");
    let old = row("migrations/1_old.sql:table old");
    assert_eq!((&old["parts"], &old["parts_only"]), (&json!(["migrations/2_orders.sql:old.extra"]), &json!(true)));
    let f = row("migrations/2_orders.sql:order_total()");
    assert_eq!(f["parts"], json!(["migrations/2_orders.sql:grant order_total()"]));
    assert_eq!(list(&f["tests"], "file"), ["db/total.test.sql"]);
    assert_eq!(list(&f["meets"], "id"), ["migrations/2_orders.sql:table orders"]);
    let data = row("locales/en.json");
    assert_eq!((&data["form"], &data["level"]), (&json!("data"), &Value::Null));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "--diff", "HEAD"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("could not be read"), "{text}");
    assert!(text.contains("changed only: old.extra"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn flows_manual_checks_and_what_nothing_opens() {
    let dir = app("flows");
    let screen = |up: &str| format!("import {{ Row }} from '{up}/components/Row';\nexport default function S() {{ return <Row />; }}\n");
    let spec = |path: &str, more: &str| format!("import {{ test }} from '@playwright/test';\n{more}test('it', async ({{ page }}) => {{ await page.goto('{path}'); }});\n");
    for (f, t) in [
        ("app.json", r#"{"expo":{"scheme":"shop"}}"#.to_string()),
        ("waterline.toml", "adapter = \"expo-router\"\nhubs = [\"lib/store.ts\"]\n[tests]\nmanual = [\"docs/qa.tsv\", \"docs/none.md\"]\n".into()),
        ("app/pay.tsx", screen("..")),
        ("app/web.tsx", screen("..")),
        ("app/off.tsx", screen("..")),
        ("app/list.tsx", screen("..")),
        ("app/post/[id].tsx", screen("../..")),
        ("app/post/new.tsx", screen("../..")),
        (".maestro/pay.yaml", "appId: com.example.shop\n---\n- openLink: \"shop:///pay\"\n- openLink: other:///list\n".into()),
        (".maestro/post.yaml", "appId: x\n---\n- launchApp\n- runFlow:\n    file: shared/open.yaml\n    env:\n      LINK: shop:///post/${ID}\n".into()),
        (".maestro/shared/open.yaml", "appId: x\nenv:\n  LINK: shop:///list\n---\n- openLink:\n    link: ${LINK}\n".into()),
        ("docs/qa.tsv", "flow\tscreen\tcheck\nHome\t/\tyes / no\nOther\t/nowhere\t-\n".into()),
        ("e2e/web.spec.ts", spec("/web", "")),
        ("e2e/off.spec.ts", spec("/off", "test.skip(!process.env.OFF);\n")),
    ] {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), t).unwrap();
    }
    let v = plan(&dir, &["components/Row.tsx:Row"]);
    let e = &v["end_to_end"];
    assert_eq!(list(&e["maestro"], "file"), [".maestro/pay.yaml", ".maestro/post.yaml"], "{e}");
    assert_eq!(e["maestro"][0]["visits"], json!([{ "line": 3, "url": "shop:///pay", "via": null, "conditional": false, "screens": ["/pay"] }]));
    assert_eq!(
        e["maestro"][1]["visits"],
        json!([{ "line": 4, "url": "shop:///post/${ID}", "via": ".maestro/shared/open.yaml", "conditional": false, "screens": ["/post/[id]"] }])
    );
    assert_eq!(e["manual"], json!([{ "file": "docs/qa.tsv", "line": 2, "text": "Home · / · yes / no", "screens": ["/"] }]));
    let mut none: Vec<&str> = e["unopened"].as_array().unwrap().iter().map(|u| u.as_str().unwrap()).collect();
    none.sort();
    assert_eq!(none, ["/list", "/off", "/post/new"]);
    assert_eq!(e["missing"], json!(["docs/none.md"]));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A report of one run of `moveTrack([], 0, 0)`: the range check returned, on its second operand.
fn report(dir: &Path, key: &str) -> PathBuf {
    let at = |l: u32, c: u32, e: u32| json!({ "start": { "line": l, "column": c }, "end": { "line": e, "column": null } });
    let v = json!({
        "/elsewhere/other.ts": { "not": "read" },
        key: {
            "path": key,
            "statementMap": { "0": at(5, 2, 5), "1": at(7, 2, 7), "2": at(7, 26, 7), "3": at(12, 58, 12) },
            "s": { "0": 1, "1": 0, "2": 0, "3": 0 },
            "branchMap": {
                "0": { "type": "if", "loc": at(5, 2, 5), "locations": [] },
                "1": { "type": "binary-expr", "loc": at(5, 6, 5), "locations": [] },
                "2": { "type": "default-arg", "loc": at(12, 42, 12), "locations": [] },
            },
            "b": { "0": [1, 0], "1": [1, 1], "2": [0] },
        },
    });
    let f = dir.join("coverage-final.json");
    std::fs::write(&f, v.to_string()).unwrap();
    f
}

#[test]
fn a_coverage_report_says_which_outcomes_ran() {
    let dir = app("coverage");
    // Made on another machine.
    let f = report(&dir, "/ci/work/lib/playlist.ts");
    let v = plan(&dir, &["lib/playlist.ts", "components/Row.tsx", "--coverage", f.to_str().unwrap()]);
    let of = |id: &str| v["plan"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap()["paths"].clone();
    let p = of("lib/playlist.ts:moveTrack");
    assert_eq!(p[0]["coverage"], json!({ "state": "partly", "missing": ["does not hold"] }));
    assert_eq!(p[1]["coverage"], json!({ "state": "not run", "missing": ["an item"] }));
    let p = of("lib/playlist.ts:shuffle");
    assert_eq!(p[0]["coverage"], json!({ "state": "not run", "missing": ["left out"] }));
    // The report has no branch for the ternary: nothing is claimed.
    assert_eq!(p[1]["coverage"], Value::Null);
    assert_eq!(v["coverage"], json!({ "files": ["lib/playlist.ts"], "missing": ["components/Row.tsx"], "stale": [] }));

    // A file changed after the report is not marked.
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(dir.join("lib/playlist.ts")).unwrap().set_modified(later).unwrap();
    let v = plan(&dir, &["lib/playlist.ts:moveTrack", "--coverage", f.to_str().unwrap()]);
    assert_eq!(v["plan"][0]["paths"][0]["coverage"], Value::Null);
    assert_eq!(v["coverage"]["stale"], json!(["lib/playlist.ts"]));

    std::fs::write(&f, "TN:\nSF:a.ts\n").unwrap();
    let (v, code) = run_in(&dir, &["--test-plan", "lib/playlist.ts", "--coverage", f.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("coverage-final.json"), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A test that runs the change with its database client mocked does not cover the call.
#[test]
fn packages_the_tests_mock() {
    let dir = app("packages");
    let test = |mock: &str| format!("import {{ saveOrder }} from '../lib/orders';\n{mock}\nit('saves', () => saveOrder(1));\n");
    for (f, t) in [
        ("lib/client.ts", "import { createDb as make } from '@acme/db';\nimport { log } from '@acme/log';\nexport const db = make('url');\nexport const other = () => log('x');\n".to_string()),
        ("lib/orders.ts", "import * as Sentry from '@acme/errors';\nimport { useRouter } from 'expo-router';\nimport type { Row } from '@acme/types';\nimport { db } from './client';\nexport function saveOrder(n: Row) {\n  Sentry.note(useRouter);\n  return db.insert(n);\n}\n".into()),
        ("test/a.test.ts", test("vi.mock('@acme/db');\nvi.mock('@acme/log');\nvi.mock('@acme/types');\nvi.mock('expo-router');\nvi.mock('@acme/errors', () => ({ note() {} }));")),
        // Keeps the rest of the package real, and replaces what the change uses.
        ("test/b.test.ts", test("jest.mock('@acme/db', () => ({ ...jest.requireActual('@acme/db'), createDb: () => ({}) }));")),
    ] {
        std::fs::write(dir.join(f), t).unwrap();
    }
    let v = plan(&dir, &["lib/orders.ts:saveOrder"]);
    assert_eq!(v["mocked_packages"], json!([
        { "package": "@acme/db", "used_by": ["lib/client.ts:db"], "mocked": ["test/a.test.ts", "test/b.test.ts"], "unmocked": [], "in_setup": [] },
        { "package": "@acme/errors", "used_by": ["lib/orders.ts:saveOrder"], "mocked": ["test/a.test.ts"], "unmocked": ["test/b.test.ts"], "in_setup": [] },
    ]));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/orders.ts:saveOrder"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("@acme/db  used through lib/client.ts:db, mocked by all 2 tests looked at"), "{text}");
    assert!(text.contains("@acme/errors (1 of 2)"), "{text}");

    // Another name of the package is replaced, or the wrapper itself is: the package is not what is mocked.
    std::fs::write(dir.join("test/a.test.ts"), test("vi.mock('@acme/db', async (load) => ({ ...(await load()), close: 1 }));")).unwrap();
    std::fs::write(dir.join("test/b.test.ts"), test("vi.mock('../lib/client', () => ({ db: {} }));\nvi.mock('@acme/db');")).unwrap();
    assert_eq!(plan(&dir, &["lib/orders.ts:saveOrder"])["mocked_packages"], json!([]));

    // A store that runs on a mocked package is not left real.
    std::fs::write(dir.join("lib/store.ts"), "import { create } from '@acme/state';\nexport const usePlayer = create({ at: 0 });\n").unwrap();
    std::fs::write(dir.join("test/Row.test.tsx"), "import { Row } from '../components/Row';\nvi.mock('@acme/state');\nit('draws', () => <Row />);\n").unwrap();
    let m = plan(&dir, &["lib/playlist.ts:moveTrack"])["plan"][0]["meets"][0].clone();
    assert_eq!((&m["mocked"], &m["unmocked"]), (&json!(["test/playlist.test.ts"]), &json!([])));
    assert_eq!(m["without"], json!([{ "file": "test/Row.test.tsx", "packages": ["@acme/state"] }]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn what_only_a_device_shows() {
    let dir = app("device");
    for (f, t) in [
        ("waterline.toml", "adapter = \"expo-router\"\n[tests.device]\n\"@acme/scanner\" = \"barcode scanner\"\n\"expo-sharing\" = \"\"\n"),
        ("lib/tap.ts", "import * as Haptics from 'expo-haptics';\nexport const tap = () => Haptics.impactAsync();\n"),
        ("components/Drag.tsx", "import { GestureDetector } from 'react-native-gesture-handler';\nimport { Keyboard, View } from 'react-native';\nimport { scan } from '@acme/scanner/fast';\nimport { share } from 'expo-sharing';\nimport { tap } from '../lib/tap';\nexport const Drag = () => <GestureDetector onEnd={() => { tap(); scan(); share(); Keyboard.dismiss(); }}><View /></GestureDetector>;\n"),
        // Draws a gesture, and changes none.
        ("components/Card.tsx", "import { GestureHandlerRootView } from 'react-native-gesture-handler';\nimport { Drag } from './Drag';\nexport const Card = () => <GestureHandlerRootView><Drag /></GestureHandlerRootView>;\n"),
        ("components/Bar.ios.tsx", "export const Bar = () => <View />;\n"),
        ("components/Bar.web.tsx", "export const Bar = () => <div />;\n"),
    ] {
        std::fs::write(dir.join(f), t).unwrap();
    }
    let checks = |f: &str| {
        let v = plan(&dir, &[f])["device_checks"].clone();
        v.as_array().unwrap().iter().map(|c| format!("{} {}", c["feature"].as_str().unwrap(), c["package"].as_str().unwrap_or("-"))).collect::<Vec<_>>()
    };
    assert_eq!(
        checks("components/Drag.tsx"),
        ["barcode scanner @acme/scanner/fast", "gestures react-native-gesture-handler", "haptics expo-haptics", "on-screen keyboard react-native"]
    );
    assert_eq!(plan(&dir, &["components/Drag.tsx"])["device_checks"][2]["used_by"], json!(["components/Drag.tsx:Drag"]));
    assert!(checks("components/Card.tsx").is_empty());
    assert_eq!(checks("components/Bar.ios.tsx"), ["iOS only -"]);
    assert!(checks("components/Bar.web.tsx").is_empty());
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "components/Drag.tsx"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Before you rely on the tests\n  Risk: ") && text.contains("\n  Check on a device\n    barcode scanner"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The risk of a declaration: its level, and what it saves, reaches and lacks.
#[test]
fn risk_and_its_reasons() {
    let dir = app("risk");
    let test = |mock: &str| format!("import {{ saveOrder }} from '../lib/orders';\nimport {{ total }} from '../lib/total';\n{mock}\nit('saves', () => saveOrder(total(1)));\n");
    for (f, t) in [
        ("waterline.toml", "adapter = \"expo-router\"\nhubs = [\"lib/store.ts\"]\n[system]\nmigrations = [\"migrations\"]\n"),
        ("migrations/1.sql", "create table public.orders (id uuid);\ncreate function public.close_day() returns void language plpgsql as $$\nbegin\n  delete from public.orders;\nend $$;\ncreate function public.day_total() returns numeric language sql as $$ select 1 from public.orders $$;\n"),
        ("lib/client.ts", "import { createDb } from '@acme/db';\nimport { storage } from './storage';\nexport const getDb = () => createDb({ storage });\n"),
        ("lib/storage.ts", "export const storage = { setItem: (k, v) => SecureStore.setItemAsync(k, v) };\n"),
        ("lib/label.ts", "export const LABEL = 'a';\n"),
        ("lib/orders.ts", "import { getDb } from './client';\nimport { LABEL } from './label';\nexport async function saveOrder(n) {\n  const db = getDb();\n  return db.from('orders').insert({ n, LABEL });\n}\nexport const orders = () => getDb().from('orders').select('*');\nexport const closeDay = () => getDb().rpc('close_day');\nexport const dayTotal = () => getDb().rpc('day_total');\nexport const redo = () => getDb().rpc('redo_day');\n"),
        ("lib/total.ts", "export const total = (n) => (n > 0 ? n : 0);\nexport const unused = (n) => (n > 0 ? n : 0);\n"),
        ("test/orders.test.ts", &test("vi.mock('../lib/label');")),
    ] {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), t).unwrap();
    }
    let risk = |t: &str| plan(&dir, &[t])["risk"].clone();
    // Tested, near and saves nothing.
    assert_eq!(risk("lib/total.ts:total"), json!({ "level": "low", "reasons": [] }));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/total.ts:total"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("  Risk: low (no save, wide reach or test gap found)\n"), "{text}");
    // A gap alone.
    let r = risk("lib/total.ts:unused");
    assert_eq!((&r["level"], &r["reasons"][0]["test_gap"]), (&json!("medium"), &json!({ "tests": 0, "all_mock": [] })));
    // It saves, and a test runs that for real. A mocked label is no gap.
    let r = risk("lib/orders.ts:saveOrder");
    assert_eq!(r["level"], "medium", "{r}");
    assert_eq!(r["reasons"][0]["saves"], json!({ "what": "writes to the database", "file": "lib/orders.ts", "line": 5, "sure": true }));
    assert_eq!(r["reasons"][0]["reaches"], json!(["the database"]));
    // The same with its client mocked.
    std::fs::write(dir.join("test/orders.test.ts"), test("vi.mock('../lib/client');")).unwrap();
    let r = risk("lib/orders.ts:saveOrder");
    assert_eq!((&r["level"], &r["reasons"][0]["test_gap"]), (&json!("high"), &json!({ "tests": 1, "all_mock": ["lib/client.ts:getDb"] })));
    // Tests further away than the plan reads count too, but not one that mocks the way there.
    std::fs::write(dir.join("lib/checkout.ts"), "import { saveOrder } from './orders';\nexport const checkout = () => saveOrder(1);\n").unwrap();
    let far = |n: u32, mock: &str| {
        let text = format!("import {{ checkout }} from '../lib/checkout';\nvi.mock('../lib/{mock}');\nit('checks out', () => checkout());\n");
        std::fs::write(dir.join(format!("test/far{n:02}.test.ts")), text).unwrap();
    };
    (1..=12).for_each(|n| far(n, if n == 12 { "orders" } else { "client" }));
    let r = risk("lib/orders.ts:saveOrder");
    assert_eq!(r["reasons"][0]["test_gap"], json!({ "tests": 12, "all_mock": ["lib/client.ts:getDb"] }), "{r}");
    // The last one runs it all: no gap.
    far(12, "label");
    assert_eq!(risk("lib/orders.ts:saveOrder")["reasons"][0]["test_gap"], Value::Null);
    (1..=12).for_each(|n| std::fs::remove_file(dir.join(format!("test/far{n:02}.test.ts"))).unwrap());
    // Untested, it saves nothing: the client is given its storage, and does not use it here.
    let saves = |t: &str| risk(t)["reasons"][0]["saves"].clone();
    assert_eq!(saves("lib/orders.ts:orders"), Value::Null);
    // A database function writes when its SQL does.
    assert_eq!((&saves("lib/orders.ts:closeDay")["what"], saves("lib/orders.ts:dayTotal")), (&json!("calls close_day, which writes to the database"), Value::Null));
    assert_eq!(saves("lib/orders.ts:redo")["sure"], false);
    assert_eq!(saves("db:close_day")["what"], "writes to the database");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/orders.ts:saveOrder"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("  Risk: high\n    lib/orders.ts:saveOrder  writes to the database (lib/orders.ts:5); reaches the database; the 1 test that runs it mocks lib/client.ts:getDb\n"), "{text}");
    // A test of a database function runs the ones it calls.
    std::fs::create_dir_all(dir.join("db")).unwrap();
    std::fs::write(dir.join("db/a.test.sql"), "select close_all();\n").unwrap();
    std::fs::write(dir.join("migrations/2.sql"), "create function public.close_all() returns void language plpgsql as $$ begin perform public.close_day(); end $$;\n").unwrap();
    std::fs::write(dir.join("waterline.toml"), "adapter = \"expo-router\"\nhubs = [\"lib/store.ts\"]\n[system]\nmigrations = [\"migrations\"]\nsql_tests = [\"db\"]\n").unwrap();
    let r = risk("db:close_day");
    assert_eq!((&r["level"], &r["reasons"][0]["test_gap"]), (&json!("medium"), &Value::Null), "{r}");
    // To use a store is not to reach far: untested, it is medium.
    std::fs::write(dir.join("lib/uses.ts"), "import { usePlayer } from './store';\nexport const next = () => usePlayer.getState().add(1);\n").unwrap();
    let r = risk("lib/uses.ts:next");
    assert_eq!((&r["level"], &r["reasons"][0]["reaches"]), (&json!("medium"), &json!([])), "{r}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What the test setup replaces, no test runs for real.
#[test]
fn packages_the_test_setup_replaces() {
    let dir = app("setup");
    let test = |mock: &str| format!("import {{ saveOrder }} from '../lib/orders';\n{mock}\nit('saves', () => saveOrder(1));\n");
    for (f, t) in [
        ("vitest.config.ts", "export default defineConfig({ resolve: { alias: { '@acme/log': resolve(__dirname, 'test/log.ts') } }, test: { setupFiles: ['./test/setup.ts'] } });\n".to_string()),
        ("test/setup.ts", "vi.mock('@acme/db', () => ({}));\nvi.mock('@acme/errors');\nvi.mock('../lib/audit');\n".into()),
        ("test/log.ts", "export const log = () => {};\n".into()),
        ("lib/audit.ts", "import { note } from '@acme/audit';\nexport const audit = (n) => note(n);\n".into()),
        ("lib/orders.ts", "import { insert } from '@acme/db';\nimport { report } from '@acme/errors';\nimport { log } from '@acme/log';\nimport { audit } from './audit';\nexport const saveOrder = (n) => { log(n); report(n); audit(n); return insert(n); };\n".into()),
        ("test/a.test.ts", test("vi.mock('@acme/errors');\nvi.mock('@acme/audit');")),
        // Its own mock, which keeps the rest real, wins over the setup's.
        ("test/b.test.ts", test("vi.mock('@acme/db', async (load) => ({ ...(await load()), close: 1 }));")),
    ] {
        std::fs::write(dir.join(f), t).unwrap();
    }
    let v = plan(&dir, &["lib/orders.ts:saveOrder"]);
    let p = v["mocked_packages"].as_array().unwrap();
    let row = |name: &str| p.iter().find(|p| p["package"] == name).map(|p| (p["mocked"].clone(), p["unmocked"].clone(), p["in_setup"].clone()));
    let (a, b, both) = (json!(["test/a.test.ts"]), json!(["test/b.test.ts"]), json!(["test/a.test.ts", "test/b.test.ts"]));
    assert_eq!(row("@acme/log"), Some((both.clone(), json!([]), both.clone())));
    assert_eq!(row("@acme/errors"), Some((both, json!([]), b.clone())));
    assert_eq!(row("@acme/db"), Some((a.clone(), b, a)));
    // The setup replaces the module that uses it.
    assert_eq!(row("@acme/audit"), None);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/orders.ts:saveOrder"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    // Replaced for every test of the app: no gap of this change.
    assert_eq!(v["risk"], json!({ "level": "low", "reasons": [] }));
    assert!(text.contains("@acme/errors  mocked by all 2 tests looked at"), "{text}");
    assert!(text.contains("replaced in the test setup, so no test looked at runs them: @acme/log\n"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A comment edit in one function of a declaration that changed elsewhere is no change to that function.
#[test]
fn risk_ignores_comment_edits_beside_a_real_one() {
    let dir = app("comments");
    let git = |args: &[&str]| {
        let id = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
        assert!(std::process::Command::new("git").args(id).args(args).current_dir(&dir).output().unwrap().status.success(), "git {args:?}");
    };
    let screen = "export function Orders() {\n  const save = () => {\n    // Keep it.\n    AsyncStorage.setItem('order', 'a');\n    log('saved');\n  };\n  const close = () => {\n    log('close');\n  };\n  return <View onPress={save} onClose={close} />;\n}\n";
    std::fs::write(dir.join("components/Orders.tsx"), screen).unwrap();
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    let saves = |now: String| {
        assert_ne!(now, screen);
        std::fs::write(dir.join("components/Orders.tsx"), now).unwrap();
        let v = plan(&dir, &[]);
        assert_eq!(list(&v["risk"]["reasons"], "id"), ["components/Orders.tsx:Orders"], "{v}");
        v["risk"]["reasons"][0]["saves"]["what"].as_str().map(String::from)
    };
    let closes = screen.replace("log('close')", "log('closed')");
    assert_eq!(saves(closes.clone()), None);
    assert_eq!(saves(closes.replace("    // Keep it.\n", "")), None);
    assert_eq!(saves(closes.replace("    // Keep it.\n", "    // Keep it for later.\n")), None);
    // Code that became a comment is a change to the function around it.
    assert_eq!(saves(closes.replace("    log('saved')", "    // log('saved')")).as_deref(), Some("saves on the device"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Two lists joined by the index: the plan says so, and with a diff only where the join is in the change.
#[test]
fn lists_matched_by_position() {
    let dir = app("position");
    let file = |notes: &str| format!("export function join(saved, notes) {{\n  return saved.lines.map((l, i) => ({{ id: l.id, {notes} }}));\n}}\n\nexport function names(saved, notes) {{\n  log(saved);\n  return saved.lines.map((l, i) => (notes[i] ? {{ ...l, note: notes[i] }} : l));\n}}\n");
    std::fs::write(dir.join("lib/notes.ts"), file("note: notes[i]")).unwrap();
    let text = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).arg("--test-plan").args(args).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let v = plan(&dir, &["lib/notes.ts:join"]);
    assert_eq!(v["plan"][0]["by_position"], json!([{ "list": "notes", "with": "saved.lines", "line": 2, "has_id": true, "changed": null }]));
    let t = text(&["lib/notes.ts:join"]);
    assert!(t.contains("    :2  notes is matched to saved.lines by position, not by id: test the same items in another order\n"), "{t}");
    let t = text(&["lib/notes.ts:names"]);
    assert!(t.contains("    :7  notes is matched to saved.lines by position: if the items have an id, test them in another order\n"), "{t}");
    let git = |args: &[&str]| {
        let id = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
        assert!(std::process::Command::new("git").args(id).args(args).current_dir(&dir).output().unwrap().status.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    // Joined by id now, and a change beside the other join.
    std::fs::write(dir.join("lib/notes.ts"), file("note: notes[l.id]").replace("log(saved)", "log(notes)")).unwrap();
    let v = plan(&dir, &[]);
    assert_eq!(list(&v["plan"], "id"), ["lib/notes.ts:join", "lib/notes.ts:names"]);
    assert_eq!((&v["plan"][0]["by_position"], &v["plan"][1]["by_position"]), (&json!([]), &json!([])));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The choices of a merge can sit in the helper that gets its callback.
#[test]
fn a_helper_that_decides_when_a_callback_runs() {
    let dir = app("callback");
    for (f, t) in [
        ("lib/merge.ts", "export function mergeById(mine, theirs, pick) {\n  const byId = new Map(mine.map((m) => [m.id, m]));\n  return theirs.map((t) => (byId.has(t.id) ? pick(byId.get(t.id), t) : t));\n}\n\nexport const each = (list, run) => list.forEach(run);\n\nexport const keep = (list, by) => (by ? { list, by } : { list });\n"),
        ("lib/index.ts", "export { mergeById } from './merge';\n"),
        (
            "lib/order.ts",
            "import { mergeById as merge } from './index';\nimport { each, keep } from './merge';\nimport { newest } from './newest';\n\nexport const mergeOrder = (mine, theirs) =>\n  merge(mine, theirs, (m, t) => ({ ...m, count: m.count + t.count }));\n\nexport const mergeNewest = (mine, theirs) => {\n  log(mine);\n  return merge(mine, theirs, newest);\n};\n\nexport const quiet = (list) => { each(list, (l) => put(l)); return keep(list, () => 1); };\n",
        ),
        ("lib/newest.ts", "export const newest = (m, t) => (m.at > t.at ? m : t);\n"),
    ] {
        std::fs::write(dir.join(f), t).unwrap();
    }
    let v = plan(&dir, &["lib/order.ts:mergeOrder"]);
    let c = &v["plan"][0]["callbacks"];
    assert_eq!((list(c, "id"), &c[0]["line"]), (vec!["lib/merge.ts:mergeById".to_string()], &json!(6)));
    assert_eq!(list(&c[0]["paths"], "text"), ["byId.has(t.id)"]);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/order.ts:mergeOrder"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("    no condition of its own\n    :6  mergeById decides when this callback runs (lib/merge.ts)\n         :3  when byId.has(t.id)\n"), "{text}");
    // A callback by its name counts too. A helper without a condition does not, nor one that only keeps the function.
    assert_eq!(list(&plan(&dir, &["lib/order.ts:mergeNewest"])["plan"][0]["callbacks"], "id"), ["lib/merge.ts:mergeById"]);
    assert_eq!(plan(&dir, &["lib/order.ts:quiet"])["plan"][0]["callbacks"], json!([]));
    // With a diff, only where the call is in the change.
    let git = |args: &[&str]| {
        let id = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
        assert!(std::process::Command::new("git").args(id).args(args).current_dir(&dir).output().unwrap().status.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    let now = std::fs::read_to_string(dir.join("lib/order.ts")).unwrap().replace("m.count + t.count", "t.count").replace("log(mine)", "log(theirs)");
    std::fs::write(dir.join("lib/order.ts"), now).unwrap();
    let v = plan(&dir, &[]);
    assert_eq!(list(&v["plan"], "id"), ["lib/order.ts:mergeOrder", "lib/order.ts:mergeNewest"]);
    assert_eq!((v["plan"][0]["callbacks"].as_array().unwrap().len(), &v["plan"][1]["callbacks"]), (1, &json!([])));
    std::fs::remove_dir_all(&dir).unwrap();
}
