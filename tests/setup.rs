//! Setting waterline up: no screens is an error, not an empty answer, and the hook is added and removed cleanly.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn repo(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-setup-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let git = |a: &[&str]| assert!(Command::new("git").args(a).current_dir(&dir).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "x"]);
    dir
}

fn waterline(dir: &Path, args: &[&str]) -> (Value, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(args).arg("--json").current_dir(dir).output().unwrap();
    let v = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (v, out.status.code().unwrap())
}

#[test]
fn no_screens_is_an_error_and_init_adds_no_hook() {
    let dir = repo("none", &[("package.json", "{}"), ("src/util.ts", "export const a = 1;\n")]);
    let (v, code) = waterline(&dir, &["src/util.ts"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("no screens found"), "{v}");
    let (v, code) = waterline(&dir, &["init"]);
    assert_eq!(code, 1, "{v}");
    assert!(!dir.join(".claude/settings.local.json").exists());
    let (v, _) = waterline(&dir, &["--doctor"]);
    assert_eq!(v["warnings"].as_array().unwrap().len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn glob_defaults_find_plain_ts_pages_and_uninstall_leaves_no_empty_file() {
    let dir = repo("pages", &[("package.json", "{}"), ("src/home-page.ts", "export function mount() {}\n")]);
    let (v, code) = waterline(&dir, &["init"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["screens"], 1);
    assert_eq!(v["hook"]["added"].as_array().unwrap().len(), 4);
    let (_, code) = waterline(&dir, &["hook", "uninstall"]);
    assert_eq!(code, 0);
    assert!(!dir.join(".claude/settings.local.json").exists(), "an emptied settings file is removed");
    assert!(!dir.join(".codex/hooks.json").exists(), "an emptied Codex hooks file is removed");
    let (_, code) = waterline(&dir, &["init", "--no-hook"]);
    assert_eq!(code, 0);
    assert!(!dir.join(".claude/settings.local.json").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_missing_screen_is_a_json_error() {
    let dir = repo("missing", &[("package.json", "{}"), ("src/home-page.ts", "export function mount() {}\n")]);
    let (v, code) = waterline(&dir, &["--screen", "/nope"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().starts_with("no screen /nope"), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn codex_hooks_have_names_and_upgrade_in_place() {
    let dir = repo("names", &[("package.json", "{}"), ("src/home-page.ts", "export function mount() {}\n")]);
    let home = dir.with_extension("home");
    let _ = std::fs::remove_dir_all(&home);
    let exe = std::fs::canonicalize(env!("CARGO_BIN_EXE_waterline")).unwrap();
    // An unlabeled install from before, next to someone else's hook.
    let old = |a: &str| serde_json::json!({ "type": "command", "command": format!("\"{}\" hook {a}", exe.display()) });
    let before = serde_json::json!({ "hooks": {
        "SessionStart": [{ "hooks": [old("start")] }],
        "PreToolUse": [
            { "matcher": "Bash", "hooks": [{ "type": "command", "command": "other-tool check", "statusMessage": "Other" }] },
            { "matcher": "apply_patch|Edit|Write", "hooks": [old("edit")] },
            { "matcher": "Bash", "hooks": [old("commit")] },
        ],
    }});
    for (codex, global) in [(dir.join(".codex/hooks.json"), false), (home.join(".codex/hooks.json"), true)] {
        std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
        std::fs::write(&codex, before.to_string()).unwrap();
        for _ in 0..2 {
            let mut args = vec!["hook", "install"];
            if global {
                args.push("--global");
            }
            let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(&args).current_dir(&dir).env("HOME", &home).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&codex).unwrap()).unwrap();
        let names = |event: &str| -> Vec<String> {
            v["hooks"][event].as_array().unwrap().iter().flat_map(|e| e["hooks"].as_array().unwrap()).map(|h| h["statusMessage"].as_str().unwrap_or("").to_string()).collect()
        };
        assert_eq!(names("SessionStart"), ["Waterline · Start session"], "global: {global}");
        assert_eq!(names("PreToolUse"), ["Other", "Waterline · Check edit impact", "Waterline · Check commit impact"], "global: {global}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&home).unwrap();
}
