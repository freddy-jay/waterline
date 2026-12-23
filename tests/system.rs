//! `--impact` over the system fixture: an Expo app, Supabase edge functions (one a webhook), SQL migrations with
//! functions, tables, a policy, a trigger and a scheduled job, SQL tests and a generated bundle. Each kind of
//! connection has a case here, and each case checks how sure the answer says it is.

mod common;

use common::{chain, copy_dir, fixture, run, run_in};
use serde_json::Value;

fn names(v: &Value, key: &str) -> Vec<String> {
    v[key].as_array().unwrap().iter().map(|h| format!("{} {} {}", h["kind"].as_str().unwrap(), h["name"].as_str().unwrap(), h["sure"].as_str().unwrap())).collect()
}

fn tests(v: &Value) -> Vec<String> {
    v["verify"]["tests"].as_array().unwrap().iter().map(|t| format!("{} {}", t["file"].as_str().unwrap(), t["sure"].as_str().unwrap())).collect()
}

fn depends(v: &Value) -> Vec<String> {
    v["depends_on"].as_array().unwrap().iter().map(|d| format!("{} {}", d["name"].as_str().unwrap(), d["sure"].as_str().unwrap())).collect()
}

fn unknown(v: &Value) -> Vec<String> {
    v["unknown"].as_array().unwrap().iter().map(|u| format!("{}: {}", u["at"].as_str().unwrap(), u["why"].as_str().unwrap())).collect()
}

#[test]
fn webhook_to_edge_function_to_database_function_to_tables() {
    // The courier calls the webhook, which calls courier_unlink_account, which calls courier_unlink, which deletes from
    // courier_links. A change to either function reaches the webhook, and only the webhook.
    for f in ["db:courier_unlink_account", "db:courier_unlink"] {
        let v = run("system", &["--impact", f]);
        assert_eq!(names(&v, "could_break"), vec!["webhook courier-webhook confirmed"], "{f}");
        let hit = &v["could_break"][0];
        assert_eq!(hit["who"], "The courier, when an account disconnects");
        assert_eq!(hit["check"], "send courier-webhook a test event");
        let c = chain(hit);
        assert_eq!(c[0], "supabase/functions/courier-webhook/index.ts:(top-level code)", "{c:?}");
        assert!(c.last().unwrap().ends_with("courier_unlink()") || c.last().unwrap().ends_with("courier_unlink_account()"), "{c:?}");
        // The SQL test that calls the function, with the command from [system.run].
        assert_eq!(tests(&v), vec!["supabase/tests/courier.sql confirmed"], "{f}");
        assert_eq!(v["verify"]["run"][0]["command"], "sh scripts/sql_test.sh supabase/tests/courier.sql");
    }
    // The other direction: what the webhook's function depends on, down to the table. Its trigger runs before an insert,
    // and this function only deletes.
    let v = run("system", &["--impact", "db:courier_unlink_account"]);
    let d = depends(&v);
    for want in ["courier_unlink() confirmed", "table courier_links confirmed", "courier_links.account_id inferred"] {
        assert!(d.contains(&want.to_string()), "{want}: {d:?}");
    }
    assert!(!d.iter().any(|x| x.starts_with("trigger")), "{d:?}");
}

#[test]
fn entry_points_are_targets_and_depend_on_what_they_call() {
    let v = run("system", &["--impact", "entry:courier-webhook"]);
    assert_eq!(names(&v, "could_break"), vec!["webhook courier-webhook confirmed"]);
    let d = depends(&v);
    assert!(d.contains(&"courier_unlink_account() confirmed".to_string()), "{d:?}");
    assert!(d.contains(&"courier_unlink() confirmed".to_string()), "{d:?}");
    // The endpoint reads the table through a shared helper with `.from('courier_links')`.
    let v = run("system", &["--impact", "entry:courier"]);
    assert!(depends(&v).contains(&"table courier_links confirmed".to_string()), "{:?}", depends(&v));
}

#[test]
fn the_app_reaches_the_database_through_rpc_and_from() {
    // rpc('courier_status') from a screen, with the code test that runs it. Both overloads are the function.
    let v = run("system", &["--impact", "db:courier_status"]);
    assert_eq!(names(&v, "could_break"), vec!["screen /settings confirmed"]);
    assert_eq!(v["could_break"][0]["who"], "people who open /settings");
    assert_eq!(tests(&v), vec!["test/courier.test.ts confirmed"]);
    // `{files:test}`: the command runs inside test/, so the path is relative to it; the JSON keeps it repo-relative.
    assert_eq!(v["verify"]["run"][0]["command"], "npx vitest run courier.test.ts");
    assert_eq!(v["verify"]["run"][0]["files"][0], "test/courier.test.ts");
    // A table: the screen that reads it, the screens whose functions write it, and the SQL test that names it.
    let v = run("system", &["--impact", "db:table profiles"]);
    assert_eq!(names(&v, "could_break"), vec!["screen /profile confirmed", "screen /items confirmed", "screen /quick inferred"]);
    assert_eq!(tests(&v), vec!["supabase/tests/profiles.sql confirmed"]);
    // A column, matched by its name in the select string: inferred, never confirmed.
    let v = run("system", &["--impact", "db:profiles.display_name"]);
    assert_eq!(names(&v, "could_break"), vec!["screen /profile inferred"]);
    assert!(depends(&v).contains(&"policy \"profiles_read\" on profiles confirmed".to_string()), "{:?}", depends(&v));
}

#[test]
fn the_app_reaches_an_edge_function_through_invoke() {
    let v = run("system", &["--impact", "supabase/functions/_shared/db.ts:connection"]);
    let got = names(&v, "could_break");
    assert_eq!(got, vec!["screen /settings confirmed", "endpoint courier confirmed"], "{got:?}");
    // Who notices a break in the endpoint: the screens that call it.
    let courier = v["could_break"].as_array().unwrap().iter().find(|h| h["name"] == "courier").unwrap();
    assert_eq!(courier["who"], "its callers: /settings");
}

#[test]
fn a_generated_bundle_stands_for_its_source() {
    // The push function imports `_shared/core.js`, built from core/index.ts.
    let v = run("system", &["--impact", "core/index.ts"]);
    assert_eq!(names(&v, "could_break"), vec!["endpoint push confirmed"]);
}

#[test]
fn scheduled_jobs_are_entry_points() {
    let v = run("system", &["--impact", "db:purge_courier"]);
    assert_eq!(names(&v, "could_break"), vec!["job purge-courier confirmed"]);
    let hit = &v["could_break"][0];
    assert!(hit["who"].as_str().unwrap().contains("17 3 * * *"), "{hit}");
    assert_eq!(hit["check"], "run job purge-courier once: select public.purge_courier()");
}

#[test]
fn unknowns_are_missing_evidence_not_breaks() {
    // A call named at runtime and a call to a function no migration defines: listed as unknown, and no entry point
    // is claimed for them.
    let v = run("system", &["--impact", "lib/unknown.ts"]);
    assert!(v["could_break"].as_array().unwrap().is_empty(), "{}", v["could_break"]);
    let u = unknown(&v);
    assert!(u.iter().any(|x| x.starts_with("lib/unknown.ts:callByName: calls a database function named at runtime")), "{u:?}");
    assert!(u.iter().any(|x| x.contains("no_such_function, which no migration defines")), "{u:?}");
    // SQL that builds its query or URL at runtime.
    let v = run("system", &["--impact", "db:notify_push", "db:rebuild"]);
    let u = unknown(&v);
    assert!(u.iter().any(|x| x.contains("calls an HTTP URL it reads at runtime (notify_url)")), "{u:?}");
    assert!(u.iter().any(|x| x.contains("runs SQL it builds at runtime")), "{u:?}");
    // A name that is not in the migrations is an error, not an empty answer.
    let (v, code) = run_in(&fixture("system"), &["--impact", "db:nope"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("no database object nope"), "{v}");
}

#[test]
fn types_only_reach_is_kept_apart() {
    // The generated database types use every table as a type: a screen that only imports the type is not a break.
    let v = run("system", &["--impact", "db:table courier_links"]);
    for h in v["could_break"].as_array().unwrap() {
        assert_ne!(h["sure"], "types only");
    }
}

#[test]
fn a_migration_in_the_diff_is_a_change_to_what_it_defines() {
    let dir = std::env::temp_dir().join(format!("waterline-system-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture("system"), &dir);
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git").args(args).current_dir(&dir).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "base"]);
    // A new, untracked migration that replaces courier_unlink.
    std::fs::write(
        dir.join("supabase/migrations/20260103000000_forget.sql"),
        "-- Unlinking also clears the account id.\ncreate or replace function public.courier_unlink(p_user uuid) returns void\nlanguage sql as $$\n  delete from public.courier_links where user_id = p_user\n$$;\n",
    )
    .unwrap();
    let (v, code) = run_in(&dir, &["--impact", "--diff", "main"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["changed"][0]["file"], "supabase/migrations/20260103000000_forget.sql");
    assert_eq!(names(&v, "could_break"), vec!["webhook courier-webhook confirmed"]);
    assert_eq!(tests(&v), vec!["supabase/tests/courier.sql confirmed"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_system_the_rest_of_waterline_is_unchanged() {
    // The expo fixture has no [system]: --impact still answers for screens, and db: targets say what is missing.
    let v = run("expo", &["--impact", "src/components/ui/Button.tsx:Button"]);
    let got: Vec<String> = v["could_break"].as_array().unwrap().iter().map(|h| h["name"].as_str().unwrap().to_string()).collect();
    assert!(got.contains(&"/about".to_string()), "{got:?}");
    let (v, code) = run_in(&fixture("expo"), &["--impact", "db:x"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("[system]"), "{v}");
}

#[test]
fn rpc_argument_names_pick_the_overload() {
    // save_item has overloads with 3, 2 and 4 parameters (the last three with defaults). PostgREST runs the one whose
    // parameter names fit the call's argument names, so the chain ends at that overload, and only it is confirmed.
    let v = run("system", &["--impact", "db:save_item"]);
    assert_eq!(names(&v, "could_break"), vec!["screen /items confirmed", "screen /quick inferred"]);
    let c = chain(&v["could_break"][0]);
    assert_eq!(c.last().unwrap(), "supabase/migrations/20260103000000_items.sql:save_item(3 args)", "{c:?}");
    // {p_id, p_value} fits both the 2 and the 4 parameter overloads; a payload variable fits any. Both say so.
    let u = unknown(&v);
    assert!(u.contains(&"lib/items.ts:quickSave: calls save_item with arguments (p_id, p_value) that more than one overload takes: linked to 2 of its 3 overloads (line 10)".to_string()), "{u:?}");
    assert!(u.contains(&"lib/items.ts:saveAny: calls save_item with arguments named at runtime: linked to 3 of its 3 overloads (line 15)".to_string()), "{u:?}");
    assert!(!u.iter().any(|x| x.contains("saveForDay")), "{u:?}");
    // The other direction: the screen that names p_day depends on the 3-argument overload only.
    let v = run("system", &["--impact", "app/items.tsx"]);
    let d = depends(&v);
    assert!(d.contains(&"save_item(3 args) confirmed".to_string()), "{d:?}");
    assert!(!d.iter().any(|x| x.starts_with("save_item(2 args)") || x.starts_with("save_item(4 args)")), "{d:?}");
}

#[test]
fn what_a_store_reaches_is_not_what_its_user_depends_on() {
    // Role reads one field of the session store, whose delete-account action calls courier_unlink: only through shared
    // state. The store also reads profiles, but Role reads it directly too: the direct way counts, confirmed.
    let v = run("system", &["--impact", "lib/role.tsx:Role"]);
    let d = depends(&v);
    assert!(d.contains(&"table profiles confirmed".to_string()), "{d:?}");
    assert!(!d.iter().any(|x| x.contains("courier_unlink") || x.contains("courier_links")), "{d:?}");
    let shared: Vec<&str> = v["depends_through_shared_state"].as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert!(shared.contains(&"courier_unlink()") && shared.contains(&"table courier_links"), "{shared:?}");
    assert!(!shared.contains(&"table profiles"), "{shared:?}");
    // A change to the store itself does depend on what its actions call.
    let v = run("system", &["--impact", "lib/session.ts:useSession"]);
    assert!(depends(&v).contains(&"courier_unlink() confirmed".to_string()), "{:?}", depends(&v));
}

#[test]
fn a_test_that_mocks_the_change_away_is_not_evidence() {
    // Row renders Field. row.test.ts mocks the field module, so it never runs Field: it is listed apart and left out of
    // the run. form.test.ts mocks only the row, and still runs Field through the form: a real way, confirmed.
    let v = run("system", &["--impact", "lib/field.ts:Field"]);
    assert_eq!(tests(&v), vec!["test/field.test.ts confirmed", "test/form.test.ts confirmed"]);
    let m = &v["verify"]["mocked"];
    assert_eq!(m.as_array().unwrap().len(), 1, "{m}");
    assert_eq!(m[0]["file"], "test/row.test.ts");
    assert_eq!(m[0]["mock"], "lib/field.ts:Field");
    assert_eq!(v["verify"]["run"][0]["command"], "npx vitest run field.test.ts form.test.ts");
}

#[test]
fn a_dynamic_import_of_a_barrel_is_weak_test_evidence() {
    // health.test.ts loads the whole core barrel with `await import()` in a mock factory and uses only its date
    // helper: inferred, ranked after limit.test.ts, which imports LIMIT and checks it.
    let v = run("system", &["--impact", "core/limits.ts:LIMIT"]);
    assert_eq!(tests(&v), vec!["test/limit.test.ts confirmed", "test/health.test.ts inferred"]);
}

/// Runs waterline with `WATERLINE_STATS`: the answer, and whether it read the SQL and linked it in.
fn linked(repo: &std::path::Path, args: &[&str]) -> (Value, bool) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline"))
        .env("WATERLINE_STATS", "1")
        .arg("--repo")
        .arg(repo)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let stats = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stats.contains("system links "), "{stats}");
    (serde_json::from_slice(&out.stdout).unwrap(), stats.contains("system links 1 "))
}

#[test]
fn the_sql_is_read_only_when_the_answer_depends_on_it() {
    let dir = std::env::temp_dir().join(format!("waterline-lazy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture("system"), &dir);
    // A screen that reads a table in its own code.
    std::fs::write(
        dir.join("app/direct.tsx"),
        "import { supabase } from '../lib/supabase';\n\nexport default function Direct() {\n  supabase.from('profiles').select('id');\n  return <p />;\n}\n",
    )
    .unwrap();
    // App-only questions.
    for args in [&["--screen", "/profile"][..], &["--review", "lib/field.ts:Field"], &["--review", "lib/field.ts", "--compact"], &["lib/profile.ts"], &["--surfaces"]] {
        assert!(!linked(&dir, args).1, "{args:?}");
    }
    // Code an edge function runs reaches the screens that invoke the function.
    let (v, l) = linked(&dir, &["supabase/functions/_shared/db.ts:connection"]);
    assert!(l);
    assert!(v["draws"].as_array().unwrap().iter().any(|h| h["url"] == "/settings"), "{v}");
    // A migration reaches the screens that call what it defines.
    let (v, l) = linked(&dir, &["supabase/migrations/20260102000000_status.sql"]);
    assert!(l);
    assert!(v["draws"].as_array().unwrap().iter().any(|h| h["url"] == "/settings"), "{v}");
    // A screen that reads a table names it.
    let (v, l) = linked(&dir, &["--screen", "/direct"]);
    assert!(l);
    assert!(v["screens"][0]["logic"].as_array().unwrap().iter().any(|n| n["name"] == "table profiles"), "{v}");
    // The questions about the whole system.
    for args in [&["--doctor"][..], &["--impact", "lib/field.ts"], &["--screen", "/profile", "--all"]] {
        assert!(linked(&dir, args).1, "{args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_last_run_pattern_that_matches_a_test_wins() {
    let dir = std::env::temp_dir().join(format!("waterline-run-order-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("app/index.tsx", "import { a } from '../src/a';\nexport default function Home() { return a; }\n"),
        ("src/a.ts", "export const a = 1;\n"),
        ("src/a.test.ts", "import { a } from './a';\ntest('a', () => a);\n"),
        ("src/contract/a.test.ts", "import { a } from '../a';\ntest('a', () => a);\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let general = "\"src/**/*.test.ts\" = \"unit {files}\"\n";
    let narrow = "\"src/contract/*.test.ts\" = \"contract {files}\"\n";
    for (rules, want) in [
        ([general, narrow], vec!["contract src/contract/a.test.ts", "unit src/a.test.ts"]),
        ([narrow, general], vec!["unit src/a.test.ts src/contract/a.test.ts"]),
    ] {
        std::fs::write(dir.join("waterline.toml"), format!("[system]\n[system.run]\n{}", rules.concat())).unwrap();
        let (v, code) = run_in(&dir, &["--impact", "src/a.ts"]);
        assert_eq!(code, 0, "{v}");
        let got: Vec<&str> = v["verify"]["run"].as_array().unwrap().iter().map(|r| r["command"].as_str().unwrap()).collect();
        assert_eq!(got, want, "{rules:?}: {v}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_chain_no_platform_runs_whole_is_not_a_hit() {
    // Menu.ios.tsx runs on ios only, detail.web.tsx on web only; Row.tsx, between them, has no platform of its own.
    let dir = std::env::temp_dir().join(format!("waterline-impact-platform-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    let menu = "export function Menu(){return null}";
    let row = "import {Menu} from './Menu'; export function Row(){return <Menu/>}";
    let screen = |name: &str| format!("import {{Row}} from '../Row'; export default function {name}(){{return <Row/>}}");
    for (file, text) in [
        ("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","react-native":"*"}}"#),
        ("waterline.toml", ""),
        ("Menu.tsx", menu),
        ("Menu.ios.tsx", menu),
        ("Row.tsx", row),
        ("app/detail.tsx", "export default function Detail(){return null}"),
        ("app/detail.web.tsx", &screen("Detail")),
        ("app/profile.tsx", &screen("Profile")),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let hits = |target: &str| names(&run_in(&dir, &["--impact", target]).0, "could_break");
    assert_eq!(hits("Menu.ios.tsx:Menu"), vec!["screen /profile confirmed"]);
    // The plain file is what web resolves to, so the web-only screen is a hit there, and for the shared file.
    assert_eq!(hits("Menu.tsx:Menu"), vec!["screen /detail confirmed", "screen /profile confirmed"]);
    assert_eq!(hits("Row.tsx:Row"), vec!["screen /detail confirmed", "screen /profile confirmed"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_call_through_a_function_in_a_hub_is_confirmed() {
    let dir = std::env::temp_dir().join(format!("waterline-hub-calls-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let screen = |import: &str, body: &str| format!("import {{ {import} }} from '../store/history';\nexport default function S() {{ {body} }}\n");
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*","vitest":"*"}}"#.to_string()),
        ("waterline.toml", "hubs = [\"store/\"]\n\n[system]\nmigrations = [\"sql\"]\n".to_string()),
        ("sql/20260101000000_wipe.sql", "create function wipe() returns void language sql as $$ select 1 $$;\n".to_string()),
        (
            "store/history.ts",
            "import { create } from 'zustand';\nimport { db } from '../db';\n\
             function apply(n: number) { return n + 1 }\n\
             export function undo(n: number) { return apply(n) }\n\
             export const later = (n: number) => { const step = () => apply(n); [n].forEach(() => step()) }\n\
             export function useActions() { return { redo: () => apply(1), other: () => 2 } }\n\
             export const useHistory = create(() => ({ count: 0, redo: () => apply(1) }));\n\
             export function useCount() { return useHistory((s) => s.count) }\n\
             export function erase() { return db.rpc('wipe') }\n"
                .to_string(),
        ),
        ("store/index.ts", "export { undo } from './history';\n".to_string()),
        ("db.ts", "export const db = { rpc: (n: string) => n };\n".to_string()),
        ("app/undo.tsx", screen("undo", "return <button onClick={() => undo(1)} />")),
        ("app/barrel.tsx", screen("undo", "return <button onClick={() => undo(1)} />").replace("/history", "")),
        ("app/later.tsx", screen("later", "return <button onClick={() => later(1)} />")),
        ("app/actions.tsx", screen("useActions", "return useActions().other()")),
        ("app/count.tsx", screen("useCount", "return useCount()")),
        ("app/erase.tsx", screen("erase", "return <button onClick={() => erase()} />")),
        ("test/undo.test.ts", "import { undo } from '../store/history';\nit('undoes', () => undo(1));\n".to_string()),
        ("test/count.test.ts", "import { useCount } from '../store/history';\nit('counts', () => useCount());\n".to_string()),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let names = |v: &Value, key: &str| {
        let mut out: Vec<String> = v[key].as_array().unwrap().iter().map(|h| format!("{} {}", h["name"].as_str().unwrap(), h["sure"].as_str().unwrap())).collect();
        out.sort();
        out
    };
    // A function that calls the change on every call leads on. A store's value, and one action of several that a hook
    // returns, do not: their users may use another part.
    let (v, _) = run_in(&dir, &["--impact", "store/history.ts:apply"]);
    assert_eq!(names(&v, "could_break"), ["/barrel confirmed", "/later confirmed", "/undo confirmed"], "{v}");
    assert_eq!(names(&v, "through_shared_state"), ["/actions through shared state", "/count through shared state"], "{v}");
    let tests: Vec<(&str, &str)> = v["verify"]["tests"].as_array().unwrap().iter().map(|t| (t["file"].as_str().unwrap(), t["sure"].as_str().unwrap())).collect();
    assert_eq!(tests, [("test/undo.test.ts", "confirmed"), ("test/count.test.ts", "through shared state")], "{v}");
    // The same for a database call, both ways.
    let (v, _) = run_in(&dir, &["--impact", "db:wipe"]);
    assert_eq!(names(&v, "could_break"), ["/erase confirmed"], "{v}");
    let (v, _) = run_in(&dir, &["--impact", "app/erase.tsx"]);
    assert!(depends(&v).contains(&"wipe() confirmed".to_string()), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_database_test_does_not_run_the_code_of_an_endpoint() {
    let dir = std::env::temp_dir().join(format!("waterline-system-sqltest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture("system"), &dir);
    std::fs::write(
        dir.join("supabase/migrations/20260104000000_remind.sql"),
        "create function public.remind() returns void language plpgsql as $$\nbegin\n  perform net.http_post(url := 'https://api.example.com/functions/v1/push', body := '{}'::jsonb);\nend $$;\n",
    )
    .unwrap();
    std::fs::write(dir.join("supabase/tests/push.sql"), "begin;\nselect public.remind();\nrollback;\n").unwrap();
    // It runs the function, which sends a request to the push endpoint.
    let (v, _) = run_in(&dir, &["--impact", "db:remind"]);
    assert!(tests(&v).iter().any(|t| t.starts_with("supabase/tests/push.sql")), "{v}");
    // The endpoint's code runs somewhere else: a change to it is not what the test checks.
    let (v, _) = run_in(&dir, &["--impact", "supabase/functions/push/index.ts"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!v["could_break"].as_array().unwrap().is_empty(), "{v}");
    assert!(!tests(&v).iter().any(|t| t.contains(".sql")), "{v}");
}
