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
    assert_eq!((of(0), of(1)), (json!({ "line": 5, "unchecked": false, "sure": true, "by": null }), Value::Null));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The loop calls a function that saves: whether it goes on depends on what that function does after a failure.
#[test]
fn a_loop_that_goes_on_through_a_function() {
    const SENT: &str = ", and the later items are still sent";
    const MAY: &str = ", and the later items may still be sent";
    const UNCLEAR: &str = "; whether the later items are still sent is not clear from sendOne";
    let sent = |at: &str| format!("{SENT} (sendOne returns after a failure, {at})");
    let may = |at: &str| format!("{MAY} (sendOne can return after a failure, {at})");
    let call = "await sendOne(m);";
    let rpc = "const { error } = await db.rpc('move_stock', m);\n";
    // The body of the loop, the body of `sendOne` from line 7, and what the plan says.
    let cases: Vec<(&str, String, String)> = vec![
        // It returns.
        (call, format!("{rpc}if (!error) done(m);"), sent(":8")),
        (call, format!("{rpc}if (error) return;\ndone(m);"), sent(":8")),
        (call, format!("{rpc}if (error) {{\nlog(error);\nreturn;\n}}\ndone(m);"), sent(":10")),
        (call, format!("{rpc}if (!error) return;\nlog(error);"), sent(":8")),
        (call, format!("{rpc}if (error) log(error);\nif (error) return;\ndone(m);"), sent(":9")),
        (call, format!("try {{\n{rpc}if (error) throw error;\n}} catch (e) {{\nlog(e);\n}}"), sent(":10")),
        (call, "await prisma.move.create(m).catch(() => {});".into(), sent(":7")),
        (call, "await db.rpc('move_stock', m);\ndone(m);".into(), format!("{SENT}, as nothing in sendOne checks its result")),
        (call, "return db.rpc('move_stock', m);".into(), format!("{SENT}, as nothing checks its result")),
        // It throws.
        (call, format!("{rpc}if (error) throw error;"), String::new()),
        (call, format!("{rpc}if (!error) return;\nthrow error;"), String::new()),
        (call, format!("{rpc}if (error) log(error);\nif (error) throw error;"), String::new()),
        (call, format!("try {{\n{rpc}if (error) throw error;\n}} catch (e) {{\nlog(e);\nthrow e;\n}}"), String::new()),
        (call, format!("for (let attempt = 0; attempt < 3; attempt++) {{\n{rpc}if (!error) return;\n}}\nthrow new Error('not sent');"), String::new()),
        (call, "await prisma.move.create(m);".into(), String::new()),
        (call, "await db.from('moves').insert(m).throwOnError();".into(), String::new()),
        // The loop catches it, and goes on or not.
        ("try { await sendOne(m); } catch (e) { log(e); }", format!("{rpc}if (error) throw error;"), format!("{SENT} (:4)")),
        ("try { await sendOne(m); } catch (e) { throw e; }", format!("{rpc}if (error) throw error;"), String::new()),
        ("try { await sendOne(m); } catch (e) { throw e; }", format!("{rpc}if (error) return;"), sent(":8")),
        // It returns after some failures.
        (call, format!("{rpc}if (error) {{\nif (error.code === '23505') return;\nthrow error;\n}}"), may(":9")),
        (call, format!("{rpc}if (error?.code === '23505') return;\nif (error) throw error;"), may(":8")),
        (call, format!("{rpc}if (error) return;\nawait prisma.note.create(m);"), may(":8")),
        // A condition that some failures meet: they return either way.
        (call, format!("{rpc}if (!error || known.has(error.code ?? '')) done(m);"), sent(":8")),
        (call, format!("{rpc}if (known.has(error?.code ?? '')) done(m);\nelse log(m);"), sent(":8")),
        (call, format!("{rpc}if (error ? known.has(error.code) : m.last) done(m);"), sent(":8")),
        (call, format!("{rpc}if (!error || known.has(error.code)) done(m);\nif (error) log(error);"), sent(":9")),
        // Or some of them throw.
        (call, format!("{rpc}if (!error || known.has(error.code)) done(m);\nelse throw error;"), may(":8")),
        (call, format!("{rpc}if (!error || known.has(error.code)) return;\nthrow error;"), may(":8")),
        (call, format!("{rpc}if (!error || known.has(error.code)) done(m);\nif (error) throw error;"), String::new()),
        (call, format!("{rpc}if (!known.has(error?.code)) throw error;"), may(":8")),
        (call, format!("{rpc}if (error?.code !== '23505') throw error;"), may(":8")),
        (call, format!("{rpc}if (error && error.code !== '23505') throw error;"), may(":8")),
        (call, format!("{rpc}if (!error) return;\nif (old) throw error;"), may(":8")),
        // The loop may stop for it.
        ("await sendOne(m); if (stopped) break;", format!("{rpc}if (error) {{ stopped = true; return; }}"), may(":8")),
        // The loop looks at what it gives.
        ("const { error } = await sendOne(m); if (error) break;", "return db.rpc('move_stock', m);".into(), String::new()),
        ("const { error } = await sendOne(m); if (error) continue; done(m);", "return db.rpc('move_stock', m);".into(), format!("{SENT} (:4)")),
        ("if (!(await sendOne(m))) break;", format!("{rpc}return !error;"), UNCLEAR.into()),
        (call, format!("{rpc}return !error;"), format!("{SENT}, as nothing checks its result")),
        // Not known what it does with the error.
        (call, format!("{rpc}check(error);"), UNCLEAR.into()),
    ];
    let dir = app("goes-on-through");
    for (i, (each, body, want)) in cases.iter().enumerate() {
        let file = format!("lib/moves{i}.ts");
        std::fs::write(dir.join(&file), format!("import {{ db }} from './db';\nexport async function sendAll(moves) {{\n  for (const m of moves) {{\n    {each}\n  }}\n}} async function sendOne(m) {{\n{body}\n}}\n")).unwrap();
        let t = text(&dir, &format!("{file}:sendAll"));
        let line = t.lines().find(|l| l.contains("  :4  sendOne: ")).unwrap_or_else(|| panic!("{each}\n{body}\n{t}"));
        assert_eq!(line.split_once("what was saved for earlier items stays").unwrap().1, want, "{each}\n{body}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The function that returns after the failure may be two calls away, in another file.
#[test]
fn a_loop_that_goes_on_through_another_file() {
    let dir = app("goes-on-far");
    std::fs::write(dir.join("lib/send.ts"), "import { db } from './db';\nexport async function post(m) {\n  const { error } = await db.rpc('move_stock', m);\n  if (error) return;\n  done(m);\n}\n").unwrap();
    std::fs::write(dir.join("lib/moves.ts"), "import { post } from './send';\nexport async function sendAll(moves) {\n  for (const m of moves) await sendOne(m);\n}\nasync function sendOne(m) {\n  await post(m);\n}\n").unwrap();
    let t = text(&dir, "lib/moves.ts:sendAll");
    assert!(t.contains("stays, and the later items are still sent (post returns after a failure, lib/send.ts:4)\n"), "{t}");
    let v = plan(&dir, &["lib/moves.ts:sendAll"]);
    assert_eq!(v["plan"][0]["saves"][0]["steps"][0]["goes_on"], json!({ "line": 4, "unchecked": false, "sure": true, "by": { "function": "post", "file": "lib/send.ts" } }));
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
    let returns = json!([{ "when": "v.closed_at is not null", "why": "unsaid", "file": "supabase/migrations/1.sql", "line": 7 }]);
    let v = plan(&dir, &["lib/pay.ts:pay"]);
    assert_eq!(v["plan"][0]["saves"][0]["steps"][0]["saves"][0]["returns_unsaved"], returns);
    // The function itself. What a trigger function returns is saved after it.
    let t = text(&dir, "supabase/migrations/1.sql");
    assert!(t.contains("    returns without saving when v.closed_at is not null (:7)\n"), "{t}");
    assert!(!t.contains("new.id is null"), "{t}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The ones that nothing explains come first, and the others are only counted.
#[test]
fn returns_that_need_a_look() {
    let dir = app("likely");
    std::fs::create_dir_all(dir.join("supabase/migrations")).unwrap();
    std::fs::write(
        dir.join("supabase/migrations/1.sql"),
        "create table orders (id text primary key, state text, closed_at timestamptz);
create function close_order(p_order text, p_lines text[]) returns jsonb language plpgsql as $$
declare v orders;
begin
  if p_lines is null then return null; end if;
  select * into v from orders where id = p_order;
  if not found then return jsonb_build_object('ok', false); end if;
  if v.closed_at is not null then return to_jsonb(v); end if;
  if v.state = 'held' then return to_jsonb(v); end if;
  update orders set closed_at = now() where id = p_order;
  return to_jsonb(v);
end $$;
create function hold_order(p_order text) returns text language plpgsql as $$
begin
  if p_order = 'x' then return 'no such order'; end if;
  update orders set state = 'held' where id = p_order;
  return p_order;
end $$;
",
    )
    .unwrap();
    std::fs::write(dir.join("lib/close.ts"), "import { db } from './db';\nexport const close = (o) => db.rpc('close_order', { p_order: o });\nexport const hold = (o) => db.rpc('hold_order', { p_order: o });\n").unwrap();
    let t = text(&dir, "supabase/migrations/1.sql");
    let want = "    returns without saving when v.state = 'held' (:9)\n    3 more returns without saving: 1 tells the caller, 1 done already, 1 given nothing (--all lists them)\n";
    assert!(t.contains(want), "{t}");
    let t = text(&dir, "lib/close.ts");
    assert!(t.contains("         returns without saving when v.state = 'held' (supabase/migrations/1.sql:9)\n         3 more returns without saving: 1 tells"), "{t}");
    assert!(t.contains("call hold_order   1 return without saving: tells the caller (--all lists it)\n"), "{t}");
    let v = plan(&dir, &["lib/close.ts:close"]);
    let why: Vec<&str> = v["plan"][0]["saves"][0]["steps"][0]["saves"][0]["returns_unsaved"].as_array().unwrap().iter().map(|r| r["why"].as_str().unwrap()).collect();
    assert_eq!(why, ["nothing_given", "told", "done_already", "unsaid"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An item that a loop leaves out because a read failed looks like one with nothing to do.
#[test]
fn an_item_that_is_skipped() {
    let dir = app("skips");
    std::fs::write(
        dir.join("lib/remind.ts"),
        "import { db } from './db';
export async function remind(orders) {
  for (const o of orders) {
    const { data: owner, error } = await db.from('owners').select('*').eq('id', o.owner).single();
    if (error || !owner) continue;
    const { data: sent } = await db
      .from('reminders').select('id').eq('order_id', o.id);
    if (!sent) continue;
    await db.from('reminders').insert({ order_id: o.id });
  }
}
export async function copy(orders) {
  for (const o of orders) {
    const { data, error } = await db
      .from('orders').insert(o).select().single();
    if (error) continue;
    await db.from('order_lines').insert({ order_id: data.id });
  }
}
export async function count(orders) {
  let n = 0;
  for (const o of orders) {
    const { error } = await db.from('owners').select('*').eq('id', o.owner);
    if (error) continue;
    n += 1;
  }
  await db.from('counts').insert({ n });
}
",
    )
    .unwrap();
    let t = text(&dir, "lib/remind.ts:remind");
    let want = "  Skips an item
    :5  left out without a word when the read at :4 fails, as if there were nothing to do
    :8  left out without a word when :6 gives nothing, also when that read failed: nothing looks at its error
";
    assert!(t.contains(want), "{t}");
    let v = plan(&dir, &["lib/remind.ts:remind", "lib/remind.ts:copy", "lib/remind.ts:count"]);
    let of = |name: &str| v["plan"].as_array().unwrap().iter().find(|p| p["id"].as_str().unwrap().ends_with(name)).unwrap()["skips"].clone();
    assert_eq!(of("remind"), json!([{ "function": null, "line": 5, "read_at": 4, "error_seen": true }, { "function": null, "line": 8, "read_at": 6, "error_seen": false }]));
    // A save that failed is another matter, and `count` saves nothing for an item.
    assert_eq!((of("copy"), of("count")), (json!([]), json!([])));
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

/// Pages that are kept only when all of them are there. One that keeps each page, itself or through a function, is fine.
#[test]
fn a_download_that_starts_over() {
    let dir = app("pages");
    let load = |name: &str, first: &str, each: &str| format!("export async function {name}() {{\n  const all = [];\n  let from = 0;\n  while (true) {{\n    const {{ data, error }} = await {first}.range(from, from + 999);\n    if (error) throw error;\n    all.push(...data);{each}\n    if (data.length < 1000) break;\n    from += 1000;\n  }}\n  useOrders.setState({{ all }});\n}}\n");
    let query = "db.from('orders').select('*')";
    std::fs::write(dir.join("lib/keep.ts"), "import { db } from './db';\nexport const nextOrders = async (from) => {\n  const { data } = await db.from('orders').select('*').range(from, from + 9);\n  await db.from('copies').insert(data);\n  return data;\n};\n").unwrap();
    let through = "export async function throughHelper() {\n  const all = [];\n  let from = 0;\n  while (from < 100) {\n    const rows = await nextOrders(from);\n    all.push(...rows);\n    from += 10;\n  }\n  return all;\n}\n";
    std::fs::write(dir.join("lib/load.ts"), format!("import {{ db }} from './db';\nimport {{ nextOrders }} from './keep';\n{}{}{through}", load("loadOrders", query, ""), load("keepOrders", query, " await keep(from);"))).unwrap();
    let t = text(&dir, "lib/load.ts:loadOrders");
    assert!(t.contains("  Loads page by page\n    :6  nothing is kept until :13, so a failure on a later page starts again from the first\n"), "{t}");
    let v = plan(&dir, &["lib/load.ts"]);
    let of = |i: usize| (v["plan"][i]["id"].as_str().unwrap(), v["plan"][i]["downloads"].clone());
    assert_eq!(of(0), ("lib/load.ts:loadOrders", json!([{ "function": null, "line": 6, "kept_at": 13 }])));
    assert_eq!((of(1), of(2)), (("lib/load.ts:keepOrders", json!([])), ("lib/load.ts:throughHelper", json!([]))));
    let doc = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/json.md")).unwrap();
    assert!(doc.contains("`downloads[]`") && doc.contains("`kept_at`"));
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
