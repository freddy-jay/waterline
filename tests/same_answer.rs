//! `--test-plan`: a function that says "no" after a failure too, and the callers that act on it.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const NEWSLETTER: &str = "import { supabase } from './client';
import { askPerson, readAgreed } from './ask';

export async function ensureAgreed(): Promise<boolean> {
  let agreed;
  try {
    agreed = await readAgreed();
  } catch {
    return false;
  }
  if (agreed) return true;
  if (!(await askPerson())) return false;
  const { error } = await supabase.from('agreements').insert({ agreed: true });
  if (error) return false;
  return true;
}
";

fn app(tag: &str, offers: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-same-answer-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","zustand":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n"),
        ("lib/newsletter.ts", NEWSLETTER),
        ("lib/index.ts", "export { ensureAgreed as agreedOrAsk } from './newsletter';\n"),
        ("lib/ask.ts", "export const readAgreed = async () => fetch('/agreed');\nexport const askPerson = async () => confirm('ok?');\n"),
        ("lib/client.ts", "export const supabase = createClient();\n"),
        ("lib/store.ts", "import { create } from 'zustand';\nexport const useOrders = create(() => ({ orders: [] }));\n"),
        ("lib/rows.ts", "import { supabase } from './client';\nexport const deleteOffers = async () => supabase.from('offers').delete();\nexport const keepNote = async (n) => supabase.from('notes').insert(n);\nexport const note = (n) => console.log(n);\n"),
        ("lib/offers.ts", offers),
        ("app/index.tsx", "import * as offers from '../lib/offers';\nexport default function Home() { return <View onPress={() => offers.go()} />; }\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

const HEAD: &str = "import { Alert } from 'react-native';
import { ensureAgreed } from './newsletter';
import { deleteOffers, keepNote, note } from './rows';
import { useOrders } from './store';
";

fn same(dir: &Path, target: &str) -> Value {
    let (v, code) = run_in(dir, &["--test-plan", target]);
    assert_eq!(code, 0, "{v}");
    v["same_answer"].clone()
}

/// The body of `go`, and what it does on a `false`: `removes deleteOffers` or, in a softer line, `(saves keepNote)`.
fn acts(tag: &str, body: &str) -> Vec<String> {
    let dir = app(tag, &format!("{HEAD}export async function go() {{\n{body}\n}}\n"));
    let v = same(&dir, "lib/newsletter.ts:ensureAgreed");
    std::fs::remove_dir_all(&dir).unwrap();
    let callers: Vec<Value> = v.as_array().unwrap().iter().flat_map(|s| s["callers"].as_array().unwrap().clone()).collect();
    let acts = callers.iter().flat_map(|c| c["acts"].as_array().unwrap());
    acts.map(|a| {
        let said = format!("{}{} {}", if a["offered"] == true { "offers: " } else { "" }, a["does"].as_str().unwrap(), a["what"].as_str().unwrap());
        if callers[0]["loses"] == true { said } else { format!("({said})") }
    })
    .collect()
}

#[test]
fn the_reasons_and_the_caller() {
    let dir = app("reasons", &format!("{HEAD}export async function go() {{\n  if (!(await ensureAgreed())) await deleteOffers();\n}}\n"));
    for target in ["lib/newsletter.ts:ensureAgreed", "lib/offers.ts:go"] {
        let v = same(&dir, target);
        assert_eq!(v.as_array().unwrap().len(), 1, "{target}: {v}");
        assert_eq!((&v[0]["id"], &v[0]["answer"]), (&json!("lib/newsletter.ts:ensureAgreed"), &json!("false")));
        assert_eq!(v[0]["reasons"], json!([
            { "when": "when readAgreed failed", "line": 9, "failed": true },
            { "when": "when !(await askPerson())", "line": 12, "failed": false },
            { "when": "when saving to agreements failed", "line": 14, "failed": true },
        ]));
        assert_eq!(v[0]["callers"][0]["id"], "lib/offers.ts:go");
        assert_eq!(v[0]["callers"][0]["acts"][0]["line"], 6);
    }
    // Code that neither gives the answer nor acts on it.
    assert_eq!(same(&dir, "lib/rows.ts:note"), json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn callers_that_act() {
    let cases = [
        ("if (await ensureAgreed()) return;\nawait deleteOffers();", "removes deleteOffers"),
        ("const ok = await ensureAgreed();\nconst no = !ok;\nif (no) await deleteOffers();", "removes deleteOffers"),
        ("let ok = true;\nok = await ensureAgreed();\nif (ok) { note(1) } else { useOrders.setState({ orders: [] }) }", "empties useOrders"),
        ("const [n, ok] = await Promise.all([keepNote(1), ensureAgreed()]);\nok || deleteOffers();", "removes deleteOffers"),
        ("ensureAgreed().then((ok) => { if (!ok) deleteOffers() });", "removes deleteOffers"),
        ("if (!(await ensureAgreed())) Alert.alert('Delete?', '', [{ text: 'No' }, { text: 'Yes', onPress: () => deleteOffers() }]);", "offers: removes deleteOffers"),
        ("if (!(await ensureAgreed())) await keepNote('no');", "(saves keepNote)"),
        // Who writes `=== false` thought of other values.
        ("if ((await ensureAgreed()) === false) await deleteOffers();", "(removes deleteOffers)"),
    ];
    for (i, (body, want)) in cases.iter().enumerate() {
        let got = acts(&format!("act{i}"), body);
        assert!(got.contains(&want.to_string()), "{body}: {got:?}");
    }
}

#[test]
fn callers_that_lose_nothing() {
    for (i, body) in [
        "if (!(await ensureAgreed())) return;\nawait deleteOffers();",
        "if (await ensureAgreed()) await deleteOffers();",
        "if (!(await ensureAgreed())) { note('no'); return; }\nawait keepNote(1);",
        "await ensureAgreed();\nawait deleteOffers();",
        "const ok = await ensureAgreed();\nif (ok === null) await deleteOffers();",
        // Another value by then.
        "let ok = await ensureAgreed();\nok = confirm('sure?');\nif (!ok) await deleteOffers();",
        // Something else decides after the way out.
        "const ok = await ensureAgreed();\nif (ok) return;\nif (useOrders.getState().old) await deleteOffers();",
        "const seen = new Set();\nif (!(await ensureAgreed())) seen.delete(1);",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(acts(&format!("calm{i}"), body), Vec::<String>::new(), "{body}");
    }
}

#[test]
fn through_functions_and_other_names() {
    let dir = app(
        "through",
        "import { agreedOrAsk } from './index';\nimport { deleteOffers } from './rows';\nconst canSend = async () => {\n  if (!(await agreedOrAsk())) return null;\n  return 'yes';\n};\nexport async function go() {\n  const to = await canSend();\n  if (to === null) await deleteOffers();\n}\n",
    );
    let v = same(&dir, "lib/newsletter.ts:ensureAgreed");
    let c = &v[0]["callers"][0];
    assert_eq!((&c["id"], &c["gets"], &c["through"]), (&json!("lib/offers.ts:go"), &json!("null"), &json!(["lib/offers.ts:canSend"])));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_softer_line_only_where_the_caller_changed() {
    for (act, far) in [("keepNote", 0), ("deleteOffers", 1)] {
        let offers = format!("{HEAD}export async function go() {{\n  note(1);\n  note(2);\n  if (!(await ensureAgreed())) await {act}(1);\n}}\n");
        let dir = app(&format!("near-{act}"), &offers);
        let git = |args: &[&str]| {
            let id = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
            assert!(std::process::Command::new("git").args(id).args(args).current_dir(&dir).output().unwrap().status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "base"]);
        let lines = |from: &str, to: &str| {
            std::fs::write(dir.join("lib/offers.ts"), offers.replace(from, to)).unwrap();
            run_in(&dir, &["--test-plan", "--diff", "HEAD"]).0["same_answer"].as_array().unwrap().len()
        };
        assert_eq!(lines("note(1)", "note(3)"), far, "{act}");
        assert_eq!(lines(&format!("{act}(1)"), &format!("{act}(2)")), 1, "{act}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
