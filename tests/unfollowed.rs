//! What no control is known to open is said, not left out.

mod common;
use common::run_in;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-unfollowed-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, text: &str| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write("waterline.toml", "[surfaces]\nprimitives = { sheet = [\"Sheet\"] }\n");
    write("ui/AddSheet.tsx", "import { Sheet } from 'ui-kit';\nexport function AddSheet() { return <Sheet />; }\n");
    write("ui/GiftSheet.tsx", "import { Sheet } from 'ui-kit';\nexport function GiftSheet() { return <Sheet />; }\n");
    write(
        "app/index.tsx",
        "import { useRef, useState } from 'react';\nimport { Link } from 'expo-router';\nimport { AddSheet } from '../ui/AddSheet';\nimport { GiftSheet } from '../ui/GiftSheet';\n\
         export default function Home() {\n  const [open, setOpen] = useState(false);\n  const gift = useRef(null);\n  \
         return <><Link href=\"/basket\">Basket</Link><Row onPress={() => setOpen(true)} /><Row onPress={() => gift.current.present()} />{open && <AddSheet />}<GiftSheet ref={gift} /></>;\n}\n",
    );
    // The path is there, but handed to a component that waterline doesn't look into.
    write("app/orders.tsx", "import { Nav } from 'ui-kit';\nexport default function Orders() { return <><Nav to=\"/basket\" /><Nav to=\"/help\" /></>; }\n");
    for (f, name) in [("basket", "Basket"), ("help", "Help")] {
        write(&format!("app/{f}.tsx"), &format!("export default function {name}() {{ return null; }}\n"));
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    dir
}

fn text(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(args).current_dir(dir).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn doctor_counts_what_has_no_known_opener() {
    let dir = app("doctor");
    let (v, _) = run_in(&dir, &["--doctor"]);
    let want = json!({ "screens_not_linked": ["/orders"], "screens_without_control": ["/help"], "popups_without_opener": ["sheet:GiftSheet"] });
    assert_eq!(v["no_known_opener"], want);
    let t = text(&dir, &["--doctor"]);
    let _ = std::fs::remove_dir_all(&dir);
    for line in ["1 of 4 screens: no link found", "1 of 4 screens: linked to, but the control", "1 of 2 popups: nothing found that opens them"] {
        assert!(t.contains(line), "{line}: {t}");
    }
}

#[test]
fn a_screen_says_which_links_have_no_known_control() {
    let dir = app("screen");
    let (v, _) = run_in(&dir, &["--screen", "/basket"]);
    assert_eq!(v["screens"][0]["opened_from"], json!(["/", "/orders"]));
    assert_eq!(v["screens"][0]["control_not_found"], json!(["/orders"]));
    assert!(text(&dir, &["--screen", "/basket"]).contains("Linked from, control not found: 1\n  /orders\n"));
    let (home, _) = run_in(&dir, &["--screen", "/"]);
    let found: Vec<_> = home["screens"][0]["popups"].as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap(), p["opener_found"] == true)).collect();
    assert_eq!(found, [("AddSheet", true), ("GiftSheet", false)]);
    let t = text(&dir, &["--screen", "/"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(t.lines().any(|l| l.contains("sheet:GiftSheet") && l.contains("no known opener")), "{t}");
    assert!(!t.lines().any(|l| l.contains("sheet:AddSheet") && l.contains("no known opener")), "{t}");
}
