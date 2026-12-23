//! A table or a database function whose name is not written where it is called, one line each: the ones waterline
//! follows, and the ones it lists as not known.

mod common;
use common::run_in;
use serde_json::Value;
use std::path::PathBuf;

const SQL: &str = "create table orders (id uuid primary key, total int);\ncreate table notes (id uuid primary key, body text);\n\
    create function list_orders() returns setof orders language sql as $$ select * from orders $$;\n";
const DB: &str = "import { createClient } from '@supabase/supabase-js';\nexport const db = createClient('u', 'k');\n";
const NAMES: &str = "export const ORDERS = 'orders';\nexport const T = { orders: 'orders', notes: 'notes' } as const;\nexport enum Fn { List = 'list_orders' }\n";
const CALLS: &str = "\
import { db } from './db';
export const call = (name: string, args?: object) => db.rpc(name, args);
export async function all(table: string) { const { data } = await db.from(table).select('*'); return data; }
export const rows = ({ table }: { table: string }) => db.from(table).select('*');
export const pick = (o: { table: string }) => db.from(o.table).select('*');
export const traced = (label: string, name: string) => call(name);
export const api = { load: (name: string) => db.rpc(name) };
";

/// (what, how the screen loads the orders)
type Shape = (&'static str, &'static str);

const FOLLOWED: &[Shape] = &[
    ("a constant", "db.from(ORDERS).select('total')"),
    ("a member of an object", "db.from(T.orders).select('total')"),
    ("an enum", "db.rpc(Fn.List)"),
    ("a name with a type", "db.from(ORDERS as 'orders').select('total')"),
    ("a function that takes the name", "call('list_orders')"),
    ("a function that takes a table", "all(ORDERS)"),
    ("a field of what it takes", "rows({ table: 'orders' })"),
    ("a field it reads later", "pick({ table: 'orders' })"),
    ("through two functions", "traced('home', 'list_orders')"),
    ("a method of an object", "api.load('list_orders')"),
    ("a re-exported function", "again('list_orders')"),
    ("one of two", "db.from(late ? 'orders' : 'notes').select('*')"),
];

const UNKNOWN: &[(&str, &str, &str)] = &[
    ("a table", "db.from(props.table).select('*')", "reads or saves a table named at runtime (.from)"),
    ("a function", "db.rpc(props.name)", "calls a database function named at runtime (.rpc)"),
    ("what the caller gives", "call(props.name)", "calls a database function named at runtime (.rpc)"),
];

const NOT: &[Shape] = &[
    ("the other table", "db.from(T.notes).select('*')"),
    ("the other name", "all('notes')"),
    ("no database", "gsap.from(props.box, 1)"),
];

struct App(PathBuf);

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl App {
    fn new(tag: &str, load: &str) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-named-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        let show = format!(
            "import {{ db }} from '../lib/db';\nimport {{ ORDERS, T, Fn }} from '../lib/names';\nimport {{ call, all, rows, pick, traced, api, again }} from '../lib';\nexport default function Show(props) {{ const q = use({load}); return <Text>{{q.data}}</Text>; }}\n"
        );
        let files = [
            ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
            ("waterline.toml", "sources = [\".\"]\n[system]\nmigrations = [\"supabase/migrations\"]\n"),
            ("supabase/migrations/001_init.sql", SQL),
            ("lib/db.ts", DB),
            ("lib/names.ts", NAMES),
            ("lib/calls.ts", CALLS),
            ("lib/index.ts", "export * from './calls';\nexport { call as again } from './calls';\n"),
            ("app/show.tsx", show.as_str()),
            ("app/other.tsx", "import { all } from '../lib';\nexport default function Other() { return <Text>{use(all('notes'))}</Text>; }\n"),
        ];
        for (f, t) in files {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    /// The screens a change of the table can break.
    fn reached(&self) -> Vec<String> {
        let v = run_in(&self.0, &["--impact", "db:orders"]).0;
        v["could_break"].as_array().unwrap().iter().map(|h| h["name"].as_str().unwrap_or("?").to_string()).collect()
    }

    fn unknown(&self) -> Vec<Value> {
        run_in(&self.0, &["--impact", "app/show.tsx"]).0["unknown"].as_array().unwrap().clone()
    }
}

fn check(tag: &str, shapes: &[Shape], want: &[&str]) {
    let wrong: Vec<String> = shapes
        .iter()
        .enumerate()
        .map(|(i, (what, load))| (what, App::new(&format!("{tag}{i}"), load).reached()))
        .filter(|(_, got)| got != want)
        .map(|(what, got)| format!("{what}: {got:?}"))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_name_is_followed_to_what_it_stands_for() {
    check("followed", FOLLOWED, &["/show"]);
}

#[test]
fn another_name_reaches_nothing() {
    check("not", NOT, &[]);
}

#[test]
fn a_name_only_known_at_runtime_is_listed() {
    for (i, (what, load, why)) in UNKNOWN.iter().enumerate() {
        let app = App::new(&format!("unknown{i}"), load);
        assert_eq!(app.reached(), Vec::<String>::new(), "{what}");
        let unknown = app.unknown();
        assert!(unknown.iter().any(|u| u["at"] == "app/show.tsx:Show" && u["why"] == format!("{why}, line 4")), "{what}: {unknown:?}");
    }
}

#[test]
fn a_function_that_takes_the_name_is_not_unknown_when_its_callers_are_read() {
    let app = App::new("wrapper", "call('list_orders')");
    assert!(app.unknown().is_empty(), "{:?}", app.unknown());
}
