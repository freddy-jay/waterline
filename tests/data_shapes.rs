//! Every way a save on one screen reaches the data another one shows, one line each: the ones waterline follows, and
//! the known gaps. A gap that gets closed moves up; a new way is one more line.

mod common;
use common::run_in;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

const DB: &str = "import { createClient } from '@supabase/supabase-js';\nexport const db = createClient('u', 'k');\n";
const KEYS: &str = "\
export const KEY = ['orders'];
export const ORDERS = 'orders';
export const keys = { all: ['orders'] as const, one: (id) => [...keys.all, id] as const, note: () => ['notes'] };
export const LIST = ['orders', 'people'];
";
const REFRESH: &str = "import { KEY } from './keys';\nexport const refresh = (qc) => qc.invalidateQueries({ queryKey: KEY });\n";
const QUERIES: &str = "import { queryOptions } from '@tanstack/react-query';\nimport { db } from './db';\nexport const ordersQuery = (id) => queryOptions({ queryKey: ['orders', id], queryFn: () => db.from('orders').select('total') });\n";
/// The control: a screen that reads something else, which no line here refreshes.
const OTHER: &str = "import { useQuery } from '@tanstack/react-query';\nimport useSWR from 'swr';\nimport { keys } from '../lib/keys';\nexport default function Other() { const q = useQuery({ queryKey: keys.note() }); const s = useSWR('notes'); return <Text>{q.data}{s.data}</Text>; }\n";

/// (what, what the save does, the hook the screen reads it with)
type Shape = (&'static str, &'static str, &'static str);

const ORDERS: &str = "useQuery({ queryKey: ['orders'] })";

const FOLLOWED: &[Shape] = &[
    ("a literal key", "qc.invalidateQueries({ queryKey: ['orders'] })", ORDERS),
    ("the start of a key", "qc.invalidateQueries({ queryKey: ['orders'] })", "useQuery({ queryKey: ['orders', id] })"),
    ("a key in a const", "qc.invalidateQueries({ queryKey: KEY })", "useQuery({ queryKey: KEY })"),
    ("a const inside the key", "qc.invalidateQueries({ queryKey: [ORDERS] })", "useQuery({ queryKey: [ORDERS, id] })"),
    ("a key factory", "qc.invalidateQueries({ queryKey: keys.all })", "useQuery({ queryKey: keys.one(id) })"),
    ("a key taken apart", "{ const { all } = keys; qc.invalidateQueries({ queryKey: all }) }", ORDERS),
    ("setQueryData", "qc.setQueryData(['orders'], [])", ORDERS),
    ("setQueriesData", "qc.setQueriesData({ queryKey: ['orders'] }, [])", "useQuery({ queryKey: ['orders', id] })"),
    ("refetchQueries", "qc.refetchQueries({ queryKey: ['orders'] })", ORDERS),
    ("several at once", "Promise.all([qc.invalidateQueries({ queryKey: ['people'] }), qc.invalidateQueries({ queryKey: ['orders'] })])", ORDERS),
    ("each of a list", "LIST.map((k) => qc.invalidateQueries({ queryKey: [k] }))", ORDERS),
    ("a loop over a list", "{ for (const k of [...LIST, 'more']) qc.invalidateQueries({ queryKey: [k] }) }", ORDERS),
    ("a choice", "qc.invalidateQueries({ queryKey: id ? ['orders'] : ['people'] })", ORDERS),
    ("a helper", "refresh(qc)", ORDERS),
    ("the options with more in them", "qc.invalidateQueries({ queryKey: ['orders'] })", "useQuery({ ...ordersQuery(id), enabled: true })"),
    ("useSuspenseQuery", "qc.invalidateQueries({ queryKey: ['orders'] })", "useSuspenseQuery({ queryKey: ['orders'] })"),
    ("useInfiniteQuery", "qc.invalidateQueries({ queryKey: ['orders'] })", "useInfiniteQuery({ queryKey: ['orders'] })"),
    ("useQueries", "qc.invalidateQueries({ queryKey: ['orders'] })", "useQueries({ queries: ids.map((id) => ordersQuery(id)) })"),
    ("the key alone, as older versions take it", "qc.invalidateQueries('orders')", "useQuery(['orders', id], load)"),
    ("SWR", "mutate('orders')", "useSWR('orders', load)"),
    ("SWR, a path", "mutate(`/api/${ORDERS}`)", "useSWR('/api/orders', load)"),
];

/// Followed, but waterline can't tell whether the two keys are the same one.
const MAYBE: &[Shape] = &[
    ("the key of the query's options", "qc.invalidateQueries({ queryKey: ordersQuery(1).queryKey })", "useQuery(ordersQuery(id))"),
    ("SWR, a list key given by a function", "mutate(['orders', 1])", "useSWR(() => (id ? ['orders', id] : null), load)"),
    ("one of many", "qc.invalidateQueries({ queryKey: ['orders', 7] })", "useQuery({ queryKey: ['orders', id] })"),
    ("part of a text", "mutate('/api/orders/7')", "useSWR(`/api/orders/${id}`, load)"),
];

const GAPS: &[Shape] = &[
    ("a predicate", "qc.invalidateQueries({ predicate: (q) => q.queryKey[0] === 'orders' })", ORDERS),
    ("a key that is an object", "qc.invalidateQueries({ queryKey: [{ scope: 'orders' }] })", "useQuery({ queryKey: [{ scope: 'orders' }] })"),
    ("a hook of your own that takes the key", "qc.invalidateQueries({ queryKey: ['orders'] })", "useCached(['orders'], load)"),
];

/// Saves that do not refresh what the screen reads.
const NOT: &[Shape] = &[
    ("another key", "qc.invalidateQueries({ queryKey: ['people'] })", ORDERS),
    ("a longer key", "qc.invalidateQueries({ queryKey: ['orders', 'late'] })", ORDERS),
    ("another query under the key", "qc.invalidateQueries({ queryKey: ['orders', 'late'] })", "useQuery({ queryKey: ['orders', 'new'] })"),
    ("exactly this key", "qc.invalidateQueries({ queryKey: ['orders'], exact: true })", "useQuery({ queryKey: ['orders', id] })"),
    ("setQueryData of the start", "qc.setQueryData(['orders'], [])", "useQuery({ queryKey: ['orders', id] })"),
    ("the other library", "mutate('orders')", ORDERS),
    ("a word in a text", "log('orders')", ORDERS),
];

struct App(PathBuf);

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl App {
    /// `/edit` saves with `useSave`, `/show` reads with `hook`.
    fn new(tag: &str, save: &str, hook: &str) -> App {
        let app = App(std::env::temp_dir().join(format!("waterline-data-{}-{tag}", std::process::id())));
        let _ = std::fs::remove_dir_all(&app.0);
        let lib = "import { useQuery, useQueries, useInfiniteQuery, useSuspenseQuery, useMutation, useQueryClient } from '@tanstack/react-query';\nimport useSWR, { mutate } from 'swr';\n";
        let own = "import { KEY, ORDERS, LIST, keys } from '../lib/keys';\nimport { ordersQuery } from '../lib/queries';\n";
        let files = [
            ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","@tanstack/react-query":"*","swr":"*"}}"#.to_string()),
            ("lib/db.ts", DB.into()),
            ("lib/keys.ts", KEYS.into()),
            ("lib/refresh.ts", REFRESH.into()),
            ("lib/queries.ts", QUERIES.into()),
            ("lib/cached.ts", "import { useQuery } from '@tanstack/react-query';\nexport const useCached = (queryKey, queryFn) => useQuery({ queryKey, queryFn });\n".into()),
            ("lib/save.ts", format!("{lib}{own}import {{ refresh }} from './refresh';\nexport function useSave(id) {{\n  const qc = useQueryClient();\n  return useMutation({{ mutationFn: (t) => send(t), onSuccess: () => {save} }});\n}}\n")),
            ("app/edit.tsx", "import { useSave } from '../lib/save';\nexport default function Edit() { const m = useSave(); return <Pressable onPress={() => m.mutate(1)} />; }\n".into()),
            ("app/show.tsx", format!("{lib}{own}import {{ useCached }} from '../lib/cached';\nexport default function Show({{ id, ids }}) {{ const q = {hook}; return <Text>{{q.data}}</Text>; }}\n")),
            ("app/other.tsx", OTHER.into()),
        ];
        for (f, t) in files {
            let p = app.0.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        app
    }

    fn impact(&self, target: &str) -> Value {
        run_in(&self.0, &["--impact", target]).0
    }

    fn text(&self, target: &str) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(["--impact", target]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

/// The screens that show what `useSave` refreshes, and whether the keys are known to be the same.
fn refreshed(v: &Value) -> Vec<(String, bool)> {
    let mut out: Vec<_> = v["refreshes"]["keys"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|k| k["screens"].as_array().unwrap())
        .map(|s| (s["screen"]["url"].as_str().unwrap().to_string(), s["key_known"].as_bool().unwrap()))
        .collect();
    out.sort();
    out.dedup();
    out
}

fn check(tag: &str, list: &[Shape], want: &[(&str, bool)]) {
    let mut wrong = Vec::new();
    for (i, (what, save, hook)) in list.iter().enumerate() {
        let got = refreshed(&App::new(&format!("{tag}{i}"), save, hook).impact("lib/save.ts:useSave"));
        if got.iter().map(|(u, s)| (u.as_str(), *s)).ne(want.iter().copied()) {
            wrong.push(format!("{what}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{tag}, expected {want:?}:\n{}", wrong.join("\n"));
}

#[test]
fn a_save_leads_to_the_screen_that_shows_it() {
    check("followed", FOLLOWED, &[("/show", true)]);
}

#[test]
fn keys_that_may_be_the_same_say_so() {
    check("maybe", MAYBE, &[("/show", false)]);
}

#[test]
fn a_save_that_does_not_refresh_it_does_not() {
    check("not", NOT, &[]);
}

#[test]
fn known_gaps() {
    check("gaps", GAPS, &[]);
}

#[test]
fn a_refresh_of_everything_reaches_every_query() {
    let app = App::new("all", "qc.invalidateQueries()", ORDERS);
    let v = app.impact("lib/save.ts:useSave");
    assert_eq!(refreshed(&v), [("/other".to_string(), true), ("/show".to_string(), true)]);
    assert!(v["refreshes"]["keys"][0]["key"].is_null());
}

#[test]
fn the_answer_says_where_and_what_was_not_read() {
    let app = App::new("answer", "refresh(qc)", "useCached(['orders'], load)");
    std::fs::write(app.0.join("app/list.tsx"), "import { useQuery } from '@tanstack/react-query';\nexport default function List() { useQuery({ queryKey: ['orders'] }); return <Text /> }\n").unwrap();
    let v = app.impact("lib/save.ts:useSave");
    let k = &v["refreshes"]["keys"][0];
    assert_eq!((k["key"].as_str(), k["calls"].as_u64()), (Some("['orders']"), Some(1)));
    assert_eq!(k["by"], serde_json::json!([{ "id": "lib/refresh.ts:refresh", "line": 2 }]));
    assert_eq!(k["screens"][0]["reader"], "app/list.tsx:List");
    assert_eq!(v["refreshes"]["unread"], serde_json::json!(["lib/cached.ts:useCached"]));
    let t = app.text("lib/save.ts:useSave");
    assert!(t.contains("What it refreshes in the query cache (inferred)\n  ['orders']  in lib/refresh.ts:2\n    shown on /list\n"), "{t}");
    assert!(t.contains("1 declaration has a query whose key could not be read, so it may show it too"), "{t}");
    let c = run_in(&app.0, &["--impact", "lib/save.ts:useSave", "--compact"]).0;
    assert_eq!(c["refreshes"]["keys"][0]["screens"][0]["url"], "/list");

    // A refresh that can't be read is said, not left out.
    let app = App::new("unread", "qc.invalidateQueries({ predicate: pick })", ORDERS);
    let v = app.impact("lib/save.ts:useSave");
    assert!(v["unknown"].as_array().unwrap().iter().any(|u| u["at"] == "lib/save.ts:useSave" && u["why"].as_str().unwrap().contains("its key could not be read")), "{}", v["unknown"]);
}

#[test]
fn a_change_that_refreshes_nothing_has_nothing_to_say() {
    let app = App::new("quiet", "log()", ORDERS);
    let v = app.impact("lib/save.ts:useSave");
    assert_eq!(v["refreshes"], serde_json::json!({ "keys": [], "unread": [], "unread_more": 0 }));
    assert!(!app.text("lib/save.ts:useSave").contains("query cache"));
}
