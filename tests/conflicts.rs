//! `--conflicts`: change sets from git worktrees and from `--set`, compared on the expo fixture.

mod common;
use common::*;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git").args(args).current_dir(dir).output().unwrap().status.success();
    assert!(ok, "git {args:?}");
}

fn edit(dir: &Path, file: &str, from: &str, to: &str) {
    let f = dir.join(file);
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(text.contains(from), "{file} has no {from}");
    std::fs::write(&f, text.replace(from, to)).unwrap();
}

#[test]
fn worktrees_and_declared_sets() {
    let main = temp_repo("conflicts");
    let a = main.with_extension("a");
    let b = main.with_extension("b");
    for (dir, branch) in [(&a, "button"), (&b, "card")] {
        let _ = std::fs::remove_dir_all(dir);
        git(&main, &["worktree", "add", "-q", "-b", branch, dir.to_str().unwrap()]);
    }
    // `button` changes Button; `card` changes Card, which draws Button; nothing changes in the main checkout.
    edit(&a, "src/components/ui/Button.tsx", "<button />", "<button type='button' />");
    edit(&b, "src/components/ui/Card.tsx", "<div>", "<section>");
    edit(&b, "src/components/ui/Card.tsx", "</div>", "</section>");

    // Nothing picked: a list of worktrees, no graph built.
    let (v, code) = run_in(&main, &["--conflicts"]);
    assert_eq!(code, 0);
    assert_eq!(v["worktrees"], 3);
    assert_eq!(v["active"].as_array().unwrap().len(), 3);
    assert!(v.get("sets").is_none());

    // One picked by branch: only that one is built.
    let (v, _) = run_in(&main, &["--conflicts", "--diff", "main", "--worktree", "card"]);
    let names: Vec<&str> = v["sets"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["card"]);

    let (v, code) = run_in(&main, &["--conflicts", "--diff", "main", "--all-worktrees"]);
    assert_eq!(code, 0);
    let names: Vec<&str> = v["sets"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["button", "card"]);
    assert_eq!(v["clean"], 1);
    let c = &v["conflicts"][0];
    assert_eq!(c["kind"], "builds_on");
    assert_eq!(c["set"], "card");
    assert_eq!(c["on"], "button");
    assert_eq!(c["declaration"], serde_json::json!({ "id": "src/components/ui/Button.tsx:Button", "line": 1 }));
    assert_eq!(
        c["chain"],
        serde_json::json!([
            { "id": "src/components/ui/Card.tsx:Card", "line": 2 },
            { "id": "src/components/ui/Button.tsx:Button", "line": 1 }
        ])
    );
    assert_eq!(c["note"], serde_json::Value::Null);
    assert_eq!(v["conflicts"].as_array().unwrap().len(), 1);
    assert_eq!(v["order"]["layers"], serde_json::json!([["button"], ["card"]]));
    assert_eq!(v["order"]["advisory"], true);
    assert_eq!(v["sets"][0]["graph"]["unresolved"], 0);

    // A planned change to Button: the same declaration as `button`, so those two coordinate.
    let (v, code) = run_in(
        &main,
        &["--conflicts", "--diff", "main", "--all-worktrees", "--set", "plan=src/components/ui/Button.tsx:Button", "--fail-on", "same"],
    );
    assert_eq!(code, 2);
    let same: Vec<_> = v["conflicts"].as_array().unwrap().iter().filter(|c| c["kind"] == "same").collect();
    assert_eq!(same.len(), 1);
    assert_eq!(same[0]["sets"], serde_json::json!(["button", "plan"]));
    assert_eq!(same[0]["declarations"][0]["lines"], serde_json::json!({ "button": 1, "plan": 1 }));
    assert_eq!(v["order"]["coordinate"], serde_json::json!(["button", "plan"]));

    // A route path with commas is one target; the same name twice adds a target.
    let (v, _) = run_in(
        &main,
        &[
            "--conflicts", "--diff", "main", "--worktree", a.to_str().unwrap(),
            "--set", "post=src/app/(tabs)/(home,feed)/post/[id].tsx:Post",
            "--set", "post=src/components/ui/Card.tsx:Card",
        ],
    );
    assert_eq!(
        v["sets"][1]["changed"],
        serde_json::json!(["src/app/(tabs)/(home,feed)/post/[id].tsx:Post", "src/components/ui/Card.tsx:Card"])
    );
    assert_eq!(v["conflicts"][0]["kind"], "builds_on");
    assert_eq!(v["conflicts"][0]["set"], "post");

    git(&main, &["worktree", "remove", "--force", a.to_str().unwrap()]);
    git(&main, &["worktree", "remove", "--force", b.to_str().unwrap()]);
    std::fs::remove_dir_all(&main).unwrap();
}

#[test]
fn a_deleted_or_renamed_declaration_is_a_change() {
    let main = temp_repo("conflicts-removed");
    let wt = main.with_extension("rm");
    let _ = std::fs::remove_dir_all(&wt);
    git(&main, &["worktree", "add", "-q", "-b", "rename", wt.to_str().unwrap()]);
    // Rename Card to Tile: the id `Card.tsx:Card` is gone from this branch.
    edit(&wt, "src/components/ui/Card.tsx", "function Card(", "function Tile(");
    // A planned change to the home screen, which draws Card.
    let (v, _) = run_in(
        &main,
        &["--conflicts", "--diff", "main", "--worktree", "rename", "--set", "home=src/app/(tabs)/(home)/index.tsx"],
    );
    assert_eq!(v["sets"][0]["removed"], serde_json::json!(["src/components/ui/Card.tsx:Card"]));
    let c = &v["conflicts"][0];
    assert_eq!(c["kind"], "builds_on");
    assert_eq!(c["set"], "home");
    assert_eq!(c["on"], "rename");
    assert_eq!(c["declaration"]["id"], "src/components/ui/Card.tsx:Card");

    // Deleting the whole file removes every id in it.
    std::fs::remove_file(wt.join("src/components/ui/Card.tsx")).unwrap();
    let (v, _) = run_in(&main, &["--conflicts", "--diff", "main", "--worktree", "rename"]);
    assert_eq!(v["sets"][0]["removed"], serde_json::json!(["src/components/ui/Card.tsx:Card"]));

    git(&main, &["worktree", "remove", "--force", wt.to_str().unwrap()]);
    std::fs::remove_dir_all(&main).unwrap();
}

#[test]
fn brief_is_silent_without_conflicts() {
    let main = temp_repo("conflicts-quiet");
    let out = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .args(["--repo", main.to_str().unwrap(), "--conflicts", "--brief", "--diff", "main", "--all-worktrees"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty(), "{}", String::from_utf8_lossy(&out.stdout));
    std::fs::remove_dir_all(&main).unwrap();
}

/// A shape seen in a real app (an ActionSheet): one screen reaches the shared component through the `ui/index.ts` barrel, another
/// through an intermediate component. A change to the component must reach both, not only the one a review would
/// pick to check.
#[test]
fn a_shared_component_reaches_both_planned_screens() {
    let (v, _) = run_in(
        &fixture("expo"),
        &[
            "--conflicts", "--diff", "HEAD",
            "--set", "menu=src/components/ui/Button.tsx:Button",
            "--set", "about=src/screens/About.tsx:About",
            "--set", "home=src/app/(tabs)/(home)/index.tsx:Home",
        ],
    );
    let mut on_menu: Vec<(String, Vec<String>)> = v["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["kind"] == "builds_on" && c["on"] == "menu")
        .map(|c| {
            let hops = c["chain"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap().to_string()).collect();
            (c["set"].as_str().unwrap().to_string(), hops)
        })
        .collect();
    on_menu.sort();
    assert_eq!(
        on_menu,
        [
            (
                "about".to_string(),
                vec![
                    "src/screens/About.tsx:About".to_string(),
                    "src/components/ui/index.ts:Button".to_string(),
                    "src/components/ui/Button.tsx:Button".to_string()
                ]
            ),
            (
                "home".to_string(),
                vec![
                    "src/app/(tabs)/(home)/index.tsx:Home".to_string(),
                    "src/components/ui/index.ts:Card".to_string(),
                    "src/components/ui/Card.tsx:Card".to_string(),
                    "src/components/ui/Button.tsx:Button".to_string()
                ]
            ),
        ]
    );
    assert_eq!(v["order"]["layers"], serde_json::json!([["menu"], ["about", "home"]]));
}

/// Two worktrees branched from shared work past the base: what both inherited is no conflict between them.
#[test]
fn changes_inherited_from_a_shared_fork_do_not_count() {
    let main = temp_repo("conflicts-fork");
    git(&main, &["checkout", "-q", "-b", "shared"]);
    edit(&main, "src/components/ui/Button.tsx", "<button />", "<button type='button' />");
    git(&main, &["commit", "-qam", "shared work"]);
    git(&main, &["checkout", "-q", "main"]);
    let x = main.with_extension("x");
    let y = main.with_extension("y");
    for (dir, branch) in [(&x, "x"), (&y, "y")] {
        let _ = std::fs::remove_dir_all(dir);
        git(&main, &["worktree", "add", "-q", "-b", branch, dir.to_str().unwrap(), "shared"]);
    }
    // Only x changes app code after the fork; y adds a doc, which the graph does not read.
    edit(&x, "src/components/ui/Card.tsx", "<div>", "<section>");
    edit(&x, "src/components/ui/Card.tsx", "</div>", "</section>");
    std::fs::write(y.join("NOTES.md"), "notes\n").unwrap();
    git(&y, &["add", "NOTES.md"]);
    let (v, code) = run_in(&main, &["--conflicts", "--diff", "main", "--worktree", "x", "--worktree", "y", "--fail-on", "same"]);
    assert_eq!(code, 0, "{v}");
    let kinds: Vec<&str> = v["conflicts"].as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap()).collect();
    assert!(!kinds.contains(&"same") && !kinds.contains(&"builds_on"), "{kinds:?}");

    // y changes Button again after the fork: x's Card, which draws Button, builds on that, through a post-fork chain.
    edit(&y, "src/components/ui/Button.tsx", "type='button'", "type='submit'");
    let (v, _) = run_in(&main, &["--conflicts", "--diff", "main", "--worktree", "x", "--worktree", "y"]);
    let c = v["conflicts"].as_array().unwrap().iter().find(|c| c["kind"] == "builds_on").expect("builds_on");
    assert_eq!((c["set"].as_str(), c["on"].as_str()), (Some("x"), Some("y")));
    assert_eq!(c["chain"][0]["id"], "src/components/ui/Card.tsx:Card");
    assert!(v["conflicts"].as_array().unwrap().iter().all(|c| c["kind"] != "same"));

    // A worktree whose only changes are outside the graph is left out by name, not called clean.
    let z = main.with_extension("z");
    let _ = std::fs::remove_dir_all(&z);
    git(&main, &["worktree", "add", "-q", "--detach", z.to_str().unwrap()]);
    std::fs::write(z.join("README.md"), "changed\n").unwrap();
    git(&z, &["add", "README.md"]);
    let shown = z.file_name().unwrap().to_str().unwrap().to_string();
    // A detached worktree is picked by the name the list shows.
    let (v, _) = run_in(&main, &["--conflicts", "--diff", "main", "--worktree", &shown]);
    assert_eq!(v["clean"], 0);
    assert_eq!(v["outside"][0]["name"], shown.as_str());

    for d in [&x, &y, &z] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// Screens and layouts that only the inherited work draws are not shared by the two branches: neither changed them
/// after the fork.
#[test]
fn inherited_screens_and_layouts_are_not_shared() {
    let main = temp_repo("conflicts-fork-screens");
    git(&main, &["checkout", "-q", "-b", "shared"]);
    // Header is drawn by the root layout, About by its own screen.
    edit(&main, "src/components/ui/Header.tsx", "return", "void 0;\n  return");
    edit(&main, "src/screens/About.tsx", "return", "void 0;\n  return");
    git(&main, &["commit", "-qam", "shared work"]);
    git(&main, &["checkout", "-q", "main"]);
    let [x, y] = ["x", "y"].map(|b| {
        let dir = main.with_extension(b);
        let _ = std::fs::remove_dir_all(&dir);
        git(&main, &["worktree", "add", "-q", "-b", b, dir.to_str().unwrap(), "shared"]);
        // New code nothing draws yet.
        std::fs::write(dir.join(format!("src/components/{b}.ts")), format!("export const {b} = 1;\n")).unwrap();
        dir
    });
    let (v, _) = run_in(&x, &["--conflicts", "--diff", "main", "--mine"]);
    assert_eq!(v["sets"].as_array().unwrap().len(), 2, "{v}");
    assert_eq!(v["conflicts"], serde_json::json!([]));

    // Both change About after the fork: that is shared again.
    edit(&x, "src/screens/About.tsx", "void 0", "void 1");
    edit(&y, "src/screens/About.tsx", "void 0", "void 2");
    let (v, _) = run_in(&x, &["--conflicts", "--diff", "main", "--mine"]);
    assert_eq!(v["conflicts"][0]["kind"], "same", "{v}");
    for d in [&x, &y] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// A component the root layout mounts on web and a screen under that layout are checked together.
#[test]
fn a_layout_and_a_screen_it_wraps_share_screens() {
    let (v, _) = run_in(
        &fixture("expo"),
        &["--conflicts", "--diff", "HEAD", "--set", "host=src/components/WebHost.tsx:WebHost", "--set", "about=src/screens/About.tsx:About"],
    );
    let c = v["conflicts"].as_array().unwrap().iter().find(|c| c["kind"] == "screen").expect("a screen finding");
    assert_eq!(c["layout"]["file"], "src/app/_layout.tsx");
    assert_eq!(c["layout"]["platform"], "web");
    assert_eq!(c["layout"]["set"], "host");
}

/// Both sets draw the root layout: one finding with no screen list, not every screen it wraps.
#[test]
fn both_drawing_one_layout_lists_no_screens() {
    let (v, _) = run_in(
        &fixture("expo"),
        &["--conflicts", "--diff", "HEAD", "--set", "h=src/components/WebHost.tsx:WebHost", "--set", "b=src/components/ui/Header.tsx"],
    );
    let c = &v["conflicts"][0];
    assert_eq!(c["kind"], "screen");
    assert_eq!(c["screens"], serde_json::json!([]));
    assert_eq!(c["layout"]["file"], "src/app/_layout.tsx");
    assert_eq!(c["layout"]["set"], serde_json::Value::Null);
}

/// Two platform versions of one component draw the same screen, never on the same platform: no screen conflict.
/// A web-only and a native-only change are the same.
#[test]
fn platform_versions_do_not_share_a_screen() {
    for (a, b) in [("src/components/Sheet.ios.tsx", "src/components/Sheet.tsx"), ("src/components/Twin.web.tsx", "src/components/Twin.tsx")] {
        let (v, _) = run_in(&fixture("expo"), &["--conflicts", "--diff", "HEAD", "--set", &format!("a={a}"), "--set", &format!("b={b}")]);
        assert!(v["conflicts"].as_array().unwrap().iter().all(|c| c["kind"] != "screen"), "{a} {b}: {v}");
    }
    // Sheet.ios.tsx and Twin.tsx both run on iOS on /about: that is a shared screen.
    let (v, _) = run_in(
        &fixture("expo"),
        &["--conflicts", "--diff", "HEAD", "--set", "a=src/components/Sheet.ios.tsx", "--set", "b=src/components/Twin.tsx"],
    );
    assert!(v["conflicts"].as_array().unwrap().iter().any(|c| c["kind"] == "screen"), "{v}");
}

/// Runs waterline with `WATERLINE_STATS` set: the JSON output and the stats line it prints on stderr.
fn run_stats(repo: &Path, args: &[&str]) -> (serde_json::Value, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .env("WATERLINE_STATS", "1")
        .arg("--repo")
        .arg(repo)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let v = serde_json::from_slice(&out.stdout).unwrap();
    (v, String::from_utf8_lossy(&out.stderr).into_owned())
}

fn worktree(main: &Path, ext: &str, branch: &str) -> std::path::PathBuf {
    let dir = main.with_extension(ext);
    let _ = std::fs::remove_dir_all(&dir);
    git(main, &["worktree", "add", "-q", "-b", branch, dir.to_str().unwrap()]);
    dir
}

/// A summary is kept and reused while the worktree stays as it was, and read again after any change to it: a second
/// edit to a file already changed, a staged change, a new untracked file.
#[test]
fn a_kept_summary_is_never_stale() {
    let main = temp_repo("conflicts-stale");
    let a = worktree(&main, "a", "a");
    let b = worktree(&main, "b", "b");
    edit(&a, "src/components/ui/Button.tsx", "<button />", "<button type='button' />");
    edit(&b, "src/components/ui/Card.tsx", "<div>", "<section>");
    let args = ["--conflicts", "--diff", "main", "--all-worktrees"];
    let (first, stats) = run_stats(&main, &args);
    assert!(stats.contains("graph builds 2"), "{stats}");
    let (again, stats) = run_stats(&main, &args);
    assert!(stats.contains("graph builds 0"), "nothing changed: {stats}");
    assert!(again["sets"].as_array().unwrap().iter().all(|s| s["graph"]["cached"] == true));
    assert_eq!(first["conflicts"], again["conflicts"]);

    // A second edit to the file a already changed: now a also changes BUTTON_HEIGHT.
    edit(&a, "src/components/ui/Button.tsx", "= 44", "= 48");
    let (v, stats) = run_stats(&main, &args);
    assert!(stats.contains("graph builds 1"), "{stats}");
    assert_eq!(
        v["sets"][0]["changed"],
        serde_json::json!(["src/components/ui/Button.tsx:BUTTON_HEIGHT", "src/components/ui/Button.tsx:Button"])
    );
    // Staged, then the same content unstaged again: the same state, so the kept summary serves.
    git(&a, &["add", "-A"]);
    let (v2, _) = run_stats(&main, &args);
    assert_eq!(v2["sets"][0]["changed"], v["sets"][0]["changed"]);
    // A new untracked file b's Card now uses.
    std::fs::write(b.join("src/components/ui/Badge.tsx"), "export function Badge() { return <i />; }\n").unwrap();
    edit(&b, "src/components/ui/Card.tsx", "import { Button } from './Button';", "import { Button } from './Button';\nimport { Badge } from './Badge';");
    let (v, _) = run_stats(&main, &args);
    let changed = v["sets"][1]["changed"].as_array().unwrap();
    assert!(changed.iter().any(|c| c == "src/components/ui/Badge.tsx:Badge"), "{changed:?}");
    for d in [&a, &b] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// Worktrees whose changes cannot be in the graph build no graph. Two worktrees in the same state share one summary.
#[test]
fn clean_and_outside_worktrees_build_no_graph() {
    let main = temp_repo("conflicts-filter");
    let docs = worktree(&main, "docs", "docs");
    std::fs::write(docs.join("NOTES.md"), "notes\n").unwrap();
    git(&docs, &["add", "NOTES.md"]);
    let _clean = worktree(&main, "clean", "clean");
    let x = worktree(&main, "x", "x");
    let y = worktree(&main, "y", "y");
    for d in [&x, &y] {
        edit(d, "src/components/ui/Button.tsx", "<button />", "<button type='button' />");
    }
    let (v, stats) = run_stats(&main, &["--conflicts", "--diff", "main", "--all-worktrees"]);
    assert!(stats.contains("graph builds 1"), "x and y share one build; docs and clean need none: {stats}");
    assert_eq!(v["clean"], 2, "main and clean");
    assert_eq!(v["outside"][0]["name"], "docs");
    assert_eq!(v["outside"][0]["files"], 1);
    assert_eq!(v["conflicts"][0]["kind"], "shared");
    for d in [&docs, &_clean, &x, &y] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// Agents that start at once on the same worktrees build each summary once and agree.
#[test]
fn concurrent_runs_agree() {
    let main = temp_repo("conflicts-concurrent");
    let a = worktree(&main, "a", "a");
    let b = worktree(&main, "b", "b");
    edit(&a, "src/components/ui/Button.tsx", "<button />", "<button type='button' />");
    edit(&b, "src/components/ui/Card.tsx", "<div>", "<section>");
    let spawn = || {
        Command::new(env!("CARGO_BIN_EXE_waterline"))
            .args(["--repo", main.to_str().unwrap(), "--conflicts", "--diff", "main", "--all-worktrees", "--json"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let runs: Vec<_> = (0..4).map(|_| spawn()).collect();
    let outs: Vec<serde_json::Value> =
        runs.into_iter().map(|c| serde_json::from_slice(&c.wait_with_output().unwrap().stdout).unwrap()).collect();
    for o in &outs[1..] {
        assert_eq!(o["conflicts"], outs[0]["conflicts"]);
        assert_eq!(o["sets"][0]["changed"], outs[0]["sets"][0]["changed"]);
    }
    assert_eq!(outs[0]["conflicts"][0]["kind"], "builds_on");
    // No lock and no temporary file is left behind.
    let cache = main.join(".git/waterline/cache");
    let left: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".lock") || n.ends_with(".tmp"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    for d in [&a, &b] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// `--mine` compares the worktree it runs in with each other active one, and no other pair.
#[test]
fn mine_compares_only_pairs_with_this_worktree() {
    let main = temp_repo("conflicts-mine");
    let a = worktree(&main, "a", "a");
    let b = worktree(&main, "b", "b");
    let c = worktree(&main, "c", "c");
    // b and c change the same declaration; a's Card builds on b's and c's Button.
    edit(&a, "src/components/ui/Card.tsx", "<div>", "<section>");
    edit(&a, "src/components/ui/Card.tsx", "</div>", "</section>");
    edit(&b, "src/components/ui/Button.tsx", "<button />", "<button type='button' />");
    edit(&c, "src/components/ui/Button.tsx", "<button />", "<button type='submit' />");
    let (v, _) = run_in(&a, &["--conflicts", "--diff", "main", "--mine"]);
    assert_eq!(v["mine"], "a");
    let kinds: Vec<(&str, &str, &str)> = v["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["kind"].as_str().unwrap(), c["set"].as_str().unwrap_or(""), c["on"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(kinds, [("builds_on", "a", "b"), ("builds_on", "a", "c")], "b and c are not compared with each other");
    // The main checkout has no change: nothing to compare.
    let (v, _) = run_in(&main, &["--conflicts", "--diff", "main", "--mine"]);
    assert_eq!(v["mine"], serde_json::Value::Null);
    assert_eq!(v["conflicts"], serde_json::json!([]));
    for d in [&a, &b, &c] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// A cache that cannot be written costs speed, not the result: the run ends with the same findings.
#[cfg(unix)]
#[test]
fn a_read_only_cache_still_gives_the_result() {
    use std::os::unix::fs::PermissionsExt;
    let main = temp_repo("conflicts-readonly");
    let a = worktree(&main, "a", "a");
    let b = worktree(&main, "b", "b");
    for d in [&a, &b] {
        edit(d, "src/components/ui/Button.tsx", "<button />", "<button type='button' />");
    }
    let cache = main.join(".git/waterline/cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o500)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_waterline"))
        .args(["--repo", main.to_str().unwrap(), "--conflicts", "--diff", "main", "--all-worktrees", "--json"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > std::time::Duration::from_secs(30) {
            let _ = child.kill();
            panic!("the run did not end");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let v: serde_json::Value = serde_json::from_slice(&child.wait_with_output().unwrap().stdout).unwrap();
    assert_eq!(v["conflicts"][0]["kind"], "shared");
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o700)).unwrap();
    for d in [&a, &b] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// Runs waterline as a person would: the text output and the exit code.
fn run_text(repo: &Path, args: &[&str]) -> (String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(repo).args(args).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (text, out.status.code().unwrap())
}

const BUTTON: &str = "next=src/components/ui/Button.tsx:Button";

/// `--focus` compares one plan with the other active worktrees, from a clean or a changed checkout, and leaves out
/// every pair without it: in the findings, the text and the order.
#[test]
fn focus_compares_only_pairs_with_the_plan() {
    let main = temp_repo("conflicts-focus");
    let a = worktree(&main, "a", "a");
    let b = worktree(&main, "b", "b");
    // Another branch may already have the plan's name: the plan keeps it.
    let c = worktree(&main, "c", "next");
    let d = worktree(&main, "d", "d");
    // a and c change Button; b's Card builds on it; d changes code that has nothing to do with it.
    edit(&a, "src/components/ui/Button.tsx", "<button />", "<button type='button' />");
    edit(&b, "src/components/ui/Card.tsx", "<div>", "<section>");
    edit(&b, "src/components/ui/Card.tsx", "</div>", "</section>");
    edit(&c, "src/components/ui/Button.tsx", "<button />", "<button type='submit' />");
    std::fs::write(d.join("src/components/loose.ts"), "export const loose = 1;\n").unwrap();
    let args = ["--conflicts", "--diff", "main", "--focus", "next", "--set", BUTTON, "--fail-on", "same"];
    let (v, code) = run_in(&main, &args);
    assert_eq!(code, 2);
    assert_eq!((v["focus"].as_str(), v["own"].as_str(), v["mine"].as_str()), (Some("next"), Some("main"), None));
    let pairs: Vec<Value> = v["conflicts"].as_array().unwrap().iter().map(|c| json!([c["kind"], c["sets"], c["set"], c["on"]])).collect();
    assert_eq!(
        pairs,
        [
            json!(["same", ["a", "next"], null, null]),
            json!(["builds_on", null, "b", "next"]),
            json!(["same", ["next#2", "next"], null, null]),
        ]
    );
    assert_eq!(v["order"]["coordinate"], json!(["a", "next#2", "next"]));
    assert_eq!(v["order"]["after"], json!([["b"]]));
    assert_eq!(v["order"]["layers"], json!([]), "d has no order with the plan");
    assert_eq!(v["order"]["independent"], json!([]));

    let (text, code) = run_text(&main, &args);
    assert_eq!(code, 2);
    assert!(text.contains("Suggested order for next: coordinate with a and next#2"), "{text}");
    assert!(text.contains("land b after it"), "{text}");
    assert!(text.contains("(1 others with no finding)"), "{text}");
    assert!(!text.contains(d.to_str().unwrap()), "d is only counted: {text}");

    // The checkout's own edits are where the plan starts: the same answer, and no conflict with them.
    edit(&main, "src/components/ui/Button.tsx", "<button />", "<button type='reset' />");
    let (dirty, code) = run_in(&main, &args);
    assert_eq!((code, &dirty["conflicts"]), (2, &v["conflicts"]));

    // A plan nothing meets passes the gate.
    let quiet = ["--conflicts", "--diff", "main", "--worktree", "d", "--focus", "next", "--set", BUTTON, "--fail-on", "builds-on"];
    let (v, code) = run_in(&main, &quiet);
    assert_eq!((code, &v["conflicts"]), (0, &json!([])));
    assert_eq!(v["order"]["independent"], json!(["next"]));

    // builds-on fails only at its own level.
    for (level, want) in [("same", 0), ("builds-on", 2)] {
        let (_, code) =
            run_in(&main, &["--conflicts", "--diff", "main", "--worktree", "b", "--focus", "next", "--set", BUTTON, "--fail-on", level]);
        assert_eq!(code, want, "{level}");
    }
    for d in [&a, &b, &c, &d] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// A commit cherry-picked into another worktree is work both already hold: kept in the report, no warning. Any
/// difference in the file, committed or not, warns again.
#[test]
fn the_same_edit_in_both_worktrees_is_shared() {
    const BUTTON: &str = "src/components/ui/Button.tsx";
    const CARD: &str = "src/components/ui/Card.tsx";
    let main = temp_repo("conflicts-shared");
    let feature = worktree(&main, "feature", "feature");
    let qa = worktree(&main, "qa", "qa");
    edit(&feature, BUTTON, "<button />", "<button type='button' />");
    git(&feature, &["commit", "-qam", "button"]);
    std::fs::write(qa.join("NOTES.md"), "notes\n").unwrap();
    git(&qa, &["add", "NOTES.md"]);
    git(&qa, &["commit", "-qm", "notes"]);
    git(&qa, &["cherry-pick", "feature"]);

    let args = ["--conflicts", "--diff", "main", "--worktree", "feature", "--worktree", "qa", "--fail-on", "same"];
    let kinds = |v: &serde_json::Value| -> Vec<String> {
        v["conflicts"].as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap().to_string()).collect()
    };
    let brief = || {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline"))
            .args(["--repo", main.to_str().unwrap(), "--brief"])
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let (v, code) = run_in(&main, &args);
    assert_eq!((code, kinds(&v)), (0, vec!["shared".to_string()]), "{v}");
    assert_eq!(v["conflicts"][0]["declarations"][0]["id"], format!("{BUTTON}:Button"));
    assert_eq!(v["order"]["coordinate"], serde_json::json!([]));
    assert_eq!(v["order"]["independent"], serde_json::json!([]));
    assert_eq!(brief(), "");

    // Other work in one of them is still compared: feature's Card draws the Button both changed, and qa has no Card
    // change, so only the shared edit is left between them.
    edit(&feature, CARD, "<div>", "<section>");
    edit(&feature, CARD, "</div>", "</section>");
    let (v, code) = run_in(&main, &args);
    assert_eq!((code, kinds(&v)), (0, vec!["shared".to_string()]), "{v}");

    // A different edit to Card beside the shared Button: both findings, and only Card is to coordinate.
    edit(&qa, CARD, "<div>", "<main>");
    edit(&qa, CARD, "</div>", "</main>");
    let (v, code) = run_in(&main, &args);
    assert_eq!((code, kinds(&v)), (2, ["same", "shared", "merge"].map(String::from).to_vec()), "{v}");
    assert_eq!(v["conflicts"][0]["declarations"][0]["id"], format!("{CARD}:Card"));
    git(&qa, &["checkout", "-q", "--", CARD]);

    // An unstaged edit to the shared file, outside the declaration, is enough to warn.
    let text = std::fs::read_to_string(qa.join(BUTTON)).unwrap();
    std::fs::write(qa.join(BUTTON), format!("{text}// qa only\n")).unwrap();
    let (v, code) = run_in(&main, &args);
    assert_eq!((code, kinds(&v)), (2, vec!["same".to_string()]), "{v}");
    assert!(brief().contains("change the same code: src/components/ui/Button.tsx:Button"));

    for d in [&feature, &qa] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// Branches that are checked out nowhere are read from their commits, one of `origin` too.
#[test]
fn branches_need_no_checkout() {
    let main = temp_repo("conflicts-branch");
    for (branch, (file, from, to)) in [("button", BUTTON_EDIT), ("card", CARD_EDIT)] {
        git(&main, &["checkout", "-q", "-b", branch, "main"]);
        edit(&main, file, from, to);
        git(&main, &["commit", "-qam", branch]);
    }
    git(&main, &["checkout", "-q", "main"]);
    git(&main, &["update-ref", "refs/remotes/origin/card", "card"]);
    git(&main, &["branch", "-q", "-D", "card"]);
    let (v, code) = run_in(&main, &["--conflicts", "--diff", "main", "--branch", "button,card", "--fail-on", "builds-on"]);
    assert_eq!((code, names(&v)), (2, vec!["button", "card"]), "{v}");
    assert_eq!((&v["sets"][1]["source"], &v["sets"][1]["path"]), (&json!("branch"), &Value::Null));
    let builds = of_kind(&v, "builds_on");
    assert_eq!((builds.len(), &builds[0]["set"], &builds[0]["on"]), (1, &json!("card"), &json!("button")));
    let (text, code) = run_text(&main, &["--conflicts", "--diff", "main", "--branch", "gone"]);
    assert!(code == 1 && text.contains("no branch or commit has that name here"), "{text}");
    std::fs::remove_dir_all(&main).unwrap();
}

/// The plan starts from this checkout's commit: work it already has from another branch is no conflict with that
/// branch, and new work there is.
#[test]
fn focus_leaves_out_work_the_checkout_already_has() {
    let main = temp_repo("conflicts-focus-fork");
    let parent = worktree(&main, "parent", "parent");
    edit(&parent, "src/components/ui/Button.tsx", "<button />", "<button type='button' />");
    git(&parent, &["commit", "-qam", "button"]);
    let me = main.with_extension("me");
    let _ = std::fs::remove_dir_all(&me);
    git(&main, &["worktree", "add", "-q", "-b", "me", me.to_str().unwrap(), "parent"]);
    git(&me, &["commit", "-q", "--allow-empty", "-m", "mine"]);
    let sibling = main.with_extension("sib");
    let _ = std::fs::remove_dir_all(&sibling);
    git(&main, &["worktree", "add", "-q", "-b", "sibling", sibling.to_str().unwrap(), "parent"]);
    std::fs::write(sibling.join("src/components/loose.ts"), "export const loose = 1;\n").unwrap();
    let args = ["--conflicts", "--diff", "main", "--focus", "next", "--set", BUTTON, "--fail-on", "same"];
    let (v, code) = run_in(&me, &args);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["conflicts"], json!([{ "kind": "stacked", "set": "next", "on": "parent" }]));

    edit(&sibling, "src/components/ui/Button.tsx", "type='button'", "type='submit'");
    let (v, code) = run_in(&me, &args);
    assert_eq!(code, 2);
    assert_eq!(v["conflicts"][1]["sets"], json!(["sibling", "next"]));
    for d in [&parent, &me, &sibling] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// Both delete a file. That is shared while one worktree holds all the other did; when each also adds its own code,
/// the deleted declaration may have moved to two places, so it warns.
#[test]
fn a_deletion_in_both_is_shared_only_when_nothing_else_differs() {
    const CARD: &str = "src/components/ui/Card.tsx";
    let main = temp_repo("conflicts-deleted");
    let a = worktree(&main, "da", "da");
    let b = worktree(&main, "db", "db");
    for d in [&a, &b] {
        std::fs::remove_file(d.join(CARD)).unwrap();
    }
    let args = ["--conflicts", "--diff", "main", "--worktree", "da", "--worktree", "db"];
    let kind = |id: &str| -> String {
        let (v, _) = run_in(&main, &args);
        let has = |c: &&serde_json::Value| c["declarations"].as_array().is_some_and(|d| d.iter().any(|d| d["id"] == id));
        v["conflicts"].as_array().unwrap().iter().find(has).unwrap_or_else(|| panic!("{v}"))["kind"].as_str().unwrap().into()
    };
    let id = format!("{CARD}:Card");
    assert_eq!(kind(&id), "shared");
    std::fs::write(a.join("src/components/ui/Tile.tsx"), "export function Card() { return <div />; }\n").unwrap();
    assert_eq!(kind(&id), "shared");
    std::fs::write(b.join("src/components/ui/Panel.tsx"), "export function Card() { return <div />; }\n").unwrap();
    assert_eq!(kind(&id), "same");

    for d in [&a, &b] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}

/// A plan that was not checked never looks like one with no conflict: a name with no `--set`, a declaration that is
/// not there, nothing to compare with, and `--mine` on a clean checkout.
#[test]
fn a_plan_that_was_not_checked_says_so() {
    let main = temp_repo("conflicts-focus-unchecked");
    let (text, code) = run_text(&main, &["--conflicts", "--diff", "main", "--focus", "next", "--set", "nxt=src/components/ui/Button.tsx"]);
    assert_eq!(code, 1);
    assert!(text.contains("--set next=FILE[:SYMBOL] (planned: nxt)"), "{text}");
    let typo = "next=src/components/ui/Button.tsx:Buton";
    let (text, code) = run_text(&main, &["--conflicts", "--diff", "main", "--focus", "next", "--set", typo]);
    assert_eq!(code, 1, "{text}");
    let (text, code) = run_text(&main, &["--conflicts", "--diff", "main", "--focus", "next", "--set", BUTTON]);
    assert_eq!(code, 0);
    assert!(text.contains("No other change set to compare next with: nothing was checked."), "{text}");

    let (text, code) = run_text(&main, &["--conflicts", "--diff", "main", "--mine", "--set", BUTTON, "--fail-on", "same"]);
    assert_eq!(code, 0, "--mine keeps its meaning");
    assert!(text.contains("--set next was not checked") && text.contains("--focus next in place of --mine"), "{text}");
    let (text, _) = run_text(&main, &["--conflicts", "--diff", "main", "--mine", "--set", BUTTON, "--brief"]);
    assert!(text.contains("--set next was not checked"), "{text}");
    let (text, _) = run_text(&main, &["--conflicts", "--diff", "main", "--mine", "--brief"]);
    assert_eq!(text, "", "no plan was named: --brief stays silent");
    std::fs::remove_dir_all(&main).unwrap();
}

/// A clone of a repo with pull requests as GitHub serves them (`refs/pull/N/head`), and a `gh` that lists them.
struct Hosted {
    dir: std::path::PathBuf,
    clone: std::path::PathBuf,
}

impl Hosted {
    /// `prs`: a number, a branch, and its edits (file, from, to), each branched from `main`.
    fn new(tag: &str, prs: &[(u64, &str, &[(&str, &str, &str)])]) -> Hosted {
        let origin = temp_repo(tag);
        std::fs::write(origin.join("sitemap.xml"), "<a/>\n").unwrap();
        std::fs::write(origin.join("notes.md"), "one\n").unwrap();
        std::fs::write(origin.join(".gitattributes"), "sitemap.xml linguist-generated\n").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-qm", "two"]);
        for (n, branch, edits) in prs {
            git(&origin, &["checkout", "-q", "-b", branch, "main"]);
            for (file, from, to) in *edits {
                edit(&origin, file, from, to);
            }
            git(&origin, &["commit", "-qam", branch]);
            git(&origin, &["update-ref", &format!("refs/pull/{n}/head"), "HEAD"]);
        }
        git(&origin, &["checkout", "-q", "main"]);
        let dir = origin.with_extension("hosted");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        // A fresh machine: one commit of one branch.
        let clone = dir.join("clone");
        git(&dir, &["clone", "-q", "--depth", "1", &format!("file://{}", origin.display()), "clone"]);
        git(&clone, &["config", "user.email", "t@t"]);
        git(&clone, &["config", "user.name", "t"]);
        let list: Vec<Value> = prs
            .iter()
            .map(|(n, b, _)| json!({ "number": n, "head": { "ref": b }, "draft": false, "updated_at": "2020-01-01T00:00:00Z", "html_url": format!("https://github.com/acme/app/pull/{n}") }))
            .collect();
        std::fs::write(dir.join("list.json"), json!(list).to_string()).unwrap();
        let hosted = Hosted { dir, clone };
        hosted.gh("cat \"$(dirname \"$0\")/../list.json\"");
        // No other way to list: the tests never reach the network.
        hosted.script("curl", "echo 'curl: offline' >&2; exit 6");
        hosted
    }

    fn script(&self, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let f = self.dir.join("bin").join(name);
        std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn gh(&self, body: &str) {
        self.script("gh", body);
    }

    fn run(&self, args: &[&str]) -> (String, String, i32) {
        let path = format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap());
        let out = Command::new(env!("CARGO_BIN_EXE_waterline"))
            .args(["--repo", self.clone.to_str().unwrap(), "--conflicts"])
            .args(args)
            .env("PATH", path)
            .env("GH_REPO", "acme/app")
            .output()
            .unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (text(&out.stdout), text(&out.stderr), out.status.code().unwrap())
    }

    fn json(&self, args: &[&str]) -> Value {
        let (out, err, _) = self.run(&[args, &["--json"]].concat());
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}\n{err}"))
    }
}

impl Drop for Hosted {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.dir.with_extension(""));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn names(v: &Value) -> Vec<&str> {
    v["sets"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect()
}

fn of_kind<'a>(v: &'a Value, kind: &str) -> Vec<&'a Value> {
    v["conflicts"].as_array().unwrap().iter().filter(|c| c["kind"] == kind).collect()
}

const BUTTON_EDIT: (&str, &str, &str) = ("src/components/ui/Button.tsx", "<button />", "<button type='button' />");
const CARD_EDIT: (&str, &str, &str) = ("src/components/ui/Card.tsx", "<div>", "<div id='a'>");

#[test]
fn open_pull_requests_are_compared_on_a_fresh_clone() {
    let h = Hosted::new(
        "prs",
        &[
            (3, "button", &[BUTTON_EDIT, ("sitemap.xml", "<a/>", "<b/>")]),
            (5, "card", &[CARD_EDIT]),
            (8, "docs", &[("sitemap.xml", "<a/>", "<c/>"), ("notes.md", "one", "two")]),
            (9, "notes", &[("notes.md", "one", "three")]),
        ],
    );
    let v = h.json(&["--prs"]);
    assert_eq!(names(&v), ["#3", "#5", "#8", "#9"]);
    assert_eq!(v["base"], "origin/main");
    assert_eq!(v["prs"], json!({ "repo": "acme/app", "count": 4, "older": 0, "held": [] }));
    assert_eq!(v["sets"][0]["source"], "pr");
    assert_eq!(v["sets"][0]["branch"], "button");
    assert_eq!(v["sets"][0]["pr"]["url"], "https://github.com/acme/app/pull/3");
    // The same finding and order as for two worktrees.
    let builds = of_kind(&v, "builds_on");
    assert_eq!(builds.len(), 1);
    assert_eq!((&builds[0]["set"], &builds[0]["on"]), (&json!("#5"), &json!("#3")));
    assert_eq!(v["order"]["layers"], json!([["#3", "#8", "#9"], ["#5"]]));
    // Files outside the graph that git cannot merge, generated ones apart.
    assert_eq!(v["sets"][2]["outside_files"], 2);
    assert_eq!(
        of_kind(&v, "merge"),
        [
            &json!({ "kind": "merge", "sets": ["#3", "#8"], "files": [], "generated": ["sitemap.xml"] }),
            &json!({ "kind": "merge", "sets": ["#8", "#9"], "files": ["notes.md"], "generated": [] }),
        ]
    );
    assert_eq!(v["order"]["independent"], json!([]));

    // Nothing is left in the clone but its own branch, and no checkout.
    let git_out = |args: &[&str]| {
        String::from_utf8(Command::new("git").args(args).current_dir(&h.clone).output().unwrap().stdout).unwrap()
    };
    assert_eq!(git_out(&["for-each-ref", "--format=%(refname)"]), "refs/heads/main\nrefs/remotes/origin/HEAD\nrefs/remotes/origin/main\n");
    assert_eq!(git_out(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(git_out(&["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_dir(h.clone.join(".git/waterline/prs")).unwrap().count(), 0);

    // Again: every graph comes from the cache.
    let v = h.json(&["--prs"]);
    assert_eq!(v["sets"][0]["graph"]["cached"], true);
    assert_eq!(of_kind(&v, "merge").len(), 2);

    // A merge conflict fails the gate, and --brief names it.
    let (out, _, code) = h.run(&["--prs", "8,9", "--brief", "--fail-on", "same"]);
    assert_eq!(code, 2);
    assert!(out.contains("git cannot merge #8 and #9: notes.md"), "{out}");
    // Listed, but none updated in the span.
    let v = h.json(&["--prs", "--since", "24h"]);
    assert_eq!((names(&v).len(), &v["prs"]["older"]), (0, &json!(4)));
}

#[test]
fn pull_requests_that_cannot_be_read_are_an_error() {
    let h = Hosted::new("prs-errors", &[(3, "button", &[BUTTON_EDIT]), (5, "card", &[CARD_EDIT])]);
    h.gh("echo 'gh: Forbidden (HTTP 403)' >&2; exit 1");
    for more in [&[][..], &["--brief"]] {
        let (out, err, code) = h.run(&[&["--prs"], more].concat());
        assert_eq!((out.as_str(), code), ("", 1));
        for part in ["could not list the open pull requests of acme/app", "HTTP 403", "curl: offline", "--prs 12,15"] {
            assert!(err.contains(part), "no {part:?} in {err}");
        }
    }
    // Named, they need no listing.
    assert_eq!(names(&h.json(&["--prs", "5,3"])), ["#3", "#5"]);
    let (_, err, code) = h.run(&["--prs", "3,4"]);
    assert_eq!(code, 1);
    assert!(err.contains("no pull request #4"), "{err}");
    // A remote that is gone.
    git(&h.clone, &["remote", "set-url", "origin", "/nowhere/app.git"]);
    let (_, err, code) = h.run(&["--prs", "3,5"]);
    assert_eq!(code, 1);
    assert!(err.contains("could not read the pull requests from origin, so nothing was compared"), "{err}");
}

#[test]
fn this_worktree_or_a_plan_against_pull_requests() {
    let h = Hosted::new("prs-mine", &[(3, "button", &[BUTTON_EDIT]), (5, "card", &[CARD_EDIT]), (9, "notes", &[("notes.md", "one", "two")])]);
    // A plan for Button, before its first edit.
    let v = h.json(&["--prs", "--focus", "plan", "--set", "plan=src/components/ui/Button.tsx:Button"]);
    assert_eq!(of_kind(&v, "same")[0]["sets"], json!(["#3", "plan"]));
    assert_eq!(of_kind(&v, "builds_on").len(), 1);

    // A branch here whose only change is outside the graph still meets #9, and only its own pairs are compared.
    git(&h.clone, &["checkout", "-q", "-b", "mine"]);
    edit(&h.clone, "notes.md", "one", "three");
    git(&h.clone, &["commit", "-qam", "mine"]);
    let v = h.json(&["--mine", "--prs"]);
    assert_eq!(v["mine"], "mine");
    assert_eq!(v["conflicts"], json!([{ "kind": "merge", "sets": ["mine", "#9"], "files": ["notes.md"], "generated": [] }]));

    // The checkout of a pull request's own branch, with one more commit: not a conflict with itself.
    git(&h.clone, &["fetch", "-q", "origin", "refs/heads/button:refs/heads/button"]);
    git(&h.clone, &["checkout", "-q", "button"]);
    edit(&h.clone, "notes.md", "one", "four");
    git(&h.clone, &["commit", "-qam", "more"]);
    let v = h.json(&["--mine", "--prs"]);
    assert_eq!(v["prs"]["held"], json!([{ "name": "#3", "worktree": "button" }]));
    assert_eq!(names(&v), ["button", "#5", "#9"]);
    assert_eq!(of_kind(&v, "builds_on")[0]["set"], "#5");
}

/// A branch behind the base clashes with what the base gained, not with a newer branch that only carries it.
#[test]
fn a_clash_with_the_base_is_not_a_clash_with_a_newer_pull_request() {
    let h = Hosted::new(
        "prs-old",
        &[(3, "old", &[("notes.md", "one", "old")]), (4, "clean", &[CARD_EDIT]), (5, "gone", &[("notes.md", "one", "new")])],
    );
    // #5 lands; #6 starts from there and changes another file.
    let origin = h.dir.with_extension("");
    git(&origin, &["merge", "-q", "--ff-only", "gone"]);
    git(&origin, &["checkout", "-q", "-b", "newer"]);
    edit(&origin, "sitemap.xml", "<a/>", "<b/>");
    git(&origin, &["commit", "-qam", "newer"]);
    git(&origin, &["update-ref", "refs/pull/6/head", "HEAD"]);
    git(&origin, &["checkout", "-q", "main"]);
    let v = h.json(&["--prs", "3,4,6"]);
    assert_eq!(v["conflicts"], json!([]));
    assert_eq!(v["sets"][0]["base_conflicts"], json!(["notes.md"]));
    assert_eq!(v["sets"][2]["base_conflicts"], json!([]));
    let (out, _, code) = h.run(&["--prs", "3,4,6", "--brief", "--fail-on", "same"]);
    assert_eq!((out.as_str(), code), ("waterline: git cannot merge #3 into origin/main: notes.md\n", 0));
}

/// Git names the clash by the new path, which only the pull request that moves the file has.
#[test]
fn a_pull_request_that_moves_a_file_clashes_with_one_that_edits_it() {
    let h = Hosted::new(
        "prs-moved",
        &[(3, "old", &[("notes.md", "one", "old")]), (4, "edit", &[CARD_EDIT]), (5, "gone", &[("notes.md", "one", "new")])],
    );
    let origin = h.dir.with_extension("");
    let moved = "src/components/Card.tsx";
    let pr = |n: u64, branch: &str, from: &str, change: &dyn Fn()| {
        git(&origin, &["checkout", "-q", "-b", branch, from]);
        change();
        git(&origin, &["commit", "-qam", branch]);
        git(&origin, &["update-ref", &format!("refs/pull/{n}/head"), "HEAD"]);
        git(&origin, &["checkout", "-q", "main"]);
    };
    pr(6, "move-and-edit", "main", &|| {
        git(&origin, &["mv", CARD_EDIT.0, moved]);
        edit(&origin, moved, "<div>", "<div id='b'>");
    });
    pr(7, "move", "main", &|| git(&origin, &["mv", CARD_EDIT.0, moved]));
    // #3 clashes with the base once #5 lands, and that is still not a clash with the one that moves a file.
    git(&origin, &["merge", "-q", "--ff-only", "gone"]);
    let v = h.json(&["--prs", "3,4,6,7"]);
    let merge = |a: &str, b: &str| json!({ "kind": "merge", "sets": [a, b], "files": [moved], "generated": [] });
    // The move alone merges with the edit.
    assert_eq!(of_kind(&v, "merge"), [&merge("#4", "#6")]);
    assert_eq!(v["sets"][0]["base_conflicts"], json!(["notes.md"]));

    // Behind the base, and moving a file that another edits: both are said.
    pr(8, "old-move", "old", &|| {
        git(&origin, &["mv", CARD_EDIT.0, moved]);
        edit(&origin, moved, "<div>", "<div id='c'>");
    });
    let v = h.json(&["--prs", "4,8"]);
    assert_eq!(of_kind(&v, "merge"), [&merge("#4", "#8")]);
    assert_eq!(v["sets"][1]["base_conflicts"], json!(["notes.md"]));
}

/// The parent lands first, so a line that it changes and one of them changes again is no clash between the two.
#[test]
fn two_pull_requests_on_the_same_open_parent_are_compared_past_it() {
    let h = Hosted::new("prs-siblings", &[(4, "parent", &[("notes.md", "one", "1\n2\n3\n4\n5\n6\n7")])]);
    let origin = h.dir.with_extension("");
    let pr = |n: u64, branch: &str, from: &str, a: &str, b: &str| {
        git(&origin, &["checkout", "-q", "-b", branch, from]);
        edit(&origin, "notes.md", a, b);
        git(&origin, &["commit", "-qam", branch]);
        git(&origin, &["update-ref", &format!("refs/pull/{n}/head"), "HEAD"]);
        git(&origin, &["checkout", "-q", "main"]);
    };
    pr(5, "first", "parent", "1", "first");
    pr(6, "last", "parent", "7", "last");
    pr(7, "first-too", "parent", "1", "other");
    pr(8, "on-first", "first", "4", "middle");
    // The base has moved on since, in another file.
    git(&origin, &["checkout", "-q", "main"]);
    edit(&origin, "sitemap.xml", "<a/>", "<b/>");
    git(&origin, &["commit", "-qam", "later"]);

    let merges = |args: &[&str]| of_kind(&h.json(args), "merge").iter().map(|c| c["sets"].clone()).collect::<Vec<_>>();
    // Only the two that change one line of the parent differently, and the one built on the first of them.
    assert_eq!(merges(&["--prs", "4,5,6,7,8"]), [json!(["#5", "#7"]), json!(["#7", "#8"])]);
    // The parent is not known to be open: whichever lands first takes its commits along.
    assert_eq!(merges(&["--prs", "5,6"]), [json!(["#5", "#6"])]);

    // From a branch here, whose pairs are the only ones compared.
    git(&h.clone, &["fetch", "-q", "origin", "refs/heads/parent"]);
    git(&h.clone, &["checkout", "-q", "-b", "mine", "FETCH_HEAD"]);
    edit(&h.clone, "notes.md", "4", "mine");
    git(&h.clone, &["commit", "-qam", "mine"]);
    assert_eq!(merges(&["--mine", "--prs", "4,5,6,8"]), [json!(["mine", "#8"])]);
}

/// One commit cherry-picked into two pull requests is nothing to coordinate; nor is it with a worktree that has it.
#[test]
fn the_same_edit_in_two_pull_requests_is_shared() {
    let other = ("src/components/ui/Button.tsx", "<button />", "<button type='submit' />");
    let h = Hosted::new("prs-shared", &[(3, "a", &[BUTTON_EDIT]), (5, "b", &[BUTTON_EDIT, CARD_EDIT]), (7, "c", &[other])]);
    let v = h.json(&["--prs"]);
    let sets = |v: &Value, kind: &str| of_kind(v, kind).iter().map(|c| c["sets"].clone()).collect::<Vec<_>>();
    assert_eq!(sets(&v, "shared"), [json!(["#3", "#5"])]);
    assert_eq!(sets(&v, "same"), [json!(["#3", "#7"]), json!(["#5", "#7"])]);
    assert_eq!(sets(&v, "merge"), [json!(["#3", "#7"]), json!(["#5", "#7"])]);

    git(&h.clone, &["checkout", "-q", "-b", "mine"]);
    edit(&h.clone, BUTTON_EDIT.0, BUTTON_EDIT.1, BUTTON_EDIT.2);
    let v = h.json(&["--mine", "--prs"]);
    assert_eq!(sets(&v, "shared"), [json!(["mine", "#3"]), json!(["mine", "#5"])]);
    assert_eq!(sets(&v, "same"), [json!(["mine", "#7"])]);
}

/// `base` in waterline.toml, on a clone that has never seen that branch.
#[test]
fn pull_requests_follow_the_configured_base() {
    let h = Hosted::new("prs-base", &[(3, "develop", &[BUTTON_EDIT]), (5, "card", &[CARD_EDIT])]);
    std::fs::write(h.clone.join("waterline.toml"), "base = \"develop\"\n").unwrap();
    let v = h.json(&["--prs"]);
    assert_eq!(v["base"], "origin/develop");
    // #3 is all in `develop`: nothing of it is left to compare.
    assert_eq!((names(&v), &v["clean"]), (vec!["#5"], &json!(1)));
    assert_eq!(h.json(&["--prs", "--diff", "origin/main"])["base"], "origin/main");
    std::fs::write(h.clone.join("waterline.toml"), "base = \"gone\"\n").unwrap();
    let (_, err, code) = h.run(&["--prs"]);
    assert_eq!(code, 1);
    assert!(err.contains("origin has no branch gone"), "{err}");
}

#[test]
fn a_long_list_is_cut_unless_all_is_asked() {
    let sets: Vec<String> = (0..7).map(|i| format!("plan{i}=src/components/ui/Button.tsx:Button")).collect();
    let print = |more: &[&str]| {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_waterline"));
        c.args(["--repo", fixture("expo").to_str().unwrap(), "--conflicts", "--diff", "HEAD"]).args(more);
        for s in &sets {
            c.args(["--set", s]);
        }
        String::from_utf8(c.output().unwrap().stdout).unwrap()
    };
    let (short, all) = (print(&[]), print(&["--all"]));
    let pairs = |t: &str| t.lines().filter(|l| l.starts_with("  plan") && l.contains(" and plan")).count();
    assert!(short.contains("Same declaration: 21") && short.contains("  +11 more (--all lists them)"), "{short}");
    assert_eq!((pairs(&short), pairs(&all)), (10, 21), "{all}");
}
