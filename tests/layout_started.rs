//! Code that only a shared layout starts has no screen of its own: the review leads with the screen that shows what it
//! writes (#289).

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

const STORE: &str = "\
import { create } from 'zustand'
export const useOrders = create((set) => ({ sent: [], waiting: [], flush: () => set((s) => ({ sent: s.waiting })) }))
export const useStock = create(() => ({ left: 1 }))
";
const SEND: &str = "import { useOrders } from './orders'\nexport function sendWaiting() {\n  useOrders.setState((s) => ({ sent: [...s.sent, ...s.waiting], waiting: [] }))\n}\n";
const ORDERS: &str = "import { useOrders } from '../lib/orders'\nexport default function Orders() { return <Text>{useOrders((s) => s.sent.length)}</Text> }\n";
const MAIN: &str = "[verify.shown_on]\n\"src/lib/orders.ts:useOrders\" = [\"/orders\"]\n";
const TARGET: &str = "src/lib/outbox.ts:sendWaiting";

/// A layout that runs `call` in an effect.
fn layout(import: &str, call: &str) -> String {
    format!("import {{ useEffect }} from 'react'\nimport {{ Slot }} from 'expo-router'\n{import}\nexport default function Layout() {{\n  useEffect(() => {{ {call} }}, [])\n  return <Slot />\n}}\n")
}

fn sending() -> String {
    layout("import { sendWaiting } from '@/lib/outbox'", "sendWaiting()")
}

impl App {
    /// The root layout sends the waiting orders, `/orders` shows the sent ones, and `/cart` shows nothing of them.
    fn new(tag: &str, files: &[(&str, &str)]) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-layout-started-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        let root = sending();
        let base = [
            ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#),
            ("tsconfig.json", r#"{"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#),
            ("src/lib/orders.ts", STORE),
            ("src/lib/outbox.ts", SEND),
            ("src/app/_layout.tsx", &root),
            ("src/app/orders.tsx", ORDERS),
            ("src/app/cart.tsx", "export default function Cart() { return <Text>hi</Text> }\n"),
        ];
        for (f, t) in base.iter().chain(files) {
            app.write(f, t);
        }
        app
    }

    fn write(&self, f: &str, t: &str) {
        let p = self.0.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }

    fn text(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// More screens that list the sent orders.
    fn readers(&self, n: usize) {
        for i in 0..n {
            self.write(&format!("src/app/m{i}.tsx"), ORDERS);
        }
    }
}

const WANT: &str = "
What to check: 1 screen shows the result
  all platforms: /orders
    /orders  shows the result of what src/app/_layout.tsx starts
      shows the result (inferred): /orders, which reads sent of useOrders, written by sendWaiting
";

#[test]
fn the_screen_that_shows_the_result_is_picked() {
    let app = App::new("named", &[]);
    let t = app.text(&["--review", TARGET]);
    assert!(t.contains(WANT) && !t.contains("Not covered"), "{t}");

    let v = run_in(&app.0, &["--review", TARGET]).0;
    for plat in ["ios", "android", "web"] {
        let pick = &v["verify"][plat][0];
        assert_eq!(pick["screen"]["url"], "/orders", "{v}");
        assert_eq!((&pick["covers"], &pick["started_by"]), (&json!([TARGET]), &json!(["src/app/_layout.tsx"])));
        assert_eq!(pick["shows_result"][0]["screens"][0]["screen"]["url"], "/orders");
        assert_eq!(pick.get("later"), None);
    }
    assert_eq!((&v["uncovered"], &v["verify_same"]), (&json!([]), &json!(true)));
    let c = run_in(&app.0, &["--review", TARGET, "--compact"]).0;
    assert_eq!((&c["verify"]["web"][0]["url"], &c["verify"]["web"][0]["started_by"]), (&json!("/orders"), &json!(["src/app/_layout.tsx"])));

    let b = app.text(&["--brief", TARGET]);
    assert!(b.ends_with("Shows the result of what src/app/_layout.tsx starts (inferred): /orders.\n"), "{b}");
}

#[test]
fn many_screens_that_read_it_need_the_config() {
    let app = App::new("many", &[]);
    app.readers(6);
    let t = app.text(&["--review", TARGET]);
    assert!(!t.contains("What to check") && t.contains("Not covered by these screens") && t.contains("    shows the result (inferred): /m0, /m1, /m2 +4 more, which read sent"), "{t}");
    let u = run_in(&app.0, &["--review", TARGET]).0["uncovered"][0].clone();
    assert_eq!((&u["id"], u["shows_result"][0]["screens"].as_array().map(Vec::len)), (&json!(TARGET), Some(7)));
    assert!(!app.text(&["--brief", TARGET]).contains("result"));

    app.write("waterline.toml", MAIN);
    let t = app.text(&["--review", TARGET]);
    assert!(t.contains("    /orders  shows the result of what src/app/_layout.tsx starts\n") && !t.contains("Not covered"), "{t}");
    assert!(app.text(&["--brief", TARGET]).contains("(inferred): /orders."));
}

#[test]
fn a_changed_store_action_that_only_a_layout_calls() {
    let app = App::new("action", &[("src/app/_layout.tsx", &layout("import { useOrders } from '@/lib/orders'", "useOrders.getState().flush()"))]);
    let t = app.text(&["--review", "src/lib/orders.ts:useOrders.flush"]);
    assert!(t.contains(&WANT.replace("sendWaiting", "useOrders.flush")), "{t}");
    assert!(t.contains("    only the shared layout src/app/_layout.tsx calls it") && !t.contains("no screen to check it on"), "{t}");
}

#[test]
fn a_layout_that_does_not_wrap_the_screen() {
    // Opening /orders does not start it, so the change stays uncovered too.
    let plain = "import { Slot } from 'expo-router'\nexport default function Layout() { return <Slot /> }\n";
    let app = App::new("apart", &[("src/app/_layout.tsx", plain), ("src/app/shop/_layout.tsx", &sending()), ("src/app/shop/index.tsx", "export default function Shop() { return null }\n")]);
    let t = app.text(&["--review", TARGET]);
    assert!(t.contains("    /orders  shows the result of what src/app/shop/_layout.tsx starts\n") && t.contains("Not covered by these screens\n  sendWaiting"), "{t}");
    let v = run_in(&app.0, &["--review", TARGET]).0;
    assert_eq!((&v["verify"]["web"][0]["covers"], &v["uncovered"][0]["id"]), (&json!([]), &json!(TARGET)));

    // With a change that /orders draws it is one screen, listed once.
    let t = app.text(&["--review", TARGET, "src/app/orders.tsx:Orders"]);
    assert!(t.contains("What to check: 1 screen covers the changes that reach a screen\n  all platforms: /orders\n") && t.contains("starts\n") && t.contains("    /orders  covers Orders\n"), "{t}");
}

#[test]
fn several_changes_and_what_the_layout_draws() {
    let stock = "import { useStock } from './orders'\nexport function count() { useStock.setState({ left: 2 }) }\n";
    let root = "import { useEffect } from 'react'\nimport { Slot } from 'expo-router'\nimport { sendWaiting } from '@/lib/outbox'\nimport { count } from '@/lib/stock'\nimport { Bar } from '@/bar'\nexport default function Layout() {\n  useEffect(() => { sendWaiting(); count() }, [])\n  return <><Bar /><Slot /></>\n}\n";
    let app = App::new(
        "several",
        &[
            ("src/lib/stock.ts", stock),
            ("src/bar.tsx", "export function Bar() { return <Text>1</Text> }\n"),
            ("src/app/_layout.tsx", root),
            ("src/app/stock.tsx", "import { useStock } from '../lib/orders'\nexport default function Stock() { return <Text>{useStock((s) => s.left)}</Text> }\n"),
        ],
    );
    let t = app.text(&["--review", TARGET, "src/lib/stock.ts:count", "src/bar.tsx:Bar"]);
    assert!(t.contains("What to check: 2 screens show the result\n  all platforms: /orders, /stock\n") && t.contains("  covers Bar\n") && !t.contains("Not covered"), "{t}");
    // A component that the layout draws writes nothing: as before.
    let t = app.text(&["--review", "src/bar.tsx:Bar"]);
    assert!(!t.contains("What to check") && t.contains("Not covered by these screens") && !t.contains("result"), "{t}");
    // A change to another screen under the layout covers both, and names the result.
    let t = app.text(&["--review", TARGET, "src/app/cart.tsx:Cart"]);
    assert!(t.contains("  all platforms: /cart\n") && t.contains("shows the result (inferred): /orders,"), "{t}");
}

#[test]
fn a_file_that_the_layout_only_imports() {
    let import = "import { Slot } from 'expo-router'\nimport '@/lib/start'\nexport default function Layout() { return <Slot /> }\n";
    let app = App::new("import", &[("src/app/_layout.tsx", import), ("src/lib/start.ts", "import { sendWaiting } from './outbox'\nsendWaiting()\n")]);
    let t = app.text(&["--review", TARGET]);
    assert!(t.contains(WANT) && t.contains("  sendWaiting  src/lib/outbox.ts:2\n    draws on 0 screens (0 URLs), run by 1 shared layout\n"), "{t}");
}

#[test]
fn no_screen_shows_it() {
    let app = App::new("none", &[("src/app/orders.tsx", "export default function Orders() { return null }\n")]);
    let t = app.text(&["--review", TARGET]);
    assert!(t.contains("    no screen found that shows what it saves\n") && !t.contains("What to check"), "{t}");
    let v: Value = run_in(&app.0, &["--review", TARGET]).0;
    assert_eq!(v["uncovered"][0]["no_result"], true);
}
