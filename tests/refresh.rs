//! `[[refresh]]`: declared things outside the app, listed in `--review` when a change reaches what they show.

mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::Command;

fn text_in(repo: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(repo).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn repo(tag: &str, config: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-refresh-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("app/index.tsx", "import { Picker } from '../ui/Picker';\nexport default function Page() { return <Picker />; }\n"),
        ("app/other.tsx", "import { Badge } from '../ui/Badge';\nexport default function Page() { return <Badge />; }\n"),
        ("ui/Picker.tsx", "import { Icon } from './Icon';\nexport function Picker() { return <Icon />; }\n"),
        ("ui/Icon.tsx", "export function Icon() { return null; }\n"),
        ("ui/Badge.tsx", "import type { Size } from './Icon';\nexport function Badge() { return null; }\n"),
        ("waterline.toml", config),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());
    dir
}

const CONFIG: &str = r#"
[[refresh]]
name = "Picker guide"
parts = ["website/guide/en/picker.html", "website/guide/it/picker.html"]
made_by = "e2e/guide/picker.spec.ts"
uses = ["ui/Picker.tsx:Picker"]

[[refresh]]
name = "Badge page"
parts = ["website/badge.html"]
uses = ["ui/Badge.tsx"]

[[refresh]]
name = "Old guide"
parts = ["website/old.html"]
uses = ["ui/Gone.tsx:Gone", "ui/Picker.tsx:Nope"]
"#;

#[test]
fn review_lists_declared_entries_the_change_reaches() {
    let dir = repo("reach", CONFIG);
    // A change to what the guide shows uses: listed, with the way there. The badge only imports a type: not listed.
    let (v, code) = run_in(&dir, &["--review", "ui/Icon.tsx:Icon"]);
    assert_eq!(code, 0, "{v}");
    let r = &v["refresh"];
    assert_eq!(r["declared"], 3, "{v}");
    let entries = r["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{r}");
    assert_eq!(entries[0]["name"], "Picker guide");
    assert_eq!(entries[0]["made_by"], "e2e/guide/picker.spec.ts");
    assert_eq!(entries[0]["parts"].as_array().unwrap().len(), 2);
    let hit = &entries[0]["reached"][0];
    assert_eq!(hit["uses"], "ui/Picker.tsx:Picker");
    assert_eq!(hit["changed"], "ui/Icon.tsx:Icon");
    assert_eq!(chain(hit), ["ui/Picker.tsx:Picker", "ui/Icon.tsx:Icon"], "{hit}");
    // A use that names nothing is reported, so a stale entry is seen.
    let bad: Vec<&str> = r["unresolved"].as_array().unwrap().iter().map(|u| u["uses"].as_str().unwrap()).collect();
    assert_eq!(bad, ["ui/Gone.tsx:Gone", "ui/Picker.tsx:Nope"], "{r}");

    // The mapping is report-only: screen counts are the same without it.
    let plain = repo("plain", "");
    let (p, _) = run_in(&plain, &["--review", "ui/Icon.tsx:Icon"]);
    assert!(p.get("refresh").is_none(), "{p}");
    assert_eq!(p["changed"], v["changed"]);
    assert_eq!(p["verify"], v["verify"]);

    // A whole file in `uses`: any change in it. Compact rows have no chain.
    let (c, _) = run_in(&dir, &["--review", "--compact", "ui/Badge.tsx:Badge"]);
    let names: Vec<&str> = c["refresh"]["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Badge page"], "{c}");
    assert!(c["refresh"]["entries"][0]["reached"][0].get("chain").is_none());

    let t = text_in(&dir, &["--review", "ui/Picker.tsx:Picker"]);
    assert!(t.contains("Refresh after release: 1 of 3 declared"), "{t}");
    assert!(t.contains("Picker guide  made by e2e/guide/picker.spec.ts"), "{t}");
    assert!(t.contains("ui/Picker.tsx:Picker  changed"), "{t}");
    assert!(t.contains("Old guide: ui/Gone.tsx:Gone is not in the graph"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&plain).unwrap();
}

#[test]
fn a_bad_entry_is_a_config_error() {
    let dir = repo("bad", "[[refresh]]\nname = \"Guide\"\nparts = []\nuses = [\"ui/Icon.tsx\"]\n");
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--review", "ui/Icon.tsx"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("parts is empty"), "{}", String::from_utf8_lossy(&out.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}
