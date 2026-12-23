//! `--data`: who saves one piece of data, what starts that save, and which screens show it.

mod common;
use common::run_in;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

struct App(PathBuf);

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const FILES: [(&str, &str); 14] = [
    ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*","@tanstack/react-query":"*"}}"#),
    ("waterline.toml", "[system]\nmigrations = [\"supabase/migrations\"]\n[surfaces]\nlocale = \"en.json\"\n"),
    ("en.json", r#"{"cart":{"clear":"Empty the cart"}}"#),
    (
        "supabase/migrations/001.sql",
        "create table shops (id uuid primary key);\ncreate table orders (id uuid, shop uuid references shops (id) on delete cascade, total int);\n\
         create function close_day() returns void language sql as $$ update orders set total = 0 $$;\n\
         create function count_orders() returns int language sql as $$ select count(*) from orders $$;\n\
         create table locks (id uuid);\ncreate table log (id uuid);\n\
         create function check_lock() returns trigger language plpgsql as $$ begin if exists (select 1 from locks) then raise exception 'no'; end if; insert into log(id) values (new.id); return new; end $$;\n\
         create trigger lock_first before insert on orders for each row execute function check_lock();\n\
         create function lock_all() returns void language sql as $$ insert into locks(id) values (null) $$;\n\
         select cron.schedule('nightly', '0 3 * * *', 'select close_day()');\n",
    ),
    ("lib/db.ts", "import { createClient } from '@supabase/supabase-js';\nexport const db = createClient('u', 'k');\n"),
    ("lib/orders.ts", "import { db } from './db';\nexport const sendOrder = (o) => db.from('orders').insert({ id: o.id, total: 1 });\nexport const reopenOrder = (id) => db.from('orders').delete().eq('id', id);\nexport const closeDay = () => db.rpc('close_day');\nexport const closeShop = (id) => db.from('shops').delete().eq('id', id);\nexport const countOrders = () => db.rpc('count_orders');\n"),
    (
        "lib/useSendOrder.ts",
        "import { useMutation, useQueryClient } from '@tanstack/react-query';\nimport { sendOrder } from './orders';\n\
         export function useSendOrder() {\n  const qc = useQueryClient();\n  return useMutation({ mutationFn: sendOrder, onSuccess: () => qc.invalidateQueries({ queryKey: ['orders'] }) });\n}\n",
    ),
    ("store/cart.ts", "import { create } from 'zustand';\nimport { sendOrder } from '../lib/orders';\nexport const useCart = create((set, get) => ({\n  items: [],\n  add: (i) => set((s) => ({ items: [...s.items, i] })),\n  clear: () => set({ items: [] }),\n  checkout: () => sendOrder(get().items),\n}));\n"),
    ("app/new.tsx", "import { useSendOrder } from '../lib/useSendOrder';\nexport default function New() {\n  const { mutate, data } = useSendOrder();\n  const submit = () => mutate({ id: 1 });\n  return <><Button title=\"Help\" onPress={() => help(data)} /><Button title=\"Send\" onPress={submit} /></>;\n}\n"),
    ("app/cart.tsx", "import { useCart } from '../store/cart';\nexport default function Cart() {\n  const items = useCart((s) => s.items);\n  const { clear, checkout } = useCart();\n  return <><Text>{items.length}</Text><Button title={t('cart.clear')} onPress={clear} /><Button title=\"Pay\" onPress={() => checkout()} /></>;\n}\n"),
    ("app/orders.tsx", "import { useQuery } from '@tanstack/react-query';\nimport { db } from '../lib/db';\nimport { reopenOrder } from '../lib/orders';\nexport default function Orders() {\n  const q = useQuery({ queryKey: ['orders', 'open'], queryFn: () => db.from('orders').select('total') });\n  return <Pressable onPress={() => reopenOrder(1)}><Text>Reopen</Text></Pressable>;\n}\n"),
    ("app/stats.tsx", "import { useEffect } from 'react';\nimport { closeDay, countOrders } from '../lib/orders';\nimport { useCart } from '../store/cart';\nexport default function Stats() {\n  useEffect(() => { closeDay(); }, []);\n  const n = use(countOrders());\n  return <Text onPress={() => log(useCart.getState().items)}>{n}</Text>;\n}\n"),
    ("app/admin.tsx", "import { useQueryClient } from '@tanstack/react-query';\nimport { closeShop } from '../lib/orders';\nexport default function Admin() {\n  const qc = useQueryClient();\n  return <><Button title=\"Close\" onPress={() => closeShop(1)} /><Button title=\"Again\" onPress={() => qc.invalidateQueries({ queryKey: ['old'] })} /></>;\n}\n"),
    ("app/about.tsx", "export default function About() { return <Text>hi</Text>; }\n"),
];

impl App {
    fn new(tag: &str) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-data-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        for (f, t) in FILES {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    fn view(&self, name: &str) -> Value {
        run_in(&self.0, &["--data", name]).0
    }

    fn text(&self, args: &[&str]) -> (String, bool) {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(args).output().unwrap();
        (String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr), out.status.success())
    }
}

fn list(v: &Value) -> String {
    v.as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect::<Vec<_>>().join(" ")
}

/// `name does: starts` of each saver.
fn savers(v: &Value) -> Vec<String> {
    let start = |s: &Value| {
        let what = [&s["element"], &s["label"], &s["entry"]].into_iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" ");
        format!("{} {what} {}", s["kind"].as_str().unwrap(), list(&s["screens"])).replace("  ", " ").trim().to_string()
    };
    let one = |s: &Value| {
        let starts: Vec<String> = s["started_by"].as_array().unwrap().iter().map(start).collect();
        format!("{} {}: {}", s["id"].as_str().unwrap().rsplit(':').next().unwrap(), list(&s["does"]), starts.join("; "))
    };
    v["saved_by"].as_array().unwrap().iter().map(one).collect()
}

fn readers(v: &Value) -> Vec<String> {
    v["read_by"].as_array().unwrap().iter().map(|r| format!("{} {}", r["id"].as_str().unwrap(), list(&r["screens"]))).collect()
}

#[test]
fn a_table_from_the_button_to_the_screens() {
    let app = App::new("table");
    let v = app.view("orders");
    let kinds: Vec<&str> = v["data"].as_array().unwrap().iter().map(|d| d["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["table", "query"]);
    let table = &v["data"][0];
    assert_eq!(
        savers(table),
        [
            // Through a hook and its mutation, and through an action of a store.
            "reopenOrder delete: control Pressable Reopen /orders",
            "sendOrder insert: control Button Send /new; control Button Pay /cart",
            // In the database: with the row of another table, and a function that a job runs too.
            "foreign key effects of a delete on shops delete: control Button Close /admin",
            "close_day() update: entry job nightly; effect /stats",
        ]
    );
    assert_eq!(readers(table), ["app/orders.tsx:Orders /orders", "lib/orders.ts:countOrders /stats"]);
    // Only the table.
    assert_eq!(app.view("db:orders")["data"].as_array().unwrap().len(), 1);
}

#[test]
fn a_key_of_the_query_cache() {
    let app = App::new("key");
    let key = &app.view("orders")["data"][1];
    assert_eq!(savers(key), ["useSendOrder refresh: control Button Send /new"]);
    assert_eq!(readers(key), ["app/orders.tsx:Orders /orders"]);
    assert_eq!(list(&key["read_by"][0]["keys"]), "['orders', 'open']");
    // As the list prints it. The refresh of `['orders']` is not this key.
    let one = &app.view("['orders', 'open']")["data"][0];
    assert_eq!((savers(one).len(), readers(one).len()), (0, 1));
    // Refreshed in the handler itself.
    let old = &app.view("old")["data"][0];
    assert_eq!(savers(old), ["default refresh: control Button Again /admin"].map(|s| s.replace("default", "Admin")));
    assert!(readers(old).is_empty());
}

#[test]
fn a_store_and_its_actions() {
    let app = App::new("store");
    let v = &app.view("useCart")["data"][0];
    assert_eq!(v["id"], "store/cart.ts:useCart");
    // `checkout` writes nothing in the store, so its button is not a save of it.
    assert_eq!(savers(v), ["Cart write: control Button Empty the cart /cart"]);
    assert_eq!(readers(v), ["app/cart.tsx:Cart /cart", "app/stats.tsx:Stats /stats"]);
    assert_eq!((v["read_by"][0]["live"].as_bool(), v["read_by"][1]["live"].as_bool()), (Some(true), Some(false)));
    assert_eq!(app.view("store/cart.ts:useCart")["data"][0], *v);
}

#[test]
fn the_list_and_the_text() {
    let app = App::new("list");
    let rows = run_in(&app.0, &["--data"]).0;
    let row = |r: &Value| format!("{} {} {} {}", r["kind"].as_str().unwrap(), r["name"].as_str().unwrap(), r["saved_by"], r["read_by"]);
    assert_eq!(
        rows["list"].as_array().unwrap().iter().map(row).collect::<Vec<_>>(),
        ["table locks 1 1", "table log 1 0", "table orders 4 2", "table shops 1 0", "store useCart 1 2", "query ['old'] 1 0", "query ['orders'] 1 1", "query ['orders', 'open'] 1 1"]
    );
    let (t, ok) = app.text(&["--data"]);
    assert!(ok && t.contains("['old']") && t.contains("refreshed by 1, read by 0  nothing found that reads it"), "{t}");
    // A function that a trigger runs reads it, and no screen.
    let line = |name: &str| t.lines().find(|l| l.trim_start().starts_with(name)).unwrap_or_default().trim().to_string();
    assert!(line("locks ").ends_with("saved by 1, read by 1  only inside the database"), "{t}");
    assert!(line("log ").ends_with("saved by 1, read by 0  nothing found that reads it"), "{t}");
    assert_eq!(readers(&app.view("db:locks")["data"][0]), ["supabase/migrations/001.sql:check_lock() /cart /new /stats"]);
    let (t, _) = app.text(&["--data", "db:orders"]);
    assert!(t.starts_with("table orders  supabase/migrations/001.sql:2\n  Saved by 4 declarations\n    reopenOrder  deletes  lib/orders.ts:3\n      started by  Pressable \"Reopen\"  app/orders.tsx:6  on /orders\n"), "{t}");
    assert!(t.contains("      started by  job nightly  ") && t.contains("      started by  when Stats opens  app/stats.tsx:5  on /stats\n"), "{t}");
    assert!(t.contains("  Read by 2 declarations\n    Orders  app/orders.tsx:4  on /orders\n"), "{t}");
    let (t, ok) = app.text(&["--data", "nothing"]);
    assert!(!ok && t.contains("no table, store, key or context nothing: `waterline --data` lists them"), "{t}");
}

#[test]
fn a_table_is_found_without_a_config() {
    let app = App::new("bare");
    std::fs::remove_file(app.0.join("waterline.toml")).unwrap();
    assert_eq!(app.view("db:orders")["data"][0]["saved_by"].as_array().unwrap().len(), 4);
}

/// `head name screens` of each saver and reader of one piece of data in the test plan.
fn same(app: &App, target: &str) -> Vec<String> {
    let v = run_in(&app.0, &["--test-plan", target]).0;
    let name = |x: &Value| x["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string();
    let mut out = Vec::new();
    for d in v["same_data"].as_array().unwrap() {
        out.push(format!("{} {} {}", d["kind"].as_str().unwrap(), d["name"].as_str().unwrap(), list(&d["keys"])).trim().to_string());
        for s in d["saved_by"].as_array().unwrap() {
            out.push(format!("  {} {} {} [{}]", list(&s["does"]), name(s), list(&s["screens"]), list(&s["tests_with_both"])));
        }
        out.extend(d["read_by"].as_array().unwrap().iter().map(|r| format!("  read {} {}", name(r), list(&r["screens"]))));
    }
    out
}

#[test]
fn the_test_plan_names_what_shares_the_data() {
    let app = App::new("same");
    let write = |f: &str, t: &str| {
        std::fs::create_dir_all(app.0.join(f).parent().unwrap()).unwrap();
        std::fs::write(app.0.join(f), t).unwrap();
    };
    write("test/both.test.ts", "import { sendOrder, closeDay } from '../lib/orders';\nit('a', async () => { await sendOrder({}); await closeDay(); });\n");
    write("test/one.test.ts", "import { sendOrder } from '../lib/orders';\nit('b', () => sendOrder({}));\n");
    assert_eq!(
        same(&app, "lib/orders.ts:sendOrder"),
        [
            "table orders",
            "  delete reopenOrder /orders []",
            "  delete foreign key effects of a delete on shops /admin []",
            "  update close_day() /stats [test/both.test.ts]",
            "  read Orders /orders",
            "  read countOrders /stats",
        ]
    );
    let (t, _) = app.text(&["--test-plan", "lib/orders.ts:sendOrder"]);
    assert!(t.contains("\nSame data\n  table orders  sendOrder inserts\n    deleted by  reopenOrder  lib/orders.ts:3  on /orders (on an event)\n"), "{t}");
    assert!(t.contains("    no test runs sendOrder together with reopenOrder, foreign key effects of a delete on shops\n"), "{t}");
    // The function it saves through is part of the change.
    let day = same(&app, "lib/orders.ts:closeDay");
    assert!(day.contains(&"  insert sendOrder /cart /new /stats [test/both.test.ts]".to_string()) && !day.iter().any(|l| l.contains("close_day")), "{day:?}");
    // One action of a store: the others that write the same key, not what runs this one.
    write("lib/refill.ts", "import { useCart } from '../store/cart';\nexport const refill = () => useCart.getState().add(1);\nexport const wipe = () => useCart.setState({ items: [] });\nexport const tint = () => useCart.setState({ theme: 'a' });\n");
    assert_eq!(same(&app, "store/cart.ts:useCart.add"), ["store useCart items", "  write Cart /cart []", "  write wipe  []", "  read Cart /cart", "  read Stats /stats"]);
    // It saves nothing.
    assert!(same(&app, "lib/orders.ts:countOrders").is_empty());
}

#[test]
fn savers_of_a_store_that_run_without_a_tap_come_first() {
    let app = App::new("alone");
    let write = |f: &str, t: &str| std::fs::write(app.0.join(f), t).unwrap();
    for i in 0..6 {
        write(&format!("app/b{i}.tsx"), "import { useCart } from '../store/cart';\nexport default function Tap() { return <Button title=\"Go\" onPress={() => useCart.setState({ items: [] })} />; }\n");
    }
    write("lib/zip.ts", "import { useCart } from '../store/cart';\nexport const zip = () => useCart.setState({ items: [1] });\n");
    write("app/quiet.tsx", "import { zip } from '../lib/zip';\nexport default function Quiet() { useEffect(() => { zip(); }, []); return <Text>hi</Text>; }\n");
    let v = run_in(&app.0, &["--test-plan", "store/cart.ts:useCart.add"]).0;
    let by: Vec<&str> = v["same_data"][0]["saved_by"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!((by.len(), by[0], by[1]), (8, "lib/zip.ts:zip", "app/b0.tsx:Tap"), "{by:?}");
}
