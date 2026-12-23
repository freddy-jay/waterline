//! A change that saves is seen on another screen than the one that starts it: the review names it, whether the save
//! shows through a store, the query cache or a table, and says when no screen was found (#289).

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;

struct App(PathBuf);

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SEND: &str = "\
import { db } from './db';
import { useOrders } from '../store/orders';
export async function sendOrder(order) {
  const { error } = await db.from('orders').insert({ id: order.id, total: order.total });
  if (error) throw error;
}
export async function sendOrders() {
  for (const order of useOrders.getState().orders) {
    await sendOrder(order);
    useOrders.getState().markSent(order.id);
  }
}
";

impl App {
    /// `/about` and `/cart` start `sendOrders`; `/orders` shows the store, `/report` the table, `/notes` neither.
    fn new(tag: &str, files: &[(&str, &str)]) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-save-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        let base = [
            ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*","@tanstack/react-query":"*"}}"#),
            ("waterline.toml", "[system]\nmigrations = [\"supabase/migrations\"]\n"),
            ("supabase/migrations/001.sql", "create table orders (id uuid, total int);\ncreate table notes (id uuid);\ncreate function save_order(p_total int) returns void language plpgsql as $$ begin insert into orders(total) values (p_total); end $$;\ncreate view order_totals as select total from orders;\n"),
            ("lib/db.ts", "import { createClient } from '@supabase/supabase-js';\nexport const db = createClient('u', 'k');\n"),
            ("store/orders.ts", "import { create } from 'zustand';\nexport const useOrders = create((set, get) => ({ orders: [], theme: 'a', markSent: (id) => set((s) => ({ orders: s.orders.filter((o) => o.id !== id) })), waiting: () => get().orders.filter((o) => !o.sent) }));\n"),
            ("lib/sendOrders.ts", SEND),
            ("app/about.tsx", "import { sendOrders } from '../lib/sendOrders';\nexport default function About() { useEffect(() => { sendOrders(); }, []); return <Text>hi</Text>; }\n"),
            ("app/cart.tsx", "import { sendOrders } from '../lib/sendOrders';\nexport default function Cart() { return <Pressable onPress={() => sendOrders()} />; }\n"),
            ("app/orders.tsx", "import { useOrders } from '../store/orders';\nexport default function Orders() { const o = useOrders((s) => s.orders); return <Text>{o.length}</Text>; }\n"),
            ("app/report.tsx", "import { useQuery } from '@tanstack/react-query';\nimport { db } from '../lib/db';\nexport default function Report() { const q = useQuery({ queryKey: ['report'], queryFn: () => db.from('orders').select('total') }); return <Text>{q.data}</Text>; }\n"),
            ("app/notes.tsx", "import { db } from '../lib/db';\nimport { useOrders } from '../store/orders';\nexport default function Notes() { const t = useOrders((s) => s.theme); const q = use(db.from('notes').select('id')); return <Text>{t}{q}</Text>; }\n"),
        ];
        for (f, t) in base.iter().chain(files) {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    fn pick(&self, target: &str) -> Value {
        run_in(&self.0, &["--review", target]).0["verify"]["web"][0].clone()
    }

    fn text(&self, target: &str) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(["--review", target]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

/// (kind, keys, screens) of each place.
fn shown(pick: &Value) -> Vec<(String, String, String)> {
    let text = |v: &Value| v.as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect::<Vec<_>>().join(" ");
    let urls = |s: &Value| s["screens"].as_array().unwrap().iter().map(|x| x["screen"]["url"].as_str().unwrap()).collect::<Vec<_>>().join(" ");
    pick["shows_result"].as_array().into_iter().flatten().map(|s| (s["kind"].as_str().unwrap().into(), text(&s["keys"]), urls(s))).collect()
}

fn rows(list: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    list.iter().map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())).collect()
}

#[test]
fn the_caller_writes_the_store_and_a_table_is_read() {
    let app = App::new("caller", &[]);
    let want = rows(&[("tables", "orders", "/report"), ("store", "orders", "/orders")]);
    let pick = app.pick("lib/sendOrders.ts:sendOrder");
    assert_eq!(shown(&pick), want);
    assert_eq!(pick["shows_result"][1]["after"], json!(["lib/sendOrders.ts:sendOrders"]));
    let t = app.text("lib/sendOrders.ts:sendOrder");
    assert!(t.contains("shows the result (inferred): /report, which reads table orders, saved by sendOrder\n"), "{t}");
    assert!(t.contains("shows the result (inferred): /orders, which reads orders of useOrders, written by sendOrders, which calls sendOrder\n"), "{t}");
    // The change that writes the store itself: both, though the table is one call further.
    let t = app.text("lib/sendOrders.ts:sendOrders");
    assert!(t.contains("/orders, which reads orders of useOrders, written by sendOrders\n") && t.contains("/report, which reads table orders"), "{t}");
}

#[test]
fn an_export_shows_no_save() {
    // It reads a third of the tables or more; a screen that reads a few still shows them.
    let sql: String = (0..14).map(|i| format!("create table t{i} (id uuid);\n")).collect();
    let read = |n: usize| (0..n).map(|i| format!("db.from('t{i}').select('*')")).collect::<Vec<_>>().join(", ");
    let app = |tag: &str, n: usize| {
        App::new(
            tag,
            &[
                ("supabase/migrations/002.sql", &sql),
                ("lib/export.ts", &format!("import {{ db }} from './db';\nexport const exportAll = () => Promise.all([{}]);\n", read(n))),
                ("lib/one.ts", "import { db } from './db';\nexport const saveOne = () => db.from('t0').insert({ id: 1 });\n"),
                ("app/account.tsx", "import { exportAll } from '../lib/export';\nexport default function Account() { const x = use(exportAll()); return <Text>{x}</Text>; }\n"),
                ("app/one.tsx", "import { saveOne } from '../lib/one';\nexport default function One() { return <Pressable onPress={() => saveOne()} />; }\n"),
            ],
        )
    };
    let all = app("export", 14);
    assert!(shown(&all.pick("lib/one.ts:saveOne")).is_empty());
    assert!(all.text("lib/one.ts:saveOne").contains("no screen found that shows what it saves"));
    assert_eq!(shown(&app("few", 3).pick("lib/one.ts:saveOne")), rows(&[("tables", "t0", "/account")]));
}

#[test]
fn a_mutation_refreshes_what_it_saved() {
    let show = "import { useQuery } from '@tanstack/react-query';\nexport default function A() { const q = useQuery({ queryKey: ['open', id] }); return <Text>{q.data}</Text>; }\n";
    let other = "import { useQuery } from '@tanstack/react-query';\nexport default function B() { const q = useQuery({ queryKey: ['late'] }); return <Text>{q.data}</Text>; }\n";
    let send = "export const post = (o) => fetch('/orders', { method: 'POST', body: o });\nexport const drop = (o) => fetch('/orders', { method: 'DELETE', body: o });\n";
    let head = "import { useMutation, useQueryClient } from '@tanstack/react-query';\nimport { post, drop } from './send';\nimport { refresh } from './refresh';\n";
    let refresh = "export const refresh = (qc) => qc.invalidateQueries({ queryKey: ['open'] });\n";
    for (i, save) in [
        // Two mutations in one hook: each has its own result.
        "export function useSave() { const qc = useQueryClient(); const a = useMutation({ mutationFn: post, onSuccess: () => qc.invalidateQueries({ queryKey: ['open'] }) }); const b = useMutation({ mutationFn: drop, onSuccess: () => qc.invalidateQueries({ queryKey: ['late'] }) }); return { a, b }; }\n",
        "export function useSave() { const qc = useQueryClient(); const a = useMutation({ mutationFn: (o) => post(o), onSuccess: () => refresh(qc) }); const b = useMutation({ mutationFn: drop, onSuccess: () => qc.invalidateQueries({ queryKey: ['late'] }) }); return { a, b }; }\n",
        "export function useSave() { const qc = useQueryClient(); const a = async (o) => { await post(o); qc.setQueryData(['open', 1], o); }; const b = (o) => drop(o).then(() => qc.invalidateQueries({ queryKey: ['late'] })); return { a, b }; }\n",
    ]
    .into_iter()
    .enumerate()
    {
        let app = App::new(
            &format!("mutation{i}"),
            &[
                ("lib/send.ts", send),
                ("lib/refresh.ts", refresh),
                ("lib/save.ts", &format!("{head}{save}")),
                ("app/form.tsx", "import { useSave } from '../lib/save';\nexport default function Form() { const { a } = useSave(); return <Pressable onPress={() => a(1)} />; }\n"),
                ("app/open.tsx", show),
                ("app/late.tsx", other),
            ],
        );
        let urls = |t: &str| shown(&app.pick(t)).into_iter().map(|s| (s.0, s.2)).collect::<Vec<_>>();
        assert_eq!(urls("lib/send.ts:post"), [("query cache".to_string(), "/open".to_string())], "{save}");
        assert_eq!(urls("lib/send.ts:drop"), [("query cache".to_string(), "/late".to_string())], "{save}");
    }
}

#[test]
fn a_table_through_a_function_and_a_view() {
    let app = App::new(
        "sql",
        &[
            ("lib/sendOrders.ts", "import { db } from './db';\nexport const sendOrders = () => db.rpc('save_order', { p_total: 1 });\n"),
            ("app/report.tsx", "import { db } from '../lib/db';\nexport default function Report() { const q = use(db.from('order_totals').select('total')); return <Text>{q}</Text>; }\n"),
        ],
    );
    assert_eq!(shown(&app.pick("lib/sendOrders.ts:sendOrders")), rows(&[("tables", "orders", "/report")]));
}

#[test]
fn a_value_the_store_works_out() {
    let app = App::new("derived", &[("app/orders.tsx", "import { useOrders } from '../store/orders';\nexport default function Orders() { const o = useOrders((s) => s.waiting()); return <Text>{o.length}</Text>; }\n")]);
    assert!(shown(&app.pick("lib/sendOrders.ts:sendOrders")).contains(&("store".into(), "orders".into(), "/orders".into())));
}

#[test]
fn no_screen_found_is_said() {
    let send = "export const sendOrders = () => fetch('/log', { method: 'POST' });\nexport const read = () => fetch('/log');\n";
    let app = App::new("none", &[("lib/sendOrders.ts", send), ("app/log.tsx", "import { read } from '../lib/sendOrders';\nexport default function Log() { return <Pressable onPress={() => read()} />; }\n")]);
    let pick = app.pick("lib/sendOrders.ts:sendOrders");
    assert_eq!((&pick["no_result"], pick.get("shows_result")), (&json!(true), None));
    assert!(app.text("lib/sendOrders.ts:sendOrders").contains("no screen found that shows what it saves\n"));
    // A function that saves nothing has no result to look for.
    assert!(app.pick("lib/sendOrders.ts:read").get("no_result").is_none());
}

#[test]
fn a_picked_screen_that_reads_the_table_is_enough() {
    let app = App::new("picked", &[("app/report.tsx", "import { db } from '../lib/db';\nimport { sendOrders } from '../lib/sendOrders';\nexport default function Report() { const q = use(db.from('orders').select('total')); return <Pressable onPress={() => sendOrders()}>{q}</Pressable>; }\n"), ("app/about.tsx", "export default function About() { return null; }\n"), ("app/cart.tsx", "export default function Cart() { return null; }\n")]);
    let pick = app.pick("lib/sendOrders.ts:sendOrder");
    assert!(!shown(&pick).iter().any(|s| s.0 == "tables"), "{pick}");
    assert!(pick.get("later").is_none() && pick.get("no_result").is_none(), "{pick}");
}

#[test]
fn a_table_the_whole_app_reads_points_nowhere() {
    let read = "import { db } from '../lib/db';\nexport default function P() { const q = use(db.from('orders').select('total')); return <Text>{q}</Text>; }\n";
    let names: Vec<String> = (0..8).map(|i| format!("app/p{i}.tsx")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), read)).collect();
    let pick = App::new("wide", &files).pick("lib/sendOrders.ts:sendOrder");
    assert_eq!(shown(&pick), rows(&[("store", "orders", "/orders")]));
    assert!(pick.get("no_result").is_none());
}
