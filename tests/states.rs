//! `--review` on a screen that draws two changes in branches that never render together (#50).

mod common;
use common::{fixture, run};
use serde_json::{Value, json};
use std::process::Command;

fn review(args: &[&str]) -> Value {
    let mut a = vec!["--review"];
    a.extend_from_slice(args);
    run("states", &a)
}

fn text(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .arg("--repo")
        .arg(fixture("states"))
        .arg("--review")
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

const TABLE: &str = "src/components/TableField.tsx:TableField";
const COMPACT: &str = "src/components/CompactField.tsx:CompactField";

#[test]
fn early_return_splits_the_screen_into_two_states() {
    let v = review(&[TABLE, COMPACT]);
    for p in ["ios", "android", "web"] {
        let picks = v["verify"][p].as_array().unwrap();
        assert_eq!(picks.len(), 1, "{p}: {picks:?}");
        assert_eq!(picks[0]["screen"]["url"], "/");
        assert_eq!(
            picks[0]["states"],
            json!([{
                "test": "wide",
                "line": 8,
                "when_true": [{ "id": TABLE, "line": 12 }],
                "otherwise": [{ "id": COMPACT, "line": 19 }],
                "site": { "id": "src/app/index.tsx:Home", "file": "src/app/index.tsx" },
            }])
        );
    }
    let t = text(&[TABLE, COMPACT]);
    assert!(t.contains("some in more than one state"), "{t}");
    assert!(t.contains("2 states: TableField (src/app/index.tsx:12) when wide (src/app/index.tsx:8); CompactField (src/app/index.tsx:19) otherwise"), "{t}");
}

#[test]
fn negated_and_keeps_declarations_of_one_file_apart() {
    let v = review(&["src/components/Badge.tsx:Badge", "src/components/Badge.tsx:Chip"]);
    // Same file, same screens: without the split they would share a row.
    assert_eq!(v["changed"].as_array().unwrap().len(), 2);
    let s = &v["verify"]["web"][0]["states"][0];
    assert_eq!(s["test"], "wide");
    assert_eq!(s["when_true"][0]["id"], "src/components/Badge.tsx:Badge");
    assert_eq!(s["otherwise"][0]["id"], "src/components/Badge.tsx:Chip");
}

#[test]
fn split_below_the_route_is_found() {
    let v = review(&["src/components/Panes.tsx:RowA", "src/components/Panes.tsx:RowB"]);
    let s = &v["verify"]["ios"][0]["states"][0];
    assert_eq!(s["site"]["id"], "src/components/Editor.tsx:Editor");
    assert_eq!(s["when_true"][0]["id"], "src/components/Panes.tsx:RowA");
}

#[test]
fn one_state_that_draws_both_is_not_split() {
    // WidePane is also drawn outside the branch.
    let v = review(&["src/components/Panes.tsx:WidePane", "src/components/Panes.tsx:NarrowPane"]);
    assert_eq!(v["changed"].as_array().unwrap().len(), 1, "merged as before");
    assert!(v["verify"]["web"][0].get("states").is_none());
    // Header is drawn in both branches.
    let v = review(&[TABLE, "src/components/Header.tsx:Header"]);
    assert!(v["verify"]["web"][0].get("states").is_none());
    assert!(!text(&[TABLE, "src/components/Header.tsx:Header"]).contains("state"));
}

#[test]
fn another_path_that_draws_both_is_not_split() {
    // The shortest chain to Shared runs through Wide, but Compact draws Shared and Extra together (#64).
    let (shared, extra) = ("src/app/shared.tsx:Shared", "src/app/shared.tsx:Extra");
    let v = review(&[shared, extra]);
    for p in ["ios", "android", "web"] {
        let picks = v["verify"][p].as_array().unwrap();
        assert_eq!(picks.len(), 1, "{p}: {picks:?}");
        assert!(picks[0].get("states").is_none(), "{p}: {picks:?}");
    }
    assert!(!text(&[shared, extra]).contains("state"));
    // Only Wide draws Table: that split is real.
    let v = review(&["src/app/shared.tsx:Table", extra]);
    let s = &v["verify"]["web"][0]["states"];
    assert_eq!(s.as_array().unwrap().len(), 1, "{s}");
    assert_eq!(s[0]["test"], "wide");
    assert_eq!(s[0]["when_true"][0]["id"], "src/app/shared.tsx:Table");
    assert_eq!(s[0]["otherwise"][0]["id"], extra);
}

#[test]
fn another_path_that_keeps_them_apart_is_still_split() {
    // Narrow also draws Left, but only when it does not draw Right: no state shows both.
    let v = review(&["src/app/nested.tsx:Left", "src/app/nested.tsx:Right"]);
    let s = &v["verify"]["web"][0]["states"];
    assert_eq!(s.as_array().map(Vec::len), Some(1), "{s}");
    assert_eq!(s[0]["test"], "wide");
}

#[test]
fn compact_lists_states_by_row_id() {
    let v = review(&[TABLE, COMPACT, "--compact"]);
    assert_eq!(v["verify"]["ios"][0]["states"], json!([{ "test": "wide", "line": 8, "when_true": [TABLE], "otherwise": [COMPACT] }]));
}

#[test]
fn state_keys_are_documented() {
    let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/json.md")).unwrap();
    for k in ["states", "test", "when_true", "otherwise", "site"] {
        assert!(doc.contains(&format!("`{k}`")), "docs/json.md names `{k}`");
    }
}

/// The states of the one screen that draws the two declarations of `src/app/<file>.tsx`.
fn states_of(file: &str, a: &str, b: &str) -> Value {
    let id = |n: &str| format!("src/app/{file}.tsx:{n}");
    let v = review(&[&id(a), &id(b)]);
    let picks = v["verify"]["web"].as_array().unwrap();
    assert_eq!(picks.len(), 1, "{file}: {picks:?}");
    picks[0]["states"].clone()
}

#[test]
fn an_element_stored_before_the_test_is_split() {
    // The element is made above `if (wide)` and drawn only below it (#114).
    for file in ["stored", "stored-object", "stored-hook", "stored-hook-member", "stored-hook-chain"] {
        let s = states_of(file, "Table", "Compact");
        assert_eq!(s.as_array().map(Vec::len), Some(1), "{file}: {s}");
        assert_eq!(s[0]["test"], "wide", "{file}");
        assert_eq!(s[0]["when_true"][0]["id"], format!("src/app/{file}.tsx:Table"));
        assert_eq!(s[0]["otherwise"][0]["id"], format!("src/app/{file}.tsx:Compact"));
    }
}

#[test]
fn an_element_from_a_hook_in_another_file_is_split() {
    let (badge, row) = ("src/components/Badge.tsx:Badge", "src/components/Panes.tsx:RowB");
    let v = review(&[badge, row]);
    let picks = v["verify"]["web"].as_array().unwrap();
    let pick = picks.iter().find(|p| p["screen"]["url"] == "/stored-import").unwrap();
    let s = &pick["states"];
    assert_eq!(s.as_array().map(Vec::len), Some(1), "{s}");
    assert_eq!(s[0]["when_true"][0]["id"], badge);
    assert_eq!(s[0]["otherwise"][0]["id"], row);
}

#[test]
fn a_stored_element_drawn_in_both_states_is_shared() {
    for file in ["stored", "stored-hook"] {
        assert!(states_of(file, "Table", "Shared").is_null(), "{file}");
        assert!(states_of(file, "Compact", "Shared").is_null(), "{file}");
    }
}

#[test]
fn a_stored_value_that_cannot_be_followed_is_not_split() {
    // Reassigned, handed to a call, or drawn by the hook's own caller through a callback.
    for b in ["Reassigned", "Passed", "InCallback"] {
        assert!(states_of("stored-unknown", "Table", b).is_null(), "{b}");
    }
}
