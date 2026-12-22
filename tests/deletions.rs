//! `--diff` after lines were only removed: they belong to the declaration that held them, not to the ones left beside
//! them.

mod common;
use common::*;
use std::path::PathBuf;
use std::process::Command;

const BASE: &str = "import { Text } from 'react-native'

function label(){
  return 'one'
}

export function B(){
  return <Text>two</Text>
}

export function A(){
  return <Text>{label()}</Text>
}

@tracked
export class C extends Base {}

export const D = wrap(() => null)
  .named('D')

export const E = 1
export * from './more'
";

/// A repo with one screen per export of `Example.tsx`, committed with `BASE`; then `Example.tsx` is `now`.
fn repo(tag: &str, now: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-deletions-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    let write = |f: &str, text: &str| std::fs::write(dir.join(f), text).unwrap();
    write("package.json", r#"{"name":"sample","dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write("more.tsx", "export const F = () => null\n");
    write("Example.tsx", BASE);
    for x in ["A", "B", "C", "D", "E", "F"] {
        let f = format!("app/{}.tsx", x.to_lowercase());
        write(&f, &format!("import {{ {x} }} from '../Example'\nexport default function Screen(){{ return <{x} /> }}\n"));
    }
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-qm", "base"]] {
        let git = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).current_dir(&dir).status();
        assert!(git.unwrap().success(), "git {args:?}");
    }
    write("Example.tsx", now);
    dir
}

/// The declarations and the screens a change to `Example.tsx` gives.
fn changed(tag: &str, edits: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
    let mut now = BASE.to_string();
    for (from, to) in edits {
        assert!(now.contains(from), "{from}");
        now = now.replacen(from, to, 1);
    }
    let dir = repo(tag, &now);
    let (v, _) = run_in(&dir, &["--diff", "HEAD"]);
    let names = v["changed"][0]["declarations"].as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap().to_string()).collect();
    let _ = std::fs::remove_dir_all(&dir);
    (names, urls(&v, "draws"))
}

const HELPER: &str = "function label(){\n  return 'one'\n}\n\n";

#[test]
fn a_removed_helper_is_not_a_change_to_the_next_declaration() {
    let got = changed("helper", &[(HELPER, ""), ("{label()}", "one")]);
    assert_eq!(got, (vec!["A".to_string()], vec!["/a".to_string()]));
}

#[test]
fn removing_only_a_declaration_changes_no_other() {
    assert_eq!(changed("only", &[(HELPER, "")]), (vec![], vec![]));
    // Between one-line neighbours, one of them an `export *`.
    assert_eq!(changed("star", &[("export const E = 1\n", "")]), (vec![], vec![]));
}

#[test]
fn a_declaration_that_lost_lines_is_changed() {
    for (tag, gone, name) in [
        ("inside", "  return <Text>two</Text>\n", "B"),
        ("first", "@tracked\n", "C"),
        ("last", "  .named('D')\n", "D"),
    ] {
        assert_eq!(changed(tag, &[(gone, "")]), (vec![name.to_string()], vec![format!("/{}", name.to_lowercase())]), "{tag}");
    }
}
