//! `--data FIELD` for a field of `[[private]]`: where it leaves the device.

mod common;
use common::run_in;
use serde_json::Value;

fn app(tag: &str, toml: &str, files: &[(&str, &str)], args: &[&str]) -> (Value, i32) {
    let dir = std::env::temp_dir().join(format!("waterline-private-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let base = [
        ("package.json", r#"{"dependencies":{"expo-router":"*"}}"#),
        ("lib/db.ts", "export const db = createClient('u', 'k');\n"),
        ("app/index.tsx", "export default function Page() { return <Text>hello</Text>; }\n"),
        ("waterline.toml", toml),
    ];
    for (f, t) in base.iter().chain(files) {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    let out = run_in(&dir, args);
    std::fs::remove_dir_all(&dir).unwrap();
    out
}

const ONE: &str = "[[private]]\nfields = [\"giftNote\"]\n";

/// What leaves from `body`, as `kind to under`.
fn leaves(tag: &str, body: &str) -> Vec<String> {
    let code = format!("import {{ db }} from './db';\nimport * as Sentry from '@sentry/react-native';\nimport {{ track }} from '@segment/analytics-react-native';\nexport async function send(order, user) {{\n{body}\n}}\n");
    let (v, _) = app(tag, ONE, &[("lib/orders.ts", &code)], &["--data", "giftNote"]);
    let list = v["private"][0]["leaves"].as_array().unwrap_or_else(|| panic!("{tag}: {v}"));
    list.iter()
        .map(|l| {
            assert_eq!(l["id"], "lib/orders.ts:send", "{tag}");
            let under: Vec<&str> = l["under"].as_array().unwrap().iter().map(|u| u.as_str().unwrap()).collect();
            format!("{} {} {}", l["kind"].as_str().unwrap(), l["to"].as_str().unwrap(), under.join(",")).trim_end().to_string()
        })
        .collect()
}

#[test]
fn each_way_out() {
    for (tag, body, want) in [
        ("log", "console.log('sent', order.giftNote);", "log console.log"),
        ("text", "console.warn(`note: ${order.giftNote.trim()}`);", "log console.warn"),
        ("report", "Sentry.captureException(new Error('x'), { extra: { giftNote: order.giftNote } });", "error report Sentry.captureException extra"),
        ("event", "track('sent', { note: order.giftNote });", "event track note"),
        ("fetch", "await fetch(`/api/orders/${order.id}`, { method: 'POST', body: JSON.stringify({ giftNote: order.giftNote }) });", "request /api/orders/… giftNote"),
        ("address", "await fetch(`/api/find?note=${order.giftNote}`);", "request /api/find?note=…"),
        ("insert", "await db.from('orders').insert({ id: order.id, gift_note: order.giftNote });", "database orders gift_note"),
        ("state", "await db.from('orders').upsert({ id: order.id, state: { note: order.giftNote } });", "database orders state"),
        ("rpc", "await db.rpc('send_order', { p_note: order.giftNote });", "database send_order p_note"),
        ("sql", "await sql`insert into orders (note) values (${order.giftNote})`;", "database orders"),
        ("names", "const { giftNote: n } = order; const row = { id: 1 }; row.note = n; await db.from('orders').insert(row);", "database orders note"),
        ("list", "const rows = []; for (const o of user.orders) rows.push({ note: o.giftNote }); await db.from('orders').insert(rows);", "database orders note"),
        ("map", "await db.from('orders').insert(user.orders.map((o) => { return { note: o.giftNote }; }));", "database orders note"),
        ("made", "console.log(short(order.giftNote));", "log console.log"),
        ("form", "const f = new FormData(); f.append('giftNote', order.giftNote); await fetch('/api/x', { method: 'POST', body: f });", "request /api/x giftNote"),
    ] {
        assert_eq!(leaves(tag, body), [want], "{body}");
    }
}

#[test]
fn what_stays_quiet() {
    for (tag, body) in [
        ("other", "console.log(order.id);"),
        ("whether", "console.log({ giftNote: !!order.giftNote });"),
        ("choice", "console.log(order.giftNote ? 'with' : 'without', order.giftNote && 1);"),
        ("length", "console.log(order.giftNote.length);"),
        ("fixed", "console.log({ giftNote: 'hidden' });"),
        ("rest", "const { giftNote, ...rest } = { giftNote: order.giftNote, id: 1 }; await db.from('orders').insert(rest);"),
        ("omit", "await db.from('orders').insert(omit({ id: 1, giftNote: order.giftNote }, ['giftNote']));"),
        ("deleted", "const row = { id: 1, giftNote: order.giftNote }; delete row.giftNote; await db.from('orders').insert(row);"),
        ("emptied", "const row = { id: 1, giftNote: order.giftNote }; row.giftNote = null; await db.from('orders').insert(row);"),
        ("later", "await db.from('orders').insert({ ...{ giftNote: order.giftNote }, giftNote: undefined });"),
        ("hidden", "console.log(hashText(order.giftNote));"),
        ("answer", "const res = await check(order.giftNote); console.log(res);"),
        ("device", "await AsyncStorage.setItem('note', order.giftNote);"),
        ("where", "await prisma.order.update({ where: { giftNote: order.giftNote }, data: { seen: true } });"),
    ] {
        assert_eq!(leaves(tag, body), [""; 0], "{body}");
    }
}

#[test]
fn a_key_taken_out_in_one_case_may_still_be_there() {
    // What takes it out in some cases is told with it.
    assert_eq!(leaves("some", "const row = { giftNote: order.giftNote }; if (user.on) { delete row.giftNote; } await db.from('orders').insert(row);"), ["database orders giftNote"]);
}

#[test]
fn places_it_may_and_must_not_go() {
    let toml = "[[private]]\nfields = [\"gift_note\"]\nnever = [\"db:orders.state\", \"logs\"]\nallowed = [\"db:my_notes\", \"db:orders.own\"]\n[wrappers]\nevents = [\"lib/events.ts:tell\"]\nrequests = [\"bridge.post\"]\n";
    let code = "import { tell } from './events';
import { tell as other } from './others';
export async function send(order) {
  console.log(order.giftNote);
  await db.from('my_notes').insert({ text: order.giftNote });
  await db.from('orders').insert({ own: order.giftNote });
  await db.from('orders').insert({ own: order.giftNote, state: order.giftNote });
  tell('sent', order.giftNote);
  other('sent', order.giftNote);
  bridge.post(order.giftNote);
}
";
    let files = [("lib/orders.ts", code), ("lib/events.ts", "export const tell = (name, more) => native.tell(name, more);\n"), ("lib/others.ts", "export const tell = (a, b) => b;\n")];
    let (v, _) = app("places", toml, &files, &["--data", "giftNote"]);
    let got: Vec<String> = v["private"][0]["leaves"].as_array().unwrap().iter().map(|l| format!("{} {} {}", l["line"], l["kind"].as_str().unwrap(), l["may"].as_str().unwrap())).collect();
    assert_eq!(got, ["7 database never", "4 log never", "10 request unsaid", "8 event unsaid", "5 database allowed", "6 database allowed"]);
    let (v, _) = app("places-list", toml, &files, &["--data"]);
    assert_eq!(v["private"], serde_json::json!([{ "field": "gift_note", "leaves": 6, "never": 2, "also_named": 0 }]));
}

#[test]
fn the_doctor_names_slips() {
    let toml = "[[private]]\nfields = [\"giftNote\", \"nickname\"]\nnever = [\"orders\", \"logs\"]\n[wrappers]\nevents = [\"lib/orders.ts:track\", \"lib/orders.ts:send\"]\n";
    let (v, _) = app("doctor", toml, &[("lib/orders.ts", "export const send = (o) => o.giftNote;\n")], &["--doctor"]);
    let said: Vec<&str> = v["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).filter(|w| w.starts_with("private") || w.starts_with("wrappers")).collect();
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(said[0].contains("\"orders\"") && said[1].contains("lib/orders.ts:track") && said[2].contains("nickname"), "{said:?}");
}

const TYPES: &str = "export interface Line { id: string; note?: string }
export interface Order { id: string; giftNote?: string; lines: Line[] }
";
const ORDERS: &str = "import { db } from './db';
import type { Order } from './types';
import { useOrders } from './store';
export function withoutGiftNote(o: Order) { const { giftNote, ...rest } = o; return rest; }
export const orderPayload = (o: Order) => ({ id: o.id, state: o });
export async function openOrder(o: Order) { await db.from('orders').insert(orderPayload(withoutGiftNote(o))); }
export async function changeOrder(o: Order) { await db.from('orders').update(orderPayload(withoutGiftNote(o))).eq('id', o.id); }
export async function sendWaiting() {
  for (const o of useOrders.getState().waiting) await db.from('orders').upsert(orderPayload(o));
}
";
const STORE: &str = "import { create } from 'zustand';
import type { Order } from './types';
interface State { waiting: Order[]; add: (o: Order) => void }
export const useOrders = create<State>()((set) => ({ waiting: [], add: (o) => set((s) => ({ waiting: [...s.waiting, o] })) }));
";

/// `LEAVES by through` and `OUT by`, for the shop with `orders` as its lib/orders.ts.
fn shop(tag: &str, toml: &str, field: &str, orders: &str) -> Vec<String> {
    let (v, _) = app(tag, toml, &[("lib/types.ts", TYPES), ("lib/store.ts", STORE), ("lib/orders.ts", orders)], &["--data", field]);
    let f = &v["private"][0];
    let name = |v: &Value| v.as_str().unwrap().rsplit(':').next().unwrap().to_string();
    let all = |v: &Value| v.as_array().unwrap().iter().map(name).collect::<Vec<_>>().join(",");
    let leaves = f["leaves"].as_array().unwrap_or_else(|| panic!("{tag}: {v}")).iter().map(|l| {
        let (some, part) = (all(&l["sometimes_taken_out_by"]), all(&l["partly_taken_out_by"]));
        let some = if part.is_empty() { some } else { format!("partly {part}") };
        format!("{} {}{}{}", name(&l["id"]), l["to"].as_str().unwrap(), l["through"].as_array().unwrap().iter().map(|t| format!(" > {}", name(t))).collect::<String>(), if some.is_empty() { some } else { format!(" but {some}") })
    });
    leaves.chain(f["taken_out"].as_array().unwrap().iter().map(|c| format!("{} without, by {}", name(&c["id"]), all(&c["taken_out_by"])))).collect()
}

#[test]
fn a_whole_object_is_followed_by_its_type() {
    assert_eq!(shop("whole", ONE, "giftNote", ORDERS), ["sendWaiting orders", "changeOrder without, by withoutGiftNote", "openOrder without, by withoutGiftNote"]);
}

#[test]
fn a_shared_sender_is_told_by_who_calls_it() {
    let head = "import { db } from './db';\nimport type { Order } from './types';\nconst strip = (o: Order) => { const { giftNote, ...rest } = o; return rest; };\nasync function post(o: Order) { await db.from('orders').insert(o); }\n";
    for (tag, rest, want) in [
        ("mixed", "export const a = (o: Order) => post(strip(o));\nexport const b = (o: Order) => post(o);", vec!["b orders > post", "a without, by strip"]),
        ("all", "export const a = (o: Order) => post(o);\nexport const b = (o: Order) => post(o);", vec!["post orders"]),
        ("none", "export const a = (o: Order) => post(strip(o));", vec!["a without, by strip"]),
        // It sends only other fields.
        ("fields", "export const a = (o: Order) => post({ id: o.id, lines: [] });\nexport const b = (o: Order) => post(strip(o));", vec!["b without, by strip"]),
        ("friend", "export const a = (o: Order, friend: boolean) => post(friend ? strip(o) : o);", vec!["a orders > post but strip"]),
        ("list", "export const a = (l: Order[]) => l.map(strip).forEach((o) => post(o));", vec!["a without, by strip"]),
        ("far", "const mid = (x: unknown) => post(x as any);\nexport const a = (o: Order) => mid(o);\nexport const b = (o: Order) => mid(strip(o));", vec!["a orders > mid > post", "b without, by strip"]),
    ] {
        assert_eq!(shop(tag, ONE, "giftNote", &format!("{head}{rest}\n")), want, "{rest}");
    }
}

#[test]
fn the_sender_takes_it_out_itself() {
    let orders = ORDERS.replace("state: o }", "state: withoutGiftNote(o) }").replace("(withoutGiftNote(o))", "(o)");
    assert_eq!(shop("itself", ONE, "giftNote", &orders), ["changeOrder without, by withoutGiftNote", "openOrder without, by withoutGiftNote", "sendWaiting without, by withoutGiftNote"]);
}

#[test]
fn a_field_of_one_type_and_a_table() {
    let toml = "[[private]]\nfields = [\"Order.lines.note\", \"db:allergies\"]\n";
    let code = "import { db } from './db';
import type { Line, Order } from './types';
export async function one(o: Order) { await db.from('orders').insert({ lines: o.lines }); }
export async function two(line: Line) { console.log(line.note); }
export async function three(user: { note: string }) { console.log(user.note); }
export async function four(o: Order) { console.log(o.lines.map((l) => l.id)); }
export async function five() { const { data, error } = await db.from('allergies').select('*').eq('on', true); if (error) console.error(error); console.log(data); }
export async function six(o: Order) { await db.from('orders').insert({ lines: o.lines.map(({ note, ...l }) => l) }); }
";
    assert_eq!(shop("type", toml, "Order.lines.note", code), ["one orders", "two console.log", "six without, by six"]);
    assert_eq!(shop("table", toml, "db:allergies", code), ["five console.log"]);
}

#[test]
fn a_function_that_the_config_names_takes_it_out() {
    let code = "import { db } from './db';
import { clean } from 'cleaner';
import type { Order } from './types';
export async function one(o: Order) { await db.from('orders').insert(clean(o)); }
export async function two(o: Order) { await db.from('orders').insert(o); }
";
    let toml = format!("{ONE}removed_by = [\"clean\"]\n");
    assert_eq!(shop("named", &toml, "giftNote", code), ["two orders", "one without, by one"]);
}

#[test]
fn what_stands_around_a_send_changes_nothing() {
    let code = "import { db } from './db';
import { traceCall, recordFailure } from './report';
import type { Order } from './types';
const sb = () => db;
const strip = (o: Order) => { const { giftNote, ...rest } = o; return rest; };
export async function watched(o: Order) { await traceCall('open', db.from('orders').insert(o)); }
export async function short(o: Order) { await sb().from('orders').insert(strip(o)); }
export async function details(o: Order) { try { await short(o); } catch (e) { recordFailure(e, { order: o }); } }
export async function some(o: Order, friend: boolean) { const row = { ...o }; if (friend) delete row.giftNote; await db.from('orders').insert(row); }
export async function wiped(o: Order) { await db.from('orders').insert({ ...o, giftNote: undefined }); }
";
    let toml = format!("{ONE}[wrappers]\nrequests = [\"traceCall\"]\nerror_reports = [\"recordFailure\"]\n");
    assert_eq!(shop("around", &toml, "giftNote", code), ["some orders but some", "watched orders", "details recordFailure", "short without, by strip", "wiped without, by wiped"]);
}

#[test]
fn the_plan_names_the_send_that_skips_the_step() {
    let files = [("lib/types.ts", TYPES), ("lib/store.ts", STORE), ("lib/orders.ts", ORDERS)];
    let plan = |tag: &str, toml: &str, target: &str| app(tag, toml, &files, &["--test-plan", target]).0["private"].clone();
    let v = plan("plan", ONE, "lib/orders.ts:sendWaiting");
    assert_eq!(v["skips"][0]["leaves"][0]["id"], "lib/orders.ts:sendWaiting", "{v}");
    assert_eq!(v["skips"][0]["leaves"][0]["under"], serde_json::json!(["state"]), "{v}");
    assert_eq!(v["skips"][0]["taken_out"].as_array().unwrap().len(), 2, "{v}");
    // The step itself changed.
    assert_eq!(plan("plan-step", ONE, "lib/orders.ts:withoutGiftNote")["skips"].as_array().unwrap().len(), 1);
    // Nothing to do with it, or allowed there.
    assert_eq!(plan("plan-db", ONE, "app/index.tsx"), serde_json::json!({ "skips": [], "never": [], "unasked": [] }));
    assert_eq!(plan("plan-allowed", &format!("{ONE}allowed = [\"db:orders\"]\n"), "lib/orders.ts:sendWaiting"), serde_json::json!({ "skips": [], "never": [], "unasked": [] }));
}

#[test]
fn the_plan_names_a_place_where_it_must_not_go() {
    let code = "import type { Order } from './types';\nexport function tell(o: Order) { console.log(o); }\nexport function other(o: Order) { console.warn(o.id); }\n";
    let toml = format!("{ONE}never = [\"logs\"]\n");
    let plan = |tag: &str, target: &str| app(tag, &toml, &[("lib/types.ts", TYPES), ("lib/tell.ts", code)], &["--test-plan", target]).0["private"]["never"].clone();
    let v = plan("never", "lib/tell.ts:tell");
    assert_eq!((v[0]["to"].as_str(), v[0]["field"].as_str(), v[0]["named"].as_bool()), (Some("console.log"), Some("giftNote"), Some(false)), "{v}");
    assert_eq!(plan("never-other", "lib/tell.ts:other"), serde_json::json!([]));
}

const AGREED: &str = "export const useAgreed = () => useSetting('agreed');
export async function ensureAgreed(): Promise<boolean> { return ask(); }
declare function ask(): boolean; declare function useSetting(k: string): boolean;
";

/// `name to`, and what the config's checks say: `asked`, or where the ways without one begin.
fn asked(tag: &str, code: &str, more: &[(&str, &str)]) -> Vec<String> {
    let toml = format!("{ONE}asked_by = [\"lib/agreed.ts:useAgreed\", \"lib/agreed.ts:ensureAgreed\"]\n");
    let code = format!("import {{ db }} from './db';\nimport {{ useAgreed, ensureAgreed }} from './agreed';\nimport type {{ Order }} from './types';\nexport async function save(o: Order) {{ await db.from('orders').insert({{ note: o.giftNote }}); }}\n{code}\n");
    let files: Vec<(&str, &str)> = [("lib/types.ts", TYPES), ("lib/agreed.ts", AGREED), ("lib/orders.tsx", code.as_str())].into_iter().chain(more.iter().copied()).collect();
    let (v, _) = app(tag, &toml, &files, &["--data", "giftNote"]);
    let name = |v: &Value| v.as_str().unwrap().rsplit(':').next().unwrap().to_string();
    let leaves = v["private"][0]["leaves"].as_array().unwrap();
    leaves.iter().map(|l| if l["asked"] == true { format!("{} asked", name(&l["id"])) } else { format!("{} not from {}", name(&l["id"]), l["unasked_from"].as_array().unwrap().iter().map(name).collect::<Vec<_>>().join(",")) }).collect()
}

#[test]
fn a_check_before_the_send_counts() {
    let send = "await db.from('orders').insert({ note: o.giftNote });";
    for (i, (body, yes)) in [
        ("if (!(await ensureAgreed())) return; SEND", true),
        ("const ok = await ensureAgreed(); if (!ok) { toast(); return; } SEND", true),
        ("const ok = await ensureAgreed(); const can = ok && online; if (can) { SEND }", true),
        ("await ensureAgreed(); SEND", true),
        ("ensureAgreed().then(async (ok) => { if (ok) { SEND } });", true),
        ("const ok = await ensureAgreed(); await db.from('orders').insert({ note: ok ? o.giftNote : null });", true),
        ("const ok = await ensureAgreed(); const row: any = { id: o.id }; if (ok) row.note = o.giftNote; await db.from('orders').insert(row);", true),
        ("SEND", false),
        ("SEND if (!(await ensureAgreed())) return;", false),
        ("const ok = await ensureAgreed(); SEND", false),
        ("const ok = await ensureAgreed(); if (!ok) toast(); SEND", false),
        ("if (o.id) { if (!(await ensureAgreed())) return; } SEND", false),
        ("const ensureAgreed = () => true; if (!ensureAgreed()) return; SEND", false),
    ].into_iter().enumerate()
    {
        let code = format!("export async function one(o: Order, online: boolean) {{ {} }}", body.replace("SEND", send));
        let want = if yes { "one asked" } else { "one not from one" };
        assert_eq!(asked(&format!("ask{i}"), &code, &[]), [want, "save not from save"], "{body}");
    }
}

#[test]
fn a_check_may_be_asked_by_what_leads_there() {
    for (tag, code, want) in [
        ("all", "export async function one(o: Order) { if (await ensureAgreed()) await save(o); }", "save asked"),
        ("some", "export async function one(o: Order) { if (await ensureAgreed()) await save(o); }\nexport async function two(o: Order) { await save(o); }", "save not from two"),
        ("far", "const mid = (o: Order) => save(o);\nexport async function one(o: Order) { if (!(await ensureAgreed())) return; await mid(o); }", "save asked"),
        ("screen", "export function Note({ o }: { o: Order }) { const ok = useAgreed(); if (!ok) return null; return <Button onPress={() => save(o)} />; }", "save asked"),
        ("button", "export function Note({ o }: { o: Order }) { const ok = useAgreed(); return <Button disabled={!ok} onPress={() => save(o)} />; }", "save asked"),
        ("drawn", "function Form({ o }: { o: Order }) { const press = () => save(o); return <Button onPress={press} />; }\nexport function Note({ o }: { o: Order }) { const ok = useAgreed(); return ok ? <Form o={o} /> : null; }", "save asked"),
        ("unused", "export function Note({ o }: { o: Order }) { const ok = useAgreed(); return <Button label={ok} onPress={() => save(o)} />; }", "save not from Note"),
        ("list", "const route = async (o: Order) => { await each(o, save); };\nexport { route as GET, route as POST };", "save not from route"),
        ("again", "export async function one(o: Order) { await save(o); await one(o); }", "save not from one"),
    ] {
        assert_eq!(asked(&format!("way-{tag}"), code, &[]), [want], "{code}");
    }
}

#[test]
fn the_plan_says_when_nothing_asks_first() {
    let toml = format!("{ONE}asked_by = [\"ensureAgreed\"]\n");
    let code = "import { db } from './db';\nimport { ensureAgreed } from './agreed';\nimport type { Order } from './types';\nexport async function save(o: Order) { await db.from('orders').insert(o); }\nexport async function asks(o: Order) { if (await ensureAgreed()) await db.from('orders').insert(o); }\n";
    let plan = |tag: &str, target: &str| app(tag, &toml, &[("lib/types.ts", TYPES), ("lib/agreed.ts", AGREED), ("lib/orders.ts", code)], &["--test-plan", target]).0["private"]["unasked"].clone();
    let v = plan("unasked", "lib/orders.ts:save");
    assert_eq!((v[0]["id"].as_str(), v[0]["field"].as_str(), v.as_array().unwrap().len()), (Some("lib/orders.ts:save"), Some("giftNote"), 1), "{v}");
    assert_eq!(plan("unasked-not", "lib/orders.ts:asks"), serde_json::json!([]));
}

#[test]
fn where_the_trail_stops_is_told() {
    let head = "import { db } from './db';\nimport type { Order } from './types';\n// giftNote\nexport const orderPayload = (o: Order) => ({ id: o.id, gift_note: o.giftNote ?? null });\n";
    let run = |tag: &str, rest: &str| {
        let code = format!("{head}{rest}\n");
        let (v, _) = app(&format!("trail-{tag}"), ONE, &[("lib/types.ts", TYPES), ("lib/orders.ts", &code)], &["--data", "giftNote"]);
        let f = v["private"][0].clone();
        let named = f["also_named"].as_array().unwrap().iter().map(|t| {
            let by: Vec<&str> = t["used_by"].as_array().unwrap().iter().map(|u| u.as_str().unwrap().rsplit(':').next().unwrap()).collect();
            format!("{}:{} by {}", t["id"].as_str().unwrap().rsplit(':').next().unwrap(), t["line"], by.join(","))
        });
        (f["leaves"].as_array().unwrap().len(), named.collect::<Vec<_>>())
    };
    let save = "export const saveOrder = (o: Order) => db.from('orders').upsert(orderPayload(o));";
    let queue = "export const queueOrder = (o: Order) => enqueue(orderPayload(o));";
    assert_eq!(run("sent", save), (1, vec![]));
    assert_eq!(run("queue", queue), (0, vec!["orderPayload:4 by queueOrder".to_string()]));
    assert_eq!(run("both", &format!("{save}\n{queue}")), (1, vec!["orderPayload:4 by queueOrder".to_string()]));
    let class = "export class Orders { row(o: Order) { return { n: o.giftNote }; } async save(o: Order) { await db.from('orders').upsert(this.row(o)); } }";
    assert_eq!(run("class", class), (1, vec!["orderPayload:4 by ".to_string()]));
}

/// Each of them calls others, so what one gives back rests on all of them.
#[test]
fn functions_that_call_each_other_are_followed_once() {
    let mut code = String::from("import { db } from './db';\nimport type { Order } from './types';\n");
    for i in 0..40 {
        let (a, b, c) = ((i * 7 + 3) % 40, (i * 11 + 5) % 40, (i * 13 + 1) % 40);
        code += &format!("export function f{i}(o: Order): Order {{ if (!o.id) return o; if (o.lines) return f{a}({{ ...o, id: 'x' }}); const p = f{b}(o); return {{ ...p, lines: f{c}(p).lines }}; }}\n");
    }
    code += "export const save = (o: Order) => db.from('orders').upsert(f0(o));\n";
    assert_eq!(shop("each-other", ONE, "giftNote", &code), ["save orders"]);
}

/// Every function of a layer is called by every one of the next.
#[test]
fn a_helper_with_many_ways_in_ends() {
    let mut code = String::from("import { db } from './db';\nimport type { Order } from './types';\nconst post = (o: unknown) => db.from('orders').upsert(o as any);\n");
    for layer in 0..5 {
        for i in 0..20 {
            let calls: String = if layer == 0 { "post(o);".into() } else { (0..20).map(|j| format!("c{}_{j}(o); ", layer - 1)).collect() };
            code += &format!("export const c{layer}_{i} = (o: Order) => {{ {calls} }};\n");
        }
    }
    let found = shop("ways-in", ONE, "giftNote", &code);
    assert_eq!((found.len(), found[0].as_str()), (20, "c0_0 orders > post"));
}

#[test]
fn ids_from_a_store_do_not_carry_the_field() {
    let code = "import { db } from './db';
import { useShallow } from 'zustand/react/shallow';
import { useOrders } from './store';
const all = (s: any) => s.waiting;
async function load(id: string) { await fetch(`/api/past/${id}`, { method: 'POST', body: JSON.stringify({ id }) }); }
export function useIds() { const ids = useOrders(useShallow((s) => all(s).map((o) => o.id))); for (const id of ids) void load(id); }
export function useLast() { const last = useOrders((s) => s.waiting); load(last as any); }
export function useAll() { const list = useOrders(useShallow((s) => s.waiting)); void db.from('orders').insert(list); }
";
    assert_eq!(shop("ids", ONE, "giftNote", code), ["useAll orders"]);
}

/// `load()` is not known here, and neither is what it gives back.
#[test]
fn it_is_gone_only_when_no_part_may_have_it() {
    let code = "import { db } from './db';
import type { Order } from './types';
export function bare(o) { const { giftNote: _g, ...rest } = o; return rest; }
export async function a(friend: boolean) { const o = await load(); await db.from('orders').insert(friend ? bare(o) : o); }
export async function b() { const o = await load(); await db.from('orders').insert({ ...o, lines: o.lines.map(({ giftNote: _g, ...l }) => l) }); }
export async function c(q: { snapshot: Order; body: any }) { const { snapshot: _s, ...rest } = q; await db.from('orders').insert(rest); }
export async function d(f: boolean) { const o = await load(); let r = o; if (f) r = bare(o); await db.from('orders').insert(r); }
export async function e() { await db.from('orders').insert({ state: await load(), old: bare(await load()) }); }
export async function f(friend: boolean) { const m = merge(); await db.from('orders').insert(friend ? bare(m) : m); }
export async function g(o) { const m = merge(o); const { id, ...rest } = m; await db.from('orders').insert(o.friend ? bare(rest) : rest); }
export async function v() { const o = await load(); await db.from('orders').insert({ id: o.id, at: new Date().toISOString(), key: uuid(), state: bare(o) }); }
export async function w(q: { snapshot: Order; id: string }) { const { snapshot: _s, ...rest } = q; await db.from('orders').insert(rest); }
export async function x() { const o = await load(); await fetch(url(), { method: 'POST', body: JSON.stringify(bare(o)) }); }
export async function y(l: Order[]) { await db.from('orders').insert(l.map((o) => ({ ...bare(o), n: l.length }))); }
";
    let want = ["x fetch but partly bare", "a orders but bare", "b orders but partly b", "c orders but partly c", "d orders but partly bare", "e orders but partly bare", "f orders but bare", "g orders but bare", "v orders but partly bare", "w without, by w", "y without, by bare"];
    assert_eq!(shop("gone", ONE, "giftNote", code), want);
}

/// No send always takes it out, and one runs no such step at all.
#[test]
fn the_plan_counts_a_step_that_runs_in_some_cases() {
    let code = "import { db } from './db';
import type { Order } from './types';
export function bare(o) { const { giftNote: _g, ...rest } = o; return rest; }
export async function one(friend: boolean) { const m = merge(); await db.from('orders').insert(friend ? bare(m) : m); }
export async function two(q: { snapshot: Order; body: any }) { const { snapshot: _s, ...rest } = q; await db.from('orders').insert(rest); }
";
    let v = app("plan-some", ONE, &[("lib/types.ts", TYPES), ("lib/orders.ts", code)], &["--test-plan", "lib/orders.ts:two"]).0["private"]["skips"][0].clone();
    assert_eq!((v["leaves"][0]["id"].as_str(), v["sometimes_taken_out"][0]["id"].as_str()), (Some("lib/orders.ts:two"), Some("lib/orders.ts:one")), "{v}");
}

const DEEP: &str = "export interface Part { id: string; giftNote?: string }
export interface Line { id: string; parts: Part[] }
export interface Order { id: string; kind: Kind; lines: Line[]; tags: Tree }
export enum Kind { Gift, Plain }
export type Tree = string | { below: Tree[] };
export interface Saved extends Order { title: string }
export interface Again extends Omit<Saved, 'title'> { more: string }
export interface Far { a: { b: { c: { d: { e: { f: { g: { giftNote: string } } } } } } } }
export interface Flat { id: string; giftNote?: string; tags: Tree; kind: Kind }
export interface Open extends Flat { extra: Record<string, string> }
";
const BARE: &str = "import { db } from './db';
import { v4 as uuid } from 'uuid';
import type { Order, Saved, Again, Far, Flat, Open } from './types';
export const bare = (o: Order) => ({ ...o, lines: o.lines.map((l) => ({ ...l, parts: l.parts.map(({ giftNote: _g, ...p }) => p) })) });
export function flat(o: Flat) { const { giftNote: _g, ...rest } = o; return rest; }
";

fn deep(tag: &str, code: &str, args: &[&str]) -> Value {
    app(tag, ONE, &[("lib/types.ts", DEEP), ("lib/orders.ts", &format!("{BARE}{code}"))], args).0["private"].clone()
}

/// The names that leave, and those that take it out first.
fn sides(v: &Value) -> (Vec<String>, Vec<String>) {
    let names = |v: &Value| {
        let mut l: Vec<String> = v.as_array().unwrap().iter().map(|l| l["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string()).collect();
        l.sort();
        l
    };
    (names(&v[0]["leaves"]), names(&v[0]["taken_out"]))
}

/// A value that comes in from anywhere else, in any of these ways, is not known.
#[test]
fn what_is_not_read_is_never_called_gone() {
    let head = "export function pick(local, remote) { const out = {}; for (const k of Object.keys(remote)) out[k] = remote[k] ?? local[k]; return out; }
function join(local, remote) { return { order: { ...pick(local, remote), n: 1 } }; }
const keep = (o) => o;
const both = (o: Flat, friend: boolean) => { const f = friend ? flat : keep; return f(o); };
function fill(row) { row.giftNote = latest(); }
declare function latest(): any;
function* all(o: Flat) { yield o; }
const cache = {};
";
    for (i, body) in [
        "const { data } = await db.from('orders').select('*'); SEND(join(flat(o), data).order);",
        "SEND({ ...flat(o), more: latest() });",
        "const row = flat(o); fill(row); SEND(row); done(row);",
        "const row: any = { ...o }; delete row.giftNote; row.giftNote = latest(); SEND(row);",
        "const row: any = { ...flat(o), state: {} }; row.state.x = latest(); SEND(row);",
        "const row: any = { ...flat(o), list: [] }; row.list.push(latest()); SEND(row);",
        "const row: any = flat(o); Object.assign(row, latest()); SEND(row);",
        "SEND(both(o, true));",
        "SEND({ ...flat(o), more: [...all(latest())] });",
        "SEND({ ...flat(o), more: cache });",
        "SEND({ ...flat(o), get more() { return latest(); } });",
        "const [more, setMore] = useState(null); SEND({ ...flat(o), more });",
        "SEND({ ...flat(o), more: index.search('x') });",
        "SEND({ ...flat(o), more: await load().catch(() => null) });",
        "SEND({ ...flat(o), more: new Order(1) });",
        "SEND({ ...flat(o), more: `${latest()}` });",
        "SEND([1].reduce((to, n) => ({ ...to, n }), flat(o)));",
        "const { more = latest() } = { more: 1 }; SEND({ ...flat(o), more });",
        "const rest = [latest(), 1]; SEND(keep(...rest, flat(o)));",
        "SEND({ ...flat(o), more: await import(latest()) });",
    ].into_iter().enumerate()
    {
        let code = format!("{head}export async function send(o: Flat) {{ {} }}\n", body.replace("SEND", "await db.from('b').insert"));
        let v = deep(&format!("unread{i}"), &code, &["--data", "giftNote"]);
        assert_eq!(sides(&v), (vec!["send".to_string()], vec![]), "{body} {v}");
    }
}

/// Times, ids, places in a list and settings are no reason to doubt.
#[test]
fn what_is_read_to_its_end_is_called_gone() {
    let code = "const TABLE = 'b';
const API = `${process.env.API_URL}/orders`;
export async function one(o: Flat) { await db.from(TABLE).insert({ ...flat(o), id: uuid(), at: new Date().toISOString(), n: Math.random(), on: Date.now() }); }
export async function two(l: Flat[]) { await db.from(TABLE).insert(l.map((o, i) => ({ ...flat(o), i }))); }
export async function three(o: Flat, kind: string) { await fetch(`${API}/${kind}/${o.id}`, { method: 'POST', body: JSON.stringify(flat(o)) }); }
export async function four(o: Flat, friend: boolean) { const row = friend ? flat(o) : { id: o.id }; await db.from(TABLE).upsert(row, { onConflict: 'id' }); }
export async function five(l: Flat[]) { for (let i = 0; i < l.length; i++) await db.from(TABLE).insert(flat(l[i])); }
";
    let v = deep("read", code, &["--data", "giftNote"]);
    assert_eq!(sides(&v), (vec![], ["five", "four", "one", "three", "two"].map(String::from).to_vec()), "{v}");
}

/// The step that `begin` runs is for its own send. What `forgets` adds to the answer never went through one.
#[test]
fn a_step_of_an_earlier_send_is_not_the_step_of_this_one() {
    let code = "async function begin(o: Flat) { const row = flat(o); await db.from('b').insert(row); return row; }
export async function takes(o: Flat, kind: string) { let row = o; if (kind === 'gift') row = flat(o) as Flat; await db.from('b').update(row); }
export async function always(o: Flat) { await db.from('b').update(flat(o)); }
export async function forgets(o: Flat) { const saved = await begin(o); await db.from('b').update({ ...saved, now: o }); }
export async function unsure(o: Flat) { const saved = await begin(o); await db.from('b').update({ ...saved, now: await load(o.id) }); }
";
    for name in ["forgets", "unsure"] {
        let other = if name == "forgets" { "unsure" } else { "forgets" };
        let code: String = code.lines().filter(|l| !l.contains(&format!("function {other}"))).map(|l| format!("{l}\n")).collect();
        let v = deep(&format!("earlier-{name}"), &code, &["--test-plan", &format!("lib/orders.ts:{name}")]);
        let ids = |v: &Value| v.as_array().unwrap().iter().map(|l| l["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string()).collect::<Vec<_>>();
        let skip = &v["skips"][0];
        assert!(skip.is_object(), "{name} {v}");
        assert_eq!((ids(&skip["leaves"]), ids(&skip["sometimes_taken_out"])), (vec![name.to_string()], vec!["takes".to_string()]), "{v}");
    }
}

/// An earlier send gives back the order with this phone's own note put back in. A third send is not clear, and hides nothing.
#[test]
fn the_plan_names_every_send_without_the_step() {
    let code = "const books: Record<string, unknown> = {};
function restore(row: Flat, own: Flat): Flat { return { ...row, giftNote: own.giftNote }; }
async function begin(o: Flat) { const row = flat(o); await db.from('b').insert(row); return restore(row, o); }
export async function takes(o: Flat, shared: boolean) { const saved = await begin(o); await db.rpc('finish', { p: shared ? flat(saved) : saved }); }
export async function forgets(o: Flat) { const saved = await begin(o); await db.rpc('finish', { p: saved }); }
export async function drop(id: string) { await db.rpc('finish', { p: books[id] as Flat }); }
";
    let ids = |v: &Value| v.as_array().unwrap().iter().map(|l| l["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string()).collect::<Vec<_>>();
    for name in ["forgets", "takes"] {
        let v = deep(&format!("every-{name}"), code, &["--test-plan", &format!("lib/orders.ts:{name}")]);
        let skip = v["skips"].as_array().unwrap().iter().find(|s| s["to"] == "finish").unwrap_or_else(|| panic!("{name} {v}"));
        let mut without = ids(&skip["leaves"]);
        assert!(name == "takes" || without[0] == name, "the changed one is first: {v}");
        without.sort();
        assert_eq!((without, ids(&skip["sometimes_taken_out"])), (vec!["drop".to_string(), "forgets".to_string()], vec!["takes".to_string()]), "{name} {v}");
    }
}

#[test]
fn the_list_and_the_plan_agree_on_the_step() {
    let code = "export async function takes(o: Flat, kind: string) { let row = o; if (kind === 'gift') row = flat(o) as Flat; await db.from('b').update(row); }
export async function forgets(o: Flat) { await db.from('b').update({ old: flat(o), now: o }); }
";
    let v = deep("agree", code, &["--data", "giftNote"]);
    let by: Vec<(&str, usize)> = v[0]["leaves"].as_array().unwrap().iter().map(|l| (l["id"].as_str().unwrap(), l["sometimes_taken_out_by"].as_array().unwrap().len())).collect();
    assert_eq!(by, [("lib/orders.ts:forgets", 0), ("lib/orders.ts:takes", 1)], "{v}");
}

/// However a type is put together, the field in it is seen. Where the reading stops, nothing is called gone.
#[test]
fn a_type_is_read_to_its_end_or_counts_as_not_known() {
    let code = "export async function a(o: Order) { await db.from('a').insert(o); }
export async function b(o: Saved) { await db.from('a').insert(o); }
export async function c(o: Again) { await db.from('a').insert(o); }
export async function d(o: Order) { await db.from('a').insert(bare(o)); }
export async function e(o: Flat & { far: Far }) { await db.from('b').insert(flat(o)); }
export async function f(o: Open) { await db.from('b').insert(flat(o)); }
export async function g(o: Flat) { await db.from('b').insert(flat(o)); }
";
    let v = deep("type-deep", code, &["--data", "giftNote"]);
    assert_eq!(sides(&v).0, ["a", "b", "c", "e", "f"].map(String::from), "{v}");
    assert_eq!(sides(&v).1, ["d", "g"].map(String::from), "{v}");
}
