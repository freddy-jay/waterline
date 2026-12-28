//! `--data` on a list in a store or on the device: which save adds to it, changes it, removes from it or empties it.

mod common;
use common::run_in;
use std::path::PathBuf;
use std::process::Command;

const STORE: &str = "import { create } from 'zustand';
const initial = { items: [], open: false };
export const useOutbox = create((set, get) => ({
  ...initial,
  add: (item) => set((s) => ({ items: [...s.items, item] })),
  put: (item) => set((s) => ({ items: [...s.items.filter((o) => o.id !== item.id), item] })),
  tried: (id) => set((s) => ({ items: s.items.map((o) => (o.id === id ? { ...o, tries: o.tries + 1 } : o)) })),
  remove: (id) => set((s) => ({ items: s.items.filter((o) => o.id !== id) })),
  removeAll: (ids) => set((s) => ({ items: s.items.filter((o) => !ids.includes(o.id)) })),
  dropOld: () => set((s) => ({ items: s.items.filter((o) => o.madeAt > Date.now() - 1000) })),
  reset: () => set(initial),
  load: async () => set({ items: await (await fetch('/items')).json() }),
  replace: (rows) => set({ items: Array.isArray(rows) ? rows : [] }),
  only: (item) => set({ items: [item] }),
  toggle: () => set((s) => ({ open: !s.open })),
}));
export const wipe = () => useOutbox.setState({ items: [] });
";

const KEYS: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';
const KEY = 'waiting';
const read = async () => { const t = await AsyncStorage.getItem(KEY); return t ? JSON.parse(t) : []; };
export const write = (list) => AsyncStorage.setItem(KEY, JSON.stringify(list));
export async function hold(o) { const list = await read(); list.push({ ...o, id: Date.now() }); await write(list); }
export async function drop(id) { await write((await read()).filter((o) => o.id !== id)); }
export const forget = () => AsyncStorage.removeItem(KEY);
export async function open() {
  const user = me();
  if (user.id !== last()) await AsyncStorage.removeItem(KEY);
  if (isGone(user) || (isOld(user) && isLate(user)) || isAway(user)) return;
  await write((await read()).filter((o) => !sent().includes(o.id)));
}
export const setToken = (t) => AsyncStorage.setItem('token', t);
export const dropToken = () => AsyncStorage.removeItem('token');
export async function setOpen(open) { const s = JSON.parse(await AsyncStorage.getItem('session')); await AsyncStorage.setItem('session', JSON.stringify({ ...s, open })); }
";

/// A list with a copy in memory, which is empty when the app starts.
const SEEN: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';
let copy = null;
async function seen() {
  if (copy) return [...copy];
  copy = JSON.parse((await AsyncStorage.getItem('seen')) ?? '[]');
  return [...copy];
}
export async function see(o) {
  copy = [...(await seen()), o];
  await AsyncStorage.setItem('seen', JSON.stringify(copy));
}
";

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-effects-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let actions = ["add", "put", "tried", "remove", "removeAll", "dropOld", "reset", "load", "replace", "only", "toggle"];
    let mut page = "import { useOutbox } from '../lib/store';\nexport default function Page() { return <Text>x</Text>; }\n".to_string();
    for a in actions {
        page += &format!("export function With_{a}() {{ const {a} = useOutbox((s) => s.{a}); return <Text onPress={{() => {a}(1)}} />; }}\n");
    }
    page += "export function Both() { const { add, load } = useOutbox(); return <Text onPress={() => { load(); add(1); }} />; }\n";
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*","@react-native-async-storage/async-storage":"*"}}"#),
        ("waterline.toml", "adapter = \"expo-router\"\n"),
        ("lib/store.ts", STORE),
        ("lib/keys.ts", KEYS),
        ("lib/seen.ts", SEEN),
        ("app/index.tsx", &page),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

/// `name: words` of each save of `data`.
fn does(dir: &PathBuf, data: &str) -> Vec<String> {
    let (v, code) = run_in(dir, &["--data", data]);
    assert_eq!(code, 0, "{v}");
    let word = |s: &serde_json::Value| s["does"].as_array().unwrap().iter().map(|d| d.as_str().unwrap().to_string()).collect::<Vec<_>>().join(" ");
    let mut out: Vec<String> = v["data"][0]["saved_by"].as_array().unwrap().iter().map(|s| format!("{}: {}", s["id"].as_str().unwrap().rsplit(':').next().unwrap(), word(s))).collect();
    out.sort();
    out
}

#[test]
fn a_list_in_a_store() {
    let dir = app("store");
    let want = [
        "Both: add write",
        "With_add: add",
        "With_dropOld: remove",
        "With_load: write",
        "With_only: write",
        "With_put: add change",
        "With_remove: remove",
        "With_removeAll: remove",
        "With_replace: write",
        "With_reset: empty",
        "With_toggle: write",
        "With_tried: change",
        "wipe: empty",
    ];
    assert_eq!(does(&dir, "useOutbox"), want);
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--data", "useOutbox", "--all"]).output().unwrap();
    let t = String::from_utf8(out.stdout).unwrap();
    assert!(t.contains("wipe  empties items") && t.contains("With_put  adds, changes items"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_list_on_the_device() {
    let dir = app("device");
    // `open` empties it for another user, and else only takes out what was sent.
    assert_eq!(does(&dir, "waiting"), ["drop: remove", "forget: empty", "hold: add", "open: remove empty", "write: write"]);
    // No list: a token is removed, and a field of an object is not one of many.
    assert_eq!(does(&dir, "token"), ["dropToken: remove", "setToken: write"]);
    assert_eq!(does(&dir, "session"), ["setOpen: write"]);
    assert_eq!(does(&dir, "seen"), ["see: add"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Its own lists, each with its own words.
const SHELF: &str = "import { create } from 'zustand';
export const useShelf = create((set, get) => ({
  books: [], steps: [], notes: {}, picked: null,
  add: (b) => set((s) => ({ books: [...s.books, b], steps: [...s.steps, b.id] })),
  undo: () => set((s) => ({ steps: s.steps.slice(0, -1) })),
  place: (b) => set((s) => ({ books: [...s.books.filter((o) => o.row !== b.row), { ...b, at: Date.now() }] })),
  note: (id, text) => set((s) => ({ notes: { ...s.notes, [id]: text } })),
  once: (b) => { if (!get().books.some((o) => o.row === b.row)) set((s) => ({ books: [...s.books, b] })); },
  flip: (b) => set((s) => ({ books: s.books.some((o) => o.row === b.row) ? s.books.filter((o) => o.row !== b.row) : [...s.books, b] })),
  patch: (id, patch) => set((s) => ({ notes: { ...s.notes, [id]: { ...s.notes[id], ...patch } } })),
  edit: (id, patch) => set((s) => (s.notes[id] ? { notes: { ...s.notes, [id]: { ...s.notes[id], ...patch } } } : s)),
  park: (b, note) => set((s) => (s.picked ? { books: [...s.books.filter((o) => o.book.id !== b.id), { book: b, note }] } : { picked: b, books: [] })),
  hold: (b) => set((s) => ({ books: [...s.books, b] })),
  drop: (id) => set((s) => ({ books: s.books.filter((o) => o.id !== id) })),
  pick: (id) => set({ picked: id }),
  clear: () => set({ books: [], steps: [] }),
}));
export function addBook(b) { useShelf.getState().add(b); toast('Added', { action: { label: 'Undo', onPress: () => useShelf.getState().undo() } }); }
export function placeBook(b) { useShelf.getState().place(b); }
export function noteBook(id, text) { useShelf.getState().note(id, text); }
export function onceBook(b) { useShelf.getState().once(b); }
export function flipBook(b) { useShelf.getState().flip(b); }
export function patchNote(id, patch) { useShelf.getState().patch(id, patch); }
export function editNote(id, patch) { useShelf.getState().edit(id, patch); }
export function parkBook(b) { useShelf.getState().park(b, 'x'); }
export async function lendBook(b) {
  useShelf.setState((s) => ({ books: [...s.books, b] }));
  try { await ask(b); } catch { return; }
  useShelf.setState((s) => ({ books: s.books.filter((o) => o.id !== b.id) }));
}
export async function holdBook(b) { useShelf.getState().hold(b); if (await ask(b)) useShelf.getState().drop(b.id); }
export function pickBook(b) { useShelf.getState().pick(b.id); }
export function clearAll() { useShelf.getState().clear(); }
";

#[test]
fn which_list_each_word_is_about() {
    let dir = app("lists");
    std::fs::write(dir.join("lib/shelf.ts"), SHELF).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--data", "useShelf", "--all"]).output().unwrap();
    let t = String::from_utf8(out.stdout).unwrap();
    for line in [
        // Undo takes back a step, and no book.
        "addBook  adds books; adds, removes steps  ",
        // The one that stood in that row goes, and it may be the same one.
        "placeBook  adds, changes books  ",
        "noteBook  adds, changes notes  ",
        "onceBook  adds books  ",
        "flipBook  adds, removes books  ",
        // It makes a note when there is none, and `editNote` does not.
        "patchNote  adds, changes notes  ",
        "editNote  changes notes  ",
        "parkBook  adds, changes, empties books; writes picked  ",
        // What it adds is gone at the end.
        "lendBook  adds, removes books  ",
        "holdBook  adds, removes books  ",
        "pickBook  writes picked  ",
        "clearAll  empties books, steps  ",
    ] {
        assert!(t.contains(line), "{line}: {t}");
    }
    let (v, _) = run_in(&dir, &["--data", "useShelf"]);
    let add = v["data"][0]["saved_by"].as_array().unwrap().iter().find(|s| s["id"].as_str().unwrap().ends_with(":addBook")).unwrap();
    assert_eq!(add["lists"], serde_json::json!([{ "name": "books", "does": ["add"] }, { "name": "steps", "does": ["add", "remove"] }]));
    std::fs::remove_dir_all(&dir).unwrap();
}
