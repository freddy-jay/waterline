//! The screen that shows what a save wrote comes before the ones that only decide something with it, and the one the
//! config names for a store comes first of all (#333).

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

const ORDERS: &str = "import { create } from 'zustand'\nexport const useOrders = create((set, get) => ({ orders: [], busy: false, open: () => get().orders.filter((o) => !o.sent) }))\n";
const CART: &str = "import { sendOrder } from '../send'\nexport default function Cart() { return <Button onPress={() => sendOrder(1)} /> }\n";
const SEND: &str = "import { useOrders } from './store/orders'\nexport async function sendOrder(o) { useOrders.setState((s) => ({ orders: [...s.orders, o] })) }\n";

/// A screen with `body` as its function, which has the store's hook.
fn screen(body: &str) -> String {
    format!("import {{ useOrders }} from '../store/orders'\nimport {{ Badge }} from '../badge'\nexport default function S() {{ {body} }}\n")
}

const LIST: &str = "const orders = useOrders((s) => s.orders); if (!orders.length) return null; return <List data={orders} />";
const BUTTON: &str = "const orders = useOrders((s) => s.orders); return <Button disabled={orders.length === 0} />";

impl App {
    /// `/cart` sends an order. `screens`: name and body of others.
    fn new(tag: &str, screens: &[(&str, &str)], files: &[(&str, &str)]) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-main-screen-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        let base = [
            ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#),
            ("store/orders.ts", ORDERS),
            ("badge.tsx", "export function Badge() { return null }\n"),
            ("send.ts", SEND),
            ("app/cart.tsx", CART),
        ];
        let own: Vec<(String, String)> = screens.iter().map(|(n, b)| (format!("app/{n}.tsx"), screen(b))).collect();
        for (f, t) in base.iter().chain(files).copied().chain(own.iter().map(|(f, t)| (f.as_str(), t.as_str()))) {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    fn run(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    }

    /// The screens of the first place, in order.
    fn first(&self) -> Vec<String> {
        let v: Value = run_in(&self.0, &["--review", "send.ts:sendOrder"]).0;
        let list = v["verify"]["web"][0]["shows_result"][0]["screens"].as_array().unwrap_or_else(|| panic!("{v}")).clone();
        list.iter().map(|s| s["screen"]["url"].as_str().unwrap().to_string()).collect()
    }
}

#[test]
fn a_screen_that_only_checks_the_value_comes_last() {
    let checks = [
        BUTTON,
        "const orders = useOrders((s) => s.orders); return orders.length > 0 && <Text>hi</Text>",
        "const orders = useOrders((s) => s.orders); return orders.length ? <Text>a</Text> : <Text>b</Text>",
        "const orders = useOrders((s) => s.orders); if (!orders.length) return null; return <Text>hi</Text>",
        "const none = useOrders((s) => s.orders.length === 0); return <Button disabled={none} />",
        "const n = useOrders((s) => s.orders.length); const none = n === 0; return <Button disabled={none} />",
        "const orders = useOrders((s) => s.orders); const has = useMemo(() => orders.some((o) => o.late), [orders]); return <Button disabled={has} />",
        "const orders = useOrders((s) => s.orders); return <Button onPress={() => send(orders)} />",
        "const { orders } = useOrders(); return <Button disabled={!orders.length} />",
        "const s = useOrders(); return <Button disabled={!s.orders.length} />",
        "const open = useOrders((s) => s.open()); return <Button disabled={open.length === 0} />",
    ];
    for (i, c) in checks.iter().enumerate() {
        // In order of path the check would come first.
        let app = App::new(&format!("check{i}"), &[("about", c), ("orders", LIST)], &[]);
        assert_eq!(app.first(), ["/orders", "/about"], "{c}");
    }
}

#[test]
fn a_value_that_may_be_drawn_is_no_check() {
    let draws = [
        "const orders = useOrders((s) => s.orders); return <Text>{orders.length}</Text>",
        "const orders = useOrders((s) => s.orders); return orders.map((o) => <Row key={o.id} />)",
        "const orders = useOrders((s) => s.orders); const rows = useMemo(() => orders.filter((o) => o.late), [orders]); return <List data={rows} />",
        "const orders = useOrders(useShallow((s) => s.orders)); return <Button disabled={!orders.length} title={label(orders)} />",
        "const { orders } = useOrders(); return orders.length > 0 && <Badge count={orders.length} />",
        "const s = useOrders(); return <Text>{s.orders.length || 'none'}</Text>",
        "const open = useOrders((s) => s.open()); return <List data={open} />",
        "const orders = useOrders((s) => s.orders); const [rows, setRows] = useState([]); useEffect(() => { setRows(orders) }, [orders]); return <List data={rows} />",
        "return <List data={useOrders((s) => s.orders)} />",
    ];
    for (i, d) in draws.iter().enumerate() {
        let app = App::new(&format!("draw{i}"), &[("about", BUTTON), ("orders", d)], &[]);
        assert_eq!(app.first(), ["/orders", "/about"], "{d}");
    }
}

#[test]
fn a_screen_that_checks_and_draws_in_another_component_draws() {
    let badge = "import { useOrders } from './store/orders'\nexport function Badge() { const n = useOrders((s) => s.orders.length); return <Text>{n}</Text> }\n";
    let both = "const orders = useOrders((s) => s.orders); return <><Button disabled={!orders.length} /><Badge /></>";
    let app = App::new("both", &[("about", BUTTON), ("orders", both)], &[("badge.tsx", badge)]);
    assert_eq!(app.first(), ["/orders", "/about"]);
}

#[test]
fn the_config_names_the_main_screen() {
    let mut screens: Vec<(String, &str)> = (0..9).map(|i| (format!("a{i}"), LIST)).collect();
    screens.push(("orders".into(), LIST));
    let screens: Vec<(&str, &str)> = screens.iter().map(|(n, b)| (n.as_str(), *b)).collect();
    // The changed function writes another store too, which one screen shows.
    let send = format!("import {{ useLog }} from './store/log'\n{}", SEND.replace("{ useOrders.setState", "{ useLog.setState({ last: o }); useOrders.setState"));
    let log = "import { create } from 'zustand'\nexport const useLog = create(() => ({ last: null }))\n";
    let show = "import { useLog } from '../store/log'\nexport default function L() { return <Text>{useLog((s) => s.last)}</Text> }\n";
    let files = [("send.ts", send.as_str()), ("store/log.ts", log), ("app/log.tsx", show)];

    // Most screens read the orders, so without the setting they are only counted.
    let app = App::new("config", &screens, &files);
    let t = app.run(&["--review", "send.ts:sendOrder"]);
    assert!(t.contains("shows the result (inferred): /log,") && !t.contains("/a0") && t.contains("+1 more store"), "{t}");

    let config = |text: &str| std::fs::write(app.0.join("waterline.toml"), text).unwrap();
    config("[verify.shown_on]\n\"store/orders.ts:useOrders\" = [\"/orders\"]\n");
    let t = app.run(&["--review", "send.ts:sendOrder"]);
    let at = |s: &str| t.find(s).unwrap_or_else(|| panic!("{s}: {t}"));
    assert!(at("shows the result (inferred): /orders, /a0, /a1 +7 more, which read orders of useOrders") < at("shows the result (inferred): /log,"), "{t}");
    assert_eq!(app.first()[0], "/orders");
    assert!(!app.run(&["--doctor"]).contains("verify.shown_on"));

    config("[verify.shown_on]\n\"store/orders.ts:useOrder\" = [\"/orders\", \"/order\"]\n");
    let t = app.run(&["--doctor"]);
    assert!(t.contains("verify.shown_on \"store/orders.ts:useOrder\": no such store") && t.contains("no screen /order\n"), "{t}");
}

#[test]
fn only_the_main_screen_shows_the_result() {
    // `/cart` starts the save and reads the orders for its button.
    let cart = CART.replace("return <Button", "const n = useOrders((s) => s.orders.length); return <Button disabled={!n}").replace("import {", "import { useOrders } from '../store/orders'\nimport {");
    let app = App::new("picked", &[("orders", LIST)], &[("app/cart.tsx", &cart)]);
    let later = "runs the change only on an event or effect";
    assert!(!app.run(&["--review", "send.ts:sendOrder"]).contains(later));
    std::fs::write(app.0.join("waterline.toml"), "[verify.shown_on]\n\"store/orders.ts:useOrders\" = [\"/orders\"]\n").unwrap();
    let t = app.run(&["--review", "send.ts:sendOrder"]);
    assert!(t.contains(later) && t.contains("shows the result (inferred): /orders,"), "{t}");
}
