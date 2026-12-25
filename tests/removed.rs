//! `--test-plan` on a change that removes something: what can bring it back.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const ORDERS: &str = "import { db } from './db';
export const removeLine = (id) => db.from('lines').delete().eq('id', id);
export const addLine = (line) => db.from('lines').insert(line);
export const saveLine = (line) => db.from('lines').update(line).eq('id', line.id);
export async function replaceLines(order, lines) {
  await db.from('lines').delete().eq('order_id', order);
  await db.from('lines').insert(lines);
}
";

const CART: &str = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
export const useCart = create(persist((set, get) => ({
  items: [],
  open: false,
  removeItem: (id) => set({ items: get().items.filter((i) => i.id !== id) }),
  addItem: (item) => set({ items: [...get().items, item] }),
  toggle: () => set({ open: !get().open }),
}), { name: 'cart' }));
export const pullCart = (items) => useCart.setState({ items });
export const showCart = () => useCart.setState({ open: true });
";

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-removed-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n[system]\nmigrations = [\"supabase/migrations\"]\n"),
        ("supabase/migrations/1.sql", "create table public.lines (id uuid primary key, order_id uuid, note text);\n"),
        ("lib/db.ts", "export const db = createClient('u', 'k');\n"),
        ("lib/orders.ts", ORDERS),
        ("lib/cart.ts", CART),
        ("lib/undo.ts", "import { addLine } from './orders';\nexport const undoRemove = (line) => addLine(line);\n"),
        ("app/index.tsx", "import { removeLine } from '../lib/orders';\nexport default function Page() { return <Button onPress={() => removeLine('1')} />; }\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

fn removes(dir: &Path, args: &[&str]) -> Value {
    let (v, code) = run_in(dir, &[&["--test-plan"], args].concat());
    assert_eq!(code, 0, "{v}");
    v["removes"].clone()
}

fn ids(v: &Value) -> Vec<&str> {
    v.as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect()
}

#[test]
fn a_deleted_row() {
    let dir = app("row");
    let v = removes(&dir, &["lib/orders.ts:removeLine"]);
    assert_eq!((&v[0]["kind"], &v[0]["name"], v.as_array().unwrap().len()), (&json!("table"), &json!("lines"), 1));
    assert_eq!(ids(&v[0]["put_back_by"]), ["lib/undo.ts:undoRemove"]);
    assert_eq!(ids(&v[0]["saved_by"]), ["lib/orders.ts:addLine", "lib/orders.ts:replaceLines"]);
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/orders.ts:removeLine"]).output().unwrap();
    let t = String::from_utf8(out.stdout).unwrap();
    let want = "  Removes something
    table lines  by removeLine
      put back by undoRemove (lib/undo.ts:2)
      added by addLine (lib/orders.ts:3), replaceLines (lib/orders.ts:5)
    Does it stay removed when another device still has it and saves? When it is undone, does it come back everywhere?
";
    assert!(t.contains(want), "{t}");
    // Other saves, and a list that is written again, remove nothing by themselves.
    assert_eq!(removes(&dir, &["lib/orders.ts:saveLine"]), json!([]));
    assert_eq!(removes(&dir, &["lib/orders.ts:replaceLines"]), json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_action_of_a_store() {
    let dir = app("store");
    let v = removes(&dir, &["lib/cart.ts:useCart.removeItem"]);
    assert_eq!((&v[0]["kind"], &v[0]["changed"]), (&json!("store"), &json!(["lib/cart.ts:useCart.removeItem"])), "{v}");
    // Only what writes the same list.
    assert_eq!(ids(&v[0]["saved_by"]), ["lib/cart.ts:pullCart"]);
    assert_eq!(removes(&dir, &["lib/cart.ts:useCart.addItem"]), json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_new_column_that_records_it() {
    let dir = app("column");
    let git = |args: &[&str]| assert!(Command::new("git").current_dir(&dir).args(["-c", "user.name=a", "-c", "user.email=a@b.c"]).args(args).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "a"]);
    std::fs::write(dir.join("supabase/migrations/2.sql"), "alter table public.lines add column deleted_at timestamptz;\nalter table public.lines add column size int;\n").unwrap();
    let v = removes(&dir, &["--diff", "HEAD"]);
    assert_eq!(v[0]["columns"], json!(["lines.deleted_at"]), "{v}");
    assert_eq!(ids(&v[0]["saved_by"]), ["lib/orders.ts:addLine", "lib/orders.ts:replaceLines", "lib/orders.ts:saveLine"]);
    std::fs::remove_dir_all(&dir).unwrap();
}
