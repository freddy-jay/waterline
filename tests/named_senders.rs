//! `--test-plan` on a queue that `[verify]` `queues` names, where neither names nor plain calls tell who sends from it.

mod common;
use common::run_in;
use serde_json::{Value, json};

const HEAD: &str = "import { useCallback, useEffect } from 'react';
import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { db, supabase } from './db';
";

/// The queue of `queue`, in a file that `code` ends.
fn queue(tag: &str, named: &str, code: &str, target: &str) -> Value {
    let dir = std::env::temp_dir().join(format!("waterline-named-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*"}}"#.to_string()),
        ("waterline.toml", format!("adapter = \"expo-router\"\n[verify]\nqueues = [\"lib/bag.ts:{named}\"]\n")),
        ("lib/db.ts", "export const supabase = createClient('u', 'k');\nexport const db = supabase;\n".into()),
        ("lib/slots.ts", "import { db } from './db';\nexport async function dropSlot(id) { const { error } = await db.from('slots').update({ open: false }).eq('id', id); if (error) throw error; }\n".into()),
        ("lib/bag.ts", format!("{HEAD}{code}")),
        ("app/index.tsx", "import * as bag from '../lib/bag';\nexport default function Page() { return <Text>{String(bag)}</Text>; }\n".into()),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    let (v, code) = run_in(&dir, &["--test-plan", &format!("lib/bag.ts:{target}")]);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(code, 0, "{tag}: {v}");
    v["sent_later"][0].clone()
}

/// It is sent by `sender`, and stays after each failure.
fn stays(tag: &str, named: &str, code: &str, target: &str, sender: &str) {
    let q = queue(tag, named, code, target);
    let ids: Vec<&str> = q["sent_by"].as_array().unwrap_or_else(|| panic!("{tag}: {q}")).iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [format!("lib/bag.ts:{sender}")], "{tag}: {q}");
    let fates = q["after_failed_send"][0]["fates"].as_array().unwrap_or_else(|| panic!("{tag}: {q}"));
    assert!(fates.len() == 3 && fates.iter().all(|f| f["item"] == "kept"), "{tag}: {q}");
}

/// What takes something out without sending it, each with what calls it in the same file.
fn taken_out(q: &Value) -> Vec<(&str, Vec<&str>)> {
    q["taken_out_by"].as_array().unwrap_or_else(|| panic!("{q}")).iter().map(|o| (o["id"].as_str().unwrap(), o["called_by"].as_array().unwrap().iter().filter_map(|c| c.as_str()).filter(|c| c.starts_with("lib/")).collect())).collect()
}

#[test]
fn get_state_in_a_constant() {
    let code = "export const useCart = create(persist(() => ({ rows: [] }), { name: 'cart' }));
const cart = useCart.getState;
export async function tidy() {
  for (const row of cart().rows) {
    const { error } = await db.from('rows').upsert(row);
    if (!error) useCart.setState((s) => ({ rows: s.rows.filter((r) => r.id !== row.id) }));
  }
}
";
    stays("alias", "useCart", code, "tidy", "tidy");
}

#[test]
fn a_save_that_a_hook_gives() {
    let code = "export const useCart = create(persist(() => ({ rows: [] }), { name: 'cart' }));
async function each(save) {
  for (const row of useCart.getState().rows) {
    try { await save(row); } catch { continue; }
    useCart.setState((s) => ({ rows: s.rows.filter((r) => r.id !== row.id) }));
  }
}
export function useTidy() {
  const save = useCallback(async (row) => {
    const { error } = await db.from('rows').upsert(row);
    if (error) throw error;
  }, []);
  useEffect(() => { void each(save); }, [save]);
}
";
    stays("hook", "useCart", code, "useTidy", "useTidy");
}

#[test]
fn an_action_of_the_store_itself() {
    let code = "export const useMemos = create(persist((set, get) => ({
  memos: {},
  push: async (shop) => {
    const memo = get().memos[shop];
    if (!memo) return;
    const { error } = await supabase.rpc('put_memo', { shop, memo });
    if (error) return;
    set((s) => {
      const { [shop]: _sent, ...rest } = s.memos;
      return { memos: rest };
    });
  },
}), { name: 'memos' }));
";
    stays("action", "useMemos", code, "useMemos", "useMemos.push");
}

/// Silence would read as if all was well. Without the name in the config there is no line.
#[test]
fn a_named_queue_without_a_sender_says_so() {
    let code = "export const useCart = create(persist(() => ({ rows: [], open: false }), { name: 'cart' }));
export async function order(row) {
  useCart.setState((s) => ({ rows: [...s.rows, row] }));
  await db.from('rows').insert(row);
}
export const show = () => useCart.setState({ open: true });
";
    let q = queue("adds", "useCart.rows", code, "order");
    assert_eq!((&q["name"], &q["sent_by"], &q["changed"]), (&json!("useCart.rows"), &json!([]), &json!(["lib/bag.ts:order"])), "{q}");
    // It has nothing to do with the queue.
    assert_eq!(queue("other", "useCart.rows", code, "show"), Value::Null);
}

/// Many other functions save something and look at the store: the one that sends is asked before those.
#[test]
fn a_sender_among_many_users() {
    let others: String = (0..30).map(|i| format!("export async function add{i}(o) {{\n  if (useCart.getState().rows.includes(o.id)) return;\n  const {{ error }} = await db.from('t{i}').upsert(o);\n  if (!error) useCart.setState({{ note: o.id }});\n}}\n")).collect();
    let code = "export const useCart = create(persist((set) => ({ rows: [], note: null, set: (patch) => set(patch) }), { name: 'cart' }));
export async function tidy() {
  for (const id of useCart.getState().rows) {
    const { error } = await db.from('rows').delete().eq('id', id);
    if (error) return;
    useCart.getState().set({ rows: useCart.getState().rows.filter((x) => x !== id) });
  }
}
";
    stays("many-users", "useCart.rows", &format!("{code}{others}"), "tidy", "tidy");
}

/// The answer goes through a long function of the store, which is played each time too.
#[test]
fn an_action_that_hands_on_the_answer() {
    let fields: String = (0..40).map(|i| format!("    if (data.f{i} && !old.f{i}) next.f{i} = tidy(data.f{i}, old);\n")).collect();
    let code = format!(
        "const tidy = (v, old) => [1, 2, 3, 4, 5].map((k) => ({{ k, v: v[k], was: old[k] }})).filter((r) => r.k > 2).map((r) => ({{ ...r }}));
export const useMemos = create(persist((set, get) => ({{
  drafts: {{}}, saved: {{}},
  keepAnswer: (person, data) => set((s) => {{
    const old = s.saved[person] ?? {{}};
    const next = {{ ...old }};
{fields}    return {{ saved: {{ ...s.saved, [person]: next }} }};
  }}),
  push: async (person) => {{
    const draft = get().drafts[person];
    if (!draft) return;
    const {{ data, error }} = await db.from('memos').upsert({{ person, ...draft }}).select().single();
    if (error) return;
    set((s) => {{ const drafts = {{ ...s.drafts }}; delete drafts[person]; return {{ drafts }}; }});
    get().keepAnswer(person, data);
  }},
}}), {{ name: 'memos' }}));
"
    );
    stays("answer", "useMemos.drafts", &code, "useMemos", "useMemos.push");
}

/// A long function that has nothing to do with it says `push`, so it is asked first: it leaves enough for the one that sends.
#[test]
fn a_sender_beside_a_long_function() {
    let parts: String = (0..40).map(|i| format!("    if (p.a{i}) {{ const {{ error }} = await db.from('part{i}').upsert({{ id: p.id, v: p.a{i} }}); if (error) continue; }}\n")).collect();
    let code = format!(
        "export const useSeats = create(persist((set) => ({{ held: {{}},
  drop: (id) => set((s) => {{ const {{ [id]: gone, ...held }} = s.held; return {{ held }}; }}),
  move: (from, to) => set((s) => {{ const {{ [from]: at, ...held }} = s.held; return at ? {{ held: {{ ...held, [to]: at }} }} : s; }}),
}}), {{ name: 'seats' }}));
async function each(held, save) {{
  const done = [];
  for (const id of Object.keys(held)) if (await save(id)) done.push(id);
  return {{ done }};
}}
export async function freeSeats() {{
  const {{ held, drop }} = useSeats.getState();
  const out = await each(held, async (id) => {{ const {{ error }} = await db.from('bookings').update({{ open: false }}).eq('id', id); return !error; }});
  for (const id of out.done) drop(id);
}}
export async function pushPlans(plans) {{
  for (const p of plans) {{
{parts}    const {{ data }} = await db.from('seats').select('id').eq('plan', p.id).maybeSingle();
    if (data) useSeats.getState().move(p.id, data.id);
  }}
}}
"
    );
    stays("beside-long", "useSeats.held", &code, "freeSeats", "freeSeats");
}

/// `change` adds to what waits and starts the send, and that takes it out: what calls it takes nothing out unsent. `forget` does.
#[test]
fn what_was_sent_is_not_taken_out_unsent() {
    let code = "export const useCards = create(persist((set, get) => ({
  pending: {},
  change: (owner, patch) => {
    set((s) => ({ pending: { ...s.pending, [owner]: { ...s.pending[owner], ...patch } } }));
    void get().flush(owner);
  },
  flush: async (owner) => {
    const patch = get().pending[owner];
    if (!patch) return;
    const { error } = await db.from('cards').upsert({ owner, ...patch });
    if (error) return;
    get().forget(owner);
  },
  forget: (owner) => set((s) => { const pending = { ...s.pending }; delete pending[owner]; return { pending }; }),
}), { name: 'cards' }));
export function later(owner) { useCards.getState().change(owner, { later: true }); }
export function reset(owner) { useCards.getState().forget(owner); }
export function tap() { later('a'); reset('a'); }
";
    let q = queue("sent-then-out", "useCards.pending", code, "useCards");
    assert_eq!(taken_out(&q), [("lib/bag.ts:reset", vec!["lib/bag.ts:tap"])], "{q}");
}

/// `cancelAndForget` sends with a function that it is given. `forgetDone` gives it one that does not, and `tell` only says so.
#[test]
fn a_send_that_is_handed_on_takes_nothing_out_unsent() {
    let code = "export const useTables = create(persist((set, get) => ({ items: [], remove: (id) => set({ items: get().items.filter((x) => x.id !== id) }) }), { name: 'tables' }));
export async function cancelTable(id) { const { error } = await db.from('tables').update({ open: false }).eq('id', id); if (error) throw error; }
function cancelAndForget(id, cancel) { void cancel(id).then(() => useTables.getState().remove(id)).catch((e) => console.error(e)); }
function later(id, cancel) { setTimeout(() => cancelAndForget(id, cancel), 1500); }
export function resumeTables(cancel = cancelTable) { for (const { id } of useTables.getState().items) if (isBusy(id)) later(id, cancel); else cancelAndForget(id, cancel); }
export function forgetDone(id) { cancelAndForget(id, async () => {}); }
export function tell(id, onGone) { onGone(id); useTables.getState().remove(id); }
export function tap() { forgetDone('a'); tell('a', log); }
";
    let q = queue("handed-on", "useTables.items", code, "useTables");
    assert_eq!(q["sent_by"][0]["id"], "lib/bag.ts:resumeTables", "{q}");
    assert_eq!(taken_out(&q), [("lib/bag.ts:cancelAndForget", vec!["lib/bag.ts:forgetDone"]), ("lib/bag.ts:tell", vec!["lib/bag.ts:tap"])], "{q}");
}

/// `follow` gives `cancelAndForget` one that sends, and takes out itself what is done: so it is named, and `cancelAndForget` not.
#[test]
fn one_that_also_takes_out_itself_is_named_instead() {
    let code = "import { done } from 'done';
const isDone = (id) => done.has(id);
export const useTables = create(persist((set, get) => ({ items: [], remove: (id) => set({ items: get().items.filter((x) => x.id !== id) }) }), { name: 'tables' }));
async function cancelTable(id) { const { error } = await db.from('tables').update({ open: false }).eq('id', id); if (error) throw error; }
function cancelAndForget(id, cancel) { void cancel(id).then(() => useTables.getState().remove(id)).catch((e) => console.error(e)); }
export function resumeTables(cancel = cancelTable) { for (const { id } of useTables.getState().items) cancelAndForget(id, cancel); }
FOLLOW
export function book(id) { return { settle: () => follow(id, cancelTable) }; }
";
    for (tag, follow, want) in [
        ("own-way", "function follow(id, cancel) { if (isDone(id)) useTables.getState().remove(id); else cancelAndForget(id, cancel); }", vec![("lib/bag.ts:follow", vec!["lib/bag.ts:book"])]),
        // This one goes through the queue, so `book` counts as what sends it.
        ("own-way-each", "function follow(_, cancel) { for (const { id } of useTables.getState().items) { if (isDone(id)) useTables.getState().remove(id); else cancelAndForget(id, cancel); } }", vec![("lib/bag.ts:follow", vec![])]),
        ("no-own-way", "function follow(id, cancel) { cancelAndForget(id, cancel); }", vec![]),
        ("both", "function follow(id, cancel) { if (isDone(id)) useTables.getState().remove(id); else cancelAndForget(id, async () => {}); }", vec![("lib/bag.ts:cancelAndForget", vec!["lib/bag.ts:follow"]), ("lib/bag.ts:follow", vec!["lib/bag.ts:book"])]),
    ] {
        let q = queue(tag, "useTables.items", &code.replace("FOLLOW", follow), "useTables");
        assert_eq!(taken_out(&q), want, "{tag}: {q}");
    }
}

/// One entry for each person, and who that is comes from a client or from another store. A key that nothing is known of is
/// the one that waits.
#[test]
fn an_entry_of_who_is_signed_in() {
    for (tag, me) in [("client", "db.auth.currentUser"), ("other-store", "useLogin.getState().user?.id ?? null")] {
        let code = format!(
            "export const useLogin = create((set) => ({{ user: null, signIn: (user) => set({{ user }}) }}));
export const useStays = create(persist((set) => ({{ ending: {{}}, set: (patch) => set(patch) }}), {{ name: 'stays' }}));
async function tellEnd(at) {{ const {{ error }} = await db.rpc('end_stay', {{ at }}); if (error) throw error; }}
const whoIsIn = () => {me};
export async function sendEnding() {{
  const me = whoIsIn();
  const at = me ? useStays.getState().ending[me] : undefined;
  if (!me || !at) return;
  try {{
    await tellEnd(at);
    const {{ [me]: sent, ...rest }} = useStays.getState().ending;
    if (sent === at) useStays.getState().set({{ ending: rest }});
  }} catch (e) {{ console.error(e); }}
}}
"
        );
        stays(tag, "useStays.ending", &code, "sendEnding", "sendEnding");
    }
}

/// `const { dropSlot } = await import('./slots')`, in a function that is the default for one that is handed on.
#[test]
fn a_save_from_a_file_imported_when_needed() {
    let code = "export const useSlots = create(persist((set) => ({ items: [], remove: (id) => set((s) => ({ items: s.items.filter((x) => x.id !== id) })) }), { name: 'slots' }));
export async function cancelSlot(id) { const { dropSlot } = await import('./slots'); await dropSlot(id); }
function cancelAndForget(id, cancel) { void cancel(id).then(() => useSlots.getState().remove(id)).catch((e) => console.error(e)); }
function follow(id, cancel) { cancelAndForget(id, cancel); }
export function resumeSlots(cancel = cancelSlot) { for (const { id } of useSlots.getState().items) follow(id, cancel); }
";
    stays("import", "useSlots.items", code, "resumeSlots", "resumeSlots");
    let two = code.replace("const { dropSlot } = await import('./slots')", "const [{ dropSlot }] = await Promise.all([import('./slots'), sleep(1)])");
    stays("import-all", "useSlots.items", &two, "resumeSlots", "resumeSlots");
}

/// What is still open in another store is only watched. Whether it is, is asked of a list that nothing is known of.
#[test]
fn a_sender_that_asks_another_list() {
    for (tag, all) in [("plain", "s.others"), ("copy", "[...s.others]"), ("sort", "s.others.sort((a, b) => Date.parse(a.at) - Date.parse(b.at))"), ("both", "[...s.others].sort((a, b) => Date.parse(a.at) - Date.parse(b.at))")] {
        let code = format!(
            "export const useTables = create(persist((set, get) => ({{ items: [], remove: (id) => set({{ items: get().items.filter((x) => x.id !== id) }}) }}), {{ name: 'tables' }}));
export const useOpen = create((set) => ({{ others: [], start: (m) => set((s) => ({{ others: [...s.others, m] }})) }}));
const meals = (s) => {all};
const isOpen = (id) => meals(useOpen.getState()).some((m) => m.table === id);
async function cancelTable(id) {{ const {{ error }} = await db.from('tables').update({{ open: false }}).eq('id', id); if (error) throw error; }}
function cancelAndForget(id) {{ void cancelTable(id).then(() => useTables.getState().remove(id)).catch((e) => console.error(e)); }}
function watch(id) {{ const off = useOpen.subscribe(() => {{ if (isOpen(id)) return; off(); setTimeout(() => cancelAndForget(id), 1500); }}); }}
function follow(id) {{ if (isOpen(id)) watch(id); else cancelAndForget(id); }}
export function resumeTables() {{ for (const {{ id }} of useTables.getState().items) follow(id); }}
"
        );
        stays(&format!("asks-{tag}"), "useTables.items", &code, "resumeTables", "resumeTables");
    }
}
