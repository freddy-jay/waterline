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
    assert_eq!(v["private"], serde_json::json!([{ "field": "gift_note", "leaves": 6, "never": 2 }]));
}

#[test]
fn the_doctor_names_slips() {
    let toml = "[[private]]\nfields = [\"giftNote\", \"nickname\"]\nnever = [\"orders\", \"logs\"]\n[wrappers]\nevents = [\"lib/orders.ts:track\", \"lib/orders.ts:send\"]\n";
    let (v, _) = app("doctor", toml, &[("lib/orders.ts", "export const send = (o) => o.giftNote;\n")], &["--doctor"]);
    let said: Vec<&str> = v["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).filter(|w| w.starts_with("private") || w.starts_with("wrappers")).collect();
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(said[0].contains("\"orders\"") && said[1].contains("lib/orders.ts:track") && said[2].contains("nickname"), "{said:?}");
}
