//! `[[layout]]`: the files that wrap screens in an app without file-based routing. The `static` fixture has no React: a
//! shell with a hand-written router that imports the pages it wraps, and a frame around the docs pages only.

mod common;
use common::*;

use serde_json::{Value, json};

fn layouts(v: &Value) -> Vec<(&str, u64)> {
    v["layouts_draw"].as_array().unwrap().iter().map(|l| (l["file"].as_str().unwrap(), l["wraps"].as_u64().unwrap())).collect()
}

/// Runs `--doctor` on a copy of the fixture with another config; the error text when the config is refused.
fn with_config(tag: &str, config: &str) -> Value {
    let dir = std::env::temp_dir().join(format!("waterline-glob-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture("static"), &dir);
    std::fs::write(dir.join("waterline.toml"), config).unwrap();
    let v = run_in(&dir, &["--doctor"]).0;
    std::fs::remove_dir_all(&dir).unwrap();
    v
}

#[test]
fn a_layout_wraps_every_screen_or_a_group() {
    let v = run("static", &["src/header.ts"]);
    assert!(urls(&v, "draws").is_empty());
    assert_eq!(layouts(&v), [("src/shell.ts", 3)]);
    let v = run("static", &["src/docs/sidebar.ts"]);
    assert_eq!(layouts(&v), [("src/docs/frame.ts", 1)]);
    // The layout itself.
    assert_eq!(layouts(&run("static", &["src/shell.ts"])), [("src/shell.ts", 3)]);
}

#[test]
fn a_change_in_a_page_is_not_the_layouts() {
    // The shell imports every page, one of them with import(): the change is on that page alone.
    for (file, page) in [
        ("src/pages/home.ts", "src/pages/home"),
        ("src/pages/pricing.ts", "src/pages/pricing"),
        ("src/price.ts", "src/pages/pricing"),
    ] {
        let v = run("static", &[file]);
        assert_eq!(urls(&v, "draws"), [page], "{file}");
        assert_eq!(v["layouts_draw"], json!([]), "{file}");
        assert_eq!(v["layouts_run"], json!([]), "{file}");
    }
    // Both the header and a page use the button; the chain shown for the shell goes through the header.
    let v = run("static", &["src/button.ts"]);
    assert_eq!(urls(&v, "draws"), ["src/pages/home"]);
    assert_eq!(layouts(&v), [("src/shell.ts", 3)]);
    assert!(chain(&v["layouts_draw"][0]).iter().any(|h| h.starts_with("src/header.ts")));
}

#[test]
fn impact_keeps_a_page_change_to_its_page() {
    let files = |v: &Value| v["layouts"].as_array().unwrap().iter().map(|l| l["file"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    for file in ["src/pages/home.ts", "src/pages/pricing.ts", "src/price.ts"] {
        assert!(files(&run("static", &["--impact", file])).is_empty(), "{file}");
    }
    assert_eq!(files(&run("static", &["--impact", "src/header.ts"])), ["src/shell.ts"]);
    // The page's own use of the button is as near as the header's: the chain shown for the shell is the header's.
    let v = run("static", &["--impact", "src/button.ts"]);
    assert_eq!(files(&v), ["src/shell.ts"]);
    let hops = chain(&v["layouts"][0]);
    assert!(hops.iter().any(|h| h.starts_with("src/header.ts")) && !hops.iter().any(|h| h.starts_with("src/pages/")), "{hops:?}");
}

#[test]
fn a_screen_lists_its_layouts() {
    let v = run("static", &["--screen", "src/pages/docs/setup"]);
    assert_eq!(v["screens"][0]["layouts"], json!(["src/shell.ts", "src/docs/frame.ts"]));
    let v = run("static", &["--screen", "src/pages/home"]);
    assert_eq!(v["screens"][0]["layouts"], json!(["src/shell.ts"]));
}

#[test]
fn a_layout_file_is_not_a_screen() {
    let v = with_config("not-a-screen", "adapter = \"glob\"\nscreens = [\"src/**/*.ts\"]\n[[layout]]\nfile = \"src/shell.ts\"\n");
    let screens: Vec<&str> = v["screens"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
    assert!(screens.contains(&"src/pages/home") && !screens.contains(&"src/shell"), "{screens:?}");
}

#[test]
fn doctor_reports_an_entry_that_does_nothing() {
    assert_eq!(run("static", &["--doctor"])["warnings"], json!([]));
    let v = with_config(
        "unmatched",
        "adapter = \"glob\"\nscreens = [\"src/pages/**\"]\n[[layout]]\nfile = \"src/gone.ts\"\n[[layout]]\nfile = \"src/shell.ts\"\nscreens = [\"src/blog/\"]\n",
    );
    let w = v["warnings"].as_array().unwrap();
    assert_eq!(w.len(), 2, "{w:?}");
    assert!(w[0].as_str().unwrap().contains("src/gone.ts") && w[1].as_str().unwrap().contains("src/shell.ts"), "{w:?}");
}

#[test]
fn a_bad_entry_is_a_config_error() {
    for (tag, config, says) in [
        ("empty", "adapter = \"glob\"\n[[layout]]\nfile = \"src/shell.ts\"\nscreens = []\n", "at least one entry"),
        ("twice", "adapter = \"glob\"\n[[layout]]\nfile = \"a.ts\"\n[[layout]]\nfile = \"./a.ts\"\n", "two entries for a.ts"),
        ("adapter", "adapter = \"next\"\n[[layout]]\nfile = \"src/shell.ts\"\n", "only for adapter"),
    ] {
        let v = with_config(tag, config);
        assert!(v["error"].to_string().contains(says), "{tag}: {v}");
    }
}
