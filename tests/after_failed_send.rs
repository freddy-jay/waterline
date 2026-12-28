//! `--test-plan` on a queue on the device: what stays in it after a send failed.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const API: &str = "export class ApiError extends Error { constructor(public status, message) { super(message); } }
export async function post(body) {
  let res;
  try { res = await fetch('/api/orders', { method: 'POST', body: JSON.stringify(body) }); } catch { throw new ApiError(0, 'offline'); }
  if (!res.ok) throw new ApiError(res.status, await res.text());
}
";

/// A queue under a key, with its own function that sends.
fn on_key(send: &str) -> String {
    format!(
        "import AsyncStorage from '@react-native-async-storage/async-storage';
import {{ ApiError, post }} from './api';
const KEY = 'order-queue';
const read = async () => JSON.parse((await AsyncStorage.getItem(KEY)) ?? '[]');
const write = (list) => AsyncStorage.setItem(KEY, JSON.stringify(list));
export async function flush() {{
  const queue = await read();
{send}
}}
"
    )
}

/// The same in a store that `persist` keeps.
fn in_store(send: &str) -> String {
    format!(
        "import {{ create }} from 'zustand';
import {{ persist }} from 'zustand/middleware';
import {{ db }} from './db';
const MAX = 5;
export const useOutbox = create(persist((set, get) => ({{
  items: [],
  failed: [],
  remove: (id) => set((s) => ({{ items: s.items.filter((o) => o.id !== id) }})),
  again: (id) => set((s) => ({{ items: s.items.map((o) => (o.id === id ? {{ ...o, tries: o.tries + 1 }} : o)) }})),
  giveUp: (o) => {{ get().remove(o.id); set({{ failed: [...get().failed, o] }}); }},
}}), {{ name: 'outbox' }}));
export async function flush() {{
  const {{ items, remove, again, giveUp }} = useOutbox.getState();
{send}
}}
"
    )
}

fn app(tag: &str, code: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-failed-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*","@react-native-async-storage/async-storage":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n"),
        ("lib/db.ts", "export const db = createClient('u', 'k');\n"),
        ("lib/api.ts", API),
        ("lib/queue.ts", code),
        ("app/index.tsx", "import { flush } from '../lib/queue';\nexport default function Page() { return <Text onPress={flush}>x</Text>; }\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

fn after(dir: &Path) -> Value {
    let (v, code) = run_in(dir, &["--test-plan", "lib/queue.ts:flush"]);
    assert_eq!(code, 0, "{v}");
    v["sent_later"][0]["after_failed_send"][0].clone()
}

/// The fates after no answer, a server error and a refusal, each with its line.
fn fates(tag: &str, code: &str) -> (Vec<(String, Option<u64>)>, Value) {
    let dir = app(tag, code);
    let v = after(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
    let list = v["fates"].as_array().unwrap_or_else(|| panic!("{tag}: {v}")).iter().map(|f| (f["item"].as_str().unwrap().to_string(), f["line"].as_u64())).collect();
    (list, v)
}

fn all(fate: &str, line: Option<u64>) -> Vec<(String, Option<u64>)> {
    vec![(fate.to_string(), line); 3]
}

#[test]
fn an_item_that_stays() {
    for (tag, send) in [
        ("throws", "  for (const o of queue) { await post(o); await write((await read()).filter((x) => x.id !== o.id)); }"),
        ("collects", "  const left = [];\n  for (const o of queue) { try { await post(o); } catch { left.push(o); } }\n  if (left.length) await write(left);\n  else await AsyncStorage.removeItem(KEY);"),
        ("settled", "  const sent = new Set();\n  await Promise.allSettled(queue.map(async (o) => { await post(o); sent.add(o.id); }));\n  await write((await read()).filter((o) => !sent.has(o.id)));"),
        ("stops", "  while (queue.length > 0) {\n    const ok = await post(queue[0]).then(() => true).catch(() => false);\n    if (!ok) break;\n    queue.shift();\n    await write(queue);\n  }"),
        ("rest", "  const left = [];\n  for (let i = 0; i < queue.length; i++) {\n    try { await post(queue[i]); } catch { left.push(...queue.slice(i)); break; }\n  }\n  await write(left);"),
    ] {
        let (f, v) = fates(tag, &on_key(send));
        assert_eq!(f, all("kept", None), "{tag}: {v}");
        assert_eq!((&v["drops_the_rest"], &v["sends_again"], &v["sent_with"]), (&Value::Null, &json!(false), &json!(["POST"])), "{tag}: {v}");
    }
}

#[test]
fn an_item_that_is_dropped() {
    for (tag, send, line) in [
        ("clears", "  for (const o of queue) { try { await post(o); } catch (e) { console.warn(e, o); } }\n  await write([]);", 9),
        ("first", "  await write([]);\n  for (const o of queue) await post(o);", 8),
        ("no-await", "  for (const o of queue) post(o);\n  await AsyncStorage.removeItem(KEY);", 9),
    ] {
        let (f, v) = fates(tag, &on_key(send));
        assert_eq!(f, all("dropped", Some(line)), "{tag}: {v}");
    }
    // `fetch` gives an error answer back and does not throw it.
    let (f, v) = fates("status", &on_key("  const left = [];\n  for (const o of queue) {\n    try { await fetch('/api', { method: 'POST', body: JSON.stringify(o) }); } catch { left.push(o); }\n  }\n  await write(left);"));
    assert_eq!(f, [("kept".into(), None), ("dropped".into(), Some(12)), ("dropped".into(), Some(12))], "{v}");
    // So does Supabase, also without a connection.
    let (f, v) = fates("unread", &in_store("  for (const o of items) {\n    await db.from('orders').insert(o);\n    remove(o.id);\n  }"));
    assert_eq!((f, &v["part"]), (all("dropped", Some(16)), &json!("items")), "{v}");
}

#[test]
fn what_it_depends_on() {
    let (f, v) = fates("refused", &on_key("  const left = [];\n  for (const o of queue) {\n    try { await post(o.input); } catch (e) {\n      if (e instanceof ApiError && e.status >= 400 && e.status < 500) continue;\n      left.push(o);\n    }\n  }\n  await write(left);"));
    assert_eq!(f, [("kept".into(), None), ("kept".into(), None), ("dropped".into(), Some(15))], "{v}");
    let tries = in_store("  for (const o of items) {\n    const { error } = await db.from('orders').upsert(o);\n    if (!error) remove(o.id);\n    else if (o.tries >= MAX) remove(o.id);\n    else again(o.id);\n  }");
    let (f, v) = fates("tries", &tries);
    assert_eq!(f, all("dropped", Some(17)), "{v}");
    assert_eq!(v["fates"][0]["when"], json!({ "condition": "o.tries >= MAX", "holds": true, "file": "lib/queue.ts", "line": 17 }));
    // A text that is known is held against the expression. What is only asked once it goes is not why it goes.
    let codes = in_store("  for (const o of items) {\n    const { error } = await db.from('orders').upsert(o);\n    const code = error?.code || 'none';\n    if (error && !/^2[23]/.test(code)) continue;\n    if (error && setting('notes')) clearNotes();\n    remove(o.id);\n  }");
    let (f, v) = fates("codes", &codes);
    assert_eq!(f, [("kept".into(), None), ("kept".into(), None), ("dropped".into(), Some(19))], "{v}");
    assert_eq!(v["fates"][2]["when"], json!({ "condition": "/^2[23]/.test(code)", "holds": true, "file": "lib/queue.ts", "line": 17 }));
    // A row that is there already is no failure.
    let (f, v) = fates("twice", &in_store("  for (const o of items) {\n    const { error } = await db.from('orders').insert(o);\n    if (error && error.code !== '23505') { again(o.id); continue; }\n    remove(o.id);\n  }"));
    assert_eq!(f, all("kept", None), "{v}");
}

#[test]
fn an_item_that_is_put_elsewhere() {
    let (f, v) = fates("part", &in_store("  for (const o of items) {\n    const { error } = await db.from('orders').upsert(o);\n    if (error?.code) giveUp(o);\n    else if (error) break;\n    else remove(o.id);\n  }"));
    assert_eq!((f, &v["fates"][2]["to"]), (vec![("kept".into(), None), ("moved".into(), None), ("moved".into(), None)], &json!("failed")), "{v}");
    let (f, v) = fates("key", &on_key("  for (const o of queue) {\n    try { await post(o); } catch { await AsyncStorage.setItem('refused', JSON.stringify([o])); }\n  }\n  await write([]);"));
    assert_eq!((f, &v["fates"][0]["to"]), (all("moved", None), &json!("refused")), "{v}");
    // A package may do anything with it.
    let (f, v) = fates("package", &("import { put } from 'somewhere';\n".to_string() + &on_key("  for (const o of queue) { try { await post(o); } catch { await put(o); } }\n  await write([]);")));
    assert_eq!(f, all("unclear", None), "{v}");
}

#[test]
fn the_others_in_the_queue() {
    // Only the one that failed is written back.
    let (f, v) = fates("later", &on_key("  const left = [];\n  for (const o of queue) {\n    try { await post(o); } catch { left.push(o); break; }\n  }\n  await write(left);"));
    assert_eq!((f, &v["drops_the_rest"], &v["sends_again"]), (all("kept", None), &json!(12), &json!(false)), "{v}");
    // The first one arrived, and stays because the second one stops the function.
    let (f, v) = fates("again", &on_key("  for (const o of queue) await post(o);\n  await write([]);"));
    assert_eq!((f, &v["drops_the_rest"], &v["sends_again"]), (all("kept", None), &Value::Null, &json!(true)), "{v}");
}

#[test]
fn as_text() {
    let dir = app("text", &on_key("  const left = [];\n  for (const o of queue) {\n    try { await post(o.input); } catch (e) {\n      if (e.status >= 400 && e.status < 500) continue;\n      left.push(o);\n    }\n  }\n  await write(left);"));
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/queue.ts:flush"]).output().unwrap();
    let t = String::from_utf8(out.stdout).unwrap();
    let want = "    AsyncStorage 'order-queue'  sent by flush (lib/queue.ts:6)  changed: flush
      after a failed send  no answer or server error: kept; refused: dropped, line 15
      when only the answer was lost, it is sent a second time (POST)
";
    assert!(t.contains(want), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// How much is played of one function has a limit: what is left over is not clear, and takes one line.
#[test]
fn a_long_function_that_sends_many_lists() {
    let lists: Vec<String> = (0..9).map(|i| format!("list{i}")).collect();
    let older: String = (0..30).map(|i| format!("  if (setting('a{i}') && user.b{i}) {{ const r = await db.from('t{i}').select(); if (r.error) return; for (const o of r.data) if (o.total > {i}) add(o); }}\n")).collect();
    let sends: String = lists.iter().map(|l| format!("  for (const o of s.{l}) {{ const {{ error }} = await db.from('{l}').upsert(o); if (error && error.code !== '42501') continue; s.drop('{l}', o.id); }}\n")).collect();
    let start: String = lists.iter().map(|l| format!("  {l}: [],\n")).collect();
    let code = format!(
        "import {{ create }} from 'zustand';
import {{ persist }} from 'zustand/middleware';
import {{ db }} from './db';
export const useOutbox = create(persist((set) => ({{
{start}  add: (o) => set((s) => ({{ list0: [...s.list0, o] }})),
  drop: (k, id) => set((s) => ({{ [k]: s[k].filter((o) => o.id !== id) }})),
}}), {{ name: 'outbox' }}));
async function older(user, add) {{
{older}}}
export async function flush() {{
  const {{ data }} = await db.auth.getUser();
  const s = useOutbox.getState();
  await older(data.user, s.add);
{sends}}}
"
    );
    let dir = app("long", &code);
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/queue.ts:flush"]).output().unwrap();
    let t = String::from_utf8(out.stdout).unwrap();
    let said: Vec<&str> = t.lines().filter(|l| l.contains("after a failed send of")).collect();
    let unclear: Vec<&&str> = said.iter().filter(|l| l.ends_with("  not clear")).collect();
    assert!(said.len() < 9 && unclear.len() == 1 && unclear[0].contains(" more  "), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What is empty when the app starts gets its value while it runs: `me: null` does not end the function.
#[test]
fn what_is_empty_at_the_start() {
    let code = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { db } from './db';
let token = null;
const session = { user: null };
export const signIn = (u, t) => { session.user = u; token = t; };
export const useOutbox = create(persist((set) => ({
  me: null,
  items: [],
  remove: (id) => set((s) => ({ items: s.items.filter((o) => o.id !== id) })),
}), { name: 'outbox' }));
export async function flush() {
  const s = useOutbox.getState();
  if (!s.me || !session.user || !token) return;
  for (const o of s.items) {
    const { error } = await db.from('orders').insert({ ...o, by: s.me });
    if (error && error.code !== '42501') continue;
    s.remove(o.id);
  }
}
";
    let (f, v) = fates("empty", code);
    assert_eq!(f[0], ("kept".into(), None), "{v}");
    assert_eq!(f[2], ("dropped".into(), Some(18)), "{v}");
}

/// A queue without an answer says so: silence would read as if nothing was lost.
#[test]
fn no_answer_is_said() {
    // What a timer runs is not played.
    let send = "  for (const o of queue) setTimeout(() => post(o), 0);\n  await write([]);";
    let dir = app("silent", &on_key(send));
    let v = after(&dir);
    assert!(v["fates"].as_array().is_some_and(|f| f.len() == 3 && f.iter().all(|f| f["item"] == "unclear")), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// More queues than are looked at: those that the config names all are, and the others say that they are not.
#[test]
fn many_queues() {
    let queue = |i: usize| format!("export async function flush{i}() {{
  const left = [];
  for (const o of JSON.parse((await AsyncStorage.getItem('queue-{i}')) ?? '[]')) {{ try {{ await db.from('orders').insert(o).throwOnError(); }} catch {{ left.push(o); }} }}
  await AsyncStorage.setItem('queue-{i}', JSON.stringify(left));
}}
");
    let code = format!("import AsyncStorage from '@react-native-async-storage/async-storage';\nimport {{ db }} from './db';\n{}", (10..22).map(queue).collect::<String>());
    let dir = app("many", &code);
    let looked = |dir: &Path| -> Vec<bool> {
        let (v, _) = run_in(dir, &["--test-plan", "lib/queue.ts"]);
        v["sent_later"].as_array().unwrap().iter().map(|q| q["after_failed_send"][0]["skipped"] == false).collect()
    };
    let some = looked(&dir);
    assert_eq!((some.len(), some.iter().filter(|s| **s).count()), (12, 8), "{some:?}");
    // The named ones take no room from the others: 8 beside them.
    for (named, want) in [(12, 12), (2, 10)] {
        let names: Vec<String> = (10..10 + named).map(|i| format!("\"AsyncStorage 'queue-{i}'\"")).collect();
        std::fs::write(dir.join("waterline.toml"), format!("adapter = \"expo-router\"\n[verify]\nqueues = [{}]\n", names.join(", "))).unwrap();
        let all = looked(&dir);
        assert_eq!((all.len(), all.iter().filter(|s| **s).count()), (12, want), "{all:?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `useOutbox` is a queue by its name. Once the config names its list, that is the queue, and it is there once.
#[test]
fn a_named_part_is_listed_once() {
    let dir = app("once", &in_store("  for (const o of items) {\n    const { error } = await db.from('orders').insert(o);\n    if (error) return;\n    remove(o.id);\n  }"));
    let names = || run_in(&dir, &["--test-plan", "lib/queue.ts"]).0["sent_later"].as_array().unwrap().iter().map(|q| q["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names(), ["useOutbox"]);
    std::fs::write(dir.join("waterline.toml"), "adapter = \"expo-router\"\n[verify]\nqueues = [\"lib/queue.ts:useOutbox.items\"]\n").unwrap();
    assert_eq!(names(), ["useOutbox.items"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What the files set up is played once, not again for each way through the function: that leaves enough for the answer.
#[test]
fn a_function_with_a_large_setup() {
    let shops: String = (0..150).map(|i| format!("  {{ id: 'shop-{i}', name: ['Shop', '{i}'].join(' ') }},\n")).collect();
    let after: String = (0..8).map(|i| format!("  if (setting('a{i}')) note('b{i}');\n")).collect();
    let code = format!("import {{ setting, note }} from 'settings';\nconst SHOPS = [\n{shops}].map((s) => ({{ ...s, key: s.id }}));\n{}", on_key(&format!(
        "  const left = [];
  for (const o of queue) {{
    try {{ await post({{ ...o, shop: SHOPS.length }}); }} catch (e) {{ left.push(o); }}
  }}
  await write(left);
{after}"
    )));
    let (f, v) = fates("setup", &code);
    assert_eq!(f, all("kept", None), "{v}");
}

/// An id that was looked up for one item is about that one, also when all were asked for together: the send of another one
/// that fails is not the send of this one.
#[test]
fn ids_that_are_looked_up_for_all() {
    for (tag, get) in [("map", "ids.get(o.shop)"), ("record", "ids[o.shop]")] {
        let send = format!("  const ids = await idsOf(items.map((o) => o.shop));
  for (const o of items) {{
    const shop = {get};
    if (!shop) {{ remove(o.id); continue; }}
    const {{ error }} = await db.from('orders').upsert({{ shop, total: 1 }});
    if (error) continue;
    remove(o.id);
  }}");
        let (f, v) = fates(tag, &format!("import {{ idsOf }} from 'somewhere';\n{}", in_store(&send)));
        assert_eq!(f, all("kept", None), "{tag}: {v}");
    }
}

/// What an error says is a text with something in it: `if (why)` in the action marks the item, and does not remove it.
#[test]
fn a_mark_with_the_reason() {
    for (tag, why) in [("message", "error?.message"), ("text", "error ? String(error) : null"), ("either", "error && (error.hint || 'failed')")] {
        let code = in_store(&format!("  for (const o of items) {{\n    const {{ error }} = await db.from('orders').insert(o);\n    useOutbox.getState().settle(o.id, {why});\n  }}"))
            .replace("  giveUp:", "  settle: (id, why) => set((s) => ({ items: why ? s.items.map((o) => (o.id === id ? { ...o, why } : o)) : s.items.filter((o) => o.id !== id) })),\n  giveUp:");
        let (f, v) = fates(tag, &code);
        assert_eq!(f, all("kept", None), "{tag}: {v}");
    }
}

/// Something else goes wrong after a part was sent: the item is marked there too, and that does not make the mark an end.
#[test]
fn a_mark_after_a_part_was_sent() {
    let send = "  for (const o of items) {
    try {
      const old = await db.from('orders').delete().eq('id', o.id);
      if (old.error) throw old.error;
      const { data } = await db.from('orders').select('id');
      if (data.length > 9) throw new Error('too many');
      const { error } = await db.from('orders').insert(o);
      if (error) throw error;
      remove(o.id);
    } catch { again(o.id); }
  }";
    let (f, v) = fates("part-sent", &in_store(send));
    assert_eq!(f, all("kept", None), "{v}");
}

#[test]
fn items_in_batches() {
    let parts = "  const parts = Array.from({ length: Math.ceil(queue.length / 50) }, (_, i) => queue.slice(i * 50, (i + 1) * 50));\n  let left = queue;\n";
    let send = format!("{parts}  for (const part of parts) {{\n    try {{ await post(part); }} catch {{ break; }}\n    left = left.filter((o) => !part.includes(o));\n  }}\n  await write(left);");
    let (f, v) = fates("batch", &on_key(&send));
    assert_eq!(f, all("kept", None), "{v}");
    let (f, v) = fates("batch-lost", &on_key(&format!("{parts}  for (const part of parts) {{\n    try {{ await post(part); }} catch {{}}\n    left = left.filter((o) => !part.includes(o));\n  }}\n  await write(left);")));
    assert_eq!(f, all("dropped", Some(14)), "{v}");
}

/// A list of ids that wait, beside the records themselves.
fn with_ids(send: &str) -> String {
    format!(
        "import {{ create }} from 'zustand';
import {{ persist }} from 'zustand/middleware';
import {{ db }} from './db';
export const useParcels = create(persist(() => ({{ unsent: [], parcels: [], failed: [] }}), {{ name: 'parcels' }}));
const take = (id) => useParcels.setState((s) => ({{ unsent: s.unsent.filter((x) => x !== id) }}));
export async function flush() {{
{send}
}}
"
    )
}

/// The same as `fates`, with the ids named as the queue.
fn fates_of_ids(tag: &str, send: &str) -> (Vec<(String, Option<u64>)>, Value) {
    let dir = app(tag, &with_ids(send));
    std::fs::write(dir.join("waterline.toml"), "adapter = \"expo-router\"\n[verify]\nqueues = [\"lib/queue.ts:useParcels.unsent\"]\n").unwrap();
    let v = after(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
    let list = v["fates"].as_array().unwrap_or_else(|| panic!("{tag}: {v}")).iter().map(|f| (f["item"].as_str().unwrap().to_string(), f["line"].as_u64())).collect();
    (list, v)
}

/// The records are in another list of the store, which is empty when the app starts.
#[test]
fn ids_whose_record_is_looked_up() {
    let send = "    const {{ error }} = await db.from('parcels').upsert(p);".replace("{{", "{").replace("}}", "}");
    for (tag, code) in [
        ("skips", format!("  for (const id of useParcels.getState().unsent) {{\n    const p = useParcels.getState().parcels.find((x) => x.id === id);\n    if (!p) continue;\n{send}\n    if (error) throw error;\n    take(id);\n  }}")),
        ("takes-out", format!("  for (const id of useParcels.getState().unsent) {{\n    const p = useParcels.getState().parcels.find((x) => x.id === id);\n    if (!p) {{ take(id); continue; }}\n{send}\n    if (error) throw error;\n    take(id);\n  }}")),
        ("records", format!("  const {{ unsent, parcels }} = useParcels.getState();\n  for (const p of parcels.filter((x) => unsent.includes(x.id))) {{\n{send}\n    if (error) throw error;\n    take(p.id);\n  }}")),
    ] {
        let (f, v) = fates_of_ids(tag, &code);
        assert_eq!((f, &v["part"]), (all("kept", None), &json!("unsent")), "{tag}: {v}");
    }
    let lookup = "  for (const id of useParcels.getState().unsent) {\n    const p = useParcels.getState().parcels.find((x) => x.id === id);\n    if (!p) continue;\n";
    // It is still among the records, and does not wait any more.
    let (f, v) = fates_of_ids("lost", &format!("{lookup}    await db.from('parcels').upsert(p);\n    take(id);\n  }}"));
    assert_eq!(f, all("dropped", Some(11)), "{v}");
    let (f, v) = fates_of_ids("put-aside", &format!("{lookup}{send}\n    if (error) useParcels.setState((s) => ({{ failed: [...s.failed, id] }}));\n    take(id);\n  }}"));
    assert_eq!((f, &v["fates"][0]["to"]), (all("moved", None), &json!("failed")), "{v}");
}

/// What waits is what has no id of the server yet.
#[test]
fn a_field_that_is_missing_until_it_is_sent() {
    for (tag, waits) in [("no-remote-id", "!x.remoteId"), ("undefined", "x.remoteId === undefined"), ("null", "x.remoteId == null"), ("not-sent", "!(x.remoteId !== undefined)")] {
        let (f, v) = fates(tag, &in_store(&"  for (const o of items.filter((x) => WAITS)) {\n    const { error } = await db.from('orders').upsert({ id: o.id });\n    if (error) throw error;\n    useOutbox.setState((s) => ({ items: s.items.map((x) => (x.id === o.id ? { ...x, remoteId: o.id } : x)) }));\n  }".replace("WAITS", waits)));
        assert_eq!(f, all("kept", None), "{tag}: {v}");
    }
}

/// The first condition only starts a second try.
#[test]
fn a_second_try_is_not_why_it_is_dropped() {
    let (f, v) = fates_of_ids("second", "  const { unsent } = useParcels.getState();\n  let { error } = await db.from('parcels').upsert(unsent.map((id) => ({ id })));\n  if (error?.code === '42703') ({ error } = await db.from('parcels').upsert([]));\n  const refused = ['23503', '42501'].includes(error?.code ?? '');\n  if (!error || refused) useParcels.setState({ unsent: [] });");
    assert_eq!(f, [("kept".into(), None), ("kept".into(), None), ("dropped".into(), Some(11))], "{v}");
    assert_eq!(v["fates"][2]["when"]["condition"], "refused", "{v}");
}

/// `isNetworkError` of a package, or one of its own that reads what the error says.
#[test]
fn a_check_for_no_answer() {
    let send = "  for (const o of items) {
    const { error } = await db.from('orders').insert(o);
    if (error && isNetworkError(error)) return;
    remove(o.id);
  }";
    let own = |body: &str| format!("const isNetworkError = (e) => {body};\n{}", in_store(send));
    for (tag, code) in [
        ("package", format!("import {{ isNetworkError }} from 'is-net';\n{}", in_store(send))),
        ("says", own("e.message === 'Network request failed'")),
        ("typeof", own("{ const m = 'message' in e && typeof e.message === 'string' ? e.message : ''; return /network/i.test(m); }")),
        ("names", own("e.name === 'AbortError' || e.name === 'TypeError' || e.message === 'Network request failed'")),
    ] {
        let (f, v) = fates(tag, &code);
        assert_eq!(f.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["kept", "dropped", "dropped"], "{tag}: {v}");
        assert_eq!(v["fates"][1]["when"], Value::Null, "{tag}: {v}");
    }
}

/// The lists beside it, which the sender writes too, are no queues: also when it first asks who is signed in.
#[test]
fn a_store_with_other_lists() {
    let store = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { db } from './db';
const shop = { me: null };
export const useTabs = create(persist(() => ({ tabs: {}, closing: [], owners: {}, auto: [] }), { name: 'tabs-outbox' }));
export function setTab(id, tab) {
  useTabs.setState((s) => {
    const tabs = { ...s.tabs };
    if (tab) { tabs[id] = tab; return { tabs }; }
    delete tabs[id];
    return { tabs };
  });
}
export async function flush() {
  if (!shop.me) return;
  for (const id of useTabs.getState().closing) {
LOOKUP    const { error } = await db.rpc('close_tab', { p_id: id });
    if (error && error.code !== '42501') return;
    useTabs.setState((s) => ({ closing: s.closing.filter((x) => x !== id) }));
    setTab(id, null);
  }
}
";
    for (tag, lookup, line) in [("beside", "", 19), ("beside-lookup", "    const tab = useTabs.getState().tabs[id];\n    if (!tab) continue;\n", 21)] {
        let (f, v) = fates(tag, &store.replace("LOOKUP", lookup));
        assert_eq!((f, &v["part"]), (vec![("kept".into(), None), ("kept".into(), None), ("dropped".into(), Some(line))], &json!("closing")), "{v}");
    }
}

/// `flush` sends what is changed, and then what is gone. `dirty` waits for the first send only.
#[test]
fn two_lists_one_after_the_other() {
    let head = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { db } from './db';
export const useOutbox = create(persist((set, get) => ({
  orders: [], dirty: [], gone: [],
  add: (o) => set((s) => ({ orders: [...s.orders, o], dirty: [...s.dirty, o.id] })),
  drop: (id) => set((s) => ({ orders: s.orders.filter((x) => x.id !== id), gone: [...s.gone, id] })),
}), { name: 'outbox' }));
export async function flush() {
  const first = useOutbox.getState();
";
    let list = |start: &str, send: &str, id: &str, list: &str, fails: &str| {
        format!("  for (const {start}) {{\n    const {{ error }} = await db.from({send});\n    if (error) {fails};\n    useOutbox.setState((s) => ({{ {list}: s.{list}.filter((x) => x !== {id}) }}));\n  }}\n")
    };
    let changed = |fails: &str| list("o of first.orders.filter((x) => first.dirty.includes(x.id))", "'orders').upsert({ id: o.id, note: o.note }", "o.id", "dirty", fails);
    let gone = |fails: &str| list("id of first.gone", "'gifts').upsert({ id }", "id", "gone", fails);
    let gives_up = "{ console.warn(error); useOutbox.setState((s) => ({ dirty: s.dirty.filter((x) => x !== o.id) })); continue; }";
    let moves = "{ useOutbox.setState((s) => ({ dirty: s.dirty.filter((x) => x !== o.id), gone: [...s.gone, o.id] })); continue; }";
    for (tag, body, dirty) in [
        // What was put in the list that is sent next is not dropped when that sends it.
        ("lists-move", changed(moves) + &gone("throw error"), "moved"),
        ("lists-move-fresh", changed(moves) + &gone("throw error").replace("first.gone", "useOutbox.getState().gone"), "moved"),
        ("lists", changed("throw error") + &gone("throw error"), "kept"),
        // The records are no queue, also when they go with what is gone.
        ("lists-clean", changed("throw error") + &gone("throw error").replace("({ gone:", "({ orders: s.orders.filter((x) => x.id !== id), gone:"), "kept"),
        ("lists-turned", gone("throw error") + &changed("throw error"), "kept"),
        ("lists-go-on", changed("continue") + &gone("continue"), "kept"),
        ("lists-drop", changed(gives_up) + &gone("throw error"), "dropped"),
    ] {
        // Each list by its name, or all of the store.
        for queues in ["\"lib/queue.ts:useOutbox.dirty\", \"lib/queue.ts:useOutbox.gone\"", "\"lib/queue.ts:useOutbox\""] {
            let dir = app(tag, &format!("{head}{body}}}\n"));
            std::fs::write(dir.join("waterline.toml"), format!("adapter = \"expo-router\"\n[verify]\nqueues = [{queues}]\n")).unwrap();
            let (v, code) = run_in(&dir, &["--test-plan", "lib/queue.ts:flush"]);
            assert_eq!(code, 0, "{tag}: {v}");
            std::fs::remove_dir_all(&dir).unwrap();
            let all: Vec<&Value> = v["sent_later"].as_array().unwrap().iter().flat_map(|q| q["after_failed_send"].as_array().unwrap()).collect();
            assert!(all.iter().all(|a| a["part"] != "orders"), "{tag}, {queues}: {v}");
            for (part, want) in [("dirty", dirty), ("gone", "kept")] {
                let one = all.iter().find(|a| a["part"] == part).unwrap_or_else(|| panic!("{tag}, {part}, {queues}: {v}"));
                let words: Vec<&str> = one["fates"].as_array().unwrap().iter().map(|f| f["item"].as_str().unwrap()).collect();
                assert_eq!(words, [want; 3], "{tag}, {part}, {queues}: {v}");
            }
        }
    }
}

/// A second try, with less in it: the entry is taken out when that one worked.
#[test]
fn a_second_try_that_may_work() {
    let send = |then: &str| in_store(&format!("  for (const o of items) {{\n    let {{ error }} = await db.from('orders').upsert({{ id: o.id, note: o.note }});\n{then}\n    remove(o.id);\n  }}"));
    for (tag, then) in [
        ("less", "    if (error && error.code === '23503') ({ error } = await db.from('orders').upsert({ id: o.id }));\n    if (error) throw error;"),
        ("less-marked", "    if (error && error.code === '23503') {\n      again(o.id);\n      ({ error } = await db.from('orders').upsert({ id: o.id }));\n    }\n    if (error) throw error;"),
        ("other-way", "    if (error) ({ error } = await db.from('orders').update({ note: o.note }).eq('id', o.id));\n    if (error) continue;"),
    ] {
        let (f, v) = fates(tag, &send(then));
        assert_eq!(f, all("kept", None), "{tag}: {v}");
    }
    // Nothing looks at how the second one went.
    let (f, v) = fates("not-asked", &send("    if (error && error.code === '23503') await db.from('orders').upsert({ id: o.id });\n    else if (error) throw error;"));
    assert_eq!(f.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["kept", "kept", "dropped"], "{v}");
    assert_eq!(v["fates"][2]["when"]["condition"], "error.code === '23503'", "{v}");
    // Another place is no second try.
    let (f, v) = fates("noted", &send("    if (error) await db.from('problems').insert({ order_id: o.id });"));
    assert!(f.iter().all(|f| f.0 == "dropped"), "{v}");
}
