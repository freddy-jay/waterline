//! `--covers`: which screens and popups a list leaves out.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;

fn app(tag: &str, covers: Value) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-covers-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, text: &str| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write(
        "app/index.tsx",
        "import { useState } from 'react';\nimport { router } from 'expo-router';\nimport { AddSheet } from '../ui/AddSheet';\nexport default function Home() {\n  const [open, setOpen] = useState(false);\n  return <><Button label=\"Add\" onPress={() => setOpen(true)} /><Button label=\"Basket\" onPress={() => router.push('/basket')} /><AddSheet visible={open} /></>;\n}\n",
    );
    write("app/basket.tsx", "export default function Basket() { return <Button onPress={() => Alert.alert('Empty it?')} />; }\n");
    write("app/privacy.tsx", "export default function Privacy() { return null; }\n");
    write("ui/AddSheet.tsx", "import { Sheet } from 'ui-kit';\nexport function AddSheet() { return <Sheet />; }\n");
    write("covers.json", &covers.to_string());
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    dir
}

#[test]
fn lists_what_is_in_neither_list_with_what_opens_it() {
    let dir = app(
        "missing",
        json!({ "covers": [{ "name": "Home", "is": ["screen:/"] }], "skip": [{ "is": "screen:/privacy", "why": "public" }] }),
    );
    let (v, code) = run_in(&dir, &["--covers", "covers.json"]);
    // Without the flag it only reports.
    assert_eq!((code, &v["ok"]), (0, &json!(false)));
    assert_eq!(v["screens"], json!({ "count": 3, "covered": 1, "skipped": 1, "missing": 1 }));
    assert_eq!(v["popups"], json!({ "count": 2, "covered": 0, "skipped": 0, "missing": 2 }));
    let missing: Vec<(&str, &Value)> =
        v["missing"].as_array().unwrap().iter().map(|m| (m["id"].as_str().unwrap(), &m["opened_from"])).collect();
    assert_eq!(
        missing,
        [
            ("screen:/basket", &json!(["screen:/"])),
            ("sheet:AddSheet", &json!(["screen:/"])),
            ("alert:Basket/Empty it?", &json!(["screen:/basket"])),
        ]
    );
    assert_eq!(v["skipped"], json!([{ "id": "screen:/privacy", "why": "public" }]));
    assert_eq!(run_in(&dir, &["--covers", "covers.json", "--fail-uncovered"]).1, 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_complete_list_passes_and_an_alias_counts() {
    let dir = app(
        "whole",
        json!({ "covers": [
            { "name": "Home", "is": ["screen:/", "sheet:AddSheet"] },
            { "name": "Basket", "is": ["screen:/basket", "alert:Basket"] },
        ], "skip": [{ "is": ["screen:/privacy"], "why": "public" }] }),
    );
    let (v, code) = run_in(&dir, &["--covers", "covers.json", "--fail-uncovered"]);
    assert_eq!((code, &v["ok"], &v["missing"], &v["problems"]), (0, &json!(true), &json!([]), &json!([])));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_entry_that_names_nothing_or_is_also_skipped_is_a_problem() {
    let dir = app(
        "stale",
        json!({ "covers": [
            { "name": "All", "is": ["screen:/", "screen:/basket", "screen:/privacy", "sheet:AddSheet", "alert:Basket"] },
            { "name": "Old", "is": "sheet:GoneSheet" },
        ], "skip": [{ "is": "screen:/privacy", "why": "public" }] }),
    );
    let (v, code) = run_in(&dir, &["--covers", "covers.json", "--fail-uncovered"]);
    assert_eq!((code, &v["missing"]), (2, &json!([])));
    assert_eq!(
        v["problems"],
        json!([
            { "entry": "Old", "id": "sheet:GoneSheet", "problem": "names no screen or popup" },
            { "entry": "skip", "id": "screen:/privacy", "problem": "is also covered by All" },
        ])
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
