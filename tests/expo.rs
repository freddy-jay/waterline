//! expo-router fixture: groups, a multi-group screen, platform files, barrels, a route that re-exports its default,
//! type-only imports, a hub, layouts, links and shadowing.

mod common;
use common::*;
use serde_json::Value;
use std::process::Command;

#[test]
fn screens_and_layouts() {
    let v = run("expo", &["--screen", "/post/[id]"]);
    assert_eq!(
        v["graph"]["screens"], 6,
        "/, /post/[id], /feed, /settings, /about, /+not-found"
    );
    assert_eq!(v["graph"]["layouts"], 2);
    let s = &v["screens"][0];
    assert_eq!(s["tabs"], serde_json::json!(["home", "feed"]));
    assert_eq!(
        s["opened_from"],
        serde_json::json!(["/", "/feed"])
    );
}

#[test]
fn barrel_reaches_only_the_declaration() {
    let v = run("expo", &["src/components/ui/Button.tsx"]);
    assert_eq!(urls(&v, "draws"), ["/", "/about"]);
    let home = v["draws"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["url"] == "/")
        .unwrap();
    assert_eq!(
        chain(home),
        [
            "src/app/(tabs)/(home)/index.tsx:Home",
            "src/components/ui/index.ts:Card",
            "src/components/ui/Card.tsx:Card",
            "src/components/ui/Button.tsx:Button"
        ]
    );
    // The tabs layout draws Button through TabBar, which imports it from the barrel; reported once, not per screen.
    let layouts = v["layouts_draw"].as_array().unwrap();
    assert_eq!(layouts.len(), 1);
    assert_eq!(layouts[0]["file"], "src/app/(tabs)/_layout.tsx");
    assert_eq!(layouts[0]["wraps"], 3);
}

#[test]
fn unused_export_reaches_nothing() {
    let v = run("expo", &["src/components/ui/Button.tsx:BUTTON_HEIGHT"]);
    assert!(urls(&v, "draws").is_empty());
}

#[test]
fn reexported_default_route() {
    // about.tsx is `export { default } from '@/screens/About'`.
    let v = run("expo", &["src/screens/About.tsx"]);
    assert_eq!(urls(&v, "draws"), ["/about"]);
}

#[test]
fn platform_file_and_hub() {
    let v = run("expo", &["src/lib/format.ts:format"]);
    assert_eq!(urls(&v, "draws"), ["/settings"]);
    assert_eq!(v["draws"][0]["platform"], "web");
    assert_eq!(urls(&v, "data"), ["/feed"]);
    assert_eq!(v["data"][0]["via"], "src/store/counter.ts");
}

#[test]
fn hub_as_start_is_walked_normally() {
    let v = run("expo", &["src/store/counter.ts"]);
    assert_eq!(urls(&v, "draws"), ["/feed"]);
}

#[test]
fn type_only_import() {
    let v = run("expo", &["src/types.ts"]);
    assert!(urls(&v, "draws").is_empty());
    assert_eq!(urls(&v, "types"), ["/post/[id]"]);
}

#[test]
fn shadowed_import_is_not_a_use() {
    // Shadow.tsx imports `format` but its parameter of the same name hides it.
    let v = run("expo", &["src/lib/format.ts:format"]);
    assert!(!urls(&v, "draws").contains(&"/".to_string()));
}

#[test]
fn skipped_special_files() {
    let v = run("expo", &["src/app/+native-intent.tsx"]);
    assert!(urls(&v, "draws").is_empty());
    let v = run("expo", &["src/app/+not-found.tsx"]);
    assert_eq!(urls(&v, "draws"), ["/+not-found"]);
}

#[test]
fn fail_over_gate() {
    let (_, code) = run_in(
        &fixture("expo"),
        &["src/components/ui/Button.tsx", "--fail-over", "1"],
    );
    assert_eq!(code, 2);
    let (_, code) = run_in(
        &fixture("expo"),
        &["src/components/ui/Button.tsx", "--fail-over", "2"],
    );
    assert_eq!(code, 0);
}

#[test]
fn diff_selects_only_edited_declarations() {
    let dir = temp_repo("diff");
    // Edit only `unused` (lines 5 to 7): nothing on screen changes.
    let f = dir.join("src/lib/format.ts");
    std::fs::write(
        &f,
        std::fs::read_to_string(&f)
            .unwrap()
            .replace("return 0;", "return 1;"),
    )
    .unwrap();
    let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
    assert_eq!(
        v["changed"][0]["declarations"],
        serde_json::json!([{ "id": "src/lib/format.ts:unused", "name": "unused" }])
    );
    assert!(urls(&v, "draws").is_empty());
    // Edit `format` too.
    std::fs::write(
        &f,
        std::fs::read_to_string(&f)
            .unwrap()
            .replace("toFixed(1)", "toFixed(2)"),
    )
    .unwrap();
    let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
    assert_eq!(urls(&v, "draws"), ["/settings"]);
    std::fs::remove_dir_all(&dir).unwrap();
}


#[test]
fn side_effect_import_runs_top_level_code_only() {
    // The root layout imports lib/setup for its side effects; setup's top-level code calls `format`.
    let v = run("expo", &["src/lib/format.ts:format"]);
    assert!(
        v["layouts_draw"].as_array().unwrap().is_empty(),
        "the root layout does not draw format"
    );
    assert_eq!(v["layouts_run"][0]["file"], "src/app/_layout.tsx");
    // `unused` is called only inside a setup function nobody calls at load.
    let v = run("expo", &["src/lib/format.ts:unused"]);
    assert!(v["layouts_draw"].as_array().unwrap().is_empty());
    assert!(v["layouts_run"].as_array().unwrap().is_empty());
}

#[test]
fn html_map_holds_the_graph_and_the_engine() {
    let out = std::env::temp_dir().join(format!("waterline-map-{}.html", std::process::id()));
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_waterline"))
        .arg("--repo")
        .arg(fixture("expo"))
        .arg("--html")
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success());
    let page = std::fs::read_to_string(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    for marker in ["__TITLE__", "__GRAPH__", "__EXTRA__", "__WASM__"] {
        assert!(!page.contains(marker), "{marker} left in the page");
    }
    // The engine: base64 of a WASM module starts with "\0asm".
    assert!(page.contains(">AGFzbQ"));
    assert!(page.contains("\"node_name\""));
}

#[test]
fn dynamic_import_reaches_only_the_names_it_uses() {
    for name in ["share", "report", "archive"] {
        let v = run("expo", &[&format!("src/lib/actions.ts:{name}")]);
        assert_eq!(urls(&v, "draws"), ["/about"], "{name}");
    }
    let v = run("expo", &["src/lib/actions.ts:neverLoaded"]);
    assert!(v["draws"].as_array().unwrap().is_empty());
}

#[test]
fn interface_used_in_a_value_import_is_types_only() {
    let v = run("expo", &["src/lib/actions.ts:ActionOptions"]);
    assert!(v["draws"].as_array().unwrap().is_empty());
    assert_eq!(urls(&v, "types"), ["/about"]);
}

#[test]
fn doctor_and_errors_print_json() {
    let (v, code) = common::run_in(&fixture("expo"), &["--doctor"]);
    assert_eq!(code, 0);
    assert_eq!(v["schema"], 1);
    assert_eq!(v["config"]["adapter"], "expo-router");
    let (v, code) = common::run_in(&fixture("expo"), &["src/lib/actions.ts:nope"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("nope"));
}

#[test]
fn hook_speaks_once_and_installs_cleanly() {
    let dir = temp_repo("hook");
    let waterline = |args: &[&str], stdin: &str| {
        use std::io::Write;
        let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"))
            .args(args)
            .current_dir(&dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    // Nothing changed: silent.
    assert_eq!(waterline(&["hook", "stop"], "{}"), "");
    let f = dir.join("src/screens/About.tsx");
    std::fs::write(&f, std::fs::read_to_string(&f).unwrap().replace("quiet: true", "quiet: false")).unwrap();
    let out = waterline(&["hook", "stop"], "{}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "Stop");
    assert!(v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().starts_with("Waterline"));
    // The same summary again, or a stop hook already active: silent.
    assert_eq!(waterline(&["hook", "stop"], "{}"), "");
    assert_eq!(waterline(&["hook", "stop"], r#"{"stop_hook_active":true}"#), "");
    // Before the first edit of a screen file in a session: its composition, once.
    let edit = format!(r#"{{"session_id":"s1","tool_input":{{"file_path":"{}"}}}}"#, dir.join("src/app/about.tsx").display());
    let out = waterline(&["hook", "edit"], &edit);
    let v: Value = serde_json::from_str(&out).unwrap();
    let text = v["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(text.contains("/about") && text.contains("Button"), "{text}");
    assert_eq!(waterline(&["hook", "edit"], &edit), "");
    let other = format!(r#"{{"session_id":"s1","tool_input":{{"file_path":"{}"}}}}"#, dir.join("src/lib/format.ts").display());
    assert_eq!(waterline(&["hook", "edit"], &other), "");
    // A narrow change says nothing at commit (Codex runs the hook on every shell command: only `git commit` counts).
    assert_eq!(waterline(&["hook", "commit"], r#"{"tool_input":{"command":"git commit -m x"}}"#), "");
    assert_eq!(waterline(&["hook", "commit"], r#"{"tool_input":{"command":"ls"}}"#), "");

    // Another worktree changes Button: before the first edit of Button.tsx here (a Codex apply_patch), one line says so.
    let git = |d: &std::path::Path, a: &[&str]| assert!(Command::new("git").args(a).current_dir(d).status().unwrap().success());
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "about"]);
    let wt = dir.with_extension("wt");
    let _ = std::fs::remove_dir_all(&wt);
    git(&dir, &["worktree", "add", "-q", "-b", "other", wt.to_str().unwrap()]);
    let b = wt.join("src/components/ui/Button.tsx");
    std::fs::write(&b, std::fs::read_to_string(&b).unwrap().replace("<button", "<button data-x")).unwrap();
    git(&wt, &["add", "-A"]);
    waterline(&["hook", "warm"], "");
    let patch = format!(
        r#"{{"session_id":"s2","cwd":"{}","tool_name":"apply_patch","tool_input":{{"command":"*** Begin Patch\n*** Update File: src/components/ui/Button.tsx\n@@\n*** End Patch"}}}}"#,
        dir.display()
    );
    let out = waterline(&["hook", "edit"], &patch);
    let v: Value = serde_json::from_str(&out).unwrap();
    let text = v["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(text.contains("other also changes Button"), "{text}");
    assert_eq!(waterline(&["hook", "edit"], &patch), "", "once per file per session");
    git(&dir, &["worktree", "remove", "--force", wt.to_str().unwrap()]);

    let settings = dir.join(".claude/settings.local.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, r#"{"model":"x"}"#).unwrap();
    waterline(&["hook", "install"], "");
    waterline(&["hook", "install"], "");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(v["model"], "x");
    assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1, "install twice adds once");
    assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
    assert_eq!(v["hooks"]["PreToolUse"][1]["matcher"], "Bash");
    assert_eq!(v["hooks"]["SessionStart"].as_array().unwrap().len(), 1);
    let codex: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(".codex/hooks.json")).unwrap()).unwrap();
    assert_eq!(codex["hooks"]["PreToolUse"][0]["matcher"], "apply_patch|Edit|Write");
    assert!(codex["hooks"].get("Stop").is_none());
    waterline(&["hook", "uninstall"], "");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(v, serde_json::json!({ "model": "x" }));
    assert!(!dir.join(".codex/hooks.json").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn screen_shows_direct_composition() {
    let v = run("expo", &["--screen", "/about"]);
    let s = &v["screens"][0];
    let names = |k: &str| s[k].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names("logic"), ["archive", "bothNow", "declNow", "dragDraw", "dragOutcome", "label", "pingNow", "report", "saveNow", "share", "track"]);
    assert_eq!(names("shared_ui"), ["Button"]);
    assert_eq!(s["shared_ui"][0]["line"], 1);
    assert!(s.get("built_from").is_none(), "only with --all");
}

#[test]
fn review_groups_changes_and_picks_screens_to_check() {
    let v = run(
        "expo",
        &["--review", "src/lib/format.ts", "src/components/ui/Button.tsx", "src/lib/actions.ts:neverLoaded"],
    );
    let changed = v["changed"].as_array().unwrap();
    assert_eq!(changed.len(), 3);
    assert_eq!(changed[0]["file"], "src/components/ui/Button.tsx");
    assert!(changed[0]["declaration"].is_null(), "a whole file is one item");
    let never = changed.iter().find(|c| c["declaration"] == "neverLoaded").unwrap();
    assert_eq!(never["draws"], 0);
    assert!(never["why"].is_null());
    // format.ts reaches /settings only through settings.web.tsx, so only the web set checks it.
    let verify = |k: &str| -> Vec<&str> { v["verify"][k].as_array().unwrap().iter().map(|s| s["screen"]["url"].as_str().unwrap()).collect() };
    assert_eq!(verify("ios"), ["/about"]);
    assert_eq!(verify("android"), ["/about"]);
    assert_eq!(verify("web"), ["/about", "/settings"]);
    // The why chain runs through the screen picked to check it.
    assert_eq!(changed[0]["why"]["screen"]["url"], "/about");
}

#[test]
fn review_reaches_the_same_screens_as_the_plain_report() {
    let targets = ["src/lib/format.ts", "src/components/ui/Button.tsx", "src/lib/actions.ts"];
    let ids = |v: &Value| -> Vec<String> {
        let mut x: Vec<String> = v["draws"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect();
        x.sort();
        x
    };
    let mut args = vec!["--review"];
    args.extend(targets);
    let review = run("expo", &args);
    let mut union: Vec<String> = Vec::new();
    for t in targets {
        let one = ids(&run("expo", &[t]));
        let item = review["changed"].as_array().unwrap().iter().find(|c| c["file"] == t).unwrap();
        assert_eq!(item["draws"].as_u64().unwrap() as usize, one.len(), "{t}");
        union.extend(one);
    }
    union.sort();
    union.dedup();
    assert_eq!(union, ids(&run("expo", &targets)));
    for v in review["verify"].as_object().unwrap().values().flat_map(|l| l.as_array().unwrap()) {
        assert!(union.contains(&v["screen"]["id"].as_str().unwrap().to_string()));
    }
}

#[test]
fn effects_and_handlers_run_later() {
    // `track` is called only in a useEffect and an onLayout handler; `label` is also drawn as the title.
    let v = run("expo", &["src/lib/track.ts:track"]);
    assert_eq!(urls(&v, "draws"), ["/about"]);
    assert_eq!(v["draws"][0]["timing"], "later");
    let v = run("expo", &["src/lib/track.ts:label"]);
    assert_eq!(v["draws"][0]["timing"], "render");
}

#[test]
fn platform_checks_label_screens() {
    let plat = |sym: &str| {
        let v = run("expo", &[&format!("src/components/Platformed.tsx:{sym}")]);
        assert_eq!(urls(&v, "draws"), ["/+not-found"], "{sym}");
        v["draws"][0]["platform"].clone()
    };
    assert_eq!(plat("WebBanner"), "web");
    // The other branch of a web test runs on native platforms.
    assert_eq!(plat("NativeSheet"), "native");
    assert_eq!(plat("IosBar"), "ios");
    // Drawn on a web branch and on an unguarded one: no label.
    assert_eq!(plat("Everywhere"), serde_json::Value::Null);
}

#[test]
fn init_sets_up_once_and_keeps_the_config() {
    let dir = temp_repo("init");
    let init = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(args).current_dir(&dir).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let _ = std::fs::remove_file(dir.join("waterline.toml"));
    let v = init(&["init", "--json"]);
    assert_eq!(v["created"], true);
    assert_eq!(v["screens"], 6);
    assert!(dir.join("waterline.toml").exists());
    std::fs::write(dir.join("waterline.toml"), "hubs = [\"src/lib/\"]\n").unwrap();
    let v = init(&["init", "--json"]);
    assert_eq!(v["created"], false, "an existing config is kept");
    assert_eq!(v["hubs"], serde_json::json!(["src/lib/"]));
    let settings = std::fs::read_to_string(dir.join(".claude/settings.local.json")).unwrap();
    assert_eq!(settings.matches("hook stop").count(), 1, "the hook is not added twice");
    // A config outside the repo is passed on to the hook's commands.
    let outside = std::env::temp_dir().join(format!("waterline-init-{}.toml", std::process::id()));
    std::fs::write(&outside, "").unwrap();
    init(&["init", "--json", "--config", outside.to_str().unwrap()]);
    let settings = std::fs::read_to_string(dir.join(".claude/settings.local.json")).unwrap();
    assert!(settings.contains("--config"), "{settings}");
    std::fs::remove_file(outside).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn diff_leaves_out_untracked_files_that_are_not_app_code() {
    let dir = temp_repo("untracked");
    std::fs::create_dir_all(dir.join("notes")).unwrap();
    for i in 0..5 {
        std::fs::write(dir.join(format!("notes/n{i}.txt")), "x").unwrap();
    }
    std::fs::write(dir.join("src/lib/fresh.ts"), "export const fresh = 1;\n").unwrap();
    let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
    let changed: Vec<&str> = v["changed"].as_array().unwrap().iter().map(|c| c["file"].as_str().unwrap()).collect();
    assert_eq!(changed, ["src/lib/fresh.ts"]);
    assert!(v["skipped"].as_array().unwrap().is_empty(), "{}", v["skipped"]);
    // --brief alone checks the branch.
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--brief"]).current_dir(&dir).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn review_header_counts_the_files_it_did_not_review() {
    let dir = temp_repo("review-header");
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).current_dir(&dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let head = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(args).current_dir(&dir).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let text = String::from_utf8(out.stdout).unwrap();
        (text.lines().next().unwrap().to_string(), text)
    };
    let append = |f: &str, s: &str| {
        let old = std::fs::read_to_string(dir.join(f)).unwrap_or_default();
        std::fs::write(dir.join(f), old + s).unwrap();
    };
    let sha = git(&["rev-parse", "--short=7", "HEAD"]).trim().to_string();
    append("src/lib/actions.ts", "export const extra = 1;\n");
    let review = ["--review", "--diff", "HEAD"];
    assert_eq!(head(&review).0, format!("Review · 1 file changed since HEAD ({sha})"), "all reviewed: no counts");

    append("notes.md", "# Notes\n");
    git(&["add", "notes.md"]);
    let (first, text) = head(&review);
    assert_eq!(first, format!("Review · 2 files changed since HEAD ({sha}) · 1 reviewed · 1 outside the graph"));
    assert!(text.contains("Changed files outside the graph: 1"), "the detail stays at the bottom: {text}");

    // A deleted file has no row and is not in `skipped`: the total still matches git.
    git(&["rm", "-q", "src/components/ui/Button.tsx"]);
    let first = head(&review).0;
    assert_eq!(first, format!("Review · 3 files changed since HEAD ({sha}) · 1 reviewed · 1 outside the graph · 1 deleted"));
    assert_eq!(git(&["diff", "--name-only", "HEAD"]).lines().count(), 3);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn review_merges_declarations_that_reach_the_same_screens() {
    let v = run("expo", &["--review", "src/lib/actions.ts:share", "src/lib/actions.ts:report", "src/lib/actions.ts:neverLoaded"]);
    let changed = v["changed"].as_array().unwrap();
    assert_eq!(changed.len(), 2, "share and report merge; neverLoaded reaches no screen");
    let merged = changed.iter().find(|c| c["draws"] == 1).unwrap();
    let names: Vec<&str> = merged["declarations"].as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["share", "report"]);
    assert_eq!(merged["declaration"], "share");
    assert_eq!(merged["id"], "src/lib/actions.ts:share");
    assert_eq!(merged["declarations"][1]["id"], "src/lib/actions.ts:report");
    assert_eq!(merged["urls"][0], "/about");
    assert_eq!(merged["urls_more"], 0);
    assert!(merged.get("screens").is_none(), "full lists only with --all");
    let full = run("expo", &["--review", "src/lib/actions.ts:share", "--all"]);
    assert_eq!(full["changed"][0]["screens"]["draws"][0]["url"], "/about");
    assert_eq!(v["verify"]["ios"][0]["covers"][0], "src/lib/actions.ts:share", "covers name rows by id");
}

#[test]
fn review_tells_a_moved_function_from_its_reexport() {
    let dir = std::env::temp_dir().join(format!("waterline-moved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    let put = |f: &str, text: &str| std::fs::write(dir.join(f), text).unwrap();
    let git = |args: &[&str]| {
        let id = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        assert!(Command::new("git").args(id).args(args).current_dir(&dir).status().unwrap().success());
    };
    put("package.json", r#"{"dependencies":{"expo-router":"*"}}"#);
    put("waterline.toml", "sources = [\"app\", \"lib\"]\n");
    put("app/index.tsx", "import { greet } from '../lib/words';\nexport default function Home() { return <Text>{greet()}</Text>; }\n");
    put("lib/words.ts", "export const greet = () => 'hi';\n");
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    git(&["mv", "lib/words.ts", "lib/greeting.ts"]);
    put("lib/words.ts", "export { greet } from './greeting';\n");
    git(&["add", "-A"]);

    let t = text_in(&dir, &["--review", "lib/greeting.ts:greet", "lib/words.ts:greet"]);
    assert!(t.contains("/  covers greeting.ts:greet, words.ts:greet\n"), "{t}");
    // In a diff the re-export is no change of its own.
    let t = text_in(&dir, &["--review", "--diff", "HEAD"]);
    assert!(t.contains("/  covers greet\n") && t.contains("words.ts:1  greet  from lib/greeting.ts"), "{t}");
    // One of them alone keeps the plain name.
    let t = text_in(&dir, &["--review", "lib/greeting.ts:greet"]);
    assert!(t.contains("/  covers greet\n"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn review_counts_a_file_once_when_two_targets_name_it() {
    let args = ["--review", "src/lib/actions.ts:share", "src/lib/actions.ts:report", "src/lib/actions.ts:share"];
    let v = run("expo", &args);
    let files = v["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(files[0]["file"], "src/lib/actions.ts");
    let names: Vec<&str> = v["changed"][0]["declarations"].as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["share", "report"], "both declaration rows stay, the repeat is dropped");
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(fixture("expo")).args(args).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Review · 1 file changed"));
    // A bare file among them makes it the whole file.
    let whole = run("expo", &["--review", "src/lib/actions.ts:share", "src/lib/actions.ts"]);
    assert_eq!(whole["files"].as_array().unwrap().len(), 1);
    assert_eq!(whole["changed"][0]["id"], "src/lib/actions.ts");
}

#[test]
fn screen_has_a_context_group_and_leaves_out_theme_tokens() {
    let s = &run("expo", &["--screen", "/about"])["screens"][0];
    let names = |k: &str| s[k].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names("context"), ["GuideContext"]);
    assert!(!names("logic").contains(&"space".to_string()), "theme tokens are left out");
    assert!(!names("components").contains(&"GuideContext".to_string()));
}

#[test]
fn screen_labels_platform_twins() {
    let s = &run("expo", &["--screen", "/about"])["screens"][0];
    let duo: Vec<(&str, &str)> = s["components"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["name"] == "DuoFold")
        .map(|c| (c["file"].as_str().unwrap(), c["platform"].as_str().unwrap()))
        .collect();
    assert_eq!(duo, [("src/lib/duo/index.ts", "native"), ("src/lib/duo/index.web.ts", "web")]);
    let guide = s["context"].as_array().unwrap();
    assert!(guide[0]["platform"].is_null());
}

#[test]
fn layout_hit_carries_the_platform_guard() {
    // The root layout draws WebHost only on web.
    let v = run("expo", &["src/components/WebHost.tsx"]);
    let l = &v["layouts_draw"][0];
    assert_eq!(l["file"], "src/app/_layout.tsx");
    assert_eq!(l["platform"], "web");
    assert_eq!(l["timing"], "render");
    // Header is drawn on every platform.
    let v = run("expo", &["src/components/ui/Header.tsx"]);
    let root = v["layouts_draw"].as_array().unwrap().iter().find(|l| l["file"] == "src/app/_layout.tsx").unwrap();
    assert_eq!(root["platform"], Value::Null);
}

#[test]
fn plain_file_with_a_web_twin_is_native() {
    let plat = |f: &str| run("expo", &[f])["draws"][0]["platform"].clone();
    assert_eq!(plat("src/components/Twin.tsx"), "native");
    assert_eq!(plat("src/components/Twin.web.tsx"), "web");
}

#[test]
fn review_verify_is_per_platform() {
    let v = run("expo", &["--review", "src/components/Twin.tsx", "src/components/Twin.web.tsx"]);
    let urls = |k: &str| -> Vec<String> {
        v["verify"][k].as_array().unwrap().iter().map(|s| s["screen"]["url"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(urls("ios"), ["/about"]);
    assert_eq!(urls("android"), ["/about"]);
    assert_eq!(urls("web"), ["/about"]);
    assert_eq!(v["verify"]["ios"][0]["platform"], "native");
    assert_eq!(v["verify"]["web"][0]["platform"], "web");
    assert_eq!(v["verify"]["ios"][0]["covers"], serde_json::json!(["src/components/Twin.tsx"]));
    assert_eq!(v["verify"]["web"][0]["covers"], serde_json::json!(["src/components/Twin.web.tsx"]));
}

#[test]
fn ios_only_twin_leaves_android_and_web_to_the_plain_file() {
    let plat = |f: &str| run("expo", &[f])["draws"][0]["platform"].clone();
    assert_eq!(plat("src/components/Sheet.tsx"), "not ios");
    assert_eq!(plat("src/components/Sheet.ios.tsx"), "ios");
    let v = run("expo", &["--review", "src/components/Sheet.tsx", "src/components/Sheet.ios.tsx"]);
    let covers = |k: &str| v["verify"][k][0]["covers"].clone();
    assert_eq!(covers("ios"), serde_json::json!(["src/components/Sheet.ios.tsx"]));
    assert_eq!(covers("android"), serde_json::json!(["src/components/Sheet.tsx"]));
    assert_eq!(covers("web"), serde_json::json!(["src/components/Sheet.tsx"]));
}

#[test]
fn review_lists_layout_only_changes_as_uncovered() {
    // Sheet.ios.tsx leaves the web set empty, so no web screen sits under the root layout's WebHost.
    let v = run("expo", &["--review", "src/components/WebHost.tsx", "src/components/Sheet.ios.tsx"]);
    let u = v["uncovered"].as_array().unwrap();
    assert_eq!(u.len(), 1);
    assert_eq!(u[0]["file"], "src/components/WebHost.tsx");
    assert_eq!(u[0]["layouts"][0]["file"], "src/app/_layout.tsx");
    assert_eq!(u[0]["layouts"][0]["platform"], "web");
    assert_eq!(u[0]["layouts"][0]["tier"], "draw");
    let v = run("expo", &["--review", "src/components/Twin.tsx"]);
    assert!(v["uncovered"].as_array().unwrap().is_empty());
}

#[test]
fn local_handlers_and_handler_values_run_later() {
    let later = |sym: &str| run("expo", &[&format!("src/lib/later.ts:{sym}")])["draws"][0]["timing"].clone();
    // Local const and nested function, called only from an effect.
    assert_eq!(later("pingNow"), "later");
    assert_eq!(later("declNow"), "later");
    // The local const is also called while drawing (`data={both()}`).
    assert_eq!(later("bothNow"), "render");
    // `onPressIn={saveNow}`: the identifier itself is the handler.
    assert_eq!(later("saveNow"), "later");
}

#[test]
fn module_scope_call_runs_and_does_not_draw() {
    // The root layout calls `boot()` as a top-level statement.
    let v = run("expo", &["src/lib/boot.ts:boot"]);
    assert!(v["layouts_draw"].as_array().unwrap().is_empty());
    assert_eq!(v["layouts_run"][0]["file"], "src/app/_layout.tsx");
}

#[test]
fn gesture_chain_callbacks_run_later() {
    // `.onEnd(() => ...)` is a handler; `.enabled(() => ...)` is not.
    let later = |sym: &str| run("expo", &[&format!("src/lib/gesture.ts:{sym}")])["draws"][0]["timing"].clone();
    assert_eq!(later("dragOutcome"), "later");
    assert_eq!(later("dragDraw"), "render");
}

#[test]
fn a_top_level_call_that_passes_a_component_still_draws() {
    let dir = temp_repo("register");
    std::fs::write(dir.join("src/app/_layout.tsx"), "import { Header } from '@/components/ui';\nimport { boot } from '@/lib/boot';\nboot(Header);\nexport default function Root() { return null; }\n").unwrap();
    let (v, _) = run_in(&dir, &["src/components/ui/Header.tsx"]);
    assert_eq!(v["layouts_draw"][0]["file"], "src/app/_layout.tsx", "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn platform_label_joins_every_path_to_the_screen() {
    // Dual.tsx (android and web) and Dual.ios.tsx both call `shared`: the screen runs it on every platform.
    let v = run("expo", &["src/lib/shared.ts:shared"]);
    assert_eq!(urls(&v, "draws"), ["/feed"]);
    assert!(v["draws"][0]["platform"].is_null());
    // One variant alone is limited to what the plain import leaves it.
    assert_eq!(run("expo", &["src/components/Dual.ios.tsx"])["draws"][0]["platform"], "ios");
    assert_eq!(run("expo", &["src/components/Dual.tsx"])["draws"][0]["platform"], "not ios");
}

#[test]
fn explicit_platform_import_runs_wherever_the_importer_runs() {
    // Mirror.android.tsx is `export { Mirror } from './Mirror.web'`: the web file also runs on android.
    let v = run("expo", &["src/components/Mirror.web.tsx"]);
    assert_eq!(v["draws"][0]["platform"], "not ios");
    assert_eq!(run("expo", &["src/components/Mirror.android.tsx"])["draws"][0]["platform"], "android");
}

#[test]
fn a_barrel_can_be_queried() {
    let v = run("expo", &["src/components/ui/index.ts"]);
    assert_eq!(urls(&v, "draws"), ["/", "/about"]);
    let v = run("expo", &["src/components/ui/index.ts:Card"]);
    assert_eq!(urls(&v, "draws"), ["/"]);
    assert_eq!(chain(&v["draws"][0]).last().unwrap(), "src/components/ui/index.ts:Card");
    // A name found through `export *` has a node too.
    let v = run("expo", &["src/components/ui/index.ts:Button"]);
    assert_eq!(urls(&v, "draws"), ["/about"]);
}

#[test]
fn a_changed_barrel_line_reaches_screens() {
    let dir = temp_repo("barrel");
    let f = dir.join("src/components/ui/index.ts");
    std::fs::write(
        &f,
        std::fs::read_to_string(&f).unwrap().replace("export { Card } from './Card';", "export { Header as Card } from './Header';"),
    )
    .unwrap();
    let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
    assert_eq!(v["changed"][0]["declarations"], serde_json::json!([{ "id": "src/components/ui/index.ts:Card", "name": "Card" }]));
    assert_eq!(urls(&v, "draws"), ["/"]);
}

fn timing_of(sym: &str) -> Value {
    run("timing", &[&format!("src/lib/cases.ts:{sym}")])["draws"][0]["timing"].clone()
}

#[test]
fn a_handler_value_under_a_conditional_runs_later() {
    // `onStartOther={cond ? condNow : undefined}`, and the same under `&&`, `||` and `??`.
    for sym in ["condNow", "andNow", "orNow", "coalesceNow"] {
        assert_eq!(timing_of(sym), "later", "{sym}");
    }
    // `onDone={(close) => { logSet(); close(); }}` calls a local function: it runs later too.
    assert_eq!(timing_of("inlineNow"), "later");
}

#[test]
fn a_callback_that_escapes_has_unknown_timing() {
    // Returned from a hook (`return { save }`, called as `d.save()`), and a plain prop (`startRoutine={startRoutine}`).
    assert_eq!(timing_of("hookSaved"), "unknown");
    assert_eq!(timing_of("propNow"), "unknown");
    // Called while drawing, in the hook body or the component: still drawn. A function that is not a hook is no proof.
    for sym in ["hookDrawn", "renderNow", "notHookNow", "mixedNow"] {
        assert_eq!(timing_of(sym), "render", "{sym}");
    }
    let text = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(fixture("timing")).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    assert!(text(&["src/lib/cases.ts:propNow"]).contains("[maybe on an event]"));
    assert!(text(&["src/lib/cases.ts:condNow"]).contains("[on an event or effect]"));
    assert!(text(&["--review", "src/lib/cases.ts:propNow"]).contains("1 maybe on an event"));
}

#[test]
fn a_callback_passed_to_a_child_takes_the_childs_timing() {
    // The child only calls the prop in handlers: later (destructured, `props.go` and through a re-exporting barrel).
    assert_eq!(timing_of("childLater"), "later");
    assert_eq!(timing_of("childLaterProps"), "later");
    // The child calls it while drawing.
    assert_eq!(timing_of("childRender"), "render");
    // One hop only: a child that passes it on, or a child that is not found, stays unknown.
    assert_eq!(timing_of("childPassedOn"), "unknown");
    assert_eq!(timing_of("childMissing"), "unknown");
}

#[test]
fn review_rows_never_mix_timing() {
    let v = run("timing", &["--review", "src/lib/cases.ts:condNow", "src/lib/cases.ts:renderNow"]);
    let rows = v["changed"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "same screen, different timing: two rows");
    let timing = |name: &str| rows.iter().find(|r| r["declaration"] == name).unwrap()["timing"].clone();
    assert_eq!(timing("condNow"), "later");
    assert_eq!(timing("renderNow"), "render");
    // Same timing still merges.
    let v = run("timing", &["--review", "src/lib/cases.ts:condNow", "src/lib/cases.ts:andNow"]);
    assert_eq!(v["changed"].as_array().unwrap().len(), 1);
}

#[test]
fn a_layout_change_is_covered_by_the_screen_it_wraps_on_that_platform() {
    // WebBanner is drawn only by the root layout, on web; the layout wraps "/", which Panel puts in every set.
    let v = run("timing", &["--review", "src/components/WebBanner.tsx", "src/components/Panel.tsx"]);
    assert!(v["uncovered"].as_array().unwrap().is_empty(), "{v}");
    let covers = |k: &str| -> Vec<&str> { v["verify"][k][0]["covers"].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect() };
    assert_eq!(v["verify"]["web"][0]["screen"]["url"], "/");
    assert!(covers("web").iter().any(|c| c.ends_with("WebBanner.tsx")));
    assert!(!covers("ios").iter().any(|c| c.ends_with("WebBanner.tsx")));
    // With nothing drawn on web, it stays uncovered.
    let v = run("expo", &["--review", "src/components/WebHost.tsx", "src/components/Sheet.ios.tsx"]);
    assert_eq!(v["uncovered"].as_array().unwrap().len(), 1);
}

#[test]
fn screen_puts_a_create_context_call_in_the_context_group() {
    let s = &run("timing", &["--screen", "/"])["screens"][0];
    let names = |k: &str| s[k].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names("context"), ["GuideFocus"], "its name does not end in Context");
    assert!(!names("components").contains(&"GuideFocus".to_string()));
}

#[test]
fn review_alone_reviews_the_branch() {
    let dir = temp_repo("review-alone");
    let f = dir.join("src/lib/format.ts");
    std::fs::write(&f, std::fs::read_to_string(&f).unwrap().replace("toFixed(1)", "toFixed(2)")).unwrap();
    let (v, _) = run_in(&dir, &["--review"]);
    assert_eq!(v["changed"][0]["file"], "src/lib/format.ts");
    assert_eq!(v["changed"][0]["id"], "src/lib/format.ts:format");
    assert!(v["base"].is_string(), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_draws_hit_that_is_not_later_has_a_chain_with_no_event() {
    // Feed calls `witness` from a tap handler (a one hop chain) and draws it through Wrapper.
    let v = run("expo", &["src/lib/witness.ts:witness"]);
    let hit = &v["draws"][0];
    assert_eq!(hit["timing"], "render");
    assert_eq!(
        chain(hit),
        [
            "src/app/(tabs)/(feed)/feed.tsx:Feed",
            "src/components/Wrapper.tsx:Wrapper",
            "src/lib/witness.ts:witness"
        ]
    );
}

#[test]
fn a_closed_stdout_ends_quietly() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .arg("--repo")
        .arg(fixture("expo"))
        .args(["--screen", "/about"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("panicked"), "{err}");
    assert!(out.status.success(), "{err}");
}

#[test]
fn compact_json_is_one_line_with_ids_and_no_chains() {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .arg("--repo")
        .arg(fixture("timing"))
        .args(["--review", "src/lib/cases.ts:propNow", "src/components/WebBanner.tsx", "--json", "--compact"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(text.trim_end().lines().count(), 1, "minified: {text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert!(!text.contains("chain") && v.get("why").is_none());
    let rows = v["changed"].as_array().unwrap();
    let prop = rows.iter().find(|r| r["id"] == "src/lib/cases.ts:propNow").unwrap();
    assert_eq!(prop["timing"], "unknown");
    assert_eq!(prop["declarations"][0], serde_json::json!({ "id": "src/lib/cases.ts:propNow", "name": "propNow", "line": 10 }));
    assert_eq!(prop["urls"], serde_json::json!(["/"]));
    assert_eq!(prop["draws"], 1);
    // The whole file's id is its path; the layout-only change is covered on web through "/".
    assert!(rows.iter().any(|r| r["id"] == "src/components/WebBanner.tsx"));
    assert_eq!(v["verify"]["web"][0]["url"], "/");
    assert!(v["verify"]["web"][0]["covers"].as_array().unwrap().contains(&serde_json::json!("src/components/WebBanner.tsx")));
    assert_eq!(v["uncovered"], serde_json::json!([]));
    assert_eq!(v["skipped"], 0);
    // The id is a target: it brings the chains back.
    let full = run("timing", &["src/lib/cases.ts:propNow"]);
    assert_eq!(full["draws"][0]["chain"].as_array().unwrap().last().unwrap()["declarations"][0]["name"], "propNow");
    // Plain impact takes it too; it needs --json.
    let (v, _) = run_in(&fixture("timing"), &["src/lib/cases.ts:condNow", "--compact"]);
    assert_eq!(v["changed"][0]["timing"], "later");
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(fixture("timing")).args(["src/lib/cases.ts:condNow", "--compact"]).output().unwrap();
    assert!(!out.status.success());
}

/// Plain-text output (no `--json`) of one run.
fn text_in(repo: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(repo).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn broad_declarations_do_not_drive_the_cover_pick() {
    // EN draws on 9 of 11 screens; linkA and linkB meet on Screen10 only. Greedy over everything would take
    // Screen01 (EN + linkA) first; the pick follows the narrow changes and EN is covered after.
    let args = ["--review", "src/i18n/en.ts:EN", "src/linkA.ts", "src/linkB.ts"];
    let v = run("broad", &args);
    let urls = |k: &str| -> Vec<String> {
        v["verify"][k].as_array().unwrap().iter().map(|s| s["screen"]["url"].as_str().unwrap().to_string()).collect()
    };
    for k in ["ios", "android", "web"] {
        assert_eq!(urls(k), ["src/screens/Screen10", "src/screens/Screen01"], "{k}");
    }
    assert_eq!(v["verify"]["ios"][0]["covers"], serde_json::json!(["src/linkA.ts", "src/linkB.ts"]));
    assert_eq!(v["verify"]["ios"][1]["covers"], serde_json::json!(["src/i18n/en.ts:EN"]));
    let changed = v["changed"].as_array().unwrap();
    let en = changed.iter().find(|c| c["declaration"] == "EN").unwrap();
    assert_eq!(en["broad"], true);
    assert!(changed.iter().filter(|c| c["declaration"] != "EN").all(|c| c.get("broad").is_none()));
    assert_eq!(v["verify_same"], true);
    let c = run("broad", &[&args[..], &["--compact"]].concat());
    assert_eq!(c["changed"][0]["broad"], true);
    assert!(c["changed"][1].get("broad").is_none());
    let t = text_in(&fixture("broad"), &args);
    assert!(t.contains("EN  src/i18n/en.ts:1 [broad: 9/11 screens]"), "{t}");
    assert!(t.contains("covers EN [broad: 9/11 screens]"), "{t}");
    assert!(t.contains("all platforms: src/screens/Screen10, src/screens/Screen01"), "{t}");
    // Alone, a broad change still gets one screen.
    let v = run("broad", &["--review", "src/i18n/en.ts:EN"]);
    assert_eq!(v["verify"]["web"].as_array().unwrap().len(), 1);
}

#[test]
fn verify_same_is_false_when_a_platform_differs() {
    let v = run("expo", &["--review", "src/components/Twin.tsx", "src/components/Twin.web.tsx"]);
    assert_eq!(v["verify_same"], false);
    let v = run("expo", &["--review", "src/components/ui/Button.tsx"]);
    assert_eq!(v["verify_same"], true);
}

#[test]
fn diff_changed_line_is_cut_to_a_few_names_and_files() {
    let dir = temp_repo("changed-line");
    let many = (0..5).map(|i| format!("export function f{i}() {{ return {i}; }}\n")).collect::<String>();
    std::fs::write(dir.join("src/lib/many.ts"), &many).unwrap();
    for i in 0..13 {
        std::fs::write(dir.join(format!("src/lib/n{i:02}.ts")), "export const n = 0;\n").unwrap();
    }
    let git = |args: &[&str]| {
        let ok = Command::new("git").args(args).current_dir(&dir).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    };
    git(&["add", "-A"]);
    git(&["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "more"]);
    std::fs::write(dir.join("src/lib/many.ts"), many.replace("return", "return 1 +")).unwrap();
    let t = text_in(&dir, &["--diff", "HEAD"]);
    let line = t.lines().next().unwrap();
    assert_eq!(line, "Changed: src/lib/many.ts:f0,f1,f2,+2", "{t}");
    for i in 0..13 {
        std::fs::write(dir.join(format!("src/lib/n{i:02}.ts")), "export const n = 1;\n").unwrap();
    }
    let t = text_in(&dir, &["--diff", "HEAD"]);
    let line = t.lines().next().unwrap();
    assert!(line.starts_with("Changed: src/lib/many.ts:f0,f1,f2,+2, src/lib/n00.ts:n, "), "{line}");
    assert!(line.ends_with(", +2 files"), "{line}");
    assert_eq!(line.matches(".ts").count(), 12, "{line}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn top_level_code_is_a_declaration_in_json_chains() {
    let dir = temp_repo("top-level-chain");
    std::fs::write(dir.join("src/app/_layout.tsx"), "import { Header } from '@/components/ui';\nimport { boot } from '@/lib/boot';\nboot(Header);\nexport default function Root() { return null; }\n").unwrap();
    let (v, _) = run_in(&dir, &["src/components/ui/Header.tsx"]);
    let first = &v["layouts_draw"][0]["chain"][0];
    assert_eq!(first["file"], "src/app/_layout.tsx");
    assert_eq!(first["declarations"], serde_json::json!([{ "id": "src/app/_layout.tsx", "name": "(top-level code)", "line": null }]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn compact_review_keeps_ids_platforms_tiers_and_totals() {
    // A layout-only change: compact keeps the layout's platform and tier, as the full review does.
    let c = run("expo", &["--review", "src/components/WebHost.tsx", "src/components/Sheet.ios.tsx", "--compact"]);
    for k in ["base", "merge_base", "commit"] {
        assert!(c.get(k).is_some(), "compact has {k}");
    }
    let l = &c["uncovered"][0]["layouts"][0];
    assert_eq!(c["uncovered"][0]["id"], "src/components/WebHost.tsx");
    assert_eq!((l["file"].as_str(), l["platform"].as_str(), l["tier"].as_str()), (Some("src/app/_layout.tsx"), Some("web"), Some("draw")));
    // A change the root layout only runs (a side-effect import) is counted apart from one it draws.
    let c = run("expo", &["--review", "src/lib/format.ts:format", "--compact"]);
    let row = &c["changed"][0];
    assert_eq!((row["layouts_draw"].as_u64(), row["layouts_run"].as_u64()), (Some(0), Some(1)), "{row}");
    assert_eq!(row["url_count"].as_u64().unwrap() as usize, row["urls"].as_array().unwrap().len() + row["urls_more"].as_u64().unwrap() as usize);
}

#[test]
fn review_names_every_declaration_by_id() {
    // A whole changed file lists each changed declaration; covers and chain steps use ids too.
    let v = run("expo", &["--review", "src/lib/actions.ts"]);
    let row = &v["changed"][0];
    let ids: Vec<&str> = row["declarations"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"src/lib/actions.ts:share") && ids.contains(&"src/lib/actions.ts:report"), "{ids:?}");
    assert_eq!(v["verify"]["ios"][0]["covers"][0], "src/lib/actions.ts");
    for step in row["why"]["chain"].as_array().unwrap() {
        for d in step["declarations"].as_array().unwrap() {
            assert!(d["id"].as_str().unwrap().starts_with(step["file"].as_str().unwrap()), "{step}");
        }
    }
}

#[test]
fn a_step_through_export_star_has_its_line() {
    let v = run("expo", &["src/components/ui/Button.tsx:Button"]);
    let about = v["draws"].as_array().unwrap().iter().find(|h| h["url"] == "/about").unwrap();
    let step = about["chain"].as_array().unwrap().iter().find(|s| s["file"] == "src/components/ui/index.ts").unwrap();
    assert_eq!(step["declarations"][0]["line"], 1, "{step}");
}

#[test]
fn a_layout_that_only_runs_a_change_has_a_timing() {
    // The tabs layout reaches format through the counter store (a hub), so it runs format: render when it reads the
    // store while drawing, later when it reads it only in an effect.
    let dir = temp_repo("run-timing");
    let layout = dir.join("src/app/(tabs)/_layout.tsx");
    let run_hit = |dir: &std::path::Path| {
        let (v, _) = run_in(dir, &["src/lib/format.ts:format"]);
        let l = v["layouts_run"].as_array().unwrap().iter().find(|l| l["file"] == "src/app/(tabs)/_layout.tsx").cloned();
        l.unwrap_or_else(|| panic!("{v}"))
    };
    std::fs::write(&layout, "import { useCount } from '@/store/counter';\nexport default function Tabs() { useCount.getState(); return null; }\n").unwrap();
    let l = run_hit(&dir);
    assert_eq!((l["tier"].as_str(), l["timing"].as_str()), (Some("run"), Some("render")), "{l}");
    std::fs::write(&layout, "import { useEffect } from 'react';\nimport { useCount } from '@/store/counter';\nexport default function Tabs() { useEffect(() => { useCount.getState(); }, []); return null; }\n").unwrap();
    assert_eq!(run_hit(&dir)["timing"], "later");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_plain_file_shadowed_by_twins_does_not_widen_the_platform() {
    // `@/lib/captcha` loads captcha.native.tsx or captcha.web.ts; captcha.ts only gives types, even when it re-exports
    // the native file by its full name.
    let dir = temp_repo("shadowed");
    let w = |f: &str, t: &str| std::fs::write(dir.join(f), t).unwrap();
    w("src/lib/captcha.ts", "export interface Result { ok: boolean }\nexport { CaptchaHost } from './captcha.native';\n");
    w("src/lib/captcha.native.tsx", "import type { Result } from './captcha';\nexport function CaptchaHost() { return null; }\n");
    w("src/lib/captcha.web.ts", "export function CaptchaHost() { return null; }\n");
    let layout = dir.join("src/app/_layout.tsx");
    let text = std::fs::read_to_string(&layout).unwrap();
    std::fs::write(&layout, format!("import {{ CaptchaHost }} from '@/lib/captcha';\n{}", text.replace("<Header /></>", "<Header /><CaptchaHost /></>"))).unwrap();
    let platform = |target: &str| {
        let (v, _) = run_in(&dir, &[target]);
        let l = v["layouts_draw"].as_array().unwrap().iter().find(|l| l["file"] == "src/app/_layout.tsx").cloned();
        l.unwrap_or_else(|| panic!("{v}"))["platform"].clone()
    };
    assert_eq!(platform("src/lib/captcha.native.tsx:CaptchaHost"), "native");
    assert_eq!(platform("src/lib/captcha.web.ts:CaptchaHost"), "web");
    let (v, _) = run_in(&dir, &["src/lib/captcha.ts:Result"]);
    assert!(v["layouts_draw"].as_array().unwrap().is_empty(), "types only: {v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The edit hook never marks a file as checked before it has something to check it against: an edit before the other
/// worktrees are read says nothing, and the next edit of that file gets the finding. A new finding on a file already
/// reported goes out too, once. A read that was cut short (a killed `hook warm`) is redone.
#[test]
fn hook_reports_findings_found_after_the_first_edit() {
    let dir = temp_repo("hook-late");
    let waterline = |args: &[&str], stdin: &str| {
        use std::io::Write;
        let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"))
            .args(args)
            .current_dir(&dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let git = |d: &std::path::Path, a: &[&str]| assert!(Command::new("git").args(a).current_dir(d).status().unwrap().success());
    let wt = dir.with_extension("wt");
    let _ = std::fs::remove_dir_all(&wt);
    git(&dir, &["worktree", "add", "-q", "-b", "other", wt.to_str().unwrap()]);
    let b = wt.join("src/components/ui/Button.tsx");
    std::fs::write(&b, std::fs::read_to_string(&b).unwrap().replace("<button", "<button data-x")).unwrap();
    let state = dir.join(".git/waterline");
    std::fs::create_dir_all(&state).unwrap();
    // A read is running (a fresh lock) and has found nothing yet.
    std::fs::write(state.join("warming"), "").unwrap();
    let edit = format!(r#"{{"session_id":"s1","tool_input":{{"file_path":"{}"}}}}"#, dir.join("src/components/ui/Button.tsx").display());
    assert_eq!(waterline(&["hook", "edit"], &edit), "", "nothing read yet");
    std::fs::remove_file(state.join("warming")).unwrap();
    waterline(&["hook", "warm"], "");
    let out = waterline(&["hook", "edit"], &edit);
    assert!(out.contains("other also changes Button"), "the next edit of the file gets it: {out}");
    assert_eq!(waterline(&["hook", "edit"], &edit), "", "once");
    // The other worktree changes one more declaration of the file: that is new, so it goes out once.
    std::fs::write(&b, std::fs::read_to_string(&b).unwrap().replace("= 44", "= 48")).unwrap();
    waterline(&["hook", "warm"], "");
    let out = waterline(&["hook", "edit"], &edit);
    assert!(out.contains("BUTTON_HEIGHT"), "{out}");
    assert_eq!(waterline(&["hook", "edit"], &edit), "");

    // A killed read: its lock is stale and its list unfinished. The next edit starts a new read, which finishes it.
    let kept = std::fs::read_to_string(state.join("others.json")).unwrap();
    std::fs::write(state.join("others.json"), kept.replace(r#""complete":true"#, r#""complete":false"#)).unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
    std::fs::write(state.join("warming"), "").unwrap();
    std::fs::File::options().write(true).open(state.join("warming")).unwrap().set_modified(old).unwrap();
    let edit2 = edit.replace("\"s1\"", "\"s2\"");
    let out = waterline(&["hook", "edit"], &edit2);
    assert!(out.contains("other also changes"), "what was read so far is used: {out}");
    let finished = (0..200).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        // Its lock goes last: until then it still writes to the directory removed below.
        std::fs::read_to_string(state.join("others.json")).is_ok_and(|t| t.contains(r#""complete":true"#)) && !state.join("warming").exists()
    });
    assert!(finished, "a new read finished the list");
    git(&dir, &["worktree", "remove", "--force", wt.to_str().unwrap()]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn codex_patch_checks_every_file() {
    let dir = temp_repo("patch");
    let edit = |session: &str, paths: &[&str]| {
        use std::io::Write;
        let changes: String = paths.iter().map(|p| format!("*** Update File: {p}\n@@\n+// x\n")).collect();
        let input = serde_json::json!({
            "session_id": session,
            "cwd": dir,
            "tool_name": "apply_patch",
            "tool_input": { "command": format!("*** Begin Patch\n{changes}*** End Patch") },
        });
        let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"))
            .args(["hook", "edit"])
            .current_dir(&dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let text = |out: &str| {
        let v: Value = serde_json::from_str(out).unwrap();
        v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
    };
    // A route after a component in one patch: the route's screen is said.
    let first = text(&edit("a", &["src/components/ui/Button.tsx", "src/app/about.tsx"]));
    assert!(first.contains("/about"), "{first}");
    // The same route alone later in the session: already said.
    assert_eq!(edit("a", &["src/app/about.tsx"]), "");
    // The other order says the same.
    assert_eq!(text(&edit("b", &["src/app/about.tsx", "src/components/ui/Button.tsx"])), first);
    // A patch naming the same file twice says it once.
    let twice = text(&edit("c", &["src/app/about.tsx", "src/app/about.tsx"]));
    assert_eq!(twice.matches("/about").count(), first.matches("/about").count());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn session_start_promises_only_what_runs() {
    use std::io::Write;
    let dir = temp_repo("start");
    let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .args(["hook", "start"])
        .current_dir(&dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(br#"{"session_id":"s","hook_event_name":"SessionStart"}"#).unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let text = v["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    // Boundary checks need a feature map; Codex gets no Stop hook, so it is told what to run instead.
    assert!(text.contains("when a feature map is configured"), "{text}");
    assert!(text.contains("in Codex, run `waterline --review --diff` before reporting done"), "{text}");
    // The start hook reads the other worktrees in the background (`hook warm`), which may still be writing its state
    // under .git: the cleanup must not fail the test.
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_platform_file_reached_only_through_another_platform_route_is_no_hit() {
    // Row uses `./Menu`: Menu.ios.tsx on ios, Menu.tsx elsewhere. `both`: whether the native route also renders Row.
    let repo = |both: bool| {
        let dir = std::env::temp_dir().join(format!("waterline-platform-chain-{both}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let row = "import { Row } from '../Row';\nexport default function Detail() { return <Row />; }\n";
        for (f, text) in [
            ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
            ("Menu.tsx", "export function Menu() { return null; }\n"),
            ("Menu.ios.tsx", "export function Menu() { return null; }\n"),
            ("Row.tsx", "import { Menu } from './Menu';\nexport function Row() { return <Menu />; }\n"),
            ("app/detail.tsx", if both { row } else { "export default function Detail() { return null; }\n" }),
            ("app/detail.web.tsx", row),
        ] {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
        assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());
        dir
    };
    let verify = |v: &Value| -> Vec<String> {
        ["ios", "android", "web"]
            .into_iter()
            .filter(|p| v["verify"][*p].as_array().is_some_and(|a| !a.is_empty()))
            .map(String::from)
            .collect()
    };

    // Only the web route renders Row, and on web `./Menu` is Menu.tsx: nothing draws Menu.ios.tsx.
    let dir = repo(false);
    let (v, _) = run_in(&dir, &["Menu.ios.tsx:Menu"]);
    assert_eq!(v["draws"].as_array().unwrap().len(), 0, "{v}");
    let (v, _) = run_in(&dir, &["--review", "--compact", "Menu.ios.tsx:Menu"]);
    assert!(verify(&v).is_empty(), "{v}");
    let (v, _) = run_in(&dir, &["Menu.tsx:Menu"]);
    assert_eq!(v["draws"][0]["platform"], "web", "{v}");
    assert_eq!(chain(&v["draws"][0])[0], "app/detail.web.tsx:Detail");
    std::fs::remove_dir_all(&dir).unwrap();

    // Both routes render Row: only ios covers Menu.ios.tsx, through the native route.
    let dir = repo(true);
    let (v, _) = run_in(&dir, &["Menu.ios.tsx:Menu"]);
    assert_eq!(v["draws"][0]["platform"], "ios", "{v}");
    assert_eq!(chain(&v["draws"][0])[0], "app/detail.tsx:Detail");
    let (v, _) = run_in(&dir, &["--review", "--compact", "Menu.ios.tsx:Menu"]);
    assert_eq!(verify(&v), ["ios"], "{v}");
    let (v, _) = run_in(&dir, &["--review", "--compact", "Menu.tsx:Menu"]);
    assert_eq!(verify(&v), ["android", "web"], "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_platform_check_joined_with_another_condition_still_limits_the_platform() {
    let dir = std::env::temp_dir().join(format!("waterline-platform-joined-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    for (f, text) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#),
        ("waterline.toml", "[verify]\nplatforms = [\"ios\", \"android\", \"web\"]\napp_id = \"com.example.demo\"\nscheme = \"demo\"\n"),
        ("Detail.tsx", "export function Detail() { return null; }\n"),
        ("app/a.tsx", "import { Slot } from '../Slot';\nexport default function A() { return <Slot />; }\n"),
        ("app/b.tsx", "import { Detail } from '../Detail';\nexport default function B() { return <Detail />; }\n"),
    ] {
        std::fs::write(dir.join(f), text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    let slot = |body: &str| {
        let text = format!(
            "import {{ Platform, useWindowDimensions }} from 'react-native';\nimport {{ Detail }} from './Detail';\n\
             export function Slot() {{\n  const wide = useWindowDimensions().width >= 600;\n  {body}\n}}\n"
        );
        std::fs::write(dir.join("Slot.tsx"), text).unwrap();
    };
    for (body, platform) in [
        // The check holds on native only, whatever the width.
        ("return Platform.OS !== 'web' && wide ? <Detail /> : null;", Some("native")),
        ("return wide && Platform.OS !== 'web' ? <Detail /> : null;", Some("native")),
        ("return Platform.OS !== 'web' && wide && <Detail />;", Some("native")),
        ("if (Platform.OS !== 'web' && wide) { return <Detail />; } return null;", Some("native")),
        ("const show = Platform.OS !== 'web' && wide; return show ? <Detail /> : null;", Some("native")),
        ("return !(Platform.OS === 'web' || wide) ? <Detail /> : null;", Some("native")),
        ("return Platform.OS === 'web' || wide ? null : <Detail />;", Some("native")),
        ("return Platform.OS === 'web' && wide ? <Detail /> : null;", Some("web")),
        ("return Platform.OS !== 'web' && Platform.OS !== 'ios' ? <Detail /> : null;", Some("android")),
        ("return Platform.OS === 'ios' || Platform.OS === 'android' ? <Detail /> : null;", Some("native")),
        // The outer check still counts, and so does each use.
        ("return Platform.OS === 'ios' ? (Platform.OS !== 'web' && wide ? <Detail /> : null) : null;", Some("ios")),
        ("return Platform.OS !== 'web' && wide ? <Detail /> : Platform.OS === 'ios' ? <Detail /> : null;", Some("native")),
        // The other arm also runs on native, when it is narrow, and an `||` lets every platform in.
        ("return Platform.OS !== 'web' && wide ? null : <Detail />;", None),
        ("return Platform.OS === 'web' && wide ? null : <Detail />;", None),
        ("return !(Platform.OS !== 'web' && wide) ? <Detail /> : null;", None),
        ("return Platform.OS !== 'web' || wide ? <Detail /> : null;", None),
    ] {
        slot(body);
        let (v, _) = run_in(&dir, &["Detail.tsx:Detail"]);
        let hit = v["draws"].as_array().unwrap().iter().find(|h| h["url"] == "/a").unwrap_or_else(|| panic!("{body}: {v}"));
        assert_eq!(hit["platform"].as_str(), platform, "{body}");
    }

    // So the review sends web to the screen that can show the change there.
    slot("return Platform.OS !== 'web' && wide ? <Detail /> : null;");
    let (v, _) = run_in(&dir, &["--review", "--compact", "Detail.tsx:Detail"]);
    let web = v["verify"]["web"].as_array().unwrap();
    assert_eq!(web.iter().map(|s| s["url"].as_str().unwrap()).collect::<Vec<_>>(), ["/b"], "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn timing_and_chain_come_from_paths_that_run_on_the_platform() {
    let dir = std::env::temp_dir().join(format!("waterline-platform-timing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        // Row calls `./Menu`: Menu.ios.tsx on ios, Menu.tsx elsewhere. The native route calls it on a press, the web
        // route while it draws.
        ("Menu.tsx", "export function show() { return null; }\n"),
        ("Menu.ios.tsx", "export function show() { return null; }\n"),
        ("Row.tsx", "import { show } from './Menu';\nexport function open() { return show(); }\n"),
        ("app/detail.tsx", "import { open } from '../Row';\nexport default function Detail() { return <Pressable onPress={() => open()} />; }\n"),
        ("app/detail.web.tsx", "import { open } from '../Row';\nexport default function Detail() { return open(); }\n"),
        // The web layout reads Shared while it draws only behind an ios guard, and on web only on a press.
        ("Shared.tsx", "export function read() { return null; }\n"),
        ("Check.tsx", "import { Platform } from 'react-native';\nimport { read } from './Shared';\nexport function Check() { return Platform.OS === 'ios' ? read() : null; }\n"),
        ("Callback.tsx", "import { read } from './Shared';\nexport function open() { return read(); }\n"),
        ("app/_layout.tsx", "export default function Layout() { return null; }\n"),
        ("app/_layout.web.tsx", "import { Check } from '../Check';\nimport { open } from '../Callback';\nexport default function Layout() { return <Pressable onPress={() => open()}><Check /></Pressable>; }\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());
    let files = |hit: &Value| -> Vec<String> { hit["chain"].as_array().unwrap().iter().map(|s| s["file"].as_str().unwrap().to_string()).collect() };

    let (v, _) = run_in(&dir, &["Menu.ios.tsx:show"]);
    let hit = &v["draws"][0];
    assert_eq!((hit["platform"].as_str(), hit["timing"].as_str()), (Some("ios"), Some("later")), "{v}");
    assert_eq!(files(hit), ["app/detail.tsx", "Row.tsx", "Menu.ios.tsx"]);
    // The plain file draws on web, so its earliest timing is render, through the web route.
    let (v, _) = run_in(&dir, &["Menu.tsx:show"]);
    assert_eq!(v["draws"][0]["timing"], "render", "{v}");
    assert_eq!(files(&v["draws"][0])[0], "app/detail.web.tsx");

    let (v, _) = run_in(&dir, &["Shared.tsx:read"]);
    let layout = &v["layouts_draw"][0];
    assert_eq!(layout["file"], "app/_layout.web.tsx", "{v}");
    assert_eq!((layout["platform"].as_str(), layout["timing"].as_str()), (Some("web"), Some("later")), "{v}");
    assert_eq!(files(layout), ["app/_layout.web.tsx", "Callback.tsx", "Shared.tsx"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn broad_tag_counts_the_screens_that_show_it() {
    // `drawn` of the a-routes render Tile; the rest of `screens` render nothing.
    let repo = |drawn: usize, screens: usize| {
        let dir = std::env::temp_dir().join(format!("waterline-broad-{drawn}-{screens}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app")).unwrap();
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"dependencies":{"expo-router":"*"}}"#).unwrap();
        std::fs::write(dir.join("ui/Tile.tsx"), "export function Tile() { return null; }\n").unwrap();
        for i in 0..screens {
            let text = if i < drawn {
                "import { Tile } from '../ui/Tile';\nexport default function Page() { return <Tile />; }\n"
            } else {
                "export default function Page() { return null; }\n"
            };
            let name = if i < drawn { format!("a{i}") } else { format!("b{i}") };
            std::fs::write(dir.join(format!("app/{name}.tsx")), text).unwrap();
        }
        assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
        assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());
        dir
    };
    // At the boundary (8 screens, half of 16): broad, with the count, and the screen to check is one that shows it.
    let dir = repo(8, 16);
    let t = text_in(&dir, &["--review", "ui/Tile.tsx:Tile"]);
    assert!(t.contains("[broad: 8/16 screens]"), "{t}");
    assert!(!t.contains("any screen"), "{t}");
    let (v, _) = run_in(&dir, &["--review", "ui/Tile.tsx:Tile"]);
    assert_eq!(v["changed"][0]["broad"], true, "{v}");
    for k in ["ios", "android", "web"] {
        let url = v["verify"][k][0]["screen"]["url"].as_str().unwrap();
        assert!(url.starts_with("/a"), "{k}: {url}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
    // Under half, or under 8: not broad.
    for (drawn, screens) in [(8, 17), (7, 14)] {
        let dir = repo(drawn, screens);
        let (v, _) = run_in(&dir, &["--review", "ui/Tile.tsx:Tile"]);
        assert!(v["changed"][0].get("broad").is_none(), "{drawn}/{screens}: {v}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn compare_splits_screens_by_both_and_each_only() {
    let repo = |tag: &str, files: &[(&str, &str)]| {
        let dir = std::env::temp_dir().join(format!("waterline-compare-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (f, text) in [("package.json", r#"{"dependencies":{"expo-router":"*"}}"#)].iter().chain(files) {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
        assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());
        dir
    };
    let group = |v: &Value, g: &str| -> Vec<(String, Option<String>)> {
        let g = v["groups"].as_array().unwrap().iter().find(|x| x["group"] == g).unwrap();
        g["list"].as_array().unwrap().iter().map(|s| (s["url"].as_str().unwrap().to_string(), s["platform"].as_str().map(String::from))).collect()
    };
    let all = |u: &str| (u.to_string(), None);

    // The issue's example: each reaches two screens, and only /both draws the two.
    let dir = repo(
        "issue",
        &[
            ("ui/Picker.tsx", "export function Picker() { return null; }\n"),
            ("ui/Badge.tsx", "export function Badge() { return null; }\n"),
            ("app/Picker.tsx", "import { Picker } from '../ui/Picker';\nexport default function Page() { return <Picker />; }\n"),
            ("app/Badge.tsx", "import { Badge } from '../ui/Badge';\nexport default function Page() { return <Badge />; }\n"),
            ("app/both.tsx", "import { Picker } from '../ui/Picker';\nimport { Badge } from '../ui/Badge';\nexport default function Page() { return <><Picker /><Badge /></>; }\n"),
        ],
    );
    let (v, code) = run_in(&dir, &["--review", "--compare", "ui/Picker.tsx:Picker", "ui/Badge.tsx:Badge"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["a"]["ids"], serde_json::json!(["ui/Picker.tsx:Picker"]));
    assert_eq!(group(&v, "both"), [all("/both")]);
    assert_eq!(group(&v, "a_only"), [all("/Picker")]);
    assert_eq!(group(&v, "b_only"), [all("/Badge")]);
    let t = text_in(&dir, &["--review", "--compare", "ui/Picker.tsx:Picker", "ui/Badge.tsx:Badge"]);
    assert!(t.contains("Picker only") && t.contains("/Picker") && t.contains("Badge only"), "{t}");
    // A subset: zero counts stay.
    let (v, _) = run_in(&dir, &["--review", "--compare", "app/both.tsx", "ui/Picker.tsx:Picker"]);
    let a_only = v["groups"].as_array().unwrap().iter().find(|x| x["group"] == "a_only").unwrap();
    assert_eq!((a_only["screens"].as_u64(), a_only["example"].is_null()), (Some(0), true), "{v}");
    let (_, code) = run_in(&dir, &["--review", "--compare", "ui/Picker.tsx:Picker"]);
    assert_eq!(code, 1, "two targets");
    std::fs::remove_dir_all(&dir).unwrap();

    // One URL, two platforms: Menu.ios.tsx draws /detail on ios, Menu.tsx on android and web. Not "both".
    let row = "import { Row } from '../Row';\nexport default function Detail() { return <Row />; }\n";
    let dir = repo(
        "platform",
        &[
            ("Menu.tsx", "export function Menu() { return null; }\n"),
            ("Menu.ios.tsx", "export function Menu() { return null; }\n"),
            ("Row.tsx", "import { Menu } from './Menu';\nexport function Row() { return <Menu />; }\n"),
            ("app/detail.tsx", row),
        ],
    );
    let (v, _) = run_in(&dir, &["--review", "--compare", "Menu.ios.tsx:Menu", "Menu.tsx:Menu"]);
    assert!(group(&v, "both").is_empty(), "{v}");
    assert_eq!(group(&v, "a_only"), [("/detail".to_string(), Some("ios".to_string()))]);
    assert_eq!(group(&v, "b_only"), [("/detail".to_string(), Some("not ios".to_string()))]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn surfaces_are_nodes_with_the_screens_that_show_them() {
    let dir = std::env::temp_dir().join(format!("waterline-surfaces-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("waterline.toml", "[surfaces]\nnotices = [\"src/notices.ts:CARDS\"]\n"),
        // The app's own primitive, a named surface on it with its Content part, and an ios file on a package one.
        ("ui/Sheet.tsx", "export function Sheet({ children }) { return children; }\n"),
        (
            "components/FinishSheet.tsx",
            "import { Sheet } from '../ui/Sheet';\nexport function FinishSheet() { return <Sheet><FinishSheetContent /></Sheet>; }\nexport function FinishSheetContent() { return null; }\n",
        ),
        ("components/FinishSheet.ios.tsx", "import BottomSheet from '@gorhom/bottom-sheet';\nexport function FinishSheet() { return <BottomSheet />; }\n"),
        // A surface around a surface, and a name with a suffix that renders no primitive.
        ("components/EndSheet.tsx", "import { FinishSheet } from './FinishSheet';\nexport function EndSheet() { return <FinishSheet />; }\n"),
        ("components/ColorPicker.tsx", "export function ColorPicker() { return null; }\n"),
        ("src/notices.ts", "export const CARDS = { streak: { title: 'Streak' }, backup: { title: 'Back up' } } as const;\n"),
        (
            "app/workout.tsx",
            "import { Alert } from 'react-native';\nimport { EndSheet } from '../components/EndSheet';\nimport { ColorPicker } from '../components/ColorPicker';\nexport default function Workout() {\n  const end = () => Alert.alert('Finish this workout?');\n  return <><EndSheet /><ColorPicker /></>;\n}\n",
        ),
        ("app/home.tsx", "import { CARDS } from '../src/notices';\nexport default function Home() { return CARDS.streak.title; }\n"),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let (v, code) = run_in(&dir, &["--surfaces"]);
    assert_eq!(code, 0, "{v}");
    let list = v["surfaces"].as_array().unwrap();
    let ids: Vec<&str> = list.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        ["sheet:EndSheet", "sheet:FinishSheet", "alert:Workout/Finish this workout?", "notice:backup", "notice:streak"],
        "{v}"
    );
    let get = |id: &str| list.iter().find(|s| s["id"] == id).unwrap();
    // FinishSheet, FinishSheetContent and the ios FinishSheet are one surface.
    assert_eq!(get("sheet:FinishSheet")["declarations"].as_array().unwrap().len(), 3, "{v}");
    assert_eq!(get("sheet:EndSheet")["how"], "renders FinishSheet");
    for id in ["sheet:FinishSheet", "alert:Workout/Finish this workout?"] {
        assert_eq!(get(id)["urls"], serde_json::json!(["/workout"]), "{id}: {v}");
    }
    assert_eq!(get("notice:streak")["urls"], serde_json::json!(["/home"]), "{v}");

    // One surface, with the chain to each screen.
    let (v, _) = run_in(&dir, &["--surface", "sheet:FinishSheet"]);
    let on = v["surface"]["shown_on"].as_array().unwrap();
    assert_eq!(on.len(), 1, "{v}");
    assert_eq!(on[0]["url"], "/workout");
    let (_, code) = run_in(&dir, &["--surface", "sheet:Nope"]);
    assert_ne!(code, 0);

    // The screen lists what it can open.
    let (v, _) = run_in(&dir, &["--screen", "/workout"]);
    let popups: Vec<&str> = v["screens"][0]["popups"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(popups, ["sheet:EndSheet", "sheet:FinishSheet", "alert:Workout/Finish this workout?"], "{v}");
    let t = text_in(&dir, &["--screen", "/workout"]);
    assert!(t.contains("Popups and cards: 3"), "{t}");
    let t = text_in(&dir, &["--surfaces"]);
    assert!(t.contains("sheet: 2") && t.contains("notice:streak"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn lookalikes_list_platform_versions_apart() {
    let dir = std::env::temp_dir().join(format!("waterline-lookalike-variants-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("app/detail.tsx", "import { Picker } from '../ui/Picker';\nexport default function Page() { return <Picker />; }\n"),
        ("app/other.tsx", "import { Picker } from '../local/Picker';\nexport default function Page() { return <Picker />; }\n"),
        ("ui/Picker.tsx", "export function Picker() { return null; }\n"),
        ("ui/Picker.ios.tsx", "export function Picker() { return null; }\n"),
        // Another module with the same name: an ordinary candidate.
        ("local/Picker.tsx", "export function Picker() { return null; }\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());
    let ids = |v: &Value, key: &str| -> Vec<String> {
        v["lookalikes"][0][key].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_string()).collect()
    };
    // Both directions: the plain file's iOS version, and the iOS file's plain version.
    for (target, twin, platform) in [
        ("ui/Picker.tsx:Picker", "ui/Picker.ios.tsx:Picker", Some("ios")),
        ("ui/Picker.ios.tsx:Picker", "ui/Picker.tsx:Picker", None),
    ] {
        let (v, code) = run_in(&dir, &[target, "--lookalikes"]);
        assert_eq!(code, 0, "{v}");
        assert_eq!(ids(&v, "candidates"), ["local/Picker.tsx:Picker"], "{target}: {v}");
        assert_eq!(ids(&v, "platform_variants"), [twin], "{target}: {v}");
        assert_eq!(v["lookalikes"][0]["platform_variants"][0]["platform"].as_str(), platform);
    }
    let t = text_in(&dir, &["ui/Picker.tsx:Picker", "--lookalikes"]);
    assert!(t.contains("Lookalikes of Picker: 1") && t.contains("Platform versions of Picker: 1"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn edges_name_the_control_that_opens_each_screen_and_popup() {
    let dir = std::env::temp_dir().join(format!("waterline-triggers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("waterline.toml", "[surfaces]\nlocale = \"src/locales/en.json\"\n"),
        ("src/locales/en.json", r#"{"workout":{"finish":"Finish workout"}}"#),
        (
            "components/FinishSheet.tsx",
            "import { BottomSheet } from '@gorhom/bottom-sheet';\nimport { router } from 'expo-router';\nexport function FinishSheet({ visible }) {\n  return <BottomSheet visible={visible}><Button title=\"See summary\" onPress={() => router.push('/summary')} /></BottomSheet>;\n}\n",
        ),
        (
            "app/workout.tsx",
            "import { useState } from 'react';\nimport { Alert } from 'react-native';\nimport { Link, router } from 'expo-router';\nimport { FinishSheet } from '../components/FinishSheet';\nexport default function Workout() {\n  const [open, setOpen] = useState(false);\n  const discard = () => Alert.alert('Discard this workout?');\n  useEffect(() => router.replace('/history'), []);\n  return (\n    <>\n      <Pressable onPress={() => setOpen(true)}><Text>{t('workout.finish')}</Text></Pressable>\n      <Button title=\"Discard\" onPress={discard} />\n      <Link href=\"/history\">History</Link>\n      <FinishSheet visible={open} />\n    </>\n  );\n}\n",
        ),
        ("app/summary.tsx", "export default function Summary() { return null; }\n"),
        ("app/history.tsx", "export default function History() { return null; }\n"),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let row = |e: &Value| {
        let t = &e["trigger"];
        let label = if t.is_null() { "-".to_string() } else { format!("{} {}", t["element"].as_str().unwrap(), t["label"].as_str().unwrap_or("?")) };
        format!("{} {} {} line {}", label, e["via"].as_str().unwrap(), e["to"].as_str().unwrap(), e["line"])
    };
    let (v, code) = run_in(&dir, &["--screen", "/workout"]);
    assert_eq!(code, 0, "{v}");
    let mut opens: Vec<String> = v["screens"][0]["opens"].as_array().unwrap().iter().map(row).collect();
    opens.sort();
    assert_eq!(
        opens,
        [
            "- replace screen:/history line 8",
            "Button Discard opens alert:Workout/Discard this workout? line 12",
            "Button See summary push screen:/summary line 4",
            "Link History link screen:/history line 13",
            "Pressable Finish workout opens sheet:FinishSheet line 11",
        ],
        "{v}"
    );
    // The translation key stays beside the text it resolved to.
    let finish = v["screens"][0]["opens"].as_array().unwrap().iter().find(|e| e["to"] == "sheet:FinishSheet").unwrap();
    assert_eq!(finish["trigger"]["key"], "workout.finish");
    assert_eq!(finish["from"], serde_json::json!(["screen:/workout"]));

    // A move inside a sheet comes from the sheet and from the screens that show it.
    let (v, _) = run_in(&dir, &["--screen", "/summary"]);
    let into = v["screens"][0]["reached_from"].as_array().unwrap();
    assert_eq!(into.len(), 1, "{v}");
    assert_eq!(into[0]["from"], serde_json::json!(["screen:/workout", "sheet:FinishSheet"]));

    let (v, _) = run_in(&dir, &["--surface", "sheet:FinishSheet"]);
    let by: Vec<String> = v["surface"]["opened_by"].as_array().unwrap().iter().map(row).collect();
    assert_eq!(by, ["Pressable Finish workout opens sheet:FinishSheet line 11"], "{v}");
    let t = text_in(&dir, &["--screen", "/workout"]);
    assert!(t.contains("Pressable \"Finish workout\"  opens sheet:FinishSheet"), "{t}");
    let (v, _) = run_in(&dir, &["--surfaces"]);
    assert_eq!(v["edges"].as_array().unwrap().len(), 5, "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn journeys_break_when_a_step_or_its_edge_is_gone() {
    let dir = std::env::temp_dir().join(format!("waterline-journeys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let journeys = r#"{ "lifter": [
        { "name": "Finish a workout", "steps": ["screen:/", "screen:/workout", "alert:Workout/Finish this workout?"] },
        { "name": "Settings, then home", "steps": ["screen:/settings", "screen:/"] },
        { "name": "Back home", "steps": ["screen:/workout", "screen:/"] },
        { "name": "Gone", "steps": ["screen:/", "sheet:Nope"] },
        { "name": "A card", "steps": ["screen:/", "notice:unpaid"] }
    ] }"#;
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("waterline.journeys.json", journeys),
        ("app/index.tsx", "import { Link } from 'expo-router';\nexport default function Home() { return <Link href=\"/workout\">Start</Link>; }\n"),
        ("app/settings.tsx", "import { Link } from 'expo-router';\nexport default function Settings() { return <Link href=\"/\">Home</Link>; }\n"),
        (
            "app/workout.tsx",
            "import { Alert } from 'react-native';\nexport default function Workout() {\n  return <Button title=\"Finish\" onPress={() => Alert.alert('Finish this workout?')} />;\n}\n",
        ),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let (v, code) = run_in(&dir, &["--journeys"]);
    assert_eq!(code, 2, "{v}");
    assert_eq!(v["ok"], false);
    let j = |name: &str| v["journeys"].as_array().unwrap().iter().find(|j| j["name"] == name).unwrap().clone();
    let finish = j("Finish a workout");
    assert_eq!(finish["ok"], true, "{v}");
    assert_eq!(finish["steps"][2]["edge"]["trigger"]["label"], "Finish");
    assert_eq!(j("Settings, then home")["ok"], true, "{v}");
    assert_eq!(j("Back home")["steps"][1]["problem"], "no edge from screen:/workout");
    assert_eq!(j("Gone")["steps"][1]["problem"], "names no screen or popup");
    assert_eq!(
        j("A card")["steps"][1]["problem"],
        "no notices are configured; name them with `notices` under `[surfaces]`"
    );

    // Only the journeys that connect: exit 0. A named file is read from the repo root.
    std::fs::write(dir.join("flows.json"), r#"{ "lifter": [ { "name": "Start", "steps": ["screen:/", "screen:/workout"] } ] }"#).unwrap();
    let (v, code) = run_in(&dir, &["--journeys", "flows.json"]);
    assert_eq!((code, &v["ok"]), (0, &Value::Bool(true)), "{v}");
    let t = text_in(&dir, &["--journeys", "flows.json"]);
    assert!(t.contains("all connect") && t.contains("Link \"Start\" link"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn lookalikes_leave_out_types() {
    let dir = std::env::temp_dir().join(format!("waterline-lookalike-types-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("app/form.tsx", "import { Input } from '../ui/Input';\nexport default function Form() { return <Input />; }\n"),
        ("ui/Input.tsx", "export function Input() { return null; }\n"),
        // A type alias and an interface draw nothing; a component on no screen is still a candidate.
        (
            "ui/More.tsx",
            "type Input = string;\ninterface ContactInput { name: string }\nexport function EmailInput() { return null; }\n",
        ),
        // A name that is both a type and a component is the component.
        ("ui/Phone.tsx", "export type PhoneInput = { n: string };\nexport function PhoneInput() { return null; }\n"),
        ("ui/Search.tsx", "export default interface SearchInput { q: string }\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());
    let (v, code) = run_in(&dir, &["ui/Input.tsx:Input", "--lookalikes"]);
    assert_eq!(code, 0, "{v}");
    let mut ids: Vec<&str> =
        v["lookalikes"][0]["candidates"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, ["ui/More.tsx:EmailInput", "ui/Phone.tsx:PhoneInput"], "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_popup_opened_by_its_own_button_is_reached_from_the_screen() {
    // #48: FilterMenu holds the button and the sheet it shows by state. A close-only handler opens nothing.
    let dir = std::env::temp_dir().join(format!("waterline-own-opener-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let menu = |open: &str| {
        format!(
            "import {{ ActionSheet }} from './ActionSheet';\nimport {{ useState }} from 'react';\nexport function FilterMenu() {{\n  const [open, setOpen] = useState(false);\n  return <><Pressable onPress={{() => setOpen({open})}} /><ActionSheet visible={{open}} onClose={{() => setOpen(false)}} /></>;\n}}\n"
        )
    };
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#.to_string()),
        ("app/demo.tsx", "import { FilterMenu } from '../ui/FilterMenu';\nexport default function Demo() { return <FilterMenu />; }\n".to_string()),
        ("ui/ActionSheet.tsx", "export function ActionSheet({ visible }) { return null; }\n".to_string()),
        ("ui/FilterMenu.tsx", menu("true")),
        ("journeys.json", r#"{ "tester": [ { "name": "Filter", "steps": ["screen:/demo", "sheet:FilterMenu"] } ] }"#.to_string()),
    ];
    for (f, text) in &files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let (v, code) = run_in(&dir, &["--journeys", "journeys.json"]);
    assert_eq!(code, 0, "{v}");
    let (v, _) = run_in(&dir, &["--surface", "sheet:FilterMenu"]);
    let by = v["surface"]["opened_by"].as_array().unwrap();
    assert_eq!(by.len(), 1, "{v}");
    assert_eq!(by[0]["trigger"]["element"], "Pressable");
    // From the screen, not from the sheet itself.
    assert_eq!(by[0]["from"], serde_json::json!(["screen:/demo"]));

    // Negative control: the button only closes the sheet, so nothing opens it.
    std::fs::write(dir.join("ui/FilterMenu.tsx"), menu("false")).unwrap();
    let (v, code) = run_in(&dir, &["--journeys", "journeys.json"]);
    assert_eq!(code, 2, "{v}");
    let (v, _) = run_in(&dir, &["--surface", "sheet:FilterMenu"]);
    assert_eq!(v["surface"]["opened_by"], serde_json::json!([]), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_popup_shown_through_a_transparent_wrapper_is_reached_from_the_screen() {
    // #120: the screen owns the state and the button; PriceEditor only draws the sheet, through a second wrapper.
    let dir = std::env::temp_dir().join(format!("waterline-wrapped-sheet-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let editor = "import { PriceBox } from './PriceBox';\nexport function PriceEditor() { return <PriceBox />; }\n";
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#),
        (
            "app/index.tsx",
            "import { PriceEditor } from '../ui/PriceEditor';\nimport { useState } from 'react';\nimport { Button } from 'react-native';\nexport default function Info() {\n  const [open, setOpen] = useState(false);\n  return <><Button title=\"Edit\" onPress={() => setOpen(true)} />{open ? <PriceEditor /> : null}</>;\n}\n",
        ),
        ("ui/PriceEditor.tsx", editor),
        ("ui/PriceBox.tsx", "import { PriceSheet } from './PriceSheet';\nexport const PriceBox = () => <PriceSheet />;\n"),
        ("ui/PriceSheet.tsx", "import { Sheet } from './Sheet';\nexport function PriceSheet() { return <Sheet title=\"Price\" />; }\n"),
        ("ui/Sheet.tsx", "import { Modal } from 'react-native';\nexport function Sheet() { return <Modal />; }\n"),
        ("journeys.json", r#"{ "user": [ { "name": "Edit", "steps": ["screen:/", "sheet:PriceSheet"] } ] }"#),
    ];
    for (f, text) in &files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let (v, code) = run_in(&dir, &["--journeys", "journeys.json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["journeys"][0]["steps"][1]["edge"]["trigger"]["label"], "Edit", "{v}");

    // Negative controls: a wrapper with its own condition, and one with its own opener, decide when the sheet shows.
    for own in [
        "import { PriceSheet } from './PriceSheet';\nexport function PriceEditor() { return ready ? <PriceSheet /> : null; }\n",
        "import { PriceSheet } from './PriceSheet';\nimport { useState } from 'react';\nexport function PriceEditor() {\n  const [on, setOn] = useState(false);\n  return <PriceSheet visible={on} />;\n}\n",
        "import { PriceSheet } from './PriceSheet';\nimport { useState } from 'react';\nexport function PriceEditor() {\n  const [on, setOn] = useState(false);\n  return <><Button title=\"Own\" onPress={() => setOn(true)} />{on && <PriceSheet />}</>;\n}\n",
    ] {
        std::fs::write(dir.join("ui/PriceEditor.tsx"), own).unwrap();
        let (v, _) = run_in(&dir, &["--surface", "sheet:PriceSheet"]);
        let by = v["surface"]["opened_by"].as_array().unwrap();
        assert!(by.iter().all(|e| e["trigger"]["label"] != "Edit"), "{own}\n{v}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn brief_says_screen_for_one_and_screens_for_more() {
    // #63
    let brief = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(fixture("expo")).arg("--brief").args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").to_string()
    };
    let one = brief(&["src/app/about.tsx"]);
    assert!(one.ends_with("1 file changed · 1 screen draws it"), "{one}");
    let none = brief(&["src/components/TabBar.tsx"]);
    assert!(none.ends_with("1 file changed · 0 screens draw it"), "{none}");
}

#[test]
fn a_static_route_link_does_not_open_its_dynamic_sibling() {
    // #83: Expo Router resolves `/track/picker` to `track/picker.tsx`, never `track/[id].tsx`.
    let dir = std::env::temp_dir().join(format!("waterline-static-wins-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        (
            "app/player.tsx",
            "import { router } from 'expo-router';\nexport default function Player({ id }) {\n  return <>\n    <Button title=\"Pick\" onPress={() => router.push('/track/picker')} />\n    <Button title=\"Edit\" onPress={() => router.push({ pathname: '/track/new', params: { id } })} />\n    <Button title=\"Open\" onPress={() => router.push(`/track/${id}`)} />\n  </>;\n}\n",
        ),
        ("app/track/picker.tsx", "export default function Picker() { return null; }\n"),
        ("app/track/new.tsx", "export default function New() { return null; }\n"),
        ("app/(tabs)/track/[id].tsx", "export default function Track() { return null; }\n"),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let (v, code) = run_in(&dir, &["--screen", "/player"]);
    assert_eq!(code, 0, "{v}");
    let mut opens: Vec<String> = v["screens"][0]["opens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| format!("{} {}", e["trigger"]["label"].as_str().unwrap(), e["to"].as_str().unwrap()))
        .collect();
    opens.sort();
    // The template link may open any of them; the literal ones open only their own route.
    assert_eq!(
        opens,
        [
            "Edit screen:/track/new",
            "Open screen:/track/[id]",
            "Open screen:/track/new",
            "Open screen:/track/picker",
            "Pick screen:/track/picker",
        ],
        "{v}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_link_to_a_dynamic_route_does_not_open_its_static_siblings() {
    // #157: `pathname: '/recipe/[id]'` names `recipe/[id].tsx` itself, never `recipe/new.tsx`.
    let dir = std::env::temp_dir().join(format!("waterline-own-pattern-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        (
            "app/home.tsx",
            "import { router } from 'expo-router';\nexport default function Home({ id }) {\n  return <>\n    <Button title=\"Open\" onPress={() => router.push({ pathname: '/recipe/[id]', params: { id } })} />\n    <Button title=\"New\" onPress={() => router.push('/recipe/new')} />\n    <Button title=\"Any\" onPress={() => router.push(`/recipe/${id}`)} />\n  </>;\n}\n",
        ),
        ("app/recipe/picker.tsx", "export default function Picker() { return null; }\n"),
        ("app/recipe/new.tsx", "export default function New() { return null; }\n"),
        ("app/(tabs)/recipe/[id].tsx", "export default function Recipe() { return null; }\n"),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let (v, code) = run_in(&dir, &["--screen", "/home"]);
    assert_eq!(code, 0, "{v}");
    let mut opens: Vec<String> = v["screens"][0]["opens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| format!("{} {}", e["trigger"]["label"].as_str().unwrap(), e["to"].as_str().unwrap()))
        .collect();
    opens.sort();
    // The template link may open any of them; the link that names a route's pattern opens only that route.
    assert_eq!(
        opens,
        [
            "Any screen:/recipe/[id]",
            "Any screen:/recipe/new",
            "Any screen:/recipe/picker",
            "New screen:/recipe/new",
            "Open screen:/recipe/[id]",
        ],
        "{v}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_notice_card_held_in_a_local_connects_its_screen_to_where_the_card_goes() {
    let dir = std::env::temp_dir().join(format!("waterline-notice-local-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let journeys = r#"{ "listener": [
        { "name": "Resume a session left open", "steps": ["screen:/", "notice:unfinished", "screen:/player"] }
    ] }"#;
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        (
            "waterline.toml",
            "[surfaces]\nnotices = [\"components/home/NoticeSlot:NoticeSlot.cards\", \"home/NoticeSlot.tsx:copy\", \"components/Nope.tsx:cards\", \"components/home/NoticeSlot.tsx:missing\"]\n",
        ),
        ("waterline.journeys.json", journeys),
        (
            "components/home/NoticeSlot.tsx",
            "import { ResumeCard } from './ResumeCard';\nimport { ReminderCard } from './ReminderCard';\nexport function NoticeSlot() {\n  const unfinished = useUnfinished();\n  const cards = {\n    unfinished: unfinished ? <ResumeCard ask={unfinished} /> : null,\n    reminder: <ReminderCard />,\n  };\n  const copy = { unfinished: { title: unfinished?.title }, reminder: { title: 'Reminder' } };\n  return cards.unfinished;\n}\n",
        ),
        (
            "components/home/ResumeCard.tsx",
            "import { router } from 'expo-router';\nexport function ResumeCard() { return <Button title=\"Resume\" onPress={() => router.push('/player')} />; }\n",
        ),
        ("components/home/ReminderCard.tsx", "export function ReminderCard() { return null; }\n"),
        ("app/index.tsx", "import { NoticeSlot } from '../components/home/NoticeSlot';\nexport default function Home() { return <NoticeSlot />; }\n"),
        ("app/player.tsx", "export default function Player() { return null; }\n"),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    // A local of a function, by `Function.name` or by its bare name; the path without its extension, or its end.
    let (v, code) = run_in(&dir, &["--surfaces"]);
    assert_eq!(code, 0, "{v}");
    let ids: Vec<&str> = v["surfaces"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["notice:reminder", "notice:unfinished"], "{v}");
    let notice = v["surfaces"].as_array().unwrap().iter().find(|s| s["id"] == "notice:unfinished").unwrap();
    assert_eq!(notice["urls"], serde_json::json!(["/"]), "{v}");
    // A spec that matches nothing says which part failed.
    assert_eq!(
        v["problems"],
        serde_json::json!([
            "notices: home/NoticeSlot.tsx:copy: `unfinished` is already notice:unfinished, from components/home/NoticeSlot:NoticeSlot.cards",
            "notices: home/NoticeSlot.tsx:copy: `reminder` is already notice:reminder, from components/home/NoticeSlot:NoticeSlot.cards",
            "notices: components/Nope.tsx:cards: no source file components/Nope.tsx (give its path from the repo root)",
            "notices: components/home/NoticeSlot.tsx:missing: components/home/NoticeSlot.tsx has no object `missing`",
        ]),
        "{v}"
    );
    let t = text_in(&dir, &["--surfaces"]);
    assert!(t.contains("Problems with [surfaces]: 4") && t.contains("no object `missing`"), "{t}");
    let t = text_in(&dir, &["--doctor"]);
    assert!(t.contains("Notices") && t.contains("2 keys: unfinished, reminder") && t.contains("matches nothing: no source file"), "{t}");

    // The screen shows the notice, and the card's button goes on from it.
    let (v, code) = run_in(&dir, &["--journeys"]);
    assert_eq!(code, 0, "{v}");
    let steps = &v["journeys"][0]["steps"];
    assert_eq!(steps[1]["edge"]["via"], "shows", "{v}");
    assert_eq!(steps[2]["edge"]["trigger"]["label"], "Resume", "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn popup_ids_come_from_the_outermost_primitive_the_helper_call_and_the_title() {
    let dir = std::env::temp_dir().join(format!("waterline-popup-ids-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let journeys = r#"{ "listener": [
        { "name": "Finish", "steps": ["screen:/player", "modal:FinishConfirm/Finish this session?", "screen:/done"] },
        { "name": "Clear, by the helper", "steps": ["screen:/", "alert:confirmDestructive/Clear the list?"] },
        { "name": "Clear, with no title", "steps": ["screen:/", "alert:Home"] },
        { "name": "Info", "steps": ["screen:/player", "modal:Player/About"] },
        { "name": "Two of them", "steps": ["alert:Player"] }
    ] }"#;
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        (
            "waterline.toml",
            "[surfaces]\nprimitives = { sheet = [\"Sheet\"], menu = [\"PopUp\", \"Menu\"], modal = [\"AlertDialog\"] }\ncalls = { alert = [\"Alert.alert\", \"confirmDestructive\"] }\nlocale = \"en.json\"\n",
        ),
        ("en.json", r#"{ "finish": { "title": "Finish this session?" }, "clear": { "title": "Clear the list?" } }"#),
        ("waterline.journeys.json", journeys),
        ("ui/PopUp.tsx", "export function PopUp() { return null; }\n"),
        ("ui/Sheet.tsx", "export function Sheet({ children }) { return children; }\n"),
        ("ui/AlertDialog.tsx", "export function AlertDialog() { return null; }\n"),
        // The menu is imported first and drawn inside the sheet.
        (
            "components/ShareSheet.tsx",
            "import { PopUp } from '../ui/PopUp';\nimport { Sheet } from '../ui/Sheet';\nexport function ShareSheet() { return <Sheet><Row><PopUp title=\"Sort\" /></Row></Sheet>; }\n",
        ),
        // No suffix, and nothing but the primitive: the component is the popup.
        (
            "components/FinishConfirm.tsx",
            "import { router } from 'expo-router';\nimport { AlertDialog } from '../ui/AlertDialog';\nexport function FinishConfirm({ visible }) {\n  return <AlertDialog visible={visible} title={t('finish.title')} onConfirm={() => router.replace('/done')} />;\n}\n",
        ),
        (
            "lib/confirm.ts",
            "import { Alert } from 'react-native';\nfunction ask(title) { Alert.alert(title); }\nexport function confirmDestructive({ title }) { ask(title); }\n",
        ),
        // `Menu` from an icon package is a picture.
        (
            "app/index.tsx",
            "import { Menu } from 'lucide-react-native';\nimport { ShareSheet } from '../components/ShareSheet';\nimport { confirmDestructive } from '../lib/confirm';\nexport default function Home() {\n  return <><Menu /><ShareSheet /><Button title=\"Clear\" onPress={() => confirmDestructive({ message: 'x', title: t('clear.title') })} /></>;\n}\n",
        ),
        (
            "app/player.tsx",
            "import { useState } from 'react';\nimport { Alert } from 'react-native';\nimport { AlertDialog } from '../ui/AlertDialog';\nimport { FinishConfirm } from '../components/FinishConfirm';\nexport default function Player() {\n  const [open, setOpen] = useState(false);\n  const [info, setInfo] = useState(false);\n  const a = () => Alert.alert('One');\n  const b = () => Alert.alert('Two');\n  return <><Button title=\"Finish\" onPress={() => setOpen(true)} /><Button title=\"Info\" onPress={() => setInfo(true)} /><FinishConfirm visible={open} /><AlertDialog title=\"About\" visible={info} /><AlertDialog visible={false} title={t('gone.key')} /></>;\n}\n",
        ),
        ("app/done.tsx", "export default function Done() { return null; }\n"),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let (v, code) = run_in(&dir, &["--surfaces"]);
    assert_eq!(code, 0, "{v}");
    let ids: Vec<&str> = v["surfaces"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "sheet:ShareSheet",
            "modal:FinishConfirm/Finish this session?",
            "modal:Player/About",
            "modal:Player/t(gone.key)",
            "alert:Home/Clear the list?",
            "alert:Player/One",
            "alert:Player/Two",
            "alert:ask",
        ],
        "{v}"
    );
    assert_eq!(v["surfaces"][0]["how"], "renders Sheet", "{v}");

    let (v, code) = run_in(&dir, &["--journeys"]);
    assert_eq!(code, 2, "{v}");
    let j = v["journeys"].as_array().unwrap();
    for x in &j[..4] {
        assert_eq!(x["ok"], true, "{x}");
    }
    let label = |i: usize, s: usize| j[i]["steps"][s]["edge"]["trigger"]["label"].clone();
    assert_eq!((label(0, 1), label(1, 1), label(3, 1)), ("Finish".into(), "Clear".into(), "Info".into()), "{v}");
    assert_eq!(j[4]["steps"][0]["problem"], "names 2 popups: alert:Player/One, alert:Player/Two", "{v}");

    // An alias names the surface for `--surface` too.
    let (v, code) = run_in(&dir, &["--surface", "alert:confirmDestructive/Clear the list?"]);
    assert_eq!((code, v["surface"]["id"].as_str()), (0, Some("alert:Home/Clear the list?")), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_popup_title_held_in_a_const_is_read_as_if_written_in_place() {
    let dir = std::env::temp_dir().join(format!("waterline-const-titles-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        (
            "waterline.toml",
            "[surfaces]\nprimitives = { alert = [\"AlertDialog\"] }\ncalls = { alert = [\"Alert.alert\", \"confirm\"] }\nlocale = \"en.json\"\n",
        ),
        ("en.json", r#"{ "order": { "send": "Send this order?", "drop": "Drop this order?" } }"#),
        ("ui/AlertDialog.tsx", "export function AlertDialog() { return null; }\n"),
        (
            "components/asks.tsx",
            r#"import { Alert } from 'react-native';
import { SHARED } from './shared';
const TOP = 'Leave?' as const;
const SAME = TOP;
export function askConst() { const title = t('order.drop'); Alert.alert(title); }
export function askTop() { Alert.alert(SAME); }
export function askOption() { const title = 'Option?'; confirm({ title, message: 'x' }); }
export function askPlain() { confirm(TOP); }
export function askChoice(a) { Alert.alert(a ? t('order.send') : t('order.drop')); }
export function askLet() { let title = 'One'; title = 'Two'; Alert.alert(title); }
export function askParam(TOP) { Alert.alert(TOP); }
export function askImported() { Alert.alert(SHARED); }
"#,
        ),
        ("components/shared.ts", "export const SHARED = 'Shared?';\n"),
        (
            "app/index.tsx",
            r#"import { useState } from 'react';
import { Alert } from 'react-native';
import { AlertDialog } from '../ui/AlertDialog';
export default function Home() {
  const [open, setOpen] = useState(false);
  const title = t('order.drop');
  const askConst = () => { const title = t('order.send'); Alert.alert(title); };
  return <><Button label="Drop" onPress={() => setOpen(true)} /><Button label="Send" onPress={askConst} /><AlertDialog visible={open} title={title} /></>;
}
"#,
        ),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let (v, code) = run_in(&dir, &["--surfaces"]);
    assert_eq!(code, 0, "{v}");
    let ids: Vec<&str> = v["surfaces"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "alert:Home/Drop this order?",
            "alert:Home/Send this order?",
            "alert:askChoice",
            "alert:askConst/Drop this order?",
            "alert:askImported",
            "alert:askLet",
            "alert:askOption/Option?",
            "alert:askParam",
            "alert:askPlain/Leave?",
            "alert:askTop/Leave?",
        ],
        "{v}"
    );

    // The edge that opens each popup reads the same title.
    for (id, label) in [("alert:Home/Drop this order?", "Drop"), ("alert:Home/Send this order?", "Send")] {
        let (v, _) = run_in(&dir, &["--surface", id]);
        assert_eq!(v["surface"]["opened_by"][0]["trigger"]["label"], label, "{v}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_move_through_an_href_helper_goes_where_the_helper_returns() {
    let dir = std::env::temp_dir().join(format!("waterline-href-helper-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        (
            "waterline.journeys.json",
            r#"{ "listener": [
                { "name": "Playlist", "steps": ["screen:/library", "screen:/playlist/[id]"] },
                { "name": "Body", "steps": ["screen:/library", "screen:/stats/body"] },
                { "name": "All stats", "steps": ["screen:/library", "screen:/stats"] }
            ] }"#,
        ),
        (
            "lib/nav.ts",
            "export const playlistHref = (id: string): Href => ({ pathname: '/playlist/[id]', params: { id } });\nexport function statsHref(kind) {\n  if (kind === 'body') return '/stats/body';\n  return { pathname: '/stats' };\n}\nexport const title = (id) => `Playlist ${id}`;\n",
        ),
        // Through a barrel, renamed, and as a namespace.
        ("lib/index.ts", "export * from './nav';\n"),
        (
            "components/LibraryList.tsx",
            "import { router } from 'expo-router';\nimport { playlistHref as to } from '../lib';\nimport * as nav from '../lib/nav';\nexport function LibraryList() {\n  const open = (p) => router.push(to(p.id));\n  return <><Row title=\"Mix\" onPress={() => open(p)} /><Link href={nav.statsHref('body')}>Stats</Link></>;\n}\n",
        ),
        ("app/library.tsx", "import { LibraryList } from '../components/LibraryList';\nexport default function Library() { return <LibraryList />; }\n"),
        ("app/playlist/[id].tsx", "export default function Playlist() { return null; }\n"),
        ("app/stats/index.tsx", "export default function Stats() { return null; }\n"),
        ("app/stats/body.tsx", "export default function Body() { return null; }\n"),
    ];
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    assert!(Command::new("git").args(["add", "-A"]).current_dir(&dir).status().unwrap().success());

    let (v, code) = run_in(&dir, &["--journeys"]);
    assert_eq!(code, 0, "{v}");
    let edge = |i: usize| v["journeys"][i]["steps"][1]["edge"].clone();
    let by = |e: Value| (e["via"].clone(), e["trigger"]["label"].clone(), e["file"].clone());
    assert_eq!(by(edge(0)), ("push".into(), "Mix".into(), "components/LibraryList.tsx".into()), "{v}");
    assert_eq!(by(edge(1)), ("link".into(), "Stats".into(), "components/LibraryList.tsx".into()), "{v}");
    let (v, _) = run_in(&dir, &["--screen", "/library"]);
    assert_eq!(v["screens"][0]["opens"].as_array().unwrap().len(), 3, "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}
