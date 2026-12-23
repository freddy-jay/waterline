//! A function that puts what it loads in a store: the screens that read the store are named.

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

const FILES: [(&str, &str); 13] = [
    ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#),
    ("waterline.toml", "hubs = [\"store/\"]\n[system]\nmigrations = [\"supabase/migrations\"]\n"),
    ("supabase/migrations/001.sql", "create table orders (id uuid, total int);\ncreate function list_orders() returns setof orders language sql as $$ select * from orders $$;\n"),
    ("lib/db.ts", "import { createClient } from '@supabase/supabase-js';\nexport const db = createClient('u', 'k');\n"),
    ("lib/load.ts", "import { db } from './db';\nexport const loadOrders = () => db.rpc('list_orders');\nexport const loadPeople = () => fetch('/people');\nexport const sendOrder = (o) => db.from('orders').insert(o);\n"),
    ("lib/pull.ts", "import { loadOrders, sendOrder } from './load';\nimport { useBag } from '../store/bag';\nexport async function pull() { useBag.setState({ orders: await loadOrders() }); }\nexport async function push() { await sendOrder(1); useBag.setState({ sent: true }); }\n"),
    ("store/bag.ts", "import { create } from 'zustand';\nimport { loadPeople } from '../lib/load';\nexport const useBag = create((set) => ({\n  orders: [],\n  people: [],\n  sent: false,\n  loadPeople: async () => set({ people: await loadPeople() }),\n  clear: () => set({ sent: false }),\n}));\n"),
    ("app/index.tsx", "import { pull, push } from '../lib/pull';\nexport default function Home() { useEffect(() => { pull(); push(); }, []); return <Text>hi</Text>; }\n"),
    // Reads the store once, when it runs: the screen that runs it draws nothing of the store.
    ("lib/sync.ts", "import { useBag } from '../store/bag';\nimport { loaded } from './loaded';\nexport async function sync() { await loaded(useBag); return useBag.getState().orders.length + useBag.getState().people.length; }\n"),
    ("app/busy.tsx", "import { sync } from '../lib/sync';\nexport default function Busy() { return <Refresh again={sync} />; }\n"),
    ("app/orders.tsx", "import { useBag } from '../store/bag';\nexport default function Orders() { return <Text>{useBag((s) => s.orders)}</Text>; }\n"),
    ("app/people.tsx", "import { useBag } from '../store/bag';\nexport default function People() { return <Text>{useBag((s) => s.people)}</Text>; }\n"),
    ("app/sent.tsx", "import { useBag } from '../store/bag';\nexport default function Sent() { return <Text>{useBag((s) => s.sent)}</Text>; }\n"),
];

fn app(tag: &str) -> App {
    let app = App(std::env::temp_dir().join(format!("waterline-fills-{tag}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&app.0);
    for (f, t) in FILES {
        let p = app.0.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    app
}

/// `keys by calls: urls` of each.
fn shown(v: &Value) -> Vec<String> {
    let url = |s: &Value| s["url"].as_str().or(s["screen"]["url"].as_str()).unwrap().to_string();
    let list = |v: &Value| v.as_array().unwrap().iter().map(|k| k.as_str().unwrap().to_string()).collect::<Vec<_>>().join(" ");
    let one = |f: &Value| format!("{} {} {}: {}", list(&f["keys"]), f["by"].as_str().unwrap(), f["calls"], f["screens"].as_array().unwrap().iter().map(url).collect::<Vec<_>>().join(" "));
    v.as_array().unwrap().iter().map(one).collect()
}

#[test]
fn what_a_loader_puts_in_a_store_is_shown_by_its_readers() {
    let app = app("shown");
    let run = |t: &str| run_in(&app.0, &["--impact", t]).0;
    for (target, want) in [
        ("lib/pull.ts:pull", vec!["orders lib/pull.ts:pull 0: /orders"]),
        ("lib/load.ts:loadOrders", vec!["orders lib/pull.ts:pull 1: /orders"]),
        // Through a function of the database. What only saves to the table loads nothing from it.
        ("db:orders", vec!["orders lib/pull.ts:pull 2: /orders"]),
        // An action of the store that calls it, and no other action.
        ("lib/load.ts:loadPeople", vec!["people store/bag.ts:useBag.loadPeople 1: /people"]),
        // What is written after a save is not made from it.
        ("lib/load.ts:sendOrder", vec![]),
        ("app/index.tsx", vec![]),
        ("store/bag.ts:useBag", vec![]),
    ] {
        assert_eq!(shown(&run(target)["fills"]), want, "{target}");
    }
    let compact = run_in(&app.0, &["--impact", "lib/pull.ts:pull", "--compact"]).0;
    assert_eq!(shown(&compact["fills"]), ["orders lib/pull.ts:pull 0: /orders"]);
    assert_eq!(compact["fills"][0]["screens"], json!([{ "url": "/orders", "reader": "app/orders.tsx:Orders" }]));
}

#[test]
fn the_text_names_the_store() {
    let app = app("text");
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&app.0).args(["--impact", "lib/load.ts:loadOrders"]).output().unwrap();
    let t = String::from_utf8_lossy(&out.stdout);
    assert!(t.contains("Who shows what it puts in a store (inferred)\n  useBag: orders  from lib/pull.ts:pull\n    shown on /orders\n"), "{t}");
}
