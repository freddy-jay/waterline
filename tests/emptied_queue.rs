//! `--test-plan` on a queue on the device: what takes items out that were not sent.

mod common;
use common::run_in;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

const KEYS: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';
const KEY = 'order-queue';
const read = async () => JSON.parse((await AsyncStorage.getItem(KEY)) ?? '[]');
const write = (list) => AsyncStorage.setItem(KEY, JSON.stringify(list));
export async function add(o) { await write([...(await read()), o]); }
export async function remove(id) { await write((await read()).filter((o) => o.id !== id)); }
export async function clearQueue() { for (const o of await read()) { if (o.photo) forget(o.photo); } await write([]); }
export const post = (o) => fetch('/api', { method: 'POST', body: JSON.stringify(o) });
export async function flush() { for (const o of await read()) { await post(o); await remove(o.id); } }
export async function sendOne(o) { await post(o); await remove(o.id); }
";

const STORE: &str = "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { post } from './queue';
export const useOutbox = create(persist((set) => ({
  items: [],
  notes: [],
  remove: (id) => set((s) => ({ items: s.items.filter((o) => o.id !== id) })),
  reset: () => set({ items: [], notes: [] }),
  clearNotes: () => set({ notes: [] }),
}), { name: 'outbox' }));
export async function flushOutbox() {
  const { items, remove } = useOutbox.getState();
  for (const o of items) { await post(o); remove(o.id); }
}
";

const AUTH: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';
import { clearQueue } from './queue';
import { useOutbox } from './store';
export async function signOut() { await clearQueue(); useOutbox.getState().reset(); }
export async function deleteAccount() {
  await fetch('/me', { method: 'DELETE' });
  await AsyncStorage.removeItem('order-queue');
}
export const rename = (name) => fetch('/me', { method: 'PATCH', body: name });
";

const PAGE: &str = "import { flush, remove, sendOne } from '../lib/queue';
import { useOutbox, flushOutbox } from '../lib/store';
import { signOut, deleteAccount } from '../lib/auth';
export default function Page() { return <><Text onPress={flush} /><Text onPress={flushOutbox} /><Text onPress={signOut} /><Text onPress={deleteAccount} /></>; }
export function Row({ o }) { return <Text onPress={() => remove(o.id)} />; }
export function Retry({ o }) { return <Text onPress={() => sendOne(o)} />; }
export function Notes() { const clearNotes = useOutbox((s) => s.clearNotes); return <Text onPress={clearNotes} />; }
";

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-emptied-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*","@react-native-async-storage/async-storage":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n"),
        ("lib/queue.ts", KEYS),
        ("lib/store.ts", STORE),
        ("lib/auth.ts", AUTH),
        ("app/index.tsx", PAGE),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

/// What empties each queue that the change is about, and what takes one out: `name:line callers`.
fn out(dir: &Path, change: &str) -> Vec<(String, Vec<String>, Vec<String>)> {
    let (v, code) = run_in(dir, &["--test-plan", change]);
    assert_eq!(code, 0, "{v}");
    let short = |v: &Value| v.as_str().map(|s| s.rsplit(':').next().unwrap().to_string());
    let of = |l: &Value| l.as_array().unwrap().iter().map(|o| format!("{}:{} {}", short(&o["id"]).unwrap(), o["line"], o["called_by"].as_array().unwrap().iter().filter_map(short).collect::<Vec<_>>().join(" "))).collect();
    v["sent_later"].as_array().unwrap().iter().map(|q| (q["name"].as_str().unwrap().to_string(), of(&q["emptied_by"]), of(&q["taken_out_by"]))).collect()
}

#[test]
fn a_key_on_the_device() {
    let dir = app("key");
    let want = [("AsyncStorage 'order-queue'".to_string(), vec!["deleteAccount:7 Page".to_string(), "clearQueue:7 signOut".into()], vec!["remove:6 Row".to_string()])];
    // `sendOne` takes out what it sent.
    assert_eq!(out(&dir, "lib/queue.ts:flush"), want);
    assert_eq!(out(&dir, "lib/auth.ts:deleteAccount"), want);
    assert_eq!(out(&dir, "lib/auth.ts:rename"), []);
    let t = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/queue.ts:flush"]).output().unwrap();
    let t = String::from_utf8(t.stdout).unwrap();
    let want = "      emptied without sending by deleteAccount (lib/auth.ts:7), called by Page\n      emptied without sending by clearQueue (lib/queue.ts:7), called by signOut\n      one taken out without sending by remove (lib/queue.ts:6), called by Row\n";
    assert!(t.contains(want), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_store() {
    let dir = app("store");
    // The notes are no part of what is sent.
    assert_eq!(out(&dir, "lib/store.ts:flushOutbox"), [("useOutbox".to_string(), vec!["signOut:4 Page".to_string()], vec![])]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// One action for several lists, called for two of them: what it asks about the items of one is not what it asks about the
/// ids in the other.
#[test]
fn an_action_for_two_lists() {
    let dir = app("two");
    std::fs::write(
        dir.join("lib/marks.ts"),
        "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { post } from './queue';
export const useMarksOutbox = create(persist((set, get) => ({
  edited: [],
  unsure: [],
  add: (key, ids) => { if (ids.length) set({ [key]: [...get()[key], ...ids] }); },
  drop: (key, ids) => { if (ids.length) set({ [key]: get()[key].filter((id) => !ids.includes(id)) }); },
}), { name: 'marks' }));
export function forget(rows, old) {
  const ids = old.map((o) => o.id);
  useMarksOutbox.getState().add('edited', rows.map((o) => o.id));
  useMarksOutbox.getState().drop('unsure', ids);
  useMarksOutbox.getState().drop('edited', ids);
}
export async function flushMarks() {
  for (const id of useMarksOutbox.getState().unsure) { await post(id); useMarksOutbox.getState().drop('unsure', [id]); }
}
",
    )
    .unwrap();
    std::fs::write(dir.join("app/marks.tsx"), "import { forget, flushMarks } from '../lib/marks';\nexport default function Marks() { return <><Text onPress={flushMarks} /><Text onPress={() => forget([], [])} /></>; }\nexport function Old({ rows }) { return <Text onPress={() => forget([], rows)} />; }\n").unwrap();
    assert_eq!(out(&dir, "lib/marks.ts:flushMarks"), [("useMarksOutbox".to_string(), vec![], vec!["forget:10 Marks Old".to_string()])]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Emptied first, the send that follows finds nothing. Adding to it and then starting a sync takes nothing out.
#[test]
fn emptied_before_it_is_sent() {
    let dir = app("first");
    std::fs::write(dir.join("lib/visits.ts"), "import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { post } from './queue';
export const useVisits = create(persist(() => ({ pending: [], person: null }), { name: 'visits' }));
let shown = null;
export const forgetVisits = () => useVisits.setState({ pending: [], person: null });
export async function flushVisits() {
  for (const v of useVisits.getState().pending) { await post(v); useVisits.setState((s) => ({ pending: s.pending.filter((x) => x.id !== v.id) })); }
}
export async function openFor(person) { if (person !== shown) forgetVisits(); shown = person; await flushVisits(); }
export async function syncVisits() {
  const me = await whoAmI();
  if (useVisits.getState().person !== me) forgetVisits();
  useVisits.setState({ person: me });
  await flushVisits();
}
export async function syncAgain() { await flushVisits(); forgetVisits(); }
export function addVisit(v) {
  useVisits.setState((s) => ({ pending: [...s.pending, v] }));
  void syncVisits();
}
").unwrap();
    std::fs::write(dir.join("app/visits.tsx"), "import { openFor, addVisit, syncAgain } from '../lib/visits';\nexport default function Visits() { return <Text onPress={() => { openFor('a'); addVisit({ id: 1 }); syncAgain(); }} />; }\n").unwrap();
    let found = out(&dir, "lib/visits.ts");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].1, ["forgetVisits:6 openFor syncVisits"], "{found:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A log that is loaded when needed notes the start and each way out. It is written beside the work, so it is not followed:
/// played each time, it would leave too little to see that `sync` empties the queue first.
#[test]
fn a_log_loaded_when_needed_takes_no_room() {
    let dir = std::env::temp_dir().join(format!("waterline-emptied-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let busy: Vec<String> = (0..50).map(|i| format!("busy{i}")).collect();
    let ways: String = (0..50).map(|i| format!("  if (busy{i}()) {{ note('skip{i}'); return; }}\n")).collect();
    let notes = format!(
        "import {{ create }} from 'zustand';
import {{ persist }} from 'zustand/middleware';
import {{ {} }} from 'busy';
import {{ db }} from './db';
import {{ note }} from './note';
export const useNotes = create(persist(() => ({{ pending: [] }}), {{ name: 'notes' }}));
export function wipe() {{ useNotes.setState({{ pending: [] }}); }}
export async function sendNotes() {{
  for (const n of useNotes.getState().pending) {{
    const {{ error }} = await db.from('notes').upsert(n);
    if (!error) useNotes.setState((s) => ({{ pending: s.pending.filter((x) => x.id !== n.id) }}));
  }}
}}
export async function sync(owner, me) {{
  note('start');
{ways}  if (owner !== me) wipe();
  await sendNotes();
  note('end');
}}
",
        busy.join(", ")
    );
    let recorder = "import AsyncStorage from '@react-native-async-storage/async-storage';
import { db } from './db';
import { useLogin } from './login';
import { newId } from 'ids';
let queue = null; let install = null; let timer = null;
async function installId() {
  if (install) return install;
  const stored = await AsyncStorage.getItem('install').catch(() => null);
  install = stored ?? newId();
  if (!stored) await AsyncStorage.setItem('install', install).catch(() => undefined);
  return install;
}
async function load() {
  if (queue) return queue;
  const raw = await AsyncStorage.getItem('events').catch(() => null);
  try { queue = raw ? JSON.parse(raw) : []; } catch { queue = []; }
  return queue;
}
async function flush() { await db.rpc('add_events', { events: queue }); queue = []; }
export function record(name) {
  return (async () => {
    try {
      const { user } = useLogin.getState();
      const events = await load();
      events.push({ id: newId(), install: await installId(), name, owner: user?.id ?? null });
      queue = events.slice(-200);
      await AsyncStorage.setItem('events', JSON.stringify(queue)).catch(() => undefined);
      if (!timer) timer = setTimeout(() => { timer = null; void flush(); }, 10_000);
    } catch {}
  })();
}
";
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n[verify]\nqueues = [\"lib/notes.ts:useNotes.pending\"]\n"),
        ("lib/db.ts", "export const db = createClient('u', 'k');\n"),
        ("lib/login.ts", "import { create } from 'zustand';\nexport const useLogin = create((set) => ({ user: null, signIn: (user) => set({ user }) }));\n"),
        ("lib/note.ts", "const record = (...args) => import('./recorder').then((m) => m.record(...args)).catch(() => undefined);\nexport const note = (name) => { void record(name); };\n"),
        ("lib/recorder.ts", recorder),
        ("lib/notes.ts", &notes),
        ("app/index.tsx", "import { sync } from '../lib/notes';\nexport default function Page() { return <Text onPress={() => sync('a', 'b')} />; }\n"),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    let (v, code) = run_in(&dir, &["--test-plan", "lib/notes.ts:wipe"]);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(code, 0, "{v}");
    let by = &v["sent_later"][0]["emptied_by"][0];
    assert_eq!((by["id"].as_str(), by["called_by"][0].as_str()), (Some("lib/notes.ts:wipe"), Some("lib/notes.ts:sync")), "{v}");
}
