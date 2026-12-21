//! `--impact` with no waterline.toml: the server code is found by its layout. The fixture is a bookshop: a Next.js app,
//! a Supabase project, two Cloudflare Workers (one built by a tool) and a Netlify function in one workspace.

mod common;

use std::path::{Path, PathBuf};

use common::{copy_dir, fixture, run, run_in};
use serde_json::Value;

fn names(v: &Value) -> Vec<String> {
    v["could_break"].as_array().unwrap_or_else(|| panic!("{v}")).iter().map(|h| format!("{} {} {}", h["kind"].as_str().unwrap(), h["name"].as_str().unwrap(), h["sure"].as_str().unwrap())).collect()
}

/// A copy of a part of the fixture that a test may change.
fn copy(tag: &str, part: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-detect-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture("detect").join(part), &dir.join(part));
    dir
}

fn commit(dir: &Path) {
    let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(dir).output().unwrap().status.success(), "git {args:?}");
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "base"]);
}

fn config(dir: &Path, text: &str) {
    std::fs::write(dir.join("waterline.toml"), text).unwrap();
}

#[test]
fn doctor_says_what_was_detected() {
    let v = run("detect", &["--doctor"]);
    let s = &v["system"];
    assert_eq!(s["detected"], serde_json::json!(["supabase", "netlify/functions", "workers/feed/wrangler.jsonc"]));
    assert_eq!(s["entries"], serde_json::json!({ "endpoint": 3, "webhook": 1, "worker": 1 }));
    assert_eq!((&s["migrations"], &s["sql_tests"]), (&serde_json::json!(1), &serde_json::json!(1)));
}

#[test]
fn a_database_change_reaches_the_app_and_the_functions() {
    let v = run("detect", &["--impact", "db:table books"]);
    assert_eq!(names(&v), ["screen /books confirmed"]);
    let v = run("detect", &["--impact", "db:mark_paid"]);
    assert_eq!(names(&v), ["webhook payments-webhook confirmed"]);
    assert_eq!(v["verify"]["tests"][0]["file"], "supabase/tests/orders.sql");
}

#[test]
fn an_edge_function_is_an_entry_point() {
    let v = run("detect", &["--impact", "entry:checkout"]);
    assert_eq!(names(&v), ["screen /checkout confirmed", "endpoint checkout confirmed"]);
    // Named by its directory, though config.toml points at another file than index.ts.
    let v = run("detect", &["--impact", "supabase/functions/refund/main.ts"]);
    assert_eq!(names(&v), ["endpoint refund confirmed"]);
}

#[test]
fn a_worker_is_reached_through_a_workspace_package_the_app_does_not_use() {
    let v = run("detect", &["--impact", "packages/prices/src/index.ts:withTax"]);
    assert_eq!(names(&v), ["worker bookshop-feed confirmed"]);
    assert!(v["could_break"][0]["who"].as_str().unwrap().contains("0 3 * * *"), "{v}");
}

#[test]
fn a_system_table_replaces_detection() {
    let dir = copy("explicit", "");
    // Empty: no server code at all.
    config(&dir, "[system]\n");
    let v = run_in(&dir, &["--doctor"]).0;
    assert_eq!((&v["system"]["detected"], &v["system"]["entries"]), (&serde_json::json!([]), &serde_json::json!({})));
    assert_eq!(v["config"]["sources"], serde_json::json!(["apps/web"]));
    // Written: that and nothing else.
    config(&dir, "[system]\nmigrations = [\"supabase/migrations\"]\n");
    let v = run_in(&dir, &["--impact", "db:mark_paid"]).0;
    assert!(names(&v).is_empty(), "{v}");
    // Another table leaves detection on, and its `sources` gain the server code.
    config(&dir, "sources = [\"apps/web\"]\n");
    let v = run_in(&dir, &["--impact", "db:mark_paid"]).0;
    assert_eq!(names(&v), ["webhook payments-webhook confirmed"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_migration_in_the_diff_is_read() {
    let dir = copy("diff", "");
    commit(&dir);
    std::fs::write(dir.join("supabase/migrations/20260102000000_isbn.sql"), "alter table public.books add column isbn text;\n").unwrap();
    let v = run_in(&dir, &["--impact", "--diff", "main"]).0;
    assert_eq!(v["changed"][0]["file"], "supabase/migrations/20260102000000_isbn.sql");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_repo_with_no_screens_still_answers() {
    let dir = copy("server", "supabase");
    let (v, code) = run_in(&dir, &["--impact", "db:mark_paid"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(names(&v), ["webhook payments-webhook confirmed"]);
    commit(&dir);
    std::fs::write(dir.join("supabase/functions/_shared/orders.ts"), "export async function markPaid(db: any) {\n  return db.rpc(\"mark_paid\", {});\n}\n").unwrap();
    let (v, code) = run_in(&dir, &["--impact", "--diff", "main"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(names(&v), ["webhook payments-webhook confirmed"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn other_queries_do_not_look() {
    // No server file in the graph: a change to one is outside what a screen query reads.
    let v = run("detect", &["apps/web/lib/books.ts"]);
    let files = v["graph"]["files"].as_u64().unwrap();
    assert_eq!(files, 5, "{}", v["graph"]);
}
