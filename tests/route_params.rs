//! What one screen passes to another in its address, one line each way to write it.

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

impl App {
    fn new(tag: &str, files: &[(&str, &str)]) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-params-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        for (f, t) in files {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    /// `url: name(readers) ... unread names`
    fn passes(&self, target: &str) -> Vec<String> {
        let list = |v: &Value, one: &dyn Fn(&Value) -> String| v.as_array().unwrap().iter().map(one).collect::<Vec<_>>();
        let text = |v: &Value| v.as_str().unwrap().to_string();
        let v = run_in(&self.0, &["--impact", target]).0;
        list(&v["passes"], &|p| {
            let params = list(&p["params"], &|q| format!("{}({})", text(&q["name"]), list(&q["read_by"], &text).join(" ")));
            let more = if p["more_params"] == true { " *" } else { "" };
            format!("{}: {}{more} unread {}", text(p["screen"]["url"].as_str().map_or(&p["url"], |_| &p["screen"]["url"])), params.join(" "), list(&p["unread"], &text).join(" ")).trim_end().to_string()
        })
    }
}

const EXPO: &[(&str, &str)] = &[
    ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#),
    ("lib/open.ts", "import { router } from 'expo-router';\nexport const open = (id, total) =>\n  router.push({ pathname: '/orders/[id]', params: { id, total } });\nexport const search = (q) => router.push(`/find?q=${q}`);\nexport const all = (params) => router.push({ pathname: '/find', params });\nexport const load = (q) => fetch(`/find?q=${q}`);\nexport const plain = () => router.push('/find');\n"),
    ("lib/param.ts", "import { useLocalSearchParams } from 'expo-router';\nexport function useQuery() { return useLocalSearchParams().q; }\n"),
    ("app/index.tsx", "import { open } from '../lib/open';\nexport default function Home() { return <Button title=\"Open\" onPress={() => open(1, 2)} />; }\n"),
    ("app/orders/[id].tsx", "import { useLocalSearchParams } from 'expo-router';\nexport default function Order() { const { id } = useLocalSearchParams(); return <Text>{id}</Text>; }\n"),
    ("app/find.tsx", "import { useQuery } from '../lib/param';\nexport default function Find() { return <Text>{useQuery()}</Text>; }\n"),
];

#[test]
fn expo_router() {
    let app = App::new("expo", EXPO);
    let order = "/orders/[id]: id(app/orders/[id].tsx:Order) total() unread total";
    assert_eq!(app.passes("lib/open.ts:open"), [order]);
    // Through the function it calls.
    assert_eq!(app.passes("app/index.tsx:Home"), [order]);
    // The reader is a hook of the app.
    assert_eq!(app.passes("lib/open.ts:search"), ["/find: q(lib/param.ts:useQuery) unread"]);
    assert_eq!(app.passes("lib/open.ts:all"), ["/find:  * unread"]);
    assert_eq!(app.passes("lib/open.ts:load"), Vec::<String>::new());
    assert_eq!(app.passes("lib/open.ts:plain"), Vec::<String>::new());
}

#[test]
fn next() {
    let app = App::new(
        "next",
        &[
            ("package.json", r#"{"dependencies":{"next":"*","react":"*"}}"#),
            ("app/page.tsx", "import Link from 'next/link';\nexport default function Home() { return <Link href={{ pathname: '/shop', query: { tab: 'new', old: 1 } }}>Shop</Link>; }\n"),
            ("app/shop/page.tsx", "'use client';\nimport { useSearchParams } from 'next/navigation';\nexport default function Shop() { const params = useSearchParams(); return <p>{params.get('tab')}</p>; }\n"),
        ],
    );
    assert_eq!(app.passes("app/page.tsx:Home"), ["/shop: old() tab(app/shop/page.tsx:Shop) unread old"]);
}

#[test]
fn the_text_names_both_sides() {
    let app = App::new("text", EXPO);
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).current_dir(&app.0).args(["--impact", "lib/open.ts:open"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let want = "What it passes to screens (inferred)\n  /orders/[id]: id, total  in lib/open.ts:3\n    read by Order  app/orders/[id].tsx:2\n    nothing found there that reads total\n";
    assert!(text.contains(want), "{text}");
}
