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
