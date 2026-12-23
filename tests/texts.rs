//! `--texts`: the words of a screen, each under the popup that shows it.

mod common;
use common::run_in;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

const CONFIG: &str = "[translations]\ndictionaries = [\"locales/*.json\"]\nfunctions = [\"t\"]\n";

fn app(tag: &str, config: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-texts-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let base = [
        ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#),
        ("waterline.toml", config),
        ("strings.ts", "import en from './locales/en.json';\nexport function t(k: string, o?: object) { return en[k]; }\n"),
        ("locales/en.json", r#"{"title":"Settings","export":{"open":"Export data","csv":"As CSV"},"rows_one":"{{count}} row","rows_other":"{{count}} rows","tab":{"day":"Day"}}"#),
        ("locales/it.json", r#"{"title":"Impostazioni"}"#),
    ];
    for (f, text) in base.iter().chain(files) {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    dir
}

/// `key|text|element file:line` per text.
fn rows(shown: &Value) -> Vec<String> {
    let s = |v: &Value| v.as_str().unwrap_or("-").to_string();
    let list = shown["texts"].as_array().unwrap_or_else(|| panic!("{shown}"));
    list.iter().map(|t| format!("{}|{}|{} {}:{}", s(&t["key"]), s(&t["text"]), s(&t["element"]), s(&t["file"]), t["line"])).collect()
}

const EXPORT_SHEET: (&str, &str) = (
    "ui/ExportSheet.tsx",
    "import { Sheet } from 'ui-kit';\nimport { t } from '../strings';\nimport { Close } from './Close';\nexport function ExportSheet({ title }) {\n  return <Sheet><Text>{title}</Text><MenuItem label={t('export.csv')} onPress={save} /><Close /></Sheet>;\n}\n",
);
const CLOSE: (&str, &str) = ("ui/Close.tsx", "export function Close() {\n  return <Pressable onPress={close}><Text>Close</Text></Pressable>;\n}\n");

#[test]
fn each_text_is_under_the_popup_that_shows_it() {
    let dir = app(
        "groups",
        CONFIG,
        &[
            (
                "app/settings.tsx",
                "import { t } from '../strings';\nimport { ExportSheet } from '../ui/ExportSheet';\nimport { Close } from '../ui/Close';\nimport { Modal } from 'react-native';\nimport { Notes } from '../ui/Notes';\nexport default function Settings({ n, tab }) {\n  const drop = () => Alert.alert('Delete all?', t('rows', { count: n }));\n  return <>\n    <Header title={t('title')} />\n    <Button onPress={open}><Text>{t('export.open')}</Text></Button>\n    <Text>{t(`tab.${tab}`)}</Text>\n    <ExportSheet title=\"Export\" />\n    <Modal title=\"Notes\"><Notes /></Modal>\n    <Close />\n  </>;\n}\n",
            ),
            EXPORT_SHEET,
            CLOSE,
            ("ui/Notes.tsx", "export function Notes() {\n  return <Text>Write a note</Text>;\n}\n"),
        ],
    );
    let (v, code) = run_in(&dir, &["--screen", "/settings", "--texts"]);
    assert_eq!(code, 0);
    let shown = v["screens"][0]["shown"].as_array().unwrap();
    let ids: Vec<&str> = shown.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["screen:/settings", "sheet:ExportSheet", "modal:Settings/Notes", "alert:Settings/Delete all?"]);
    assert_eq!(
        rows(&shown[0]),
        [
            "title|Settings|Header app/settings.tsx:9",
            "export.open|Export data|Button app/settings.tsx:10",
            "tab.*|-|Text app/settings.tsx:11",
            "-|Close|Pressable ui/Close.tsx:2",
        ]
    );
    // Its own words, the ones the screen gives it, and a component the screen draws too.
    let sheet = ["-|Export|ExportSheet app/settings.tsx:12", "export.csv|As CSV|MenuItem ui/ExportSheet.tsx:5", "-|Close|Pressable ui/Close.tsx:2"];
    assert_eq!(rows(&shown[1]), sheet);
    let modal = ["-|Notes|Modal app/settings.tsx:13", "-|Write a note|Text ui/Notes.tsx:2"];
    assert_eq!(rows(&shown[2]), modal);
    let alert = ["-|Delete all?|- app/settings.tsx:7", "rows|{{count}} row | {{count}} rows|- app/settings.tsx:7"];
    assert_eq!(rows(&shown[3]), alert);

    let first = &shown[0]["texts"][0];
    assert_eq!(first["values"], serde_json::json!({ "locales/en.json": "Settings", "locales/it.json": "Impostazioni" }));
    assert_eq!((&first["read"], &first["control"], &shown[0]["texts"][1]["control"]), (&true.into(), &false.into(), &true.into()));
    // A key made at run time is listed as not read, not left out.
    assert_eq!((&shown[0]["texts"][2]["read"], &shown[0]["texts"][2]["call"]), (&false.into(), &"t(`tab.${tab}`)".into()));

    // Asked for alone, a popup has the same texts, in any order.
    for (id, texts) in [("sheet:ExportSheet", &sheet[..]), ("modal:Settings/Notes", &modal), ("alert:Settings/Delete all?", &alert)] {
        let mut got = rows(&run_in(&dir, &["--surface", id, "--texts"]).0["surface"]);
        let mut want = texts.to_vec();
        got.sort();
        want.sort();
        assert_eq!(got, want, "{id}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_key_written_as_a_value_counts_and_a_wrapper_does_not() {
    let dir = app(
        "values",
        CONFIG,
        &[(
            "app/index.tsx",
            "import { t } from '../strings';\nconst TABS = [{ id: 'day.view', name: 'tab.day' }];\nexport default function Home() {\n  return TABS.map((x) => <Tab label={t(x.name)} hint={t('gone')} />);\n}\n",
        )],
    );
    let (v, _) = run_in(&dir, &["--screen", "/", "--texts"]);
    let got = rows(&v["screens"][0]["shown"][0]);
    // `t` itself takes any key: that is not a text of the screen.
    assert_eq!(got, ["*|-|Tab app/index.tsx:4", "gone|-|Tab app/index.tsx:4", "tab.day|Day|- app/index.tsx:2"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn without_translations_the_text_in_the_code_is_listed() {
    let dir = app("plain", "", &[("app/index.tsx", "import { t } from '../strings';\nexport default function Home() {\n  return <Text>Hello {name}, {t('title')}</Text>;\n}\n")]);
    let (v, _) = run_in(&dir, &["--screen", "/", "--texts"]);
    assert_eq!(rows(&v["screens"][0]["shown"][0]), ["-|Hello {…},|Text app/index.tsx:3", "title|-|Text app/index.tsx:3"]);
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--screen", "/", "--texts"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("/  2 texts\n") && text.contains("[translations]"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}
