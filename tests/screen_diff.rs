//! `--screen URL --diff BASE` and `--surface ID --diff BASE`: what changed behind one screen or popup.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(dir: &Path, f: &str, text: &str) {
    let p = dir.join(f);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn edit(dir: &Path, f: &str, from: &str, to: &str) {
    let old = std::fs::read_to_string(dir.join(f)).unwrap();
    assert!(old.contains(from), "{f}: {from}");
    write(dir, f, &old.replace(from, to));
}

fn git(dir: &Path, args: &[&str]) {
    let set = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"];
    assert!(Command::new("git").args(set).args(args).current_dir(dir).output().unwrap().status.success(), "git {args:?}");
}

fn commit(dir: &Path, subject: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", subject]);
}

/// A small shop, tagged `v1`.
fn shop(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-screen-diff-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let w = |f: &str, text: &str| write(&dir, f, text);
    w("package.json", r#"{"dependencies":{"expo-router":"1.0.0","react-native":"1.0.0","chart-kit":"1.0.0","@supabase/supabase-js":"1.0.0"}}"#);
    w("waterline.toml", "hubs = [\"src/state\"]\n\n[translations]\ndictionaries = [\"src/locales/*.json\"]\nfunctions = [\"t\"]\n");
    w("src/app/_layout.tsx", "import { Stack } from 'expo-router';\nimport { Header } from '../ui/Header';\nexport default function Root() { return <><Header /><Stack /></>; }\n");
    w("src/app/cart.tsx", "import { priceOf } from '../lib/orders';\nimport { Chart } from 'chart-kit';\nimport { t } from '../lib/i18n';\nexport default function Cart() { return <><Chart /><Text>{t('cart.title')}{priceOf(3)}</Text></>; }\n");
    w(
        "src/app/orders.tsx",
        "import { useEffect, useState } from 'react';\nimport { dayOf, loadOrders } from '../lib/orders';\nimport { useBag } from '../state/bag';\nimport { RefundSheet } from '../ui/RefundSheet';\nimport logo from '../logo.png';\nexport default function Orders() {\n  const [open, setOpen] = useState(false);\n  const bag = useBag();\n  useEffect(() => { loadOrders(); }, []);\n  return <><Image source={logo} /><Text>{dayOf(bag.at)}</Text>\n    <Button title=\"Refund\" onPress={() => setOpen(true)} />\n    <RefundSheet visible={open} /></>;\n}\n",
    );
    w("src/state/bag.ts", "import { create } from 'zustand';\nimport { sync } from '../lib/sync';\nexport const useBag = create(() => ({ at: '', sync }));\n");
    w("src/lib/sync.ts", "export function sync() {\n  return 1;\n}\n");
    w("src/lib/i18n.ts", "import en from '../locales/en.json';\nexport function t(k: string) { return en[k]; }\n");
    w("src/locales/en.json", "{\n  \"cart\": { \"title\": \"Bag\" },\n  \"about\": { \"title\": \"About\" }\n}\n");
    w("src/lib/db.ts", "import { createClient } from '@supabase/supabase-js';\nexport const db = createClient('u', 'k');\n");
    w(
        "src/lib/orders.ts",
        "import { db } from './db';\n\nexport function priceOf(n: number) {\n  return `${n} EUR`;\n}\n\nexport function dayOf(at: string) {\n  console.log(at);\n  return at.slice(0, 10);\n}\n\nexport async function loadOrders() {\n  return db.rpc('order_list');\n}\n",
    );
    w("src/ui/Header.tsx", "export function Header() { return <Text>Shop</Text>; }\n");
    w("src/ui/RefundSheet.tsx", "import { Sheet } from 'ui-kit';\nimport { Reason } from './Reason';\nexport function RefundSheet({ visible }) { return <Sheet visible={visible}><Reason /></Sheet>; }\n");
    w("src/ui/Reason.tsx", "export function Reason() { return <Text>Why</Text>; }\n");
    std::fs::write(dir.join("src/logo.png"), [0u8, 1, 2, 0]).unwrap();
    w("supabase/migrations/20260101000000_init.sql", "create table orders (id int primary key, at timestamptz);\ncreate function order_list() returns setof orders language sql as $$ select * from orders order by at desc $$;\n");
    git(&dir, &["init", "-q", "-b", "main"]);
    commit(&dir, "base");
    git(&dir, &["tag", "v1"]);
    dir
}

fn screen(dir: &Path, url: &str) -> Value {
    let (v, code) = run_in(dir, &["--screen", url, "--diff", "v1"]);
    assert_eq!(code, 0, "{v}");
    v["screens"][0].clone()
}

/// (name, tier, timing, the subjects of its commits) of each change.
fn rows(v: &Value) -> Vec<(String, String, String, Vec<String>)> {
    let s = |v: &Value| v.as_str().unwrap().to_string();
    let subjects = |r: &Value| r["commits"].as_array().unwrap().iter().map(|c| s(&c["subject"])).collect();
    v.as_array().unwrap().iter().map(|r| (s(&r["name"]), s(&r["tier"]), s(&r["timing"]), subjects(r))).collect()
}

fn row(name: &str, tier: &str, timing: &str, commits: &[&str]) -> (String, String, String, Vec<String>) {
    (name.into(), tier.into(), timing.into(), commits.iter().map(|c| c.to_string()).collect())
}

#[test]
fn only_what_changed_behind_the_screen_with_its_commits() {
    let dir = shop("commits");
    edit(&dir, "src/lib/sync.ts", "return 1", "return 2");
    commit(&dir, "faster sync");
    write(&dir, "supabase/migrations/20260102000000_oldest.sql", "create or replace function order_list() returns setof orders language sql as $$ select * from orders order by at asc $$;\n");
    commit(&dir, "oldest first");
    edit(&dir, "src/lib/orders.ts", "slice(0, 10)", "slice(5, 10)");
    commit(&dir, "short day");
    // A commit that only removes a line is found too.
    edit(&dir, "src/lib/orders.ts", "  console.log(at);\n", "");
    commit(&dir, "no log");
    std::fs::write(dir.join("src/logo.png"), [0u8, 9, 9, 0]).unwrap();
    commit(&dir, "new logo");

    // Drawn first, then what an effect runs, then what only runs behind shared state.
    assert_eq!(
        rows(&screen(&dir, "/orders")["changes"]),
        [
            row("dayOf", "draws", "render", &["no log", "short day"]),
            row("logo.png", "draws", "render", &["new logo"]),
            row("order_list()", "draws", "later", &["oldest first"]),
            row("sync", "data", "render", &["faster sync"]),
        ]
    );
    // It uses another function of the same file.
    let cart = screen(&dir, "/cart");
    assert_eq!((&cart["changes"], &cart["layout_changes"]), (&json!([]), &json!([])));

    // Not committed: said, above lines that moved as well.
    edit(&dir, "src/lib/orders.ts", "import { db } from './db';\n", "import { db } from './db';\n// One\n// Two\n");
    edit(&dir, "src/lib/orders.ts", "EUR", "USD");
    let price = &screen(&dir, "/cart")["changes"][0];
    assert_eq!((&price["name"], &price["uncommitted"], &price["commits"]), (&json!("priceOf"), &json!(true), &json!([])));
    let day = &screen(&dir, "/orders")["changes"][0];
    assert_eq!((day["commits"].as_array().unwrap().len(), &day["uncommitted"]), (2, &json!(false)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn says_what_it_could_not_check() {
    let dir = shop("open");
    edit(&dir, "package.json", "\"chart-kit\":\"1.0.0\"", "\"chart-kit\":\"2.0.0\"");
    write(&dir, "scripts/build.sh", "true\n");
    write(&dir, "supabase/migrations/20260103000000_note.sql", "select 1;\n");
    edit(&dir, "src/lib/orders.ts", "import { db } from './db';", "import { db } from './db.ts';");
    commit(&dir, "tools");
    let v = screen(&dir, "/cart");
    assert_eq!(v["changes"], json!([]));
    assert_eq!(v["not_checked"]["packages"], json!([{ "name": "chart-kit", "from": "1.0.0", "to": "2.0.0", "imported": true }]));
    assert_eq!(v["not_checked"]["files"], json!(["scripts/build.sh", "supabase/migrations/20260103000000_note.sql"]));
    assert_eq!(v["not_checked"]["imports_or_types_only"], json!(["src/lib/orders.ts"]));
    assert_eq!(screen(&dir, "/orders")["not_checked"]["packages"][0]["imported"], json!(false));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_text_counts_where_it_is_asked_for_and_a_layout_apart() {
    let dir = shop("texts");
    edit(&dir, "src/locales/en.json", "\"Bag\"", "\"Cart\"");
    commit(&dir, "call it a cart");
    // Another changed key ends in the same word.
    edit(&dir, "src/locales/en.json", "\"About\"", "\"About us\"");
    commit(&dir, "say us");
    edit(&dir, "src/ui/Header.tsx", "Shop", "Tea shop");
    commit(&dir, "new name");
    let cart = screen(&dir, "/cart");
    assert_eq!(rows(&cart["changes"]), [row("cart.title", "draws", "render", &["call it a cart"])]);
    assert_eq!((&cart["changes"][0]["kind"], &cart["changes"][0]["line"]), (&json!("text"), &json!(2)));
    let orders = screen(&dir, "/orders");
    assert_eq!(orders["changes"], json!([]));
    assert_eq!(rows(&orders["layout_changes"]), [row("Header", "draws", "render", &["new name"])]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_popup_on_its_own() {
    let dir = shop("popup");
    edit(&dir, "src/lib/orders.ts", "slice(0, 10)", "slice(5, 10)");
    commit(&dir, "short day");
    let ask = || run_in(&dir, &["--surface", "sheet:RefundSheet", "--diff", "v1"]).0["surface"].clone();
    assert_eq!(ask()["changes"], json!([]));
    edit(&dir, "src/ui/Reason.tsx", "Why", "Tell us why");
    commit(&dir, "ask nicely");
    assert_eq!(rows(&ask()["changes"]), [row("Reason", "draws", "render", &["ask nicely"])]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn texts_with_a_base_is_an_error() {
    let dir = shop("error");
    let (v, code) = run_in(&dir, &["--screen", "/cart", "--texts", "--diff", "v1"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("--diff"), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}
