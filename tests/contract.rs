//! The JSON contract: the keys every machine-readable output carries. A change here is a change to the schema.

mod common;
use common::{fixture, run_in};
use serde_json::Value;

fn keys(v: &Value) -> Vec<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

fn out(args: &[&str]) -> Value {
    run_in(&fixture("expo"), args).0
}

const HEAD: [&str; 3] = ["schema", "waterline", "build"];

fn starts_with_head(v: &Value) {
    assert_eq!(&keys(v)[..3], HEAD, "{v}");
    assert_eq!(v["schema"], 1);
}

#[test]
fn impact() {
    let v = out(&["src/lib/track.ts"]);
    starts_with_head(&v);
    assert_eq!(
        &keys(&v)[3..],
        ["graph", "changed", "draws", "layouts_draw", "layouts_run", "data", "types", "opened_from", "unresolved", "skipped", "notes"]
    );
    let hit = &v["draws"][0];
    for k in ["url", "platform", "timing", "chain"] {
        assert!(hit.get(k).is_some(), "draws[] has {k}: {hit}");
    }
    let l = &out(&["src/components/ui/Header.tsx"])["layouts_draw"][0];
    for k in ["file", "tier", "wraps", "platform", "timing", "chain"] {
        assert!(l.get(k).is_some(), "layouts_draw[] has {k}: {l}");
    }
}

#[test]
fn review_and_compact() {
    let v = out(&["--review", "src/lib/track.ts"]);
    starts_with_head(&v);
    for k in ["changed", "verify", "uncovered", "skipped"] {
        assert!(v.get(k).is_some(), "review has {k}");
    }
    for p in ["ios", "android", "web"] {
        assert!(v["verify"][p].is_array(), "verify.{p}");
    }
    assert!(v["verify_same"].is_boolean());
    let c = out(&["--review", "src/lib/track.ts", "--compact"]);
    starts_with_head(&c);
    assert!(c["verify_same"].is_boolean());
    assert!(c["changed"][0]["id"].is_string());
}

#[test]
fn screen_top_doctor() {
    for args in [&["--screen", "/about"][..], &["--top"], &["--doctor"]] {
        starts_with_head(&out(args));
    }
}

#[test]
fn errors() {
    let (v, code) = run_in(&fixture("expo"), &["src/nope.ts"]);
    assert_eq!(code, 1);
    starts_with_head(&v);
    assert!(v["error"].is_string());
}

/// Every key waterline prints is named in docs/json.md, so the doc cannot fall behind.
#[test]
fn every_key_is_documented() {
    let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/json.md")).unwrap();
    // Maps keyed by data, not by the schema.
    const DATA_KEYS: [&str; 3] = ["aliases", "packages", "lines"];
    fn walk<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
        match v {
            Value::Object(m) => {
                for (k, x) in m {
                    out.push(k);
                    if !DATA_KEYS.contains(&k.as_str()) {
                        walk(x, out);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let map = std::env::temp_dir().join(format!("waterline-contract-{}.toml", std::process::id()));
    std::fs::write(&map, "[features]\nshared = [\"src/components/ui/\"]\nabout = [\"src/screens/\"]\ntools = [\"src/lib/track.ts\"]\n[features.entry]\nshared = [\"src/components/ui/index.ts\"]\n").unwrap();
    let refresh = std::env::temp_dir().join(format!("waterline-contract-refresh-{}.toml", std::process::id()));
    std::fs::write(&refresh, "[[refresh]]\nname = \"Guide\"\nparts = [\"site/guide.html\"]\nmade_by = \"e2e/guide.spec.ts\"\nuses = [\"src/components/ui/Header.tsx\", \"src/gone.ts\"]\n").unwrap();
    let runs: [&[&str]; 15] = [
        &["--conflicts", "--diff", "HEAD", "--set", "a=src/components/ui/Button.tsx:Button", "--set", "b=src/components/ui/Button.tsx:Button", "--set", "c=src/screens/About.tsx:About"],
        &["--conflicts"],
        &["--config", map.to_str().unwrap(), "--architecture", "--all"],
        &["--config", map.to_str().unwrap(), "--architecture", "--diff", "HEAD"],
        &["--config", map.to_str().unwrap(), "--architecture", "--within", "src/components"],
        &["src/components/ui/Header.tsx"],
        &["--review", "src/lib/actions.ts", "src/components/WebHost.tsx", "src/components/Sheet.ios.tsx", "--all"],
        &["--review", "src/lib/actions.ts", "src/components/WebHost.tsx", "src/components/Sheet.ios.tsx", "--compact"],
        &["--screen", "/about", "--all"],
        &["--top"],
        &["--top", "--by-declaration"],
        &["--doctor"],
        &["src/nope.ts"],
        &["--review", "src/lib/format.ts:format", "--compact"],
        &["--config", refresh.to_str().unwrap(), "--review", "src/components/ui/Header.tsx"],
    ];
    let mut missing = std::collections::BTreeSet::new();
    let system = run_in(&fixture("system"), &["--impact", "lib/role.tsx:Role", "entry:courier-webhook", "--compact"]).0;
    let shop = run_in(&fixture("shop"), &["--config", fixture("shop").join("verify.toml").to_str().unwrap(), "--scenarios", "components/CartLine.tsx"]).0;
    let plan = run_in(&fixture("tests"), &["--test-plan", "src/components/ui/Card.tsx", "src/components/ui/Button.tsx"]).0;
    let sql = run_in(&fixture("system"), &["--test-plan", "lib/store.ts"]).0;
    for v in runs.into_iter().map(out).chain([shop, system, plan, sql]) {
        let mut keys = Vec::new();
        walk(&v, &mut keys);
        missing.extend(keys.into_iter().filter(|k| !doc.contains(&format!("`{k}`")) && !doc.contains(&format!("`{k}[]`"))).map(String::from));
    }
    assert!(missing.is_empty(), "keys not in docs/json.md: {missing:?}");
}

#[test]
fn data() {
    let run = |args: &[&str]| run_in(&fixture("system"), args).0;
    let v = run(&["--data"]);
    starts_with_head(&v);
    assert_eq!(keys(&v["list"][0]), ["kind", "name", "id", "saved_by", "read_by", "inside_database", "on_device"]);
    let v = run(&["--data", "courier_links"]);
    starts_with_head(&v);
    let d = &v["data"][0];
    assert_eq!(keys(d), ["kind", "name", "id", "line", "saved_by", "read_by", "on_device", "unread"]);
    let saver = &d["saved_by"][1];
    assert_eq!(keys(saver), ["id", "line", "does", "lists", "keys", "started_by"]);
    assert_eq!(keys(&saver["started_by"][0]), ["kind", "id", "line", "element", "prop", "label", "key", "entry", "screens", "layouts"]);
    assert_eq!(keys(&d["read_by"][0]), ["id", "line", "keys", "live", "screens", "later", "layouts", "entries"]);
}

#[test]
fn rust() {
    let v = run_in(&fixture("rust"), &["pricing::total"]).0;
    starts_with_head(&v);
    assert_eq!(&keys(&v)[3..], ["rust", "changed", "users", "unsure", "parse_errors"]);
    assert_eq!(keys(&v["rust"]), ["packages", "files", "declarations", "ms"]);
    assert_eq!(keys(&v["changed"][0]), ["id", "path", "kind", "line", "package"]);
    assert_eq!(keys(&v["users"][0]), ["id", "path", "kind", "line", "package", "test", "distance", "sure", "chain"]);
    let v = run_in(&fixture("rust"), &["--review", "pricing::total"]).0;
    starts_with_head(&v);
    assert_eq!(&keys(&v)[3..], ["base", "merge_base", "rust"]);
    assert_eq!(keys(&v["rust"]), ["changed", "removed", "no_code_change", "other_files", "data_files", "reaches", "write_again", "tests", "usual_check", "builds_skipped", "parse_errors", "ms"]);
    assert_eq!(keys(&v["rust"]["builds_skipped"][0]), ["command", "package", "note", "holds"]);
    assert_eq!(keys(&v["rust"]["builds_skipped"][0]["holds"][0]), ["id", "line", "chain"]);
    let t = &v["rust"]["tests"];
    assert_eq!(keys(t), ["total", "recorded", "start_with", "run", "untested"]);
    assert_eq!(keys(&t["run"][0]), ["command", "tests"]);
    assert_eq!(keys(&t["run"][0]["tests"][0]), ["id", "name", "how", "sure", "ignored", "ran", "chain"]);
    let v = run_in(&fixture("rust-server"), &["--review", "src/prices.rs:with_tax"]).0;
    let r = &v["rust"]["reaches"];
    assert_eq!(keys(r), ["commands", "endpoints", "public", "files", "tables"]);
    assert_eq!(keys(&r["commands"][0]), ["id", "line", "sure", "chain", "command"]);
    assert_eq!(keys(&r["endpoints"][0]), ["id", "line", "sure", "chain", "endpoint"]);
    assert_eq!(keys(&r["public"][0]), ["id", "line", "sure", "chain", "name"]);
    assert_eq!(keys(&r["tables"][0]), ["table", "sure", "saved_by", "read_by", "read_by_tests"]);
    assert_eq!(keys(&r["tables"][0]["read_by"][0]), ["id", "line"]);
}
