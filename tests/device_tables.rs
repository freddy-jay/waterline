//! Databases on the device: IndexedDB, on its own, through `idb` and through Dexie, and SQLite. Each case has the same
//! queue, `outbox`, which `flush` sends from, and says who saves and who reads it.

mod common;
use common::run_in;
use serde_json::Value;
use std::path::PathBuf;

struct App(PathBuf);

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn app(tag: &str, box_: &str) -> App {
    let app = App(std::env::temp_dir().join(format!("waterline-tables-{tag}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&app.0);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("lib/box.ts", box_),
        ("lib/send.ts", "export const sendOrder = (order) => fetch('/api/orders', { method: 'POST', body: JSON.stringify(order) });\n"),
        ("app/index.tsx", "import { add, flush } from '../lib/box';\nexport default function Home() { useEffect(() => { flush(); }, []); return <Button title=\"Add\" onPress={() => add({ id: 1 })} />; }\n"),
    ] {
        let p = app.0.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    app
}

const RAW: &str = "import { sendOrder } from './send';
const STORE = 'outbox';
function open() {
  return new Promise((ok) => {
    const r = indexedDB.open('shop', 1);
    r.onupgradeneeded = () => r.result.createObjectStore(STORE, { keyPath: 'id' });
    r.onsuccess = () => ok(r.result);
  });
}
export async function add(order) {
  const db = await open();
  const tx = db.transaction(STORE, 'readwrite');
  tx.objectStore(STORE).put(order);
}
export async function all() {
  const db = await open();
  return new Promise((ok) => {
    const store = db.transaction(STORE, 'readonly').objectStore(STORE);
    const r = store.getAll();
    r.onsuccess = () => ok(r.result);
  });
}
export async function drop(id) {
  const db = await open();
  const store = db.transaction(STORE, 'readwrite').objectStore(STORE);
  store.delete(id);
}
export async function flush() {
  for (const o of await all()) { await sendOrder(o); await drop(o.id); }
}
";

const IDB: &str = "import { openDB } from 'idb';
import { sendOrder } from './send';
const getDb = () => openDB('shop', 1, { upgrade(db) { db.createObjectStore('outbox', { keyPath: 'id' }); } });
export async function add(order) { const db = await getDb(); await db.put('outbox', order); }
export async function all() { return (await getDb()).getAll('outbox'); }
export async function drop(id) { const db = await getDb(); await db.delete('outbox', id); }
export async function flush() {
  for (const o of await all()) { await sendOrder(o); await drop(o.id); }
}
export const other = (params, db) => { params.delete('outbox'); return db.get('elsewhere', params.get('outbox')); };
";

const DEXIE: &str = "import Dexie from 'dexie';
import { sendOrder } from './send';
class ShopDb extends Dexie {
  constructor() { super('shop'); this.version(1).stores({ outbox: '++id, at', orders: 'id' }); }
}
const db = new ShopDb();
export const add = (order) => db.outbox.add(order);
export const all = () => db.outbox.where('at').above(0).toArray();
export const drop = (id) => db.outbox.where('id').equals(id).delete();
export async function flush() {
  const waiting = await db.outbox.toArray();
  for (const o of waiting) { await sendOrder(o); await drop(o.id); }
}
export const other = (state, db) => { state.outbox.add(1); return db.elsewhere.get(1); };
";

const SQLITE: &str = "import * as SQLite from 'expo-sqlite';
import { sendOrder } from './send';
const db = SQLite.openDatabaseSync('shop.db');
db.execSync('CREATE TABLE IF NOT EXISTS outbox (id TEXT, body TEXT)');
export const add = (order) => db.runAsync('INSERT INTO outbox (id, body) VALUES (?, ?)', order.id, order.body);
export async function all(limit) {
  const sql = `SELECT * FROM outbox ORDER BY id LIMIT ${limit}`;
  return db.getAllAsync(sql);
}
export const drop = (id) => db.runAsync('DELETE FROM outbox WHERE id = ?', id);
export async function flush() {
  for (const o of await db.getAllAsync('SELECT * FROM outbox')) { await sendOrder(o); await drop(o.id); }
}
export const other = () => log('select from the menu');
";

fn names(list: &Value) -> Vec<String> {
    let mut out: Vec<String> = list.as_array().unwrap().iter().map(|x| {
        let does = x["does"].as_array().map_or(String::new(), |d| format!(" {}", d.iter().map(|d| d.as_str().unwrap()).collect::<Vec<_>>().join("+")));
        format!("{}{does}", x["id"].as_str().unwrap().rsplit(':').next().unwrap())
    }).collect();
    out.sort();
    out
}

#[test]
fn who_saves_and_who_reads() {
    for (tag, text, name, readers) in [
        ("raw", RAW, "IndexedDB 'outbox'", vec!["all"]),
        ("idb", IDB, "IndexedDB 'outbox'", vec!["all"]),
        ("dexie", DEXIE, "IndexedDB 'outbox'", vec!["all", "flush"]),
        ("sqlite", SQLITE, "SQLite 'outbox'", vec!["all", "flush"]),
    ] {
        let app = app(tag, text);
        let list = run_in(&app.0, &["--data"]).0["list"].clone();
        let kept: Vec<&str> = list.as_array().unwrap().iter().filter(|r| r["kind"] == "device").map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(kept, [name], "{tag}");
        let one = run_in(&app.0, &["--data", "outbox"]).0["data"][0].clone();
        assert_eq!((one["name"].as_str(), names(&one["saved_by"]), names(&one["read_by"])), (Some(name), vec!["add write".into(), "drop remove".into()], readers.iter().map(|r| r.to_string()).collect()), "{tag}: {one}");
    }
}

#[test]
fn a_queue_in_a_database() {
    for (tag, text, name) in [("raw", RAW, "IndexedDB 'outbox'"), ("idb", IDB, "IndexedDB 'outbox'"), ("dexie", DEXIE, "IndexedDB 'outbox'"), ("sqlite", SQLITE, "SQLite 'outbox'")] {
        let app = app(&format!("queue-{tag}"), text);
        // Without a package that says that the app has a database, only a change near it is worth the time to look.
        let targets = ["lib/box.ts:add", "lib/box.ts:flush", "lib/send.ts:sendOrder"];
        for target in &targets[..if tag == "raw" { 2 } else { 3 }] {
            let v = run_in(&app.0, &["--test-plan", target]).0["sent_later"].clone();
            assert!(v[0].is_object(), "{tag} {target}: {v}");
            assert_eq!((v[0]["name"].as_str(), names(&v[0]["sent_by"])), (Some(name), vec!["flush".to_string()]), "{tag} {target}: {v}");
        }
    }
    // Writing the item back is no send, and a table that nothing says is a queue is none.
    let only = SQLITE.replace("await sendOrder(o); await drop(o.id);", "await db.runAsync('UPDATE outbox SET tries = tries + 1 WHERE id = ?', o.id);");
    let other = SQLITE.replace("outbox", "orders").replace("function flush", "function refresh");
    for (tag, text) in [("only", only), ("other", other)] {
        let app = app(tag, &text);
        assert_eq!(run_in(&app.0, &["--test-plan", "lib/box.ts:add"]).0["sent_later"], Value::Array(Vec::new()), "{tag}");
    }
}
