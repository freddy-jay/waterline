//! `--test-plan` on a function that loads data: the code that saves what it returns.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const API: &str = "export const fetchOrders = async (page) => (await fetch('/orders?page=' + page)).json();
export const fetchPeople = async () => (await fetch('/people')).json();
export const fetchTeam = async () => (await fetch('/team')).json();
export const fetchPlan = async () => (await fetch('/plan')).json();
export const fetchFlag = async () => (await fetch('/flag')).json();
export const fetchDraft = async () => (await fetch('/draft')).json();
export const fetchArea = async () => (await fetch('/area')).json();
export const newId = () => Math.random().toString(36);
";

const KEEP: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';
import { db } from './db';
export async function keepOrders(rows) {
  const clean = rows.filter((r) => r.id);
  await db.from('orders').upsert(clean);
}
export const keepTeam = ({ team, at }) => AsyncStorage.setItem('team', JSON.stringify({ team, at }));
export const show = (rows) => rows.length;
";

const SYNC: &str = "import AsyncStorage from '@react-native-async-storage/async-storage';
import { fetchOrders, fetchPeople, fetchTeam, fetchPlan, fetchFlag, fetchDraft, fetchArea, newId } from './api';
import { keepOrders, keepTeam, show } from './keep';
import { usePeople } from './people';
import { db } from './db';
export async function syncOrders() {
  const pages = [];
  for (let i = 0; i < 3; i++) pages[i] = await fetchOrders(i);
  await keepOrders(pages.flat());
}
export const syncPeople = async () => {
  const people = await fetchPeople();
  usePeople.getState().setPeople(people);
};
const loadTeam = async () => ({ team: await fetchTeam() });
export const syncTeam = async () => {
  const { team } = await loadTeam();
  await keepTeam({ team, at: 1 });
};
export const syncPlan = async () => {
  const plan = await fetchPlan();
  await fetch('/copy', { method: 'POST', body: JSON.stringify(plan) });
};
export const syncFlag = async () => {
  const flag = await fetchFlag();
  show(flag);
  if (flag) await AsyncStorage.setItem('seen', '1');
  await AsyncStorage.setItem(flag.name, '1');
  await db.from('orders').delete().eq('id', flag.id);
};
export const syncDraft = async () => {
  usePeople.setState({ draft: await fetchDraft() });
};
export const syncArea = async () => {
  const area = await fetchArea();
  await db.rpc('area_total', { area });
};
export const add1 = () => db.from('orders').insert({ id: newId() });
export const add2 = () => db.from('orders').insert({ id: newId() });
export const add3 = () => db.from('orders').insert({ id: newId() });
export const add4 = () => db.from('orders').insert({ id: newId() });
export const add5 = () => db.from('orders').insert({ id: newId() });
export const add6 = () => db.from('orders').insert({ id: newId() });
";

const PEOPLE: &str = "import { create } from 'zustand';
export const usePeople = create((set) => ({
  people: [],
  draft: null,
  setPeople: (people) => set({ people }),
}));
";

const PAGE: &str = "import * as sync from '../lib/sync';
export default function Page() {
  return <Button onPress={() => { sync.syncOrders(); sync.syncPeople(); sync.syncTeam(); sync.syncPlan(); sync.syncFlag(); sync.syncDraft(); }} />;
}
";

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-saved-by-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*"}}"#),
        ("lib/api.ts", API),
        ("lib/keep.ts", KEEP),
        ("lib/sync.ts", SYNC),
        ("lib/people.ts", PEOPLE),
        ("lib/far.ts", FAR),
        ("lib/note.ts", NOTE),
        ("lib/post.ts", POST),
        ("lib/db.ts", "import { createClient } from '@supabase/supabase-js';\nexport const db = createClient('url', 'key');\n"),
        ("supabase/migrations/1.sql", "create table orders (id text);\ncreate function area_total(area text) returns bigint language sql as $$ select count(*) from orders $$;\n"),
        ("app/index.tsx", PAGE),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

/// Four calls to the save, beside helpers in its file that save nothing, and what gets only an id.
const FAR: &str = "import { db } from './db';
import { note } from './note';
export const fetchCart = async () => (await fetch('/cart')).json();
export const fetchTeam = async () => (await fetch('/team')).json();
export const syncCart = async () => { const cart = await fetchCart(); await checkCart(cart); };
export const fetchBasket = async () => (await fetch('/basket')).json();
export const syncBasket = async () => { const basket = await fetchBasket(); await db.from('baskets').insert(basket); await checkCart(basket); };
export const checkCart = async (cart) => { if (cart.lines) await cleanCart(cart); };
export const cleanCart = async (cart) => { label(cart); await keepCart(sorted({ ...cart, clean: true })); };
export const label = (cart) => `${cart.lines.length} lines`;
export const sorted = (cart) => ({ ...cart, lines: [...cart.lines].sort() });
export const keepCart = async (cart) => { await db.from('carts').upsert(cart); };
export const logTeam = async (teamId) => { await db.from('visits').insert({ teamId }); };
export const keepTeam = async (team) => { await db.from('teams').upsert(team); };
export const openTeam = async () => {
  const team = await fetchTeam();
  await db.from('visits').insert({ teamId: team.id });
  await logTeam(team.id);
  await note(team);
};
";

const NOTE: &str = "import { keepTeam } from './far';
export const note = async (team) => { await keepTeam(team); };
";

/// What only comes from the data: the id of a save, and a yes or no.
const POST: &str = "import { db } from './db';
export const readForm = (form) => ({ id: form.id, lines: form.lines });
export const postForm = async (row) => { const { data } = await db.functions.invoke('post', { body: { row } }); return data.id; };
export const sendForm = async (form) => { const row = readForm(form); const serverId = await postForm(row); await mark(serverId); const answer = await postForm(row); await markLate(answer); };
export const mark = async (serverId) => { await db.from('marks').upsert({ serverId }); };
export const findForm = async (row) => null;
export const inTime = async (work) => Promise.race([work, new Promise((done) => setTimeout(done, 99))]);
export const sendAgain = async (row) => { const id = await findForm(row).then((x) => x ?? postForm(row)); await mark(id); };
export const sendInTime = async (row) => { const id = await inTime(postForm(row)); await markLate(id); };
export const postQuick = (row) => fetch('/post', { method: 'POST', body: JSON.stringify(row) }).then((r) => r.json());
export const sendQuick = async (row) => { const answer = await inTime(postQuick(row)); await markLate(answer); };
export const markLate = async (id) => { await db.from('late').upsert({ id }); };
export const isPhone = () => window.innerWidth < 400;
export const layout = () => (isPhone() ? 'list' : 'grid');
export const keepLayout = async () => { await db.from('views').upsert({ layout: layout() }); };
export const readPrice = async () => (await fetch('/price')).json();
export const nearest = (price, all) => all.find((p) => p.total >= price.total);
export const rounded = (price) => { if (!price) return null; const out = {}; out.total = Math.round(price.total); return out; };
export const pickOffer = async (offers) => { const price = await readPrice(); const offer = nearest(price, offers); await db.from('offers').upsert(offer); };
export const keepPrice = async () => { const price = await readPrice(); await db.from('prices').upsert(rounded(price)); };
export const same = (a, b) => a.size === b.size;
export const toRow = (raw) => ({ size: raw.size });
export const drop = async (list, raw) => { const row = toRow(raw); const rest = list.filter((a) => !same(a, row)); await db.from('lists').upsert(rest); };
export const isNew = (raw) => same(toRow(raw), {});
export const withTax = (raw) => ({ ...toRow(raw), tax: 1 });
export const add = async (list, raw) => { const fresh = list.filter((a) => isNew(a)); await db.from('lists').upsert([...fresh, { ...withTax(raw), ...(same(raw, {}) && { again: true }) }]); };
";

#[test]
fn leaves_out_what_only_comes_from_the_data() {
    let dir = app("post");
    let of = |name: &str| {
        let list = run_in(&dir, &["--test-plan", &format!("lib/post.ts:{name}")]).0["plan"][0]["saved_by"].clone();
        list.as_array().unwrap().iter().map(|k| k["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(of("readForm"), ["lib/post.ts:postForm"]);
    assert_eq!(of("postForm"), ["lib/post.ts:mark", "lib/post.ts:markLate"]);
    // It is not written as `async`, and gives a promise.
    assert_eq!(of("postQuick"), ["lib/post.ts:markLate"]);
    assert_eq!(of("same"), [""; 0]);
    assert_eq!(of("layout"), ["lib/post.ts:keepLayout"]);
    assert_eq!(of("isPhone"), [""; 0]);
    // `nearest` only chooses with it, and `rounded` also does something else.
    assert_eq!(of("readPrice"), ["lib/post.ts:keepPrice"]);
    // `add` gets it twice: to choose, through `isNew`, and to save, through `withTax`.
    assert_eq!(of("toRow"), ["lib/post.ts:add"]);
}

#[test]
fn names_what_saves_it_one_call_further() {
    let dir = app("far");
    let plan = |name: &str| run_in(&dir, &["--test-plan", &format!("lib/far.ts:{name}")]).0["plan"][0].clone();
    let p = plan("fetchCart");
    assert_eq!((&p["saved_by"], &p["saved_by_stopped"]), (&json!([]), &json!(["lib/far.ts:keepCart"])));
    let print = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).arg("--test-plan").args(args).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let text = print(&["lib/far.ts:fetchCart"]);
    assert!(text.contains("    what this returns is saved four calls away, by lib/far.ts:keepCart  not followed further\n"), "{text}");
    // One call nearer it is found, and nothing is left.
    let p = plan("syncCart");
    assert_eq!((&p["saved_by"], &p["saved_by_stopped"]), (&json!([]), &json!([])));
    // With a save nearer by, the rest is only counted.
    let text = print(&["lib/far.ts:fetchBasket"]);
    assert!(text.contains("lib/far.ts:syncBasket") && text.contains("    1 more function saves it, four calls away (--all names them)\n"), "{text}");
    let text = print(&["lib/far.ts:fetchBasket", "--all"]);
    assert!(text.contains("saved four calls away, by lib/far.ts:keepCart  not followed further\n"), "{text}");
}

#[test]
fn what_gets_only_an_id_comes_last() {
    let dir = app("ids");
    let list = run_in(&dir, &["--test-plan", "lib/far.ts:fetchTeam"]).0["plan"][0]["saved_by"].clone();
    let got: Vec<(&str, bool)> = list.as_array().unwrap().iter().map(|k| (k["id"].as_str().unwrap(), k["only_id"].as_bool().unwrap())).collect();
    assert_eq!(got, [("lib/far.ts:keepTeam", false), ("lib/far.ts:openTeam", true), ("lib/far.ts:logTeam", true)]);
}

fn saved_by(dir: &Path, name: &str) -> Value {
    let (v, code) = run_in(dir, &["--test-plan", &format!("lib/api.ts:{name}")]);
    assert_eq!(code, 0, "{v}");
    v["plan"][0]["saved_by"].clone()
}

#[test]
fn names_what_saves_it_and_what_calls_that() {
    let dir = app("names");
    let one = |id: &str, file: &str, line: u32, to: &str, store: Value, from: Value| json!([{ "id": id, "file": file, "line": line, "to": to, "only_id": false, "store": store, "called_from": from }]);
    let null = || Value::Null;
    assert_eq!(saved_by(&dir, "fetchOrders"), one("lib/keep.ts:keepOrders", "lib/keep.ts", 5, "database", null(), json!("lib/sync.ts:syncOrders")));
    assert_eq!(saved_by(&dir, "fetchPeople"), one("lib/people.ts:usePeople.setPeople", "lib/people.ts", 5, "store", json!("lib/people.ts:usePeople"), json!("lib/sync.ts:syncPeople")));
    // Through a function that gives it back.
    assert_eq!(saved_by(&dir, "fetchTeam"), one("lib/keep.ts:keepTeam", "lib/keep.ts", 7, "device", null(), json!("lib/sync.ts:syncTeam")));
    // The function that loads it saves it.
    assert_eq!(saved_by(&dir, "fetchPlan"), one("lib/sync.ts:syncPlan", "lib/sync.ts", 22, "request", null(), null()));
    assert_eq!(saved_by(&dir, "fetchDraft"), one("lib/sync.ts:syncDraft", "lib/sync.ts", 31, "store", json!("lib/people.ts:usePeople"), null()));
}

#[test]
fn says_nothing_when_it_only_decides_or_deletes() {
    let dir = app("nothing");
    assert_eq!(saved_by(&dir, "fetchFlag"), json!([]));
    // A database function that only reads, whatever its name says.
    assert_eq!(saved_by(&dir, "fetchArea"), json!([]));
}

#[test]
fn tells_it_in_one_line() {
    let dir = app("text");
    let text = |name: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", &format!("lib/api.ts:{name}")]).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let t = text("fetchOrders");
    assert!(t.contains("    what this returns is saved by lib/keep.ts:keepOrders:5, called from lib/sync.ts:syncOrders  to the database\n"), "{t}");
    let t = text("fetchPlan");
    assert!(t.contains("    what this returns is saved by lib/sync.ts:syncPlan:22  with a request\n"), "{t}");
    // A helper that much code uses is only counted.
    let t = text("newId");
    assert!(t.contains("    what this returns is saved in 6 places  --all lists them\n") && !t.contains("add1"), "{t}");
    assert!(!text("fetchFlag").contains("what this returns"));
}
