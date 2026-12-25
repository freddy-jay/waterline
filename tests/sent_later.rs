//! `--test-plan` on data that waits on the device and is sent later: the queue, and what sends from it.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const OUTBOX: &str = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
export const useOrderOutbox = create(persist(() => ({ items: [] }), { name: 'order-outbox' }));
export const queueOrder = (order) => useOrderOutbox.setState((s) => ({ items: [...s.items, order] }));
export const waiting = () => useOrderOutbox.getState().items;
export const dropOrder = (id) => useOrderOutbox.setState((s) => ({ items: s.items.filter((o) => o.id !== id) }));
";

const FLUSH: &str = "import { waiting, dropOrder } from './outbox';
import { sendOrder } from './orders';
export async function flushOrders() {
  for (const o of waiting()) {
    await sendOrder(o);
    dropOrder(o.id);
  }
}
";

const ORDERS: &str = "import { db } from './db';
export const sendOrder = (order) => db.from('orders').upsert(order);
export const closeOrder = (id) => db.from('orders').update({ closed: true }).eq('id', id);
export const renameShop = (name) => db.from('shops').update({ name });
";

// A store that is kept and sent, and is no queue: its owner taps Save.
const DRAFT: &str = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { db } from './db';
export const useSpending = create(persist(() => ({ rows: [] }), { name: 'spending' }));
export async function saveSpending() {
  await db.from('shops').update({ rows: useSpending.getState().rows });
  useSpending.setState({ rows: [] });
}
";

const NOTES: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';
import { sendNote } from './sendNote';
export async function sendWaitingNotes() {
  const notes = JSON.parse((await AsyncStorage.getItem('pending-notes')) ?? '[]');
  for (const n of notes) await sendNote(n);
  await AsyncStorage.removeItem('pending-notes');
}
";

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-later-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n[system]\nmigrations = [\"supabase/migrations\"]\n"),
        ("supabase/migrations/1.sql", "create table public.orders (id uuid primary key, closed boolean);\ncreate table public.shops (name text, rows jsonb);\n"),
        ("lib/db.ts", "export const db = createClient('u', 'k');\n"),
        ("lib/outbox.ts", OUTBOX),
        ("lib/flush.ts", FLUSH),
        ("lib/orders.ts", ORDERS),
        ("lib/spending.ts", DRAFT),
        ("lib/notes.ts", NOTES),
        ("lib/sendNote.ts", "export const sendNote = (n) => fetch('/api/notes', { method: 'POST', body: n });\n"),
        ("lib/__tests__/helper.ts", "import { waiting, dropOrder } from '../outbox';\nimport { sendOrder } from '../orders';\nexport const flushAll = () => waiting().map((o) => { sendOrder(o); dropOrder(o.id); });\n"),
        ("app/index.tsx", "import { flushOrders } from '../lib/flush';\nexport default function Page() { useEffect(() => { flushOrders(); }, []); return <Text>x</Text>; }\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

fn later(dir: &Path, target: &str) -> Value {
    let (v, code) = run_in(dir, &["--test-plan", target]);
    assert_eq!(code, 0, "{v}");
    v["sent_later"].clone()
}

#[test]
fn a_change_to_what_a_queue_sends() {
    let dir = app("table");
    // Another save of the same table, the table itself, the sender, and what fills the queue.
    let by = json!([{ "id": "lib/flush.ts:flushOrders", "line": 3 }]);
    let of = |changed: &str, tables: Value| json!([{ "kind": "store", "name": "useOrderOutbox", "sent_by": by, "tables": tables, "changed": [changed] }]);
    assert_eq!(later(&dir, "lib/orders.ts:closeOrder"), of("lib/orders.ts:closeOrder", json!(["orders"])));
    assert_eq!(later(&dir, "lib/orders.ts:sendOrder"), of("lib/orders.ts:sendOrder", json!(["orders"])));
    assert_eq!(later(&dir, "db:orders"), of("supabase/migrations/1.sql:table orders", json!(["orders"])));
    assert_eq!(later(&dir, "lib/outbox.ts:queueOrder"), of("lib/outbox.ts:queueOrder", json!([])));
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/orders.ts:closeOrder"]).output().unwrap();
    let t = String::from_utf8(out.stdout).unwrap();
    let want = "  Waits on the device and is sent later
    useOrderOutbox  sent by flushOrders (lib/flush.ts:3); saves orders  changed: closeOrder
    Is it right when it arrives after the row was closed, changed or deleted? When its answer is lost and it is sent again?
";
    assert!(t.contains(want), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_key_on_the_device() {
    let dir = app("key");
    let v = later(&dir, "lib/sendNote.ts:sendNote");
    assert_eq!((&v[0]["kind"], &v[0]["sent_by"][0]["id"]), (&json!("device"), &json!("lib/notes.ts:sendWaitingNotes")), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_store_that_is_no_queue() {
    let dir = app("none");
    assert_eq!(later(&dir, "lib/orders.ts:renameShop"), json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}
