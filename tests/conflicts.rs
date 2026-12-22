//! `--conflicts`: change sets from git worktrees and from `--set`, compared on the expo fixture.

mod common;
use common::*;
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
    assert_eq!(v["conflicts"][0]["kind"], "same");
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
    assert_eq!(v["conflicts"][0]["kind"], "same");
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o700)).unwrap();
    for d in [&a, &b] {
        git(&main, &["worktree", "remove", "--force", d.to_str().unwrap()]);
    }
    std::fs::remove_dir_all(&main).unwrap();
}
