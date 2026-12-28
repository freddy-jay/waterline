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

// Its name says nothing, and that of the function that sends from it does. It hands each order to a callback.
const BASKET: &str = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { db } from './db';
export const useBasket = create(persist(() => ({ held: [] }), { name: 'basket' }));
export async function sendQueuedBaskets() {
  for (const b of useBasket.getState().held) await db.from('baskets').insert(b);
  useBasket.setState({ held: [] });
}
export const holdBasket = (b) => useBasket.setState((s) => ({ held: [...s.held, b] }));
";

// `finishVisit` adds a photo to the queue and saves the visit: only the photo is sent from the queue.
const PHOTOS: &str = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { db } from './db';
export const usePhotoQueue = create(persist(() => ({ photos: [] }), { name: 'photos' }));
const savePhoto = (p) => db.from('photos').insert(p);
const saveVisit = (v) => db.from('visits').upsert(v);
async function eachPhoto(send) {
  for (const p of usePhotoQueue.getState().photos) await send(p);
  usePhotoQueue.setState({ photos: [] });
}
export const uploadPhotos = () => eachPhoto(async (p) => { await savePhoto(p); });
export async function finishVisit(visit, photo) {
  const { photos } = usePhotoQueue.getState();
  if (photos.length < 9) usePhotoQueue.setState({ photos: [...photos, photo] });
  await saveVisit(visit);
}
export const renameVisit = (id, name) => db.from('visits').update({ name }).eq('id', id);
export const hidePhoto = (id) => db.from('photos').update({ hidden: true }).eq('id', id);
";

// Nothing in it says that it waits.
const BOX: &str = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { db } from './db';
export const useOrderBox = create(persist(() => ({ finishes: [] }), { name: 'order-box' }));
export async function sendFinished() {
  for (const v of useOrderBox.getState().finishes) await db.from('visits').upsert(v);
  useOrderBox.setState({ finishes: [] });
}
export const useVisits = create(persist(() => ({ all: [], place: '', placeSent: true }), { name: 'visits' }));
export async function savePlace() {
  const { place, placeSent } = useVisits.getState();
  if (placeSent) return;
  await db.from('shops').update({ name: place });
  useVisits.setState({ placeSent: true });
}
export const pickVisit = () => useVisits.setState({ all: [] });
export async function sendHeld() {
  for (const v of JSON.parse(localStorage.getItem('held') ?? '[]')) await db.from('baskets').insert(v);
  localStorage.removeItem('held');
}
";

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-later-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n[system]\nmigrations = [\"supabase/migrations\"]\n"),
        ("supabase/migrations/1.sql", "create table public.orders (id uuid primary key, closed boolean);\ncreate table public.shops (name text, rows jsonb);\ncreate table public.baskets (id uuid);\ncreate table public.photos (id uuid, hidden boolean);\ncreate table public.visits (id uuid, name text);\n"),
        ("lib/db.ts", "export const db = createClient('u', 'k');\n"),
        ("lib/outbox.ts", OUTBOX),
        ("lib/flush.ts", FLUSH),
        ("lib/orders.ts", ORDERS),
        ("lib/spending.ts", DRAFT),
        ("lib/notes.ts", NOTES),
        ("lib/basket.ts", BASKET),
        ("lib/photos.ts", PHOTOS),
        ("lib/box.ts", BOX),
        ("lib/baskets.ts", "import { db } from './db';\nexport const closeBasket = (id) => db.from('baskets').update({ closed: true }).eq('id', id);\n"),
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
    // `flushOrders` does not look at the error, so an order that was not saved is gone too.
    let fate = |failure: &str| json!({ "failure": failure, "item": "dropped", "line": 6, "when": null, "to": null });
    let after = json!([{
        "by": "lib/flush.ts:flushOrders", "file": "lib/flush.ts", "part": "items",
        "fates": [fate("no_answer"), fate("server_error"), fate("refused")],
        "drops_the_rest": null, "sends_again": false, "sent_with": ["upsert"], "skipped": false,
    }]);
    let of = |changed: &str, tables: Value| json!([{ "after_failed_send": after, "emptied_by": [], "taken_out_by": [], "kind": "store", "name": "useOrderOutbox", "sent_by": by, "tables": tables, "changed": [changed] }]);
    assert_eq!(later(&dir, "lib/orders.ts:closeOrder"), of("lib/orders.ts:closeOrder", json!(["orders"])));
    assert_eq!(later(&dir, "lib/orders.ts:sendOrder"), of("lib/orders.ts:sendOrder", json!(["orders"])));
    assert_eq!(later(&dir, "db:orders"), of("supabase/migrations/1.sql:table orders", json!(["orders"])));
    assert_eq!(later(&dir, "lib/outbox.ts:queueOrder"), of("lib/outbox.ts:queueOrder", json!([])));
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/orders.ts:closeOrder"]).output().unwrap();
    let t = String::from_utf8(out.stdout).unwrap();
    let want = "  Waits on the device and is sent later
    useOrderOutbox  sent by flushOrders (lib/flush.ts:3); saves orders  changed: closeOrder
      after a failed send of items  dropped, line 6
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

#[test]
fn a_queue_named_by_what_sends_it() {
    let dir = app("sender");
    let v = later(&dir, "lib/baskets.ts:closeBasket");
    assert_eq!((&v[0]["name"], &v[0]["sent_by"][0]["id"], &v[0]["tables"]), (&json!("useBasket"), &json!("lib/basket.ts:sendQueuedBaskets"), &json!(["baskets"])), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn only_what_is_sent_from_the_queue() {
    let dir = app("photos");
    assert_eq!(later(&dir, "lib/photos.ts:renameVisit"), json!([]));
    let v = later(&dir, "lib/photos.ts:hidePhoto");
    assert_eq!((&v[0]["name"], &v[0]["sent_by"], &v[0]["tables"]), (&json!("usePhotoQueue"), &json!([{ "id": "lib/photos.ts:uploadPhotos", "line": 11 }]), &json!(["photos"])), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_queue_named_in_the_config() {
    let dir = app("config");
    let names = |target: &str| later(&dir, target).as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(names("lib/photos.ts:renameVisit").is_empty());
    let toml = std::fs::read_to_string(dir.join("waterline.toml")).unwrap();
    std::fs::write(dir.join("waterline.toml"), toml + "[verify]\nqueues = [\"lib/box.ts:useOrderBox\", \"lib/box.ts:useVisits.placeSent\", \"localStorage 'held'\", \"lib/box.ts:useBox\", \"lib/box.ts:useVisits.placeSend\"]\n").unwrap();
    assert_eq!(names("lib/photos.ts:renameVisit"), ["useOrderBox"]);
    assert_eq!(later(&dir, "lib/photos.ts:renameVisit")[0]["sent_by"][0]["id"], "lib/box.ts:sendFinished");
    assert_eq!(names("lib/baskets.ts:closeBasket"), ["localStorage 'held'", "useBasket"]);
    // One part of a store: a change to another part is not about it.
    assert_eq!(names("lib/orders.ts:renameShop"), ["useVisits.placeSent"]);
    assert_eq!(names("lib/box.ts:savePlace"), ["useVisits.placeSent"]);
    assert!(names("lib/box.ts:pickVisit").is_empty());
    let (v, _) = run_in(&dir, &["--doctor"]);
    let told: Vec<&str> = v["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).filter(|w| w.contains("verify.queues")).collect();
    assert!(matches!(told[..], [part, store] if part.contains("no placeSend") && store.contains("useBox")), "{told:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_request_that_was_kept_as_it_is() {
    let dir = app("request");
    std::fs::write(dir.join("lib/requests.ts"), "import AsyncStorage from '@react-native-async-storage/async-storage';
export const base = (p) => p;
export async function flushRequests() {
  const queue = JSON.parse(await AsyncStorage.getItem('request-queue'));
  for (const r of queue) await fetch(base(r.path), { method: r.method, body: r.body });
  await AsyncStorage.setItem('request-queue', '[]');
}
").unwrap();
    let v = later(&dir, "lib/requests.ts:flushRequests");
    assert_eq!((&v[0]["name"], &v[0]["sent_by"][0]["id"]), (&json!("AsyncStorage 'request-queue'"), &json!("lib/requests.ts:flushRequests")), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}
