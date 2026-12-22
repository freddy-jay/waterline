//! `--impact --json --compact`: the direct answer in one line, and a count for each part left out.

mod common;

use std::path::Path;
use std::process::Command;

use common::{copy_dir, fixture, run, run_in};
use serde_json::{Value, json};

fn len(v: &Value) -> usize {
    v.as_array().unwrap().len()
}

fn both(args: &[&str]) -> (Value, Value) {
    let args = [&["--impact"], args].concat();
    (run("system", &args), run("system", &[&args[..], &["--compact"]].concat()))
}

/// A screen that reads one value of a store and calls one function itself. The store calls `n` others.
fn hub_app(tag: &str, n: usize) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, text: String| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    let sql = |name: String| format!("create or replace function public.{name}() returns int language sql as $$ select 1 $$;\n");
    let calls: String = (0..n).map(|i| format!("  await supabase.rpc('item_{i}');\n")).collect();
    write("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#.into());
    write("waterline.toml", "hubs = [\"store/\"]\n".into());
    write("app/index.tsx", "import { useBag } from '../store';\nexport default function Info() {\n  supabase.rpc('own_call');\n  return useBag(s => s.color);\n}\n".into());
    write("store/index.ts", format!("import {{ create }} from 'zustand';\nexport const useBag = create(() => ({{ color: 'red', sync: async () => {{\n{calls}}} }}));\n"));
    write("supabase/migrations/20260101000000_demo.sql", (0..n).map(|i| sql(format!("item_{i}"))).chain([sql("own_call".into())]).collect());
    dir
}

fn stdout(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_store_that_reaches_a_lot_is_a_count_and_the_direct_call_stays() {
    let dir = hub_app("compact-hub", 300);
    let out = stdout(&dir, &["--impact", "app/index.tsx", "--json", "--compact"]);
    assert_eq!(out.lines().count(), 1);
    assert!(out.len() < 1500, "{} bytes: {out}", out.len());
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["depends_on"],
        json!([{ "target": "db:own_call", "id": "supabase/migrations/20260101000000_demo.sql:own_call()", "kind": "function", "sure": "confirmed" }])
    );
    assert_eq!(v["depends_through_shared_state"], 300);
    assert_eq!(v["shared_state"], json!([{ "id": "store/index.ts:useBag", "could_break": 0, "depends_on": 300 }]));
    // Nothing there is a zero, not a missing key.
    for k in ["through_shared_state", "types_only", "skipped", "depends_on_statements", "shared_state_more", "unknown_more"] {
        assert_eq!(v[k], 0, "{k}: {v}");
    }
    // The full answer is still the default.
    let (full, _) = run_in(&dir, &["--impact", "app/index.tsx"]);
    assert_eq!(len(&full["depends_through_shared_state"]), 300);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn every_part_matches_the_full_answer() {
    // The system fixture, with a screen that reads one value of the session store and one that only uses a type.
    let dir = std::env::temp_dir().join(format!("waterline-compact-all-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture("system"), &dir);
    std::fs::write(dir.join("app/member.tsx"), "import { Role } from '../lib/role';\nexport default function Member() {\n  return <Role />;\n}\n").unwrap();
    std::fs::write(dir.join("lib/shape.ts"), "export type Shape = { a: string };\n").unwrap();
    std::fs::write(dir.join("app/typed.tsx"), "import type { Shape } from '../lib/shape';\nexport default function Typed(p: Shape) {\n  return <p>{p.a}</p>;\n}\n").unwrap();
    let mut nonzero = std::collections::BTreeSet::new();
    for t in [
        "lib/role.tsx:Role", "lib/session.ts", "lib/store.ts", "lib/field.ts:Field", "lib/unknown.ts", "lib/shape.ts", "core/limits.ts:LIMIT", "app/items.tsx",
        "db:table profiles", "db:table strava_connections", "db:strava_forget", "db:strava_forget_athlete", "db:save_item", "entry:strava-webhook", "entry:strava",
    ] {
        let (full, c) = (run_in(&dir, &["--impact", t]).0, run_in(&dir, &["--impact", t, "--compact"]).0);
        assert_eq!(c["changed"], full["changed"], "{t}");
        // Same entry points, in the same order, just as sure.
        let key = |v: &Value| v["could_break"].as_array().unwrap().iter().map(|h| json!([h["kind"], h["name"], h["sure"], h["roles"]])).collect::<Vec<_>>();
        assert_eq!(key(&c), key(&full), "{t}");
        let direct: Vec<Value> = full["verify"]["tests"].as_array().unwrap().iter().filter(|x| x["sure"] != "through shared state").map(|x| json!({ "file": x["file"], "sure": x["sure"] })).collect();
        assert_eq!(c["verify"]["tests"], json!(direct), "{t}");
        assert_eq!(c["verify"]["test_files"], full["verify"]["test_files"], "{t}");
        // Each count is the length of the list it stands for.
        for (n, want) in [
            (&c["through_shared_state"], len(&full["through_shared_state"])),
            (&c["types_only"], len(&full["types_only"])),
            (&c["depends_through_shared_state"], len(&full["depends_through_shared_state"])),
            (&c["verify"]["mocked"], len(&full["verify"]["mocked"])),
            (&c["verify"]["tests_through_shared_state"], len(&full["verify"]["tests"]) - direct.len()),
        ] {
            assert_eq!(n, want, "{t}: {c}");
        }
        for (k, n) in [("through_shared_state", &c["through_shared_state"]), ("types_only", &c["types_only"]), ("depends", &c["depends_through_shared_state"]), ("mocked", &c["verify"]["mocked"]), ("statements", &c["depends_on_statements"])] {
            if n != 0 {
                nonzero.insert(k);
            }
        }
        assert_eq!(len(&c["depends_on"]) + c["depends_on_statements"].as_u64().unwrap() as usize, len(&full["depends_on"]), "{t}");
        assert_eq!(len(&c["unknown"]) + c["unknown_more"].as_u64().unwrap() as usize, len(&full["unknown"]), "{t}");
        let via = |k: &str| c["shared_state"].as_array().unwrap().iter().map(|h| h[k].as_u64().unwrap()).sum::<u64>();
        assert_eq!(json!(via("could_break")), c["through_shared_state"], "{t}: {c}");
        assert_eq!(json!(via("depends_on")), c["depends_through_shared_state"], "{t}: {c}");
        assert!(!c.to_string().contains("\"chain\""), "{t}");
    }
    assert_eq!(nonzero.len(), 5, "the fixture shows every bucket: {nonzero:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn every_target_can_be_asked_about() {
    let mut targets = std::collections::BTreeSet::new();
    for t in ["lib/role.tsx:Role", "app/items.tsx", "db:table strava_connections", "db:strava_forget_athlete", "db:purge_strava", "supabase/functions/_shared/db.ts:connection", "entry:strava"] {
        let (_, c) = both(&[t]);
        for (list, k) in [("could_break", "target"), ("depends_on", "target"), ("shared_state", "id")] {
            for row in c[list].as_array().unwrap() {
                targets.insert((row[k].as_str().unwrap().to_string(), row["id"].as_str().map(String::from)));
            }
        }
    }
    for kind in ["app/", "lib/", "entry:", "db:table ", "db:policy ", "db:trigger ", "db:strava_forget", "db:strava_connections."] {
        assert!(targets.iter().any(|(t, _)| t.starts_with(kind)), "{kind}: {targets:?}");
    }
    for (t, _) in &targets {
        let (v, code) = run_in(&fixture("system"), &["--impact", t, "--compact"]);
        assert_eq!(code, 0, "{t}: {v}");
    }
}

#[test]
fn only_tests_that_reach_the_change_are_recommended() {
    // row.test.ts mocks the field away: counted, and not in the command.
    let (_, c) = both(&["lib/field.ts:Field"]);
    assert_eq!(c["verify"]["run"], json!([{ "command": "npx vitest run field.test.ts form.test.ts" }]));
    assert_eq!((&c["verify"]["mocked"], &c["verify"]["tests_without_command"]), (&json!(1), &json!(0)));
    // With no [system.run] the tests are still listed, and the answer says that no command runs them.
    let cfg = std::env::temp_dir().join(format!("waterline-compact-norun-{}.toml", std::process::id()));
    std::fs::write(&cfg, "sources = [\"app\", \"lib\", \"test\"]\nroutes = \"app\"\n").unwrap();
    let v = run("system", &["--config", cfg.to_str().unwrap(), "--impact", "lib/field.ts:Field", "--compact"]);
    assert_eq!((&v["verify"]["run"], &v["verify"]["tests_without_command"]), (&json!([]), &json!(2)), "{v}");
    std::fs::remove_file(&cfg).unwrap();
}

#[test]
fn entry_points_say_who_notices_and_a_screen_is_its_url() {
    let (full, c) = both(&["supabase/functions/_shared/db.ts:connection"]);
    let row = |v: &Value, name: &str| v["could_break"].as_array().unwrap().iter().find(|h| h["name"] == name).unwrap().clone();
    let (f, e) = (row(&full, "strava"), row(&c, "strava"));
    assert_eq!((&e["who"], &e["check"]), (&f["who"], &f["check"]));
    let s = row(&c, "/settings");
    assert_eq!((&s["target"], &s["who"], &s["check"]), (&json!("app/settings.tsx"), &Value::Null, &Value::Null));
}
