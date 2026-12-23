//! One table of edits after which every screen shows and does what it did, and one of edits that look like them and do
//! change a screen. A new way to rewrite code without changing it is one more line here.

mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::Command;

const FILES: [(&str, &str); 6] = [
    ("package.json", r#"{"name":"shop","dependencies":{"expo-router":"*","react-native":"*"}}"#),
    (
        "lib/format.ts",
        "export function price(n: number) {\n  const s = n.toFixed(2);\n  return '$' + s;\n}\nexport function qty(n: number) {\n  return 'x' + n;\n}\n",
    ),
    (
        "ui/Card.tsx",
        "import { Text, View } from 'react-native';\nimport { price } from '../lib/format';\ntype Props = { n: number };\nexport function Card({ n }: Props) {\n  const label = price(n);\n  return (\n    <View>\n      <Text>{label}</Text>\n    </View>\n  );\n}\n",
    ),
    ("app/cart.tsx", "import { Card } from '../ui/Card';\nexport default function Cart() { return <Card n={1} />; }\n"),
    (
        "app/orders.tsx",
        "import { Text } from 'react-native';\nimport { qty } from '../lib/format';\nexport default function Orders() { return <Text>{qty(2)}</Text>; }\n",
    ),
    ("app/help.tsx", "export default function Help() { return null; }\n"),
];

/// What an edit does: `(file, from, to)` replaces a text, everywhere in the file. An empty `from` writes the file, and an
/// empty `to` with it deletes the file.
type Edit = (&'static str, &'static str, &'static str);

const FORMAT: &str = "lib/format.ts";
const CARD: &str = "ui/Card.tsx";

const QUIET: &[(&str, &[Edit])] = &[
    ("a comment", &[(CARD, "  const label", "  // short\n  const label")]),
    ("a JSX comment", &[(CARD, "      <Text>", "      {/* the label */}\n      <Text>")]),
    ("blank lines", &[(FORMAT, "  return '$'", "\n\n  return '$'")]),
    ("another layout of the lines", &[(CARD, "(\n    <View>\n      <Text>{label}</Text>\n    </View>\n  )", "<View><Text>{label}</Text></View>")]),
    ("other quotes, no semicolons", &[(FORMAT, "'", "\""), (FORMAT, ";", "")]),
    ("another name for a local", &[(FORMAT, "const s =", "const text ="), (FORMAT, "+ s;", "+ text;")]),
    ("another name for a parameter", &[(FORMAT, "qty(n: number) {\n  return 'x' + n", "qty(count: number) {\n  return 'x' + count")]),
    ("a return type", &[(FORMAT, "price(n: number)", "price(n: number): string")]),
    ("another name for a type", &[(CARD, "Props", "CardProps")]),
    ("another order of imports", &[(
        CARD,
        "import { Text, View } from 'react-native';\nimport { price } from '../lib/format';",
        "import { price } from '../lib/format';\nimport { View, Text } from 'react-native';",
    )]),
    ("an export nothing uses", &[(FORMAT, "export function qty", "export const VERSION = 1;\nexport function qty")]),
    ("another order of functions", &[(
        FORMAT,
        "",
        "export function qty(n: number) {\n  return 'x' + n;\n}\nexport function price(n: number) {\n  const s = n.toFixed(2);\n  return '$' + s;\n}\n",
    )]),
    ("a moved file", &[
        ("lib/money/format.ts", "", FILES[1].1),
        (FORMAT, "", ""),
        (CARD, "../lib/format", "../lib/money/format"),
        ("app/orders.tsx", "../lib/format", "../lib/money/format"),
    ]),
    ("a new index file", &[
        ("lib/index.ts", "", "export { price, qty } from './format';\n"),
        (CARD, "../lib/format", "../lib"),
        ("app/orders.tsx", "../lib/format", "../lib"),
    ]),
];

const REAL: &[(&str, &[Edit], &[&str])] = &[
    ("a text", &[(FORMAT, "'$'", "'EUR '")], &["/cart"]),
    ("another variable", &[(CARD, "{label}", "{n}")], &["/cart"]),
    ("a real edit beside quiet ones", &[(FORMAT, "price(n: number)", "price(n: number): string"), (FORMAT, "'x' + n", "'×' + n")], &["/orders"]),
    // Not there before its line any more, so code above it that runs at load time breaks.
    ("a function that becomes an arrow function", &[(
        FORMAT,
        "function qty(n: number) {\n  return 'x' + n;\n}",
        "const qty = (n: number) => {\n  return 'x' + n;\n};",
    )], &["/orders"]),
];

fn shop(tag: &str, edits: &[Edit]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-quiet-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, text: &str| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    FILES.iter().for_each(|(f, text)| write(f, text));
    let git = |args: &[&str]| {
        let id = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
        assert!(Command::new("git").args(id).args(args).current_dir(&dir).status().unwrap().success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    for (f, from, to) in edits {
        match (*from, *to) {
            ("", "") => std::fs::remove_file(dir.join(f)).unwrap(),
            ("", text) => write(f, text),
            _ => {
                let was = std::fs::read_to_string(dir.join(f)).unwrap();
                assert!(was.contains(from), "{f}: {from}");
                write(f, &was.replace(from, to));
            }
        }
    }
    git(&["add", "-A"]);
    dir
}

/// The screens `--diff` draws the change on, and those `--review` suggests.
fn screens(dir: &Path) -> (Vec<String>, Vec<String>) {
    let (v, _) = run_in(dir, &["--diff", "HEAD"]);
    let (r, _) = run_in(dir, &["--review", "--diff", "HEAD"]);
    let mut picks: Vec<String> = r["verify"].as_object().unwrap().values().flat_map(|l| l.as_array().unwrap()).map(|p| p["screen"]["url"].as_str().unwrap().into()).collect();
    picks.sort();
    picks.dedup();
    (urls(&v, "draws"), picks)
}

#[test]
fn an_edit_that_changes_nothing_names_no_screen() {
    let mut wrong = Vec::new();
    for (i, (what, edits)) in QUIET.iter().enumerate() {
        let dir = shop(&format!("none{i}"), edits);
        let brief = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--brief", "--diff", "HEAD"]).output().unwrap().stdout;
        let found = screens(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        if !found.0.is_empty() || !found.1.is_empty() || !brief.is_empty() {
            wrong.push(format!("{what}: {found:?} {}", String::from_utf8_lossy(&brief)));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_edit_that_changes_a_screen_still_names_it() {
    for (i, (what, edits, urls)) in REAL.iter().enumerate() {
        let dir = shop(&format!("some{i}"), edits);
        let found = screens(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((found.0, found.1), (urls.iter().map(|u| u.to_string()).collect(), urls.iter().map(|u| u.to_string()).collect::<Vec<_>>()), "{what}");
    }
}
