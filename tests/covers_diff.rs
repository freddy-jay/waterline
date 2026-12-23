//! `--covers FILE --diff BASE`: the changed screens and popups that no entry opens.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(dir: &Path, f: &str, text: &str) {
    let p = dir.join(f);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn edit(dir: &Path, f: &str, from: &str, to: &str) {
    let old = std::fs::read_to_string(dir.join(f)).unwrap();
    assert!(old.contains(from), "{f}: {from}");
    write(dir, f, &old.replace(from, to));
}

/// A shop of five screens. `/orders` opens two sheets and an alert, which all draw a `Line`; the sheets share a `Note`.
fn shop(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-covers-diff-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let w = |f: &str, text: &str| write(&dir, f, text);
    w("package.json", r#"{"dependencies":{"expo-router":"1.0.0","react-native":"1.0.0"}}"#);
    w("waterline.toml", "hubs = [\"src/state\"]\n\n[translations]\ndictionaries = [\"src/locales/*.json\"]\nfunctions = [\"t\"]\n");
    for (url, ui) in [("index", ""), ("about", ""), ("help", "<Badge />"), ("cart", "<Badge />")] {
        w(&format!("src/app/{url}.tsx"), &format!("import {{ Badge }} from '../ui/Badge';\nexport default function {}Page() {{ return <><Text>{url}</Text>{ui}</>; }}\n", url.to_uppercase()));
    }
    w(
        "src/app/orders.tsx",
        "import { useState } from 'react';\nimport { Badge } from '../ui/Badge';\nimport { Line } from '../ui/Line';\nimport { RefundSheet } from '../ui/RefundSheet';\nimport { ReceiptSheet } from '../ui/ReceiptSheet';\nimport { useBag } from '../state/bag';\nexport default function Orders() {\n  const [refund, setRefund] = useState(false);\n  const [receipt, setReceipt] = useState(false);\n  useBag();\n  return <><Badge /><Line />\n    <Button title=\"Refund\" onPress={() => setRefund(true)} />\n    <Button title=\"Receipt\" onPress={() => setReceipt(true)} />\n    <Button title=\"Drop\" onPress={() => Alert.alert('Drop it?')} />\n    <RefundSheet visible={refund} /><ReceiptSheet visible={receipt} /></>;\n}\n",
    );
    for (name, more) in [("Refund", "<Text>{t('refund.why')}</Text>"), ("Receipt", "")] {
        w(
            &format!("src/ui/{name}Sheet.tsx"),
            &format!("import {{ Sheet }} from 'ui-kit';\nimport {{ Line }} from './Line';\nimport {{ Note }} from './Note';\nimport {{ t }} from '../lib/i18n';\nexport function {name}Sheet({{ visible }}) {{ return <Sheet visible={{visible}}><Text>{name}</Text><Line /><Note />{more}</Sheet>; }}\n"),
        );
    }
    for name in ["Badge", "Line", "Note"] {
        w(&format!("src/ui/{name}.tsx"), &format!("export function {name}() {{ return <Text>{name} one</Text>; }}\n"));
    }
    w("src/state/bag.ts", "import { create } from 'zustand';\nimport { sync } from '../lib/sync';\nexport const useBag = create(() => ({ sync }));\n");
    w("src/lib/sync.ts", "export function sync() { return 1; }\n");
    w("src/lib/i18n.ts", "import en from '../locales/en.json';\nexport function t(k: string) { return en[k]; }\n");
    w("src/locales/en.json", "{\n  \"refund.why\": \"Why?\"\n}\n");
    w(
        "covers.json",
        &json!({
            "covers": [
                { "name": "Buy tea", "is": "screen:/cart" },
                { "name": "Print a receipt", "is": ["screen:/orders", "sheet:ReceiptSheet"] },
                { "name": "Old", "is": "sheet:GoneSheet" },
            ],
            "skip": [{ "is": "screen:/about", "why": "text only" }],
        })
        .to_string(),
    );
    let set = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"];
    for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["commit", "-qm", "base"]] {
        assert!(Command::new("git").args(set).args(args).current_dir(&dir).output().unwrap().status.success());
    }
    dir
}

fn covers(dir: &Path) -> (Value, i32) {
    run_in(dir, &["--covers", "covers.json", "--diff", "main", "--fail-uncovered"])
}

/// The changed ids, each with the names of what changed.
fn changed(v: &Value) -> Vec<(String, Value)> {
    v["changed"].as_array().unwrap().iter().map(|c| (c["id"].as_str().unwrap().to_string(), c["changes"].clone())).collect()
}

#[test]
fn a_change_in_a_popup_counts_for_the_popup() {
    let dir = shop("popup");
    // Nothing changed: an incomplete list, and an entry that names nothing, do not fail.
    let (v, code) = covers(&dir);
    assert_eq!((code, &v["ok"], &v["changed"]), (0, &json!(true), &json!([])));
    assert_eq!(v["problems"][0]["entry"], "Old");

    edit(&dir, "src/ui/RefundSheet.tsx", "<Text>Refund<", "<Text>Money back<");
    let (v, code) = covers(&dir);
    assert_eq!((code, &v["missing"]), (2, &json!(["sheet:RefundSheet"])));
    assert_eq!(changed(&v), [("sheet:RefundSheet".into(), json!(["RefundSheet"]))]);
    assert_eq!(v["changed"][0]["opened_from"], json!(["screen:/orders"]));
    assert_eq!((&v["again"], &v["same_screen"]), (&json!([]), &json!([{ "entry": "Print a receipt", "screens": ["screen:/orders"] }])));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_change_the_screen_draws_too_counts_for_the_screen() {
    let dir = shop("screen");
    edit(&dir, "src/ui/Line.tsx", "Line one", "Line two");
    let (v, code) = covers(&dir);
    assert_eq!((code, changed(&v)), (0, vec![("screen:/orders".into(), json!(["Line"]))]));
    assert_eq!((&v["again"], &v["same_screen"]), (&json!([{ "entry": "Print a receipt", "through": ["screen:/orders"] }]), &json!([])));
    // Both sheets draw it, and no screen does.
    edit(&dir, "src/ui/Line.tsx", "Line two", "Line one");
    edit(&dir, "src/ui/Note.tsx", "Note one", "Note two");
    let (v, code) = covers(&dir);
    assert_eq!((code, changed(&v)), (2, vec![("sheet:ReceiptSheet".into(), json!(["Note"])), ("sheet:RefundSheet".into(), json!(["Note"]))]));
    assert_eq!(v["again"], json!([{ "entry": "Print a receipt", "through": ["sheet:ReceiptSheet"] }]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_wide_change_is_one_line_and_a_skipped_one_is_named() {
    let dir = shop("wide");
    edit(&dir, "src/ui/Badge.tsx", "Badge one", "Badge two");
    edit(&dir, "src/app/about.tsx", ">about<", ">about us<");
    edit(&dir, "src/lib/sync.ts", "return 1", "return 2");
    let (v, code) = covers(&dir);
    assert_eq!((code, changed(&v)), (0, vec![("screen:/about".into(), json!(["ABOUTPage"]))]));
    assert_eq!(v["changed"][0]["skipped"], "text only");
    assert_eq!((&v["broad"], &v["screen_count"]), (&json!([{ "name": "Badge", "file": "src/ui/Badge.tsx", "screens": 3 }]), &json!(5)));
    assert_eq!(v["not_checked"]["behind"], json!(["sync"]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_alert_and_a_text_count_where_they_show() {
    let dir = shop("alert");
    edit(&dir, "src/app/orders.tsx", "Drop it?", "Drop the order?");
    let (v, code) = covers(&dir);
    assert_eq!((code, &v["missing"]), (2, &json!(["alert:Orders/Drop the order?"])));
    edit(&dir, "src/app/orders.tsx", "Drop the order?", "Drop it?");
    edit(&dir, "src/locales/en.json", "Why?", "Tell us why");
    assert_eq!(changed(&covers(&dir).0), [("sheet:RefundSheet".into(), json!(["refund.why"]))]);
    std::fs::remove_dir_all(&dir).unwrap();
}
