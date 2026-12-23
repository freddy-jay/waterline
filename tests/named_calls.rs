//! The ways code names a table or a database function, one line each: the ones waterline follows, and the ones it lists
//! as not known.

mod common;
use common::run_in;
use serde_json::Value;
use std::path::PathBuf;

const SQL: &str = "create table orders (id uuid primary key, total int);\ncreate table notes (id uuid primary key, body text);\n\
    create table lines (id uuid primary key, order_id uuid references orders (id), price int);\n\
    create function list_orders() returns setof orders language sql as $$ select * from orders $$;\n";
const DB: &str = "import { createClient } from '@supabase/supabase-js';\nexport const db = createClient('u', 'k');\n";
const NAMES: &str = "export const ORDERS = 'orders';\nexport const T = { orders: 'orders', notes: 'notes' } as const;\nexport enum Fn { List = 'list_orders' }\n\
    export const LINES = 'lines(price)';\nexport const WITH_LINES = `id, ${LINES}`;\nexport const COLUMNS = 'id, price';\n";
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

/// (what, how the screen loads the lines)
const READS_LINES: &[Shape] = &[
    ("joined in a select", "db.from('orders').select('id, lines(price)')"),
    ("with another name and a hint", "db.from('orders').select('id, all:lines!lines_order_id_fkey(n:price)')"),
    ("a select in a constant", "db.from('orders').select(WITH_LINES)"),
    ("a select with a constant in it", "db.from('orders').select(`total, ${LINES}`)"),
    ("two joins deep", "db.from('people').select('orders(id, lines(price))')"),
    ("what a save gives back", "db.from('orders').insert(props.row).select('id, lines(price)')"),
    ("joined to a function", "db.rpc('list_orders').select('id, lines(price)')"),
    ("columns in a constant", "db.from('lines').select(COLUMNS)"),
];

const LISTENS: &[Shape] = &[
    ("a live channel", "db.channel('x').on('postgres_changes', { event: '*', schema: 'public', table: 'orders' }, props.load)"),
    ("a live channel, its table in a constant", "db.channel('x').on('postgres_changes', { event: 'UPDATE', schema: 'public', table: ORDERS }, props.load)"),
    ("a column that references it", "db.from('lines').select('price, order:order_id(total)')"),
];

const UNKNOWN: &[(&str, &str, &str)] = &[
    ("a table", "db.from(props.table).select('*')", "reads or saves a table named at runtime (.from)"),
    ("a function", "db.rpc(props.name)", "calls a database function named at runtime (.rpc)"),
    ("every table", "db.channel('x').on('postgres_changes', { event: '*', schema: 'public' }, props.load)", "reads or saves a table named at runtime (.from)"),
    ("what the caller gives", "call(props.name)", "calls a database function named at runtime (.rpc)"),
];

const NOT: &[Shape] = &[
    ("the other table", "db.from(T.notes).select('*')"),
    ("the other name", "all('notes')"),
    ("the outer table alone", "db.from('notes').select('body')"),
    ("another event", "db.channel('x').on('presence', { table: 'orders' }, props.load)"),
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
            "import {{ db }} from '../lib/db';\nimport {{ ORDERS, T, Fn, LINES, WITH_LINES, COLUMNS }} from '../lib/names';\nimport {{ call, all, rows, pick, traced, api, again }} from '../lib';\nexport default function Show(props) {{ const q = use({load}); return <Text>{{q.data}}</Text>; }}\n"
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

    /// The screens a change of the table or column can break.
    fn reached(&self, what: &str) -> Vec<String> {
        let v = run_in(&self.0, &["--impact", what]).0;
        v["could_break"].as_array().unwrap().iter().map(|h| h["name"].as_str().unwrap_or("?").to_string()).collect()
    }

    fn unknown(&self) -> Vec<Value> {
        run_in(&self.0, &["--impact", "app/show.tsx"]).0["unknown"].as_array().unwrap().clone()
    }
}

fn check(tag: &str, db: &str, shapes: &[Shape], want: &[&str]) {
    let wrong: Vec<String> = shapes
        .iter()
        .enumerate()
        .map(|(i, (what, load))| (what, App::new(&format!("{tag}{i}"), load).reached(db)))
        .filter(|(_, got)| got != want)
        .map(|(what, got)| format!("{what}: {got:?}"))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_name_is_followed_to_what_it_stands_for() {
    check("followed", "db:orders", FOLLOWED, &["/show"]);
}

#[test]
fn a_select_reads_the_tables_it_joins() {
    check("joins", "db:lines", READS_LINES, &["/show"]);
    check("columns", "db:lines.price", READS_LINES, &["/show"]);
}

#[test]
fn a_channel_listens_to_a_table() {
    check("listens", "db:orders", LISTENS, &["/show"]);
}

#[test]
fn another_name_reaches_nothing() {
    check("not", "db:orders", NOT, &[]);
}

#[test]
fn a_name_only_known_at_runtime_is_listed() {
    for (i, (what, load, why)) in UNKNOWN.iter().enumerate() {
        let app = App::new(&format!("unknown{i}"), load);
        assert_eq!(app.reached("db:orders"), Vec::<String>::new(), "{what}");
        let unknown = app.unknown();
        assert!(unknown.iter().any(|u| u["at"] == "app/show.tsx:Show" && u["why"] == format!("{why}, line 4")), "{what}: {unknown:?}");
    }
}

#[test]
fn a_function_that_takes_the_name_is_not_unknown_when_its_callers_are_read() {
    let app = App::new("wrapper", "call('list_orders')");
    assert!(app.unknown().is_empty(), "{:?}", app.unknown());
}
