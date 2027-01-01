//! `--test-plan --diff`: a function that says "no" in one more way, and the callers that take it for another one.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const BEFORE: &str = "import { useQuery } from './query';

export function useAgreed(): boolean | undefined {
  const { data, error } = useQuery('agreed');
  if (!data) return undefined;
  return data.agreed;
}
";

const AFTER: &str = "import { useQuery } from './query';

export function useAgreed(): boolean | undefined | null {
  const { data, error } = useQuery('agreed');
  if (error) return null;
  if (!data) return undefined;
  return data.agreed;
}
";

fn git(dir: &Path, args: &[&str]) {
    let id = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
    assert!(std::process::Command::new("git").args(id).args(args).current_dir(dir).output().unwrap().status.success(), "git {args:?}");
}

/// An app whose last change turns `before` into `after`.
fn app(tag: &str, before: &str, after: &str, cleanup: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-new-answer-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","zustand":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n"),
        ("lib/newsletter.ts", before),
        ("lib/query.ts", "export const useQuery = (key) => ({ data: read(key), error: null });\n"),
        ("lib/none.ts", "export const NO_ORDERS: string[] = [];\nexport const FIRST: string[] = ['a'];\n"),
        ("lib/store.ts", "import { create } from 'zustand';\nexport const useOrders = create(() => ({ orders: [] }));\n"),
        ("lib/useOfferCleanup.ts", cleanup),
        ("app/index.tsx", "import { useOfferCleanup } from '../lib/useOfferCleanup';\nexport default function Home() { useOfferCleanup(); return <View />; }\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);
    std::fs::write(dir.join("lib/newsletter.ts"), after).unwrap();
    dir
}

/// A hook that does `body` in an effect.
fn cleanup(body: &str) -> String {
    format!("import {{ useEffect }} from 'react';\nimport {{ useAgreed }} from './newsletter';\nimport {{ useOrders }} from './store';\n\nexport function useOfferCleanup() {{\n  const agreed = useAgreed();\n  useEffect(() => {{\n{body}\n  }}, [agreed]);\n}}\n")
}

fn found(dir: &Path) -> Value {
    let (v, code) = run_in(dir, &["--test-plan", "--diff", "HEAD"]);
    assert_eq!(code, 0, "{v}");
    v["new_answer"].clone()
}

const TAKES: &str = "if (agreed === undefined) return;\nif (!agreed) useOrders.setState({ orders: [] });";

#[test]
fn a_caller_that_takes_null_for_false() {
    let dir = app("null", BEFORE, AFTER, &cleanup(TAKES));
    let v = found(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!((&v[0]["id"], &v[0]["answer"], &v[0]["line"]), (&json!("lib/newsletter.ts:useAgreed"), &json!("null"), &json!(5)));
    let c = &v[0]["callers"][0];
    assert_eq!((&c["id"], &c["takes_it_for"], &c["loses"]), (&json!("lib/useOfferCleanup.ts:useOfferCleanup"), &json!(["false"]), &json!(true)));
    assert_eq!(c["acts"][0], json!({ "does": "empties", "what": "useOrders", "line": 9, "offered": false, "condition": "!agreed", "condition_line": 9 }));
}

#[test]
fn a_state_and_a_type_say_it_too() {
    let state = |kinds: &str, catch: &str| {
        format!("import {{ useState, useEffect }} from 'react';\nexport function useAgreed() {{\n  const [agreed, setAgreed] = useState<{kinds}>();\n  useEffect(() => {{\n    fetch('/agreed').then((r) => setAgreed(r.ok)).catch(() => {catch});\n  }}, []);\n  return agreed;\n}}\n")
    };
    for (i, (before, after)) in [
        (state("boolean | undefined", "setAgreed(false)"), state("boolean | undefined | null", "setAgreed(null)")),
        (BEFORE.to_string(), BEFORE.replace("| undefined {", "| undefined | null {").replace("data.agreed;", "data.agreed ?? null;")),
    ]
    .iter()
    .enumerate()
    {
        let dir = app(&format!("state{i}"), before, after, &cleanup(TAKES));
        let v = found(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((&v[0]["answer"], &v[0]["callers"][0]["takes_it_for"]), (&json!("null"), &json!(["false"])), "{after}");
    }
}

#[test]
fn nothing_new_for_the_callers() {
    let calm = [
        "if (agreed === false) useOrders.setState({ orders: [] });",
        "if (agreed == null) return;\nif (!agreed) useOrders.setState({ orders: [] });",
        "if (agreed === null) { report(); return; }\nif (!agreed) useOrders.setState({ orders: [] });",
        "if (agreed) useOrders.setState({ orders: [] });",
        "if (!agreed) console.log('no');",
        "const a = agreed ?? true;\nif (!a) useOrders.setState({ orders: [] });",
    ];
    for (i, body) in calm.iter().enumerate() {
        let dir = app(&format!("calm{i}"), BEFORE, AFTER, &cleanup(body));
        assert_eq!(found(&dir), json!([]), "{body}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
    // A change that adds no new "no": one more way to an old one, and another name inside.
    for (i, after) in [BEFORE.replace("if (!data)", "if (error) return undefined;\n  if (!data)"), BEFORE.replace("data", "row")].iter().enumerate() {
        let dir = app(&format!("same{i}"), BEFORE, after, &cleanup(TAKES));
        assert_eq!(found(&dir), json!([]), "{after}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// `useAgreed` is asked for a second time in `useMayKeep`, so `may` is false for `null`.
const SECOND: &str = "  const may = useMayKeep();\n  const known = agreed !== undefined;\n  useEffect(() => {\n    if (!known) return;\n    if (!may) useOrders.setState({ orders: [] });\n  }, [known, may]);";

fn second(body: &str) -> String {
    format!("import {{ useEffect }} from 'react';\nimport {{ useAgreed }} from './newsletter';\nimport {{ useOrders }} from './store';\n\nexport function useMayKeep() {{ return useAgreed() === true; }}\n\nexport function useOfferCleanup() {{\n  const agreed = useAgreed();\n{body}\n}}\n")
}

#[test]
fn a_check_that_the_new_value_gets_past() {
    let dir = app("past", BEFORE, AFTER, &second(SECOND));
    let v = found(&dir);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--test-plan", "--diff", "HEAD"]).current_dir(&dir).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let c = &v[0]["callers"][0];
    assert_eq!((&c["id"], &c["takes_it_for"], &c["loses"]), (&json!("lib/useOfferCleanup.ts:useOfferCleanup"), &json!([]), &json!(true)));
    assert_eq!(c["gets_past"], json!({ "condition": "agreed !== undefined", "line": 10, "keeps_out": ["undefined"] }));
    assert_eq!((&c["acts"][0]["what"], &c["acts"][0]["line"], &c["acts"][0]["condition"]), (&json!("useOrders"), &json!(13), &Value::Null));
    assert!(text.contains("useOfferCleanup: null gets past agreed !== undefined (:10), which waits for an answer, and then: empties useOrders"), "{text}");
}

#[test]
fn other_ways_to_wait() {
    let clear = "useOrders.setState({ orders: [] })";
    for (i, (body, hit)) in [
        (format!("  const may = useMayKeep();\n  useEffect(() => {{ if (agreed !== undefined && !may) {clear}; }}, []);"), true),
        (format!("  const may = useMayKeep();\n  useEffect(() => {{ if (agreed === undefined || may) return; {clear}; }}, []);"), true),
        // A guest has nothing to wait for.
        (format!("  const may = useMayKeep();\n  const known = !user || agreed !== undefined;\n  useEffect(() => {{ if (!known) return; if (!may) {clear}; }}, []);"), true),
        (format!("  const may = useMayKeep();\n  useEffect(() => {{ if (user && agreed === undefined) return; if (!may) {clear}; }}, []);"), true),
        // `null` is kept out while `undefined` is not.
        (format!("  const may = useMayKeep();\n  useEffect(() => {{ if (user && agreed !== undefined) return; if (!may) {clear}; }}, []);"), false),
        (format!("  const may = useMayKeep();\n  const known = !user || agreed != null;\n  useEffect(() => {{ if (!known) return; if (!may) {clear}; }}, []);"), false),
        // `null` is kept out too, or has its own branch.
        (format!("  const may = useMayKeep();\n  useEffect(() => {{ if (agreed == null) return; if (!may) {clear}; }}, []);"), false),
        (format!("  const may = useMayKeep();\n  useEffect(() => {{ if (agreed === undefined) return; if (agreed === null) report(); if (!may) {clear}; }}, []);"), false),
        (format!("  const may = useMayKeep();\n  useEffect(() => {{ if (agreed === undefined || isMissing(agreed)) return; if (!may) {clear}; }}, []);"), false),
        // Only for a real answer, or for `false` by name.
        (format!("  useEffect(() => {{ if (agreed === undefined) return; agreed && {clear}; }}, []);"), false),
        (format!("  useEffect(() => {{ if (agreed !== undefined && agreed === false) {clear}; }}, []);"), false),
        // Not when it is known, but on a press. And nothing is lost.
        (format!("  if (agreed === undefined) return null;\n  return {{ onPress: () => {clear} }};"), false),
        ("  const may = useMayKeep();\n  useEffect(() => { if (agreed === undefined) return; if (!may) track('asked'); }, []);".to_string(), false),
    ]
    .iter()
    .enumerate()
    {
        let dir = app(&format!("wait{i}"), BEFORE, AFTER, &second(body));
        assert_eq!(found(&dir) != json!([]), *hit, "{body}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// The same with a named constant that is empty, from another file and from this one.
#[test]
fn a_store_emptied_with_a_constant() {
    for (i, (head, value, hit)) in [
        ("import { NO_ORDERS } from './none';", "NO_ORDERS", true),
        ("import { NO_ORDERS as NONE } from './none';", "NONE", true),
        ("const NONE = Object.freeze({});", "NONE", true),
        ("const NONE = '';", "NONE", true),
        ("import { FIRST } from './none';", "FIRST", false),
        ("const kept = [];\nkept.push('a');", "kept", false),
    ]
    .iter()
    .enumerate()
    {
        let dir = app(&format!("empty{i}"), BEFORE, AFTER, &format!("{head}\n{}", second(&SECOND.replace("orders: []", &format!("orders: {value}")))));
        assert_eq!(found(&dir) != json!([]), *hit, "{head}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
    // A list that is filled before it is kept.
    let dir = app("filled", BEFORE, AFTER, &second(&SECOND.replace("if (!may) ", "const left = []; for (const o of all()) left.push(o); if (!may) ").replace("orders: []", "orders: left")));
    assert_eq!(found(&dir), json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The change touches the caller too. It is listed after the others, unless it now asks for the new value.
#[test]
fn a_caller_that_is_changed_along() {
    let waits = second(SECOND);
    for (i, (was, now, hit)) in [
        (cleanup(TAKES), cleanup(TAKES).replace("useAgreed();", "useAgreed(); void loading;"), true),
        (cleanup(TAKES), cleanup(&TAKES.replace("!agreed)", "!agreed && agreed !== undefined)")), true),
        (waits.clone(), waits.replace("useAgreed();\n ", "useAgreed(); void loading;\n "), true),
        (cleanup(TAKES), cleanup(&TAKES.replace("!agreed", "agreed === false")), false),
        (cleanup(TAKES), cleanup(&TAKES.replace("=== undefined", "== null")), false),
        (waits.clone(), waits.replace("agreed !== undefined", "(agreed ?? undefined) !== undefined"), false),
        // A call that the change adds.
        (waits.replace("useAgreed", "useOther"), waits.clone(), false),
    ]
    .iter()
    .enumerate()
    {
        let dir = app(&format!("along{i}"), BEFORE, AFTER, was);
        std::fs::write(dir.join("lib/useOfferCleanup.ts"), now).unwrap();
        let v = found(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(v != json!([]), *hit, "{now}");
        assert!(!hit || v[0]["callers"][0]["changed"] == json!(true), "{v}");
    }
}
