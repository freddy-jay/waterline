//! `--test-plan` on a save that writes over what another device added since.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const ORDERS: &str = "import { db } from './db';
export async function saveLines(order, lines) {
  await db.from('lines').upsert(lines);
  await db.from('lines').delete().eq('order_id', order).not('id', 'in', `(${lines.map((l) => l.id)})`);
}
export async function replaceLines(order, lines) {
  await db.from('lines').delete().eq('order_id', order);
  await db.from('lines').insert(lines);
}
const addLines = (lines) => db.from('lines').insert(lines);
export async function swapLines(order, lines) {
  const { data: old } = await db.from('lines').select('id').eq('order_id', order);
  await addLines(lines);
  await db.from('lines').delete().in('id', old.map((l) => l.id));
}
export async function dropLines(order) {
  const { data: old } = await db.from('lines').select('id').eq('order_id', order);
  await db.from('lines').delete().in('id', old.map((l) => l.id));
}
export const saveTags = (order, tags) => db.from('orders').update({ tags, open: true }).eq('id', order);
export const saveNote = (order, note) => db.from('orders').update({ note }).eq('id', order);
export const saveTagsOnce = (order, tags, version) => db.from('orders').update({ tags }).eq('id', order).eq('version', version);
export const removeLine = (id) => db.from('lines').delete().eq('id', id);
";

const SQL: &str = "create table public.orders (id uuid primary key, tags text[], note text, version int);
create table public.lines (id uuid primary key, order_id uuid, note text);
create function public.save_order(o uuid, l jsonb) returns void language plpgsql as $$
begin
  delete from public.lines where order_id = o and id not in (select (x ->> 'id')::uuid from jsonb_array_elements(l) x);
  insert into public.lines select * from jsonb_populate_recordset(null::public.lines, l);
end $$;
";

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-overwrites-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n[system]\nmigrations = [\"supabase/migrations\"]\n"),
        ("supabase/migrations/1.sql", SQL),
        ("lib/db.ts", "export const db = createClient('u', 'k');\n"),
        ("lib/orders.ts", ORDERS),
        ("lib/rows.ts", "export function linesOf(cart) {\n  return cart.map((c) => ({ id: c.id, note: c.note }));\n}\n"),
        ("app/index.tsx", "import { checkout } from '../lib/checkout';\nexport default function Page() { return <Button onPress={() => checkout('1', [])} />; }\n"),
        ("lib/checkout.ts", "import { linesOf } from './rows';\nimport { saveLines } from './orders';\nexport async function checkout(order, cart) {\n  const lines = linesOf(cart);\n  await saveLines(order, lines);\n}\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

fn overwrites(dir: &Path, id: &str) -> Value {
    let (v, code) = run_in(dir, &["--test-plan", id]);
    assert_eq!(code, 0, "{v}");
    let at = v["plan"].as_array().unwrap().iter().find(|x| x["overwrites"] != json!([])).unwrap_or(&v["plan"][0]);
    at["overwrites"].clone()
}

#[test]
fn in_the_change() {
    let dir = app("own");
    let one = |kind: &str, of: &str, part: Value, by: &str, line: u32| json!([{ "kind": kind, "of": of, "part": part, "by": by, "line": line }]);
    let own = |name: &str| overwrites(&dir, &format!("lib/orders.ts:{name}"));
    assert_eq!(own("saveLines"), one("missing", "lines", Value::Null, "lib/orders.ts:saveLines", 4));
    assert_eq!(own("replaceLines"), one("replaced", "lines", Value::Null, "lib/orders.ts:replaceLines", 7));
    assert_eq!(own("saveTags"), one("column", "orders", json!("tags"), "lib/orders.ts:saveTags", 20));
    // The new rows first, by a function that it calls.
    assert_eq!(own("swapLines"), one("replaced", "lines", Value::Null, "lib/orders.ts:swapLines", 14));
    // A plain column, a delete that adds nothing, a save that compares the version, and one row.
    for name in ["saveNote", "dropLines", "saveTagsOnce", "removeLine"] {
        assert_eq!(own(name), json!([]), "{name}");
    }
    let sql = "supabase/migrations/1.sql";
    assert_eq!(overwrites(&dir, sql), one("missing", "lines", Value::Null, &format!("{sql}:save_order()"), 5));
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/orders.ts:saveLines"]).output().unwrap();
    let t = String::from_utf8(out.stdout).unwrap();
    let want = "  Writes over what it may not have seen
    :4  deletes the rows of lines that its list lacks
    test: add one on another device, then save here
";
    assert!(t.contains(want), "{t}");
}

#[test]
fn in_what_saves_the_result() {
    let dir = app("result");
    let v = overwrites(&dir, "lib/rows.ts:linesOf");
    assert_eq!((&v[0]["kind"], &v[0]["by"], v.as_array().unwrap().len()), (&json!("missing"), &json!("lib/orders.ts:saveLines"), 1), "{v}");
}
