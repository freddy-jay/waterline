//! `--architecture`: the expo fixture seen through a small feature map.

mod common;
use common::*;

fn config(tag: &str, features: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("waterline-arch-{tag}-{}.toml", std::process::id()));
    std::fs::write(&p, format!("hubs = [\"src/store/\"]\n\n{features}")).unwrap();
    p
}

const MAP: &str = r#"[features]
shared = ["src/components/ui/", "src/theme/"]
about = ["src/app/about.tsx", "src/screens/"]
tools = ["src/components/Sheet.tsx", "src/components/Sheet.ios.tsx", "src/lib/track.ts"]
feed = ["src/app/(tabs)/(feed)/", "src/app/(tabs)/(home,feed)/", "src/components/PostView.tsx"]
model = ["src/types.ts"]
"#;

#[test]
fn feature_pairs_unowned_and_allow() {
    let cfg = config("pairs", MAP);
    let (v, code) = run_in(&fixture("expo"), &["--config", cfg.to_str().unwrap(), "--architecture"]);
    assert_eq!(code, 0);
    let pair = |from: &str, to: &str| {
        v["pairs"].as_array().unwrap().iter().find(|p| p["from"] == from && p["to"] == to).cloned()
    };
    // About draws Sheet and calls track: not allowed, with the edges as evidence.
    let p = pair("about", "tools").expect("about -> tools");
    assert_eq!(p["allowed"], false);
    assert!(p["value"].as_u64().unwrap() >= 1);
    assert!(p["edges"].as_array().unwrap().iter().any(|e| e["from"] == "src/screens/About.tsx:About"));
    // A feature may use shared.
    assert_eq!(pair("about", "shared").expect("about -> shared")["allowed"], true);
    // PostView only imports a type.
    let p = pair("feed", "model").expect("feed -> model");
    assert_eq!((p["value"].as_u64(), p["types_only"].as_u64()), (Some(0), Some(1)));
    // Fan-in: the ui barrel is imported by more source files than it imports.
    let barrel = v["fan_in"].as_array().unwrap().iter().find(|f| f["file"] == "src/components/ui/index.ts").expect("barrel");
    assert_eq!(barrel["feature"], "shared");
    assert!(barrel["in"].as_u64().unwrap() >= 2);
    // Files no rule matches are counted, not given to shared.
    assert!(v["unowned"]["count"].as_u64().unwrap() > 0);
    assert_eq!(v["unowned"]["files"], serde_json::Value::Null);

    let cfg = config("allow", &format!("{MAP}\n[features.allow]\nabout = [\"tools\"]\n"));
    let (v, _) = run_in(&fixture("expo"), &["--config", cfg.to_str().unwrap(), "--architecture"]);
    let p = v["pairs"].as_array().unwrap().iter().find(|p| p["from"] == "about" && p["to"] == "tools").unwrap();
    assert_eq!(p["allowed"], true);
}

#[test]
fn a_bad_map_is_an_error() {
    let fx = fixture("expo");
    let overlap = config("overlap", "[features]\na = [\"src/components/\"]\nb = [\"src/components/ui/\"]\n");
    let (v, code) = run_in(&fx, &["--config", overlap.to_str().unwrap(), "--architecture"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("owned by two features"), "{v}");
    let missing = config("missing", "[features]\na = [\"src/nope/\"]\n");
    let (v, _) = run_in(&fx, &["--config", missing.to_str().unwrap(), "--architecture"]);
    assert!(v["error"].as_str().unwrap().contains("match no source file"), "{v}");
    let (v, _) = run_in(&fx, &["--architecture"]);
    assert!(v["error"].as_str().unwrap().contains("needs a feature map"), "{v}");
    let unknown = config("unknown", "[features]\na = [\"src/screens/\"]\n[features.allow]\na = [\"b\"]\n");
    let (v, _) = run_in(&fx, &["--config", unknown.to_str().unwrap(), "--architecture"]);
    assert!(v["error"].as_str().unwrap().contains("b is not a feature"), "{v}");
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

fn copy(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() { copy(&e.path(), &p) } else { std::fs::copy(e.path(), p).unwrap(); }
    }
}

/// With --diff, only what the branch adds is listed; the debt the base already has is counted.
#[test]
fn diff_lists_only_new_violations() {
    let dir = std::env::temp_dir().join(format!("waterline-arch-diff-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy(&fixture("expo"), &dir);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);
    // The branch makes PostView (feed) call track (tools): a new edge the map does not allow.
    let f = dir.join("src/components/PostView.tsx");
    let text = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, format!("import {{ track }} from '@/lib/track';\n{text}\nexport const ping = () => track('x');\n")).unwrap();
    let cfg = config("diff", MAP);
    let (v, code) = run_in(&dir, &["--config", cfg.to_str().unwrap(), "--architecture", "--diff", "main"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["base"], "main");
    let pairs = v["pairs"].as_array().unwrap();
    let new = pairs.iter().find(|p| p["from"] == "feed" && p["to"] == "tools").expect("feed -> tools");
    assert_eq!(new["new"], 1);
    assert_eq!(new["edges"][0]["from"], "src/components/PostView.tsx:ping");
    assert_eq!(new["edges"][0]["new"], true);
    // about -> tools was there before: counted, not listed.
    let old = pairs.iter().find(|p| p["from"] == "about" && p["to"] == "tools").unwrap();
    assert_eq!(old["new"], 0);
    assert_eq!(old["edges"].as_array().unwrap().len(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `import("x").Item` takes only `Item` through a barrel, as `import type { Item }` does; without a member the type
/// takes the whole module.
#[test]
fn an_import_type_takes_only_the_member_it_names() {
    let dir = std::env::temp_dir().join(format!("waterline-arch-import-type-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let w = |f: &str, t: &str| {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), t).unwrap();
    };
    w("package.json", r#"{"name":"example","dependencies":{"expo-router":"*"}}"#);
    w("calc/index.ts", "export * from './a';\nexport * from './b';\nexport * as shapes from './a';\n");
    w("calc/a.ts", "export type Item = { a: string };\n");
    w("calc/b.ts", "export const unrelated = 42;\n");
    let cfg = config(
        "import-type",
        "[features]\nui = [\"app/\"]\napi = [\"calc/index.ts\"]\nitems = [\"calc/a.ts\"]\nother = [\"calc/b.ts\"]\n",
    );
    let targets = |arg: &str| {
        w("app/index.tsx", &format!("{arg}\nexport default function Home(props: Arg) {{ return null }}\n"));
        let (v, code) = run_in(&dir, &["--config", cfg.to_str().unwrap(), "--architecture"]);
        assert_eq!(code, 0, "{v}");
        let mut to: Vec<String> = v["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["from"] == "ui")
            .map(|p| p["to"].as_str().unwrap().to_string())
            .collect();
        to.sort();
        to
    };
    let named = targets("import type { Item as Arg } from '../calc';");
    assert!(!named.contains(&"other".to_string()), "{named:?}");
    assert_eq!(targets("type Arg = import('../calc').Item;"), named);
    // The first name of a longer path is the module's export.
    let nested = targets("type Arg = import('../calc').shapes.Item;");
    assert!(!nested.is_empty() && !nested.contains(&"other".to_string()), "{nested:?}");
    let whole = targets("type Arg = typeof import('../calc');");
    assert!(whole.contains(&"other".to_string()), "{whole:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Unused code, each with its reason: nothing references it, only unused code does, or a test names it.
#[test]
fn unused_files_and_declarations() {
    let dir = std::env::temp_dir().join(format!("waterline-arch-unused-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy(&fixture("expo"), &dir);
    let w = |f: &str, t: &str| {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), t).unwrap();
    };
    w("src/lib/orphan.ts", "import { leaf } from './leaf';\nexport const orphan = () => leaf();\n");
    w("src/lib/leaf.ts", "export const leaf = () => 1;\n");
    w("src/lib/tested.ts", "export const tested = () => 2;\n");
    w("src/lib/__tests__/tested.test.ts", "import { tested } from '../tested';\ntest('t', () => tested());\n");
    // A side-effect import of a file with no top-level code still loads it: neither it nor its export is unused.
    w("src/lib/loaded.ts", "export const LICENCE = 'text';\n");
    let layout = std::fs::read_to_string(dir.join("src/app/_layout.tsx")).unwrap();
    w("src/app/_layout.tsx", &format!("import '../lib/loaded';\n{layout}"));
    w("src/types/ambient.ts", "declare global { interface Window { x: number } }\nexport {};\n");
    // a and b import each other, but b only through import(): a lazy cycle, listed after load-time ones.
    w("src/lib/lazyA.ts", "import { b } from './lazyB';\nexport const a = () => b();\n");
    w("src/lib/lazyB.ts", "export const b = () => import('./lazyA').then((m) => m.a);\n");
    let cfg = config("unused", MAP);
    let (v, code) = run_in(&dir, &["--config", cfg.to_str().unwrap(), "--architecture"]);
    assert_eq!(code, 0, "{v}");
    let u = &v["unused"];
    let reason = |f: &str| u["files"].as_array().unwrap().iter().find(|x| x["file"] == f).map(|x| x["reason"].clone());
    assert_eq!(reason("src/lib/orphan.ts"), Some("no_incoming".into()));
    assert_eq!(reason("src/lib/leaf.ts"), Some("unreachable".into()));
    assert_eq!(reason("src/lib/tested.ts"), Some("test_only".into()));
    assert_eq!(u["test_files"], 1);
    let decls: Vec<&str> = u["declarations"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert!(decls.contains(&"src/lib/actions.ts:neverLoaded"), "{decls:?}");
    assert_eq!(reason("src/lib/loaded.ts"), None);
    let lazy = v["cycles"].as_array().unwrap().iter().find(|c| c["path"][0] == "src/lib/lazyA.ts").expect("lazy cycle");
    assert_eq!(lazy["lazy"], true);
    assert!(!decls.iter().any(|d| d.contains("loaded.ts") || d.ends_with(":global")), "{decls:?}");
    // A screen's own exports are framework entry points, never unused.
    assert!(!decls.iter().any(|d| d.starts_with("src/app/")), "{decls:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Two migrations whose objects use each other are not an import cycle, and what the base has of SQL is not new.
#[test]
fn sql_references_are_not_import_cycles_and_unchanged_ones_are_not_new() {
    let dir = std::env::temp_dir().join(format!("waterline-arch-sql-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let w = |f: &str, t: &str| {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), t).unwrap();
    };
    w("package.json", r#"{"name":"example","dependencies":{"expo-router":"*"}}"#);
    w("app/index.tsx", "import { a } from '../one/a';\nexport default function Home() { a(); return null }\n");
    // A real import cycle beside the SQL one: still found, and not new.
    w("one/a.ts", "import { b } from '../two/b';\nexport const a = () => b();\n");
    w("two/b.ts", "import { a } from '../one/a';\nexport const b = () => a();\n");
    w(
        "one/001.sql",
        "create table public.tasks (id integer primary key);\n\
         create function public.lookup_task() returns int language plpgsql as $$ begin return public.total_tasks(); end $$;\n",
    );
    w(
        "two/002.sql",
        "create function public.total_tasks() returns int language sql as $$ select count(*)::int from public.tasks $$;\n",
    );
    w(
        "waterline.toml",
        "[system]\nmigrations = [\"one\", \"two\"]\n[features]\nui = [\"app/\"]\none = [\"one/\"]\ntwo = [\"two/\"]\n",
    );
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);

    let paths = |v: &serde_json::Value| -> Vec<String> {
        v["cycles"].as_array().unwrap().iter().map(|c| c["path"].to_string()).collect()
    };
    let (v, code) = run_in(&dir, &["--architecture", "--all"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(paths(&v), [r#"["one/a.ts","two/b.ts","one/a.ts"]"#]);
    // The SQL references are still dependencies between features.
    let sql_edges = |v: &serde_json::Value| {
        let pairs = v["pairs"].as_array().unwrap();
        let edges = pairs.iter().flat_map(|p| p["edges"].as_array().unwrap().clone());
        edges.filter(|e| e["from"].as_str().unwrap().contains(".sql:")).collect::<Vec<_>>()
    };
    assert_eq!(sql_edges(&v).len(), 2, "{v}");

    // A clean tree: nothing is new, SQL edges included.
    let (v, code) = run_in(&dir, &["--architecture", "--diff", "HEAD"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["cycle_count"], 1);
    assert_eq!(paths(&v), Vec::<String>::new());
    assert!(v["pairs"].as_array().unwrap().iter().all(|p| p["new"] == 0), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Edge functions that call each other over HTTP do not import each other. An import beside the call still counts.
#[test]
fn edge_function_calls_are_not_import_cycles() {
    let dir = std::env::temp_dir().join(format!("waterline-arch-invoke-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let w = |f: &str, t: &str| {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), t).unwrap();
    };
    w("package.json", r#"{"name":"example","dependencies":{"expo-router":"*"}}"#);
    w("app/index.tsx", "export default function Home() { return null }\n");
    // a and b call each other, one by name and one by URL.
    w("fns/a/index.ts", "export async function handler(c) { return c.functions.invoke('b'); }\n");
    w("fns/b/index.ts", "export async function handler() { return fetch('https://x.example/functions/v1/a'); }\n");
    // c and d import each other. Both declarations also call the function they import.
    w("fns/c/index.ts", "import '../d/index';\nclient.functions.invoke('d');\n");
    w("fns/d/index.ts", "import '../c/index';\nclient.functions.invoke('c');\n");
    w(
        "waterline.toml",
        "sources = [\"app\", \"fns\"]\n[[system.entry]]\nkind = \"endpoint\"\nfiles = [\"fns/*/index.ts\"]\n\
         [features]\nui = [\"app/\"]\none = [\"fns/a/\"]\ntwo = [\"fns/b/\"]\n",
    );
    let (v, code) = run_in(&dir, &["--architecture", "--all"]);
    assert_eq!(code, 0, "{v}");
    let paths: Vec<String> = v["cycles"].as_array().unwrap().iter().map(|c| c["path"].to_string()).collect();
    assert_eq!(paths, [r#"["fns/c/index.ts","fns/d/index.ts","fns/c/index.ts"]"#]);
    let fan = |f: &str| {
        let e = v["fan_in"].as_array().unwrap().iter().find(|x| x["file"] == f).expect("in fan_in").clone();
        (e["in"].as_u64().unwrap(), e["out"].as_u64().unwrap())
    };
    assert_eq!((fan("fns/a/index.ts"), fan("fns/c/index.ts")), ((0, 0), (1, 1)));
    // The calls are still dependencies between features, both ways.
    let value = |from: &str, to: &str| {
        v["pairs"].as_array().unwrap().iter().find(|p| p["from"] == from && p["to"] == to).map(|p| p["value"].clone())
    };
    assert_eq!((value("one", "two"), value("two", "one")), (Some(1.into()), Some(1.into())), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A small shop: `orders` may use `cart`, whose entry is its index.
fn shop(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-arch-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    put(&dir, "package.json", r#"{"name":"example","dependencies":{"expo-router":"*"}}"#);
    put(&dir, "app/index.tsx", "import { list } from '../features/orders/list';\nexport default function Home() { list(); return null }\n");
    put(&dir, "features/cart/index.ts", "export * from './total';\nexport { Sheet } from './Sheet';\n");
    put(&dir, "features/cart/total.ts", "import { withTax } from './internal/tax';\nexport const cartTotal = () => withTax(1);\n");
    put(&dir, "features/cart/Sheet.tsx", "export const Sheet = () => null;\n");
    put(&dir, "features/cart/internal/tax.ts", "export const withTax = (n: number) => n * 2;\nexport type Rate = number;\n");
    put(&dir, "features/orders/list.ts", "import { cartTotal } from '../cart';\nexport const list = () => cartTotal();\n");
    put(
        &dir,
        "waterline.toml",
        "sources = [\"app\", \"features\"]\n[features]\ncart = [\"features/cart/\"]\norders = [\"features/orders/\"]\n\
         [features.allow]\norders = [\"cart\"]\n[features.entry]\ncart = [\"features/cart/index.ts\"]\n",
    );
    dir
}

fn put(dir: &std::path::Path, f: &str, t: &str) {
    std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
    std::fs::write(dir.join(f), t).unwrap();
}

fn bypasses(v: &serde_json::Value) -> Vec<String> {
    let list = v["entry_bypasses"].as_array().unwrap_or_else(|| panic!("{v}"));
    list.iter().map(|b| format!("{} > {}", b["edge"]["from"].as_str().unwrap(), b["edge"]["to"].as_str().unwrap())).collect()
}

#[test]
fn imports_around_an_entry_file_are_listed() {
    let dir = shop("entry");
    let found = |text: &str| {
        put(&dir, "features/orders/list.ts", text);
        let (v, code) = run_in(&dir, &["--architecture"]);
        assert_eq!(code, 0, "{v}");
        assert_eq!(v["entry_bypass_count"].as_u64().unwrap() as usize, bypasses(&v).len());
        bypasses(&v)
    };
    let none: [&str; 0] = [];
    // Through the entry, however it is written: by name, as a namespace (whose edges go behind `export *`), lazily.
    assert_eq!(found("import { cartTotal } from '../cart';\nexport const list = () => cartTotal();\n"), none);
    assert_eq!(found("import * as cart from '../cart';\nexport const list = () => cart.cartTotal();\n"), none);
    assert_eq!(found("export const list = () => import('../cart').then((m) => m.cartTotal());\n"), none);
    assert_eq!(found("export * from '../cart';\nexport const list = () => 1;\n"), none);
    // Around it.
    let tax = ["features/orders/list.ts:list > features/cart/internal/tax.ts:withTax"];
    assert_eq!(found("import { withTax } from '../cart/internal/tax';\nexport const list = () => withTax(1);\n"), tax);
    assert_eq!(found("export const list = () => import('../cart/internal/tax').then((m) => m.withTax(1));\n"), tax);
    let rate = found("import type { Rate } from '../cart/internal/tax';\nexport const list = (r: Rate) => r;\n");
    assert_eq!(rate, ["features/orders/list.ts:list > features/cart/internal/tax.ts:Rate"]);
    // No declaration makes these: the files are named.
    let files = ["features/orders/list.ts > features/cart/internal/tax.ts"];
    assert_eq!(found("import '../cart/internal/tax';\nexport const list = () => 1;\n"), files);
    assert_eq!(found("export * from '../cart/internal/tax';\nexport const list = () => 1;\n").len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_entry_covers_its_platform_twins_and_must_belong_to_the_feature() {
    let dir = shop("entry-twins");
    let toml = std::fs::read_to_string(dir.join("waterline.toml")).unwrap();
    put(&dir, "features/cart/Sheet.ios.tsx", "export const Sheet = () => null;\n");
    put(&dir, "features/orders/list.ts", "import { Sheet } from '../cart/Sheet';\nexport const list = () => Sheet();\n");
    let (v, _) = run_in(&dir, &["--architecture"]);
    assert_eq!(v["entry_bypass_count"], 2, "{v}");
    put(&dir, "waterline.toml", &toml.replace("cart/index.ts\"", "cart/index.ts\", \"features/cart/Sheet.tsx\""));
    let (v, _) = run_in(&dir, &["--architecture"]);
    assert_eq!(v["entry_bypass_count"], 0, "{v}");
    // An entry that is not a file of the feature, and one for no feature.
    put(&dir, "waterline.toml", &toml.replace("features/cart/index.ts", "features/orders/list.ts"));
    let (v, code) = run_in(&dir, &["--architecture"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("not a source file of the feature: cart"), "{v}");
    put(&dir, "waterline.toml", &format!("{toml}gone = [\"features/gone.ts\"]\n"));
    let (v, _) = run_in(&dir, &["--architecture"]);
    assert!(v["error"].as_str().unwrap().contains("features.entry: gone is not a feature"), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn diff_and_the_commit_hook_name_only_new_imports_around_an_entry() {
    let dir = shop("entry-diff");
    let around = "import { withTax } from '../cart/internal/tax';\n";
    put(&dir, "features/orders/old.ts", &format!("{around}export const old = () => withTax(1);\n"));
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);
    let (v, _) = run_in(&dir, &["--architecture", "--diff", "main"]);
    assert_eq!((v["entry_bypass_count"].as_u64(), bypasses(&v).len()), (Some(1), 0), "{v}");
    put(&dir, "features/orders/list.ts", &format!("{around}export const list = () => withTax(1);\n"));
    let (v, _) = run_in(&dir, &["--architecture", "--diff", "main"]);
    assert_eq!(v["entry_bypass_count"], 2);
    assert_eq!(bypasses(&v), ["features/orders/list.ts:list > features/cart/internal/tax.ts:withTax"]);
    assert_eq!(v["entry_bypasses"][0]["new"], true);
    git(&dir, &["checkout", "-qb", "work"]);
    let said = hook(&dir, "commit", "a");
    assert!(said.contains("orders -> cart: features/orders/list.ts:list uses features/cart/internal/tax.ts:withTax"), "{said}");
    assert!(said.contains("not the entry features/cart/index.ts") && !said.contains("old.ts"), "{said}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn within_keeps_the_report_to_one_directory() {
    let dir = shop("within");
    // A cycle inside features/, and one that closes only through app/.
    put(&dir, "features/cart/total.ts", "import { withTax } from './internal/tax';\nexport const cartTotal = () => withTax(1);\nexport const one = 1;\n");
    put(&dir, "features/cart/internal/tax.ts", "import { one } from '../total';\nexport const withTax = (n: number) => n * one;\n");
    put(&dir, "app/helper.ts", "import { list } from '../features/orders/list';\nexport const help = () => list();\n");
    let back = "import { withTax } from '../cart/internal/tax';\nimport { help } from '../../app/helper';\n";
    put(&dir, "features/orders/list.ts", &format!("{back}export const list = () => withTax(1) + help();\n"));
    put(&dir, "features/loose.ts", "export const loose = 1;\n");
    let run = |args: &[&str]| {
        let (v, code) = run_in(&dir, &[&["--architecture"], args].concat());
        assert_eq!(code, 0, "{v}");
        v
    };
    let whole = run(&[]);
    assert_eq!((whole["within"].clone(), whole["cycle_count"].clone()), (serde_json::Value::Null, 2.into()));

    let v = run(&["--within", "features"]);
    // app/index.tsx and app/helper.ts import list.ts, which imports helper.ts.
    let counts = |v: &serde_json::Value| {
        let w = &v["within"];
        ["from_outside", "to_outside", "not_allowed", "entry_bypasses"].map(|k| w[k].as_u64().unwrap())
    };
    assert_eq!((v["within"]["dir"].as_str(), counts(&v)), (Some("features/"), [2, 1, 0, 0]));
    assert_eq!((v["files"].as_u64(), v["features"].as_array().unwrap().len()), (Some(6), 2), "{v}");
    assert_eq!(v["unowned"]["dirs"], serde_json::json!([{ "dir": "features/", "files": 1 }]));
    assert_eq!(v["cycle_count"], 1);
    assert_eq!(v["cycles"][0]["path"][0], "features/cart/internal/tax.ts");
    let fan = |f: &str| v["fan_in"].as_array().unwrap().iter().find(|x| x["file"] == f).cloned();
    assert_eq!(fan("app/helper.ts"), None);
    // Its two importers in app/ and its import of app/helper.ts are left out.
    let list = fan("features/orders/list.ts").unwrap();
    assert_eq!((list["in"].as_u64(), list["out"].as_u64()), (Some(0), Some(1)));
    // Used from app/: not reported as unused for being cut off from it.
    let unused = v["unused"]["files"].to_string();
    assert!(!unused.contains("orders/list.ts") && unused.contains("features/loose.ts"), "{unused}");
    assert_eq!(bypasses(&v).len(), 1);

    // One feature alone: its import of the other goes around the entry, and is counted. `features/cart/` is not
    // `features/cartoon/`, and ./ and a trailing slash change nothing.
    put(&dir, "features/cartoon/x.ts", "export const x = 1;\n");
    let v = run(&["--within", "./features/cart/"]);
    assert_eq!(counts(&v), [1, 0, 0, 1], "{v}");
    assert_eq!((v["files"].as_u64(), v["features"].as_array().unwrap().len(), v["pairs"].as_array().unwrap().len()), (Some(4), 1, 0));
    // Without the allow list, the same import is one the map does not allow.
    let toml = std::fs::read_to_string(dir.join("waterline.toml")).unwrap();
    put(&dir, "waterline.toml", &toml.replace("orders = [\"cart\"]\n", ""));
    assert_eq!(counts(&run(&["--within", "features/orders"])), [2, 2, 1, 1]);

    let (v, code) = run_in(&dir, &["--architecture", "--within", "features/none"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("no source file below"), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn within_applies_to_the_base_of_a_diff_too() {
    let dir = shop("within-diff");
    let cycle = |feature: &str, a: &str, b: &str| {
        put(&dir, &format!("features/{feature}/{a}.ts"), &format!("import {{ b }} from './{b}';\nexport const a = () => b;\nexport const c = 1;\n"));
        put(&dir, &format!("features/{feature}/{b}.ts"), &format!("import {{ c }} from './{a}';\nexport const b = () => c;\n"));
    };
    cycle("cart", "p", "q");
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "base"]);
    cycle("orders", "r", "s");
    let cycles = |within: &str| {
        let (v, _) = run_in(&dir, &["--architecture", "--diff", "main", "--within", within]);
        (v["cycle_count"].as_u64().unwrap(), v["cycles"].as_array().unwrap().len())
    };
    assert_eq!((cycles("features"), cycles("features/cart"), cycles("features/orders")), ((2, 1), (1, 0), (1, 1)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_text_counts_one_thing_in_the_singular() {
    let dir = shop("plural");
    let toml = std::fs::read_to_string(dir.join("waterline.toml")).unwrap();
    put(&dir, "waterline.toml", &toml.replace("orders = [\"cart\"]\n", ""));
    let text = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).args(args).current_dir(&dir).output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let whole = text(&["--architecture"]);
    assert!(whole.contains("2 features own 5 of 6 source files; 1 unowned\n"), "{whole}");
    assert!(whole.contains("does not allow: 1 feature pair, 1 file edge (per pair"), "{whole}");
    assert!(whole.contains("from 1 entry file;"), "{whole}");
    let one = text(&["--architecture", "--within", "features/orders"]);
    assert!(one.contains("1 feature owns 1 of 1 source file; 0 unowned\n  orders       1 file\n"), "{one}");
    assert!(one.contains("does not allow: 0 feature pairs, 0 file edges (per pair"), "{one}");
    std::fs::remove_dir_all(&dir).unwrap();
}
