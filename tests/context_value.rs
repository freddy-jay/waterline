//! A provider in a layout is around every screen; the ones that use its context are named.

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

const FILES: [(&str, &str); 9] = [
    ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#),
    ("lib/load.ts", "export const loadOrders = () => fetch('/orders');\nexport const other = () => 1;\n"),
    (
        "lib/orders.tsx",
        "import { createContext, useContext } from 'react';\nimport { useLoaded } from './useLoaded';\nexport const Orders = createContext(null);\nexport const Wide = createContext(false);\n\
         export const useOrders = () => useContext(Orders);\n\
         export function OrdersProvider({ children }) {\n  const orders = useLoaded();\n  return <Wide.Provider value={true}><Orders.Provider value={{ orders }}>{children}</Orders.Provider></Wide.Provider>;\n}\n",
    ),
    ("lib/useLoaded.ts", "import { loadOrders } from './load';\nexport const useLoaded = () => use(loadOrders());\n"),
    ("app/_layout.tsx", "import { Slot } from 'expo-router';\nimport { OrdersProvider } from '../lib/orders';\nexport default function Layout() { return <OrdersProvider><Slot /></OrdersProvider>; }\n"),
    ("app/cart.tsx", "import { useOrders } from '../lib/orders';\nexport default function Cart() { const { orders } = useOrders(); return <Text>{orders}</Text>; }\n"),
    ("app/list.tsx", "import { Orders as All } from '../lib/orders';\nexport default function List() { return <All.Consumer>{(o) => <Text>{o.orders}</Text>}</All.Consumer>; }\n"),
    ("app/wide.tsx", "import { useContext } from 'react';\nimport { Wide } from '../lib/orders';\nexport default function W() { return <Text>{useContext(Wide)}</Text>; }\n"),
    ("app/about.tsx", "export default function About() { return <Text>hi</Text>; }\n"),
];

fn app(tag: &str) -> App {
    let app = App(std::env::temp_dir().join(format!("waterline-context-{tag}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&app.0);
    for (f, t) in FILES {
        let p = app.0.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    app
}

fn text(app: &App, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&app.0).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `context calls: urls` of each.
fn shown(list: &Value) -> Vec<String> {
    let url = |s: &Value| s["url"].as_str().or(s["screen"]["url"].as_str()).unwrap().to_string();
    let one = |c: &Value| format!("{} {}: {}", c["id"].as_str().unwrap().rsplit(':').next().unwrap(), c["calls"], c["screens"].as_array().unwrap().iter().map(url).collect::<Vec<_>>().join(" "));
    list.as_array().unwrap().iter().map(one).collect()
}

#[test]
fn a_provider_names_the_screens_that_use_it() {
    let app = app("impact");
    let run = |args: &[&str]| run_in(&app.0, args).0;
    // Itself, and what its value is made from. `Wide` never changes.
    assert_eq!(shown(&run(&["--impact", "lib/orders.tsx:OrdersProvider"])["contexts"]), ["Orders 0: /cart /list"]);
    let far = run(&["--impact", "lib/load.ts:loadOrders"]);
    assert_eq!(shown(&far["contexts"]), ["Orders 2: /cart /list"]);
    assert_eq!(far["contexts"][0]["provider"], "lib/orders.tsx:OrdersProvider");
    assert_eq!(shown(&run(&["--impact", "lib/orders.tsx:OrdersProvider", "--compact"])["contexts"]), ["Orders 0: /cart /list"]);
    // What feeds no provider.
    for t in ["lib/load.ts:other", "app/cart.tsx", "app/_layout.tsx"] {
        assert_eq!(run(&["--impact", t])["contexts"], json!([]), "{t}");
    }
    let t = text(&app, &["--impact", "lib/orders.tsx:OrdersProvider"]);
    assert!(t.contains("Who uses the context value it gives (inferred)\n  Orders  from lib/orders.tsx:OrdersProvider\n    used on /cart, /list\n"), "{t}");
}

#[test]
fn the_review_and_the_data() {
    let app = app("review");
    let v = run_in(&app.0, &["--review", "lib/orders.tsx:OrdersProvider"]).0;
    assert_eq!(shown(&v["uncovered"][0]["contexts"]), ["Orders 0: /cart /list"]);
    let t = text(&app, &["--review", "lib/orders.tsx:OrdersProvider"]);
    assert!(t.contains("    context Orders is used on (inferred): /cart, /list\n"), "{t}");
    let d = &run_in(&app.0, &["--data", "Orders"]).0["data"][0];
    let ids = |k: &str| d[k].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!((d["kind"].as_str(), ids("saved_by"), ids("read_by")), (Some("context"), vec!["lib/orders.tsx:OrdersProvider".into()], vec!["app/list.tsx:List".into(), "lib/orders.tsx:useOrders".into()]));
    let t = text(&app, &["--data", "Orders"]);
    assert!(t.contains("  Given by 1 declaration\n    OrdersProvider  gives  lib/orders.tsx:6\n  Read by 2 declarations\n"), "{t}");
}
