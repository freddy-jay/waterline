//! `waterline watch`: a small Node program with a server of its own, and what is said about the requests it sends.

mod common;

use std::process::{Command, Output};

use common::*;
use serde_json::{Value, json};

fn watch(args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"));
    c.arg("watch").args(args).arg("--repo").arg(fixture("watch")).args(["--", "node", "run.js"]).current_dir(fixture("watch"));
    c.output().unwrap()
}

/// `GET /user: loadUser < openPage`, with the numbers named.
fn rows(v: &Value, list: &str, numbers: &[&str]) -> Vec<(String, Vec<Value>)> {
    let row = |r: &Value| {
        let code: Vec<&str> = r["code"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
        (format!("{} {}: {}", r["method"].as_str().unwrap(), r["path"].as_str().unwrap(), code.join(" < ")), numbers.iter().map(|n| r[*n].clone()).collect())
    };
    let mut rows: Vec<_> = v["requests"][list].as_array().unwrap().iter().map(row).collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

#[test]
fn needless_requests_are_listed_with_their_code() {
    let out = watch(&["--json"]);
    assert_eq!(out.status.code(), Some(3), "it exits as the command does");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("the command prints this"));
    assert_eq!((&v["exit"], &v["requests"]["total"], &v["requests"]["by_tests"]), (&json!(3), &json!(17), &json!(2)));
    // Not `get`, which all of them ask through.
    // Not `/name`, which is read again after a save, nor `/setup`, which a test asks for.
    assert_eq!(rows(&v, "again", &["times", "together"]), [
        ("GET /plain:  < plain < ".to_string(), vec![json!(1), json!(0)]),
        ("GET /user: loadUser < openPage < ".to_string(), vec![json!(1), json!(1)]),
        ("POST /rpc/get_total: total < ".to_string(), vec![json!(1), json!(0)]),
    ]);
    assert_eq!(rows(&v, "loops", &["most", "runs", "one_by_one"]), [("GET /orders/:id: loadOrder < loadAll < ".to_string(), vec![json!(6), json!(1), json!(true)])]);
}

#[test]
fn the_text_names_no_value() {
    let out = watch(&[]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with("the command prints this\n"), "{text}");
    assert!(text.contains("GET /user?token\n") && text.contains("from loadAll  src/orders.js:10"), "{text}");
    assert!(!text.contains("secret"), "{text}");
}

#[test]
fn needless_redraws_are_listed_with_their_cause() {
    let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"));
    c.args(["watch", "--json", "--repo"]).arg(fixture("watch")).args(["--", "node", "redraws.js"]).current_dir(fixture("watch"));
    let out = c.output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    let list = json!({ "name": "List", "file": "src/List.js", "line": 2 });
    let row = json!({ "name": "Row", "code": { "name": "Row", "file": "src/List.js", "line": 3 }, "times": 29, "idle": 29, "new_props": ["style"] });
    assert_eq!(v["redraws"], json!({
        "drew": 63,
        "idle": 60,
        "nothing_changed": [{
            "name": "List", "code": list, "times": 1, "drew": 31, "idle": 31, "most": 31, "ms": 0.0, "compiled": false,
            "why": { "what": "state", "fields": [], "equal": true },
        }],
        "much_for_little": [{
            "name": "List", "code": list, "times": 1, "drew": 31, "idle": 29, "most": 31, "ms": 0.0, "compiled": false,
            "why": { "what": "state", "fields": ["picked"], "equal": false }, "along": row,
        }],
        "compiler": { "state": "not_compiled", "compiled": 0, "components": 2, "used_in": "app.json" },
    }));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("private"));
}

#[test]
fn the_migrations_tell_which_functions_only_read() {
    let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"));
    c.args(["watch", "--json", "--repo"]).arg(fixture("watch")).args(["--", "node", "database.js"]).current_dir(fixture("watch"));
    let out = c.output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(rows(&v, "again", &["times"]), [("POST /rest/v1/rpc/order_total: ".to_string(), vec![json!(1)])]);
    assert_eq!((&v["requests"]["total"], &v["requests"]["unclear"], &v["notes"]), (&json!(7), &json!(1), &json!([])));
}

#[test]
fn strict_mode_is_named() {
    let script = "const hook = globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__;
        const id = hook.inject({ bundleType: +process.argv[1] });
        const top = { tag: 3, mode: 1, child: { tag: 8, mode: 25, child: null, alternate: null }, alternate: null };
        for (let i = 0; i < 2; i++) hook.onCommitFiberRoot(id, { current: top });";
    let notes = |build: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"));
        c.args(["watch", "--json", "--repo"]).arg(fixture("watch")).args(["--", "node", "-e", script, build]);
        let v: Value = serde_json::from_slice(&c.output().unwrap().stdout).unwrap();
        v["notes"].clone()
    };
    assert_eq!(notes("1"), json!(["strict_mode"]));
    // A release build does nothing twice.
    assert_eq!(notes("0"), json!(["release"]));
}

#[test]
fn a_run_from_another_directory_finds_the_repo() {
    let repo = git_repo("watch", "watch-outside");
    let elsewhere = std::env::temp_dir().join(format!("waterline-elsewhere-{}", std::process::id()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    let run = |args: &[&str], script: &str| -> Value {
        let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"));
        c.args(["watch", "--json"]).args(args).args(["--", "sh", "-c", script]).arg(&repo).current_dir(&elsewhere);
        serde_json::from_slice(&c.output().unwrap().stdout).unwrap()
    };
    let inside = run(&[], "cd \"$0\" && node redraws.js");
    let above = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .args(["watch", "--json", "--", "sh", "-c", "cd \"$0\" && node redraws.js"]).arg(&repo).current_dir(std::env::temp_dir()).output().unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&above.stdout).unwrap()["redraws"], inside["redraws"]);
    assert_eq!(inside["redraws"]["nothing_changed"][0]["code"]["file"], "src/List.js");
    // The app is compiled and what ran was not: said in the notes too, for whoever reads only a part.
    assert_eq!(inside["notes"], json!(["not_compiled"]));
    // Nothing leads to the repo: said, not left out quietly.
    let outside = run(&[], "node \"$0/redraws.js\"");
    assert_eq!((&outside["redraws"]["nothing_changed"][0]["code"], &outside["notes"]), (&Value::Null, &json!(["no_code"])));
    let named = run(&["--repo", repo.to_str().unwrap()], "node \"$0/redraws.js\"");
    assert_eq!(named["redraws"], inside["redraws"]);
    std::fs::remove_dir_all(&repo).unwrap();
    std::fs::remove_dir_all(&elsewhere).unwrap();
}

#[test]
fn two_versions_are_compared() {
    let saved = std::env::temp_dir().join(format!("waterline-watch-saved-{}.json", std::process::id()));
    let run = |args: &[&str], updates: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"));
        c.args(["watch", "--times", "3"]).args(args).arg(&saved).arg("--repo").arg(fixture("watch"));
        c.args(["--", "node", "redraws.js"]).current_dir(fixture("watch")).env("UPDATES", updates).output().unwrap()
    };
    assert!(String::from_utf8_lossy(&run(&["--save"], "2").stdout).contains("Saved 3 runs to"));
    let compared = |updates: &str| -> Value { serde_json::from_slice::<Value>(&run(&["--json", "--against"], updates).stdout).unwrap()["compared"].clone() };
    let v = compared("3");
    let list = json!({ "name": "List", "file": "src/List.js", "line": 2 });
    assert_eq!(v["worse"], json!([{ "what": "idle", "name": "List", "code": list, "before": [91.0, 91.0, 91.0], "after": [122.0, 122.0, 122.0], "reached": null }]));
    assert_eq!((&v["better"], &v["runs_before"], &v["same_command"]), (&json!([]), &json!(3), &json!(true)));
    let v = compared("2");
    assert_eq!((&v["worse"], &v["better"]), (&json!([]), &json!([])));
    assert_eq!(compared("1")["better"][0]["name"], "List");
    let text = run(&["--against"], "3");
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("List  src/List.js:2\n    components drawn for nothing: 91 before, 122 now\n"), "{text}");
    std::fs::remove_file(&saved).unwrap();
}

#[test]
fn what_the_change_does_not_reach_is_marked() {
    let repo = git_repo("watch", "watch-reach");
    let saved = std::env::temp_dir().join(format!("waterline-watch-reach-{}.json", std::process::id()));
    let run = |args: &[&str], updates: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"));
        c.args(["watch", "--times", "3", "--json"]).args(args).args(["--", "node", "redraws.js"]).current_dir(&repo).env("UPDATES", updates);
        let out = c.output().unwrap();
        serde_json::from_slice::<Value>(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)))
    };
    let saved = saved.to_str().unwrap();
    run(&["--save", saved], "2");
    let reached = |args: &[&str]| run(&[&["--against", saved], args].concat(), "3")["compared"]["worse"][0]["reached"].clone();
    let edit = |file: &str, from: &str, to: &str| {
        let text = std::fs::read_to_string(repo.join(file)).unwrap();
        assert!(text.contains(from), "{text}");
        std::fs::write(repo.join(file), text.replacen(from, to, 1)).unwrap();
    };
    // No code changed: another build, whose change is not here.
    assert_eq!(reached(&[]), Value::Null);
    edit("src/orders.js", "loadAll", "loadEach");
    assert_eq!(reached(&[]), json!(false));
    edit("src/List.js", "List() {}", "List() { return 1; }");
    assert_eq!(reached(&["--since", "HEAD"]), json!(true));
    std::fs::remove_dir_all(&repo).unwrap();
    std::fs::remove_file(saved).unwrap();
}

#[test]
fn batches_are_not_one_request_for_each_item() {
    // Five batches of ten ids, in the address or in the body, or one id at a time next to a list that stays the same.
    let script = "const server = require('node:http').createServer((_, a) => a.end('{}'));
        server.listen(0, '127.0.0.1', async () => {
          const base = `http://127.0.0.1:${server.address().port}/lines`;
          for (let i = 0; i < 5; i++) {
            const ids = Array.from({ length: 10 }, (_, n) => i * 10 + n);
            if (process.argv[1] === 'address') await fetch(`${base}?id=in.(${ids})`);
            if (process.argv[1] === 'body') await fetch(base, { method: 'POST', body: JSON.stringify({ ids }) });
            if (process.argv[1] === 'one') await fetch(`${base}?columns=a,b,c,d,e,f&id=${i}`);
          }
          server.close();
        });";
    let loops = |how: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"));
        c.args(["watch", "--json", "--repo"]).arg(fixture("watch")).args(["--", "node", "-e", script, how]);
        let v: Value = serde_json::from_slice(&c.output().unwrap().stdout).unwrap();
        assert_eq!(v["requests"]["total"], 5);
        v["requests"]["loops"].as_array().unwrap().len()
    };
    assert_eq!((loops("address"), loops("body"), loops("one")), (0, 0, 1));
}
