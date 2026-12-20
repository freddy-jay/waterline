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
