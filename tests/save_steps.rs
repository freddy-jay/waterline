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
    assert!(t.contains("  Saves once per item\n    :6  update stock   if this fails, what was saved for earlier items stays\n"), "{t}");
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
            { "line": 4, "through": null, "saves": [{ "what": "update orders", "target": "orders", "file": "lib/orders.ts", "line": 4, "sure": true }],
              "stays": [], "looped": false, "together": [], "transaction": false, "after_failure": false, "undone_by": [] },
            { "line": 6, "through": null, "saves": [{ "what": "update order_lines", "target": "order_lines", "file": "lib/orders.ts", "line": 6, "sure": true }],
              "stays": [{ "line": 4, "sure": true }], "looped": false, "together": [], "transaction": false, "after_failure": false, "undone_by": [] },
        ] }])
    );
    let doc = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/json.md")).unwrap();
    for key in ["run_twice", "function", "steps", "through", "stays", "looped", "together", "transaction", "after_failure", "undone_by", "target"] {
        assert!(doc.contains(&format!("`{key}`")) || doc.contains(&format!("`{key}[]`")), "{key} is not in docs/json.md");
    }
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
