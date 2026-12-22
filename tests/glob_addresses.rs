//! `[addresses]`: the address of each screen in an app without file-based routing, on the `static` fixture.

mod common;
use common::*;

use serde_json::{Value, json};

const CONFIG: &str = r#"
adapter = "glob"
screens = ["src/pages/**/*.ts"]

[[layout]]
file = "src/shell.ts"

[addresses]
"src/pages/*.ts" = "/*"
"src/pages/home.ts" = "/"
"src/pages/pricing.ts" = ["/pricing", "/de/preise"]
"#;

/// Runs on a copy of the fixture with another config and a menu that links to a page.
fn run_with(tag: &str, config: &str, args: &[&str]) -> Value {
    let dir = std::env::temp_dir().join(format!("waterline-addresses-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture("static"), &dir);
    std::fs::write(dir.join("waterline.toml"), config).unwrap();
    std::fs::write(
        dir.join("src/pages/home.ts"),
        "const menu = [{ href: '/pricing', label: 'Pricing' }];\nexport const home = () => menu.map((m) => `<a href=\"${m.href}\">${m.label}</a>`).join('');\n",
    )
    .unwrap();
    let v = run_in(&dir, args).0;
    std::fs::remove_dir_all(&dir).unwrap();
    v
}

#[test]
fn screens_are_named_by_their_address() {
    let v = run_with("names", CONFIG, &["--doctor"]);
    assert_eq!(v["warnings"], json!([]));
    let mut screens: Vec<&str> = v["screens"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
    screens.sort_unstable();
    assert_eq!(screens, ["/", "/de/preise", "/docs/setup", "/pricing"]);
}

#[test]
fn a_change_reaches_every_address_of_a_file() {
    let v = run_with("several", CONFIG, &["src/price.ts"]);
    assert_eq!(urls(&v, "draws"), ["/de/preise", "/pricing"]);
    let v = run_with("review", CONFIG, &["--review", "src/price.ts"]);
    assert!(["/de/preise", "/pricing"].contains(&v["verify"]["web"][0]["screen"]["url"].as_str().unwrap()), "{v}");
}

#[test]
fn a_link_opens_the_screen_at_its_address() {
    let v = run_with("links", CONFIG, &["--screen", "/pricing"]);
    assert_eq!(v["screens"][0]["files"], json!(["src/pages/pricing.ts"]));
    assert_eq!(v["screens"][0]["opened_from"], json!(["/"]));
    // The menu links to one language only.
    let v = run_with("no-link", CONFIG, &["--screen", "/de/preise"]);
    assert_eq!(v["screens"][0]["opened_from"], json!([]));
}

#[test]
fn a_file_without_an_address_keeps_its_path() {
    let config = CONFIG.replace("[\"/pricing\", \"/de/preise\"]", "false");
    let v = run_with("none", &config, &["src/price.ts"]);
    assert_eq!(urls(&v, "draws"), ["src/pages/pricing"]);
}

#[test]
fn files_at_one_address_are_one_screen() {
    let config = CONFIG.replace("[\"/pricing\", \"/de/preise\"]", "\"/docs/setup\"");
    let v = run_with("shared", &config, &["--screen", "/docs/setup"]);
    assert_eq!(v["screens"].as_array().unwrap().len(), 1);
    assert_eq!(v["screens"][0]["files"], json!(["src/pages/docs/setup.ts", "src/pages/pricing.ts"]));
}

#[test]
fn doctor_reports_an_entry_that_matches_nothing() {
    let v = run_with("unmatched", &format!("{CONFIG}\"src/pages/gone.ts\" = \"/gone\"\n"), &["--doctor"]);
    let w = v["warnings"].as_array().unwrap();
    assert!(w.len() == 1 && w[0].as_str().unwrap().contains("src/pages/gone.ts"), "{w:?}");
}

#[test]
fn a_bad_entry_is_a_config_error() {
    for (tag, entry, says) in [
        ("slash", "\"src/a.ts\" = \"pricing\"", "must start with"),
        ("star", "\"src/a.ts\" = \"/*\"", "only when the pattern has one"),
        ("stars", "\"src/*/*.ts\" = \"/*\"", "one `*`"),
        ("true", "\"src/a.ts\" = true", "or false"),
        ("list", "\"src/a.ts\" = []", "or false"),
    ] {
        let v = run_with(tag, &format!("adapter = \"glob\"\n[addresses]\n{entry}\n"), &["--doctor"]);
        assert!(v["error"].to_string().contains(says), "{tag}: {v}");
    }
    let v = run_with("adapter", "adapter = \"next\"\n[addresses]\n\"a.ts\" = \"/a\"\n", &["--doctor"]);
    assert!(v["error"].to_string().contains("only for adapter"), "{v}");
}
