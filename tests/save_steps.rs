//! `--test-plan` on a save in several steps: their order, and what stays when a later one fails.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const ORDERS: &str = "import { db } from './db';
import { takeStock, readStock } from './stock';
export async function payOrder(id) {
  const paid = await db.from('orders').update({ paid: true }).eq('id', id);
  if (paid.error) throw paid.error;
  const stock = await db.from('order_lines').update({ taken: true }).eq('order_id', id);
  if (stock.error) throw stock.error;
}
export async function placeOrder(rows, order) {
  await db.from('orders').insert(order);
  await readStock();
  const { error: failed } = await takeStock(rows);
  if (failed) {
    await db.from('orders').delete().eq('id', order.id);
    throw failed;
  }
  await Promise.all([db.rpc('close_day'), fetch('/api/receipt', { method: 'POST' })]);
}
export const saveOne = (order) => (order.old ? db.from('orders').update(order) : db.from('orders').insert(order));
export const readOrders = () => db.from('orders').select('*');
export const moveOrder = (id) => db.transaction(async (tx) => { await tx.delete(oldOrders); await tx.insert(newOrders); });
";

const STOCK: &str = "import { db } from './db';
import { log } from './log';
export const readStock = () => db.from('stock').select('*');
export async function takeStock(rows) {
  log('take');
  for (const r of rows) await db.from('stock').update({ left: r.left }).eq('id', r.id);
}
";

const PAGE: &str = "import { db } from '../lib/db';
export default function Page() {
  const submit = async () => {
    await db.from('orders').insert({});
    await db.from('notes').insert({});
  };
  const close = async () => {
    await db.from('days').insert({});
    await db.from('notes').insert({});
  };
  return <Button onPress={submit} onLongPress={close} />;
}
";

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-steps-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("lib/db.ts", "export const db = createClient('u', 'k');\n"),
        ("lib/log.ts", "export const log = (t) => AsyncStorage.setItem('log', t);\n"),
        ("lib/orders.ts", ORDERS),
        ("lib/stock.ts", STOCK),
        ("app/index.tsx", PAGE),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

fn plan(dir: &Path, args: &[&str]) -> Value {
    let (v, code) = run_in(dir, &[&["--test-plan"], args].concat());
    assert_eq!(code, 0, "{v}");
    v
}

fn text(dir: &Path, target: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(dir).args(["--test-plan", target]).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn what_stays_when_a_later_step_fails() {
    let dir = app("stays");
    let t = text(&dir, "lib/orders.ts:payOrder");
    assert!(t.contains("  Saves in 2 steps\n    :4  update orders\n    :6  update order_lines   if this fails, the update of orders at :4 stays\n"), "{t}");
    assert!(t.contains("  Safe to run twice? lib/orders.ts:payOrder\n"), "{t}");
    // Through a function, with what takes the first step back. A function that only reads is no step.
    let t = text(&dir, "lib/orders.ts:placeOrder");
    let want = "  Saves in 4 steps
    :10  insert orders
    :12  takeStock: update stock (lib/stock.ts:6)   if this fails, the insert into orders at :10 stays, unless :14 undoes it
    :14  delete orders   only after a failure
    :17  call close_day, which may save   if this fails, what :10 and :12 saved stays; runs at the same time as POST /api/receipt: one can fail and the other stay
";
    assert!(t.contains(want), "{t}");
    let t = text(&dir, "lib/stock.ts:takeStock");
    assert!(t.contains("  Saves once per item\n    :6  update stock   if this fails, what was saved for earlier items stays, and the later items are still sent, as nothing checks its result\n"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn one_save_or_one_of_two_leaves_nothing_behind() {
    let dir = app("one");
    let v = plan(&dir, &["lib/orders.ts"]);
    let of = |name: &str| v["plan"].as_array().unwrap().iter().find(|p| p["id"] == format!("lib/orders.ts:{name}")).unwrap()["saves"].clone();
    assert_eq!((of("saveOne"), of("readOrders"), of("moveOrder")), (json!([]), json!([]), json!([])));
    // They can still save twice.
    assert_eq!(v["run_twice"], json!(["lib/orders.ts:payOrder", "lib/orders.ts:placeOrder", "lib/orders.ts:saveOne", "lib/orders.ts:moveOrder"]));
    assert_eq!(
        of("payOrder"),
        json!([{ "function": "payOrder", "line": 3, "steps": [
            { "line": 4, "through": null, "saves": [{ "what": "update orders", "target": "orders", "file": "lib/orders.ts", "line": 4, "sure": true, "returns_unsaved": [] }],
              "stays": [], "looped": false, "goes_on": null, "together": [], "transaction": false, "after_failure": false, "undone_by": [] },
            { "line": 6, "through": null, "saves": [{ "what": "update order_lines", "target": "order_lines", "file": "lib/orders.ts", "line": 6, "sure": true, "returns_unsaved": [] }],
              "stays": [{ "line": 4, "sure": true }], "looped": false, "goes_on": null, "together": [], "transaction": false, "after_failure": false, "undone_by": [] },
        ] }])
    );
    let doc = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/json.md")).unwrap();
    for key in ["run_twice", "function", "steps", "through", "stays", "looped", "goes_on", "together", "transaction", "after_failure", "undone_by", "target", "returns_unsaved"] {
        assert!(doc.contains(&format!("`{key}`")) || doc.contains(&format!("`{key}[]`")), "{key} is not in docs/json.md");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A loop that goes on after a failure sends the later items without the first one. One that throws does not.
#[test]
fn a_loop_that_goes_on_after_a_failure() {
    let dir = app("goes-on");
    let send = |name: &str, on: &str| format!("export async function {name}(moves) {{\n  for (const m of moves) {{\n    const {{ error }} = await db.rpc('move_stock', m);\n    if (error) {on};\n    done(m);\n  }}\n}}\n");
    std::fs::write(dir.join("lib/moves.ts"), format!("import {{ db }} from './db';\n{}{}", send("sendMoves", "continue"), send("sendMovesInOrder", "throw error"))).unwrap();
    let t = text(&dir, "lib/moves.ts");
    assert!(t.contains("    :4  call move_stock, which may save   if this fails, what was saved for earlier items stays, and the later items are still sent (:5)\n"), "{t}");
    assert!(t.contains("    :11  call move_stock, which may save   if this fails, what was saved for earlier items stays\n"), "{t}");
    let v = plan(&dir, &["lib/moves.ts"]);
    let of = |i: usize| v["plan"][i]["saves"][0]["steps"][0]["goes_on"].clone();
    assert_eq!((of(0), of(1)), (json!({ "line": 5, "unchecked": false }), Value::Null));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A database function that writes only through others is a step, and a risk. One that reads through others is neither.
#[test]
fn a_database_function_that_saves_through_another() {
    let dir = app("sql");
    std::fs::create_dir_all(dir.join("supabase/migrations")).unwrap();
    std::fs::write(
        dir.join("supabase/migrations/1.sql"),
        "create table orders (id text primary key, done boolean);
create function finish_order(p text) returns void language plpgsql as $$ begin perform close_order(p); end; $$;
create function close_order(p text) returns void language plpgsql as $$ begin perform close_order_locked(p); end; $$;
create function close_order_locked(p text) returns void language plpgsql as $$ begin update orders set done = true where id = p; end; $$;
create function order_state(p text) returns boolean language sql as $$ select order_done(p) $$;
create function order_done(p text) returns boolean language sql as $$ select done from orders where id = p $$;
",
    )
    .unwrap();
    std::fs::write(
        dir.join("lib/finish.ts"),
        "import { db } from './db';
export async function finish(id) {
  await db.from('notes').insert({ id });
  await db.rpc('order_state', { p: id });
  await db.rpc('finish_order', { p: id });
}
export const close = (id) => db.rpc('finish_order', { p: id });
export const state = (id) => db.rpc('order_state', { p: id });
",
    )
    .unwrap();
    let t = text(&dir, "lib/finish.ts:finish");
    assert!(t.contains("  Saves in 2 steps\n    :3  insert notes\n    :5  call finish_order   if this fails, the insert into notes at :3 stays\n"), "{t}");
    let saves = |name: &str| plan(&dir, &[&format!("lib/finish.ts:{name}")])["risk"]["reasons"][0]["saves"].clone();
    assert_eq!(saves("close"), json!({ "what": "calls finish_order, which writes to the database", "file": "lib/finish.ts", "line": 7, "sure": true }));
    assert_eq!(saves("state"), Value::Null);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A database function that answers without saving looks like success to the code that calls it.
#[test]
fn a_database_function_that_returns_without_saving() {
    let dir = app("returns");
    std::fs::create_dir_all(dir.join("supabase/migrations")).unwrap();
    std::fs::write(
        dir.join("supabase/migrations/1.sql"),
        "create table orders (id text primary key, closed_at timestamptz);
create table order_lines (id text primary key, order_id text);
create function pay_order(p_order text, p_line text) returns text language plpgsql as $$
declare v orders;
begin
  select * into v from orders where id = p_order;
  if v.closed_at is not null then return v.id; end if;
  insert into order_lines (id, order_id) values (p_line, p_order);
  return v.id;
end $$;
create function pay(p_order text, p_line text) returns text language plpgsql as $$
begin
  if p_line is null then raise exception 'no line'; end if;
  return pay_order(p_order, p_line);
end $$;
create function keep() returns trigger language plpgsql as $$
begin
  if new.id is null then return null; end if;
  insert into order_lines (id) values (new.id);
  return new;
end $$;
",
    )
    .unwrap();
    std::fs::write(
        dir.join("lib/pay.ts"),
        "import { db } from './db';
export async function pay(order, line) {
  const { data, error } = await db.rpc('pay', { p_order: order, p_line: line });
  if (error || !data) throw error ?? new Error('not paid');
}
export async function payAndNote(order, line) {
  await db.from('notes').insert({ order });
  await db.rpc('pay_order', { p_order: order, p_line: line });
}
export async function payLater(order) {
  await payAndNote(order, null);
}
export function handlers(order) {
  const save = () => db.rpc('pay_order', { p_order: order });
  return { onPress: async () => { await save(); } };
}
",
    )
    .unwrap();
    let t = text(&dir, "lib/pay.ts");
    let why = "returns without saving when v.closed_at is not null (supabase/migrations/1.sql:7)";
    assert!(t.contains(&format!("  Saves\n    :3  call pay   {why}\n")), "{t}");
    assert!(t.contains(&format!("    :8  call pay_order   if this fails, the insert into notes at :7 stays\n         {why}\n")), "{t}");
    // Several calls in one step, and a call in a function of its own.
    assert!(t.contains(&format!("    :11  payAndNote: insert notes, call pay_order (:7)   pay_order {why}\n")), "{t}");
    assert!(t.contains(&format!("  Saves  save :14\n    :14  call pay_order   {why}\n")) && !t.contains("the function at :15"), "{t}");
    let returns = json!([{ "when": "v.closed_at is not null", "file": "supabase/migrations/1.sql", "line": 7 }]);
    let v = plan(&dir, &["lib/pay.ts:pay"]);
    assert_eq!(v["plan"][0]["saves"][0]["steps"][0]["saves"][0]["returns_unsaved"], returns);
    // The function itself. What a trigger function returns is saved after it.
    let t = text(&dir, "supabase/migrations/1.sql");
    assert!(t.contains("    returns without saving when v.closed_at is not null (:7)\n"), "{t}");
    assert!(!t.contains("new.id is null"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Tries of the same save are one step, also when a function decides whether to try again.
#[test]
fn another_try_is_not_a_second_save() {
    let dir = app("again");
    std::fs::write(
        dir.join("lib/again.ts"),
        "import { db } from './db';
const isMissing = (error) => error?.code === '42703';
export async function book(order, lines) {
  let { error } = await db.from('orders').insert(order);
  if (isMissing(error)) ({ error } = await db.from('orders').insert(order.basic));
  if (error) throw error;
  let { error: e2 } = await db.from('order_lines').insert(lines);
  if (e2?.code === '42703' && lines.length) ({ error: e2 } = await db.from('order_lines').insert(lines.basic));
  if (e2) await db.from('orders').delete().eq('id', order.id);
}
export async function note(text) {
  let { error } = await db.from('notes').insert({ text, at: 1 });
  if (error?.code === '42703') ({ error } = await db.from('notes').insert({ text }));
}
",
    )
    .unwrap();
    let t = text(&dir, "lib/again.ts:book");
    let want = "  Saves in 2 steps
    :4  insert orders
    :5  insert orders   only after a failure
    :7  insert order_lines   if this fails, the insert into orders at :4 stays, unless :9 undoes it
    :8  insert order_lines   only after a failure
    :9  delete orders   only after a failure
";
    assert!(t.contains(want), "{t}");
    assert_eq!(plan(&dir, &["lib/again.ts:note"])["plan"][0]["saves"], json!([]));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Each handler is a function of its own, and with a diff only the changed one counts.
#[test]
fn handlers_of_a_screen() {
    let dir = app("handlers");
    let git = |args: &[&str]| {
        let id = ["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"];
        assert!(Command::new("git").args(id).args(args).current_dir(&dir).output().unwrap().status.success(), "git {args:?}");
    };
    let names = |v: &Value| v["plan"][0]["saves"].as_array().unwrap().iter().map(|s| s["function"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names(&plan(&dir, &["app/index.tsx"])), ["submit", "close"]);
    assert!(text(&dir, "app/index.tsx").contains("  Saves in 2 steps  submit :3\n    :4  insert orders\n"));
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    std::fs::write(dir.join("app/index.tsx"), PAGE.replace("from('days').insert({})", "from('days').insert({ a: 1 })")).unwrap();
    assert_eq!(names(&plan(&dir, &[])), ["close"]);
    std::fs::remove_dir_all(&dir).unwrap();
}
