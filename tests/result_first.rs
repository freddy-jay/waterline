//! A review leads with the screen that shows the result when the change is shared code that the suggested screen only
//! starts, and with the suggested screen when the change is its own.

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

const STORES: &str = "\
import { create } from 'zustand'
export const useOrders = create((set) => ({ orders: [], add: (o) => set((s) => ({ orders: [...s.orders, o] })) }))
export const useLog = create(() => ({ last: null }))
";
const SEND: &str = "import { useOrders, useLog } from './stores'\nexport async function sendOrder(o) { useOrders.setState({ orders: [o] }) }\n";
const CART: &str = "import { sendOrder } from '../send'\nimport { Total } from '../total'\nexport default function Cart() { return <><Total /><Button onPress={() => sendOrder(1)} /></> }\n";
const ORDERS: &str = "import { useOrders } from '../stores'\nexport default function Orders() { return <List data={useOrders((s) => s.orders)} /> }\n";
const MAIN: &str = "[verify.shown_on]\n\"stores.ts:useOrders\" = [\"/orders\"]\n";

impl App {
    /// `/cart` sends an order on a press, and `/orders` lists the orders.
    fn new(tag: &str, files: &[(&str, &str)]) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-result-first-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        let base = [
            ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#),
            ("stores.ts", STORES),
            ("send.ts", SEND),
            ("total.tsx", "export function Total() { return <Text>1</Text> }\n"),
            ("app/cart.tsx", CART),
            ("app/orders.tsx", ORDERS),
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

    /// `n` screens with `body`.
    fn screens(&self, n: usize, body: &str) {
        for i in 0..n {
            self.write(&format!("app/m{i}.tsx"), &format!("import {{ useOrders, useLog }} from '../stores'\nimport {{ useSync }} from '../use-sync'\nexport default function M() {{ {body} }}\n"));
        }
    }

    fn text(&self, targets: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).arg("--review").args(targets).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// The screens in the order the review names them.
    fn order(&self, targets: &[&str]) -> String {
        let t = self.text(targets);
        t.lines().find_map(|l| l.strip_prefix("  all platforms: ")).unwrap_or_else(|| panic!("{t}")).to_string()
    }
}

#[test]
fn shared_code_that_a_screen_only_starts() {
    let app = App::new("shared", &[]);
    let t = app.text(&["send.ts:sendOrder"]);
    let want = "\
What to check: 1 screen covers the changes that reach a screen, and 1 more shows the result
  all platforms: /orders, /cart
    /orders  shows the result of what /cart starts
      shows the result (inferred): /orders, which reads orders of useOrders, written by sendOrder
    /cart  starts it, covers sendOrder
      runs the change only on an event or effect: opening the screen may not show it
";
    assert!(t.contains(want), "{t}");
    // In JSON the list still holds the screens that run the change, and each names the one to open before it.
    let v: Value = run_in(&app.0, &["--review", "send.ts:sendOrder"]).0;
    let pick = &v["verify"]["web"][0];
    assert_eq!((pick["screen"]["url"].as_str(), pick["look_first"]["url"].as_str()), (Some("/cart"), Some("/orders")), "{pick}");
    let v: Value = run_in(&app.0, &["--review", "send.ts:sendOrder", "--compact"]).0;
    assert_eq!(v["verify"]["web"][0]["look_first"], "/orders");
}

#[test]
fn a_changed_action_and_an_effect() {
    let press = "import { useOrders } from '../stores'\nexport default function Cart() { const add = useOrders((s) => s.add); return <Button onPress={() => add(1)} /> }\n";
    let app = App::new("action", &[("app/cart.tsx", press)]);
    let t = app.text(&["stores.ts:useOrders.add"]);
    assert!(t.contains("  all platforms: /orders, /cart\n") && t.contains("    /cart  starts it, runs useOrders.add"), "{t}");
    let effect = "import { sendOrder } from '../send'\nexport default function Cart() { useEffect(() => { sendOrder(1) }, []); return <Text>hi</Text> }\n";
    let app = App::new("effect", &[("app/cart.tsx", effect)]);
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/orders, /cart");
}

#[test]
fn a_change_to_the_starting_screen_keeps_it_first() {
    let app = App::new("own", &[]);
    // A component it draws, or the screen with its button.
    for also in ["total.tsx:Total", "app/cart.tsx:Cart"] {
        let t = app.text(&["send.ts:sendOrder", also]);
        assert!(t.contains("  all platforms: /cart\n") && t.contains("(inferred): /orders,") && !t.contains("starts it"), "{also}: {t}");
    }
    // What its button does, in the file of the screen.
    let own = "import { useOrders } from '../stores'\nasync function pay(o) { useOrders.setState({ orders: [o] }) }\nexport default function Cart() { return <Button onPress={() => pay(1)} /> }\n";
    let app = App::new("handler", &[("app/cart.tsx", own)]);
    assert_eq!(app.order(&["app/cart.tsx:pay"]), "/cart");
    // A hook that loads ahead for the next screen: the screen runs it as it draws.
    let app = App::new(
        "ahead",
        &[
            ("use-ahead.ts", "import { useOrders } from './stores'\nexport function useAhead() { useEffect(() => { useOrders.setState({ orders: [1] }) }, []) }\n"),
            ("app/cart.tsx", "import { useAhead } from '../use-ahead'\nexport default function Cart() { useAhead(); return <Text>hi</Text> }\n"),
        ],
    );
    assert_eq!(app.order(&["use-ahead.ts:useAhead"]), "/cart");
}

#[test]
fn a_starting_screen_that_shows_the_result_is_enough() {
    let both = "import { sendOrder } from '../send'\nimport { useOrders } from '../stores'\nexport default function Cart() { const o = useOrders((s) => s.orders); return <Button onPress={() => sendOrder(1)} title={o.length} /> }\n";
    let app = App::new("both", &[("app/cart.tsx", both)]);
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/cart");
    // Unless the config says where people look at it.
    app.write("waterline.toml", MAIN);
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/orders, /cart");
    app.write("waterline.toml", &MAIN.replace("[\"/orders\"]", "[\"/orders\", \"/cart\"]"));
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/cart");
}

#[test]
fn a_nearer_result_on_the_starting_screen_comes_before_a_distant_main_screen() {
    let log = "import { sendOrder } from '../send'\nimport { useLog } from '../stores'\nexport default function Cart() { return <Button onPress={() => sendOrder(1)} title={useLog((s) => s.last)} /> }\n";
    let far = "import { useOrders, useLog } from './stores'\nfunction after(o) { useOrders.setState({ orders: [o] }) }\nexport async function sendOrder(o) { useLog.setState({ last: o }); after(o) }\n";
    let app = App::new("nearer", &[("app/cart.tsx", log), ("send.ts", far), ("waterline.toml", MAIN)]);
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/cart");
    // Both in the changed function: the main screen.
    app.write("send.ts", &SEND.replace("{ useOrders.", "{ useLog.setState({ last: o }); useOrders."));
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/orders, /cart");
}

#[test]
fn a_store_that_many_screens_read_leads_only_with_the_config() {
    let app = App::new("many", &[("use-sync.ts", "export const useSync = 1\n")]);
    app.screens(4, "return <List data={useOrders((s) => s.orders)} />");
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/m0, /cart");
    // The same address in two tabs is one screen.
    let list = "import { useOrders } from '../../stores'\nexport default function L() { return <List data={useOrders((s) => s.orders)} /> }\n";
    app.write("app/(one)/list.tsx", list);
    std::fs::remove_file(app.0.join("app/m3.tsx")).unwrap();
    app.write("app/(two)/list.tsx", list);
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/m0, /cart");
    for n in [5, 9] {
        app.screens(n, "return <List data={useOrders((s) => s.orders)} />");
        assert_eq!(app.order(&["send.ts:sendOrder"]), "/cart", "{n}");
    }
    app.write("waterline.toml", MAIN);
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/orders, /cart");
}

#[test]
fn a_write_two_calls_away_does_not_lead() {
    // As with a log: what the change calls writes it, not the change.
    let far = |calls: &str| format!("import {{ useOrders }} from './stores'\nfunction write(o) {{ useOrders.setState({{ orders: [o] }}) }}\nfunction note(o) {{ write(o) }}\nexport async function sendOrder(o) {{ {calls}(o) }}\n");
    let app = App::new("far", &[("send.ts", &far("note"))]);
    let t = app.text(&["send.ts:sendOrder"]);
    assert!(t.contains("  all platforms: /cart\n") && t.contains("(inferred): /orders,"), "{t}");
    // One call away it does, and with the config at any distance.
    app.write("send.ts", &far("write"));
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/orders, /cart");
    app.write("send.ts", &far("note"));
    app.write("waterline.toml", MAIN);
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/orders, /cart");
}

#[test]
fn screens_that_only_check_the_value_do_not_count_and_do_not_lead() {
    let app = App::new("checks", &[("use-sync.ts", "export const useSync = 1\n")]);
    let check = "return <Button disabled={!useOrders((s) => s.orders).length} />";
    app.screens(4, check);
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/orders, /cart");
    app.write("app/orders.tsx", "export default function Orders() { return null }\n");
    assert_eq!(app.order(&["send.ts:sendOrder"]), "/cart");
}

#[test]
fn a_hook_that_most_of_the_app_runs() {
    let hook = "import { useOrders } from './stores'\nexport function useSync() { useEffect(() => { useOrders.setState({ orders: [1] }) }, []) }\n";
    let app = App::new("hook", &[("use-sync.ts", hook)]);
    app.screens(9, "useSync(); return <Text>hi</Text>");
    assert_eq!(app.order(&["use-sync.ts:useSync"]), "/orders, /m0");
    // Something that most of the app draws changed with it.
    app.write("mark.tsx", "export function Mark() { return <Text>1</Text> }\n");
    for i in 0..9 {
        app.write(&format!("app/m{i}.tsx"), "import { useSync } from '../use-sync'\nimport { Mark } from '../mark'\nexport default function M() { useSync(); return <Mark /> }\n");
    }
    assert_eq!(app.order(&["use-sync.ts:useSync", "mark.tsx:Mark"]), "/m0");
}

#[test]
fn another_picked_screen_keeps_its_place() {
    let app = App::new("two", &[("other.tsx", "export function Other() { return <Text>1</Text> }\n"), ("app/zoo.tsx", "import { Other } from '../other'\nexport default function Zoo() { return <Other /> }\n")]);
    assert_eq!(app.order(&["send.ts:sendOrder", "other.tsx:Other"]), "/orders, /cart, /zoo");
}
