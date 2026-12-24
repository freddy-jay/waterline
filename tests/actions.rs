//! Changed store actions: the review picks a screen that calls the action, not one that only reads the store (#117).

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;

const STORE: &str = "\
import { create } from 'zustand'
export const useBag = create((set, get) => ({
  count: 0,
  color: 'green',
  add: () => set((s) => ({ count: s.count + 1 })),
  addTwice: () => {
    get().add()
    get().add()
  },
  empty: () => set({ count: 0 }),
}))
";
const TOTAL: &str = "import { useBag } from '../store'\nexport default function Total() { return useBag((s) => s.count) }\n";
const SHADE: &str = "import { useBag } from '../store'\nexport default function Shade() { return useBag((s) => s.color) }\n";

struct Repo(PathBuf);

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Repo {
    /// A committed app: two screens that only read the store, and `files`.
    fn new(tag: &str, files: &[(&str, &str)]) -> Repo {
        let dir = std::env::temp_dir().join(format!("waterline-actions-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = Repo(dir);
        r.write("package.json", r#"{"name":"sample","dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#);
        r.write("store.ts", STORE);
        r.write("app/background.tsx", SHADE);
        r.write("app/total.tsx", TOTAL);
        for (f, t) in files {
            r.write(f, t);
        }
        r.git(&["init", "-q", "-b", "main"]);
        r.git(&["add", "-A"]);
        r.git(&["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "base"]);
        r
    }

    fn git(&self, args: &[&str]) {
        assert!(Command::new("git").args(args).current_dir(&self.0).output().unwrap().status.success(), "git {args:?}");
    }

    fn write(&self, f: &str, text: &str) {
        let p = self.0.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn edit(&self, f: &str, from: &str, to: &str) -> &Repo {
        let t = std::fs::read_to_string(self.0.join(f)).unwrap();
        assert!(t.contains(from));
        self.write(f, &t.replace(from, to));
        self
    }

    fn review(&self) -> Value {
        run_in(&self.0, &["--review", "--diff", "HEAD"]).0
    }

    fn target(&self, t: &str) -> Value {
        run_in(&self.0, &["--review", t]).0
    }

    fn text(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    }
}

/// The URLs to open on the web, each with what it covers and runs.
fn picks(v: &Value) -> Vec<(String, Value, Value)> {
    let of = |p: &Value| (p["screen"]["url"].as_str().unwrap().to_string(), p["covers"].clone(), p["runs"].clone());
    v["verify"]["web"].as_array().unwrap().iter().map(of).collect()
}

fn action<'v>(v: &'v Value, name: &str) -> &'v Value {
    v["actions"]["list"].as_array().unwrap().iter().find(|a| a["action"] == name).unwrap_or_else(|| panic!("{name}: {}", v["actions"]))
}

/// The screens and callers of the one changed action when a screen at `/edit` holds `code`.
fn with_screen(tag: &str, code: &str) -> Value {
    let r = Repo::new(tag, &[("app/edit.tsx", code)]);
    action(&r.target("store.ts:useBag.add"), "add").clone()
}

fn is_called(tag: &str, code: &str) {
    let a = with_screen(tag, code);
    assert_eq!(a["status"], "called", "{code}\n{a}");
    assert_eq!(a["screens"][0]["screen"]["url"], "/edit", "{code}\n{a}");
}

/// Not confirmed, and the place is named.
fn is_lost(tag: &str, code: &str) {
    let a = with_screen(tag, code);
    assert_eq!(a["status"], "unresolved", "{code}\n{a}");
    assert_eq!(a["not_followed"].as_array().unwrap().len(), 1, "{code}\n{a}");
}

const UPDATE: &str = "import { useBag } from '../store'\nexport default function Edit() { return <button onClick={() => useBag.getState().add()} /> }\n";

#[test]
fn the_review_picks_the_caller() {
    let r = Repo::new("caller", &[("app/update.tsx", UPDATE)]);
    let v = r.edit("store.ts", "s.count + 1", "s.count + 2").review();
    let id = "store.ts:useBag.add";
    assert_eq!(picks(&v), [("/update".to_string(), json!([]), json!([id]))]);
    // The reach of the store stays, as context.
    assert_eq!(v["changed"][0]["draws"], 3);
    assert_eq!(v["actions"]["checks"], "invocation");
    let a = action(&v, "add");
    assert_eq!((&a["id"], &a["line"], &a["status"]), (&json!(id), &json!(5), &json!("called")));
    assert_eq!(a["callers"][0]["id"], "app/update.tsx:Edit");
    assert_eq!(a["screens"].as_array().unwrap().len(), 1);
    let t = r.text(&["--review", "--diff", "HEAD"]);
    assert!(t.contains("  all platforms: /total, /update\n") && t.contains("/update  starts it, runs useBag.add, called by Edit (app/update.tsx:2)"), "{t}");
    assert!(t.contains("a visit checks that the action runs, not what it changes on other screens"), "{t}");
    assert!(!t.contains("covers useBag"), "{t}");
    let c = run_in(&r.0, &["--review", "--compact", "--diff", "HEAD"]).0;
    assert_eq!(c["verify"]["web"][0]["runs"], json!([id]));
    // The visits to plan are the caller's too.
    let s = run_in(&r.0, &["--scenarios", "--diff", "HEAD"]).0;
    assert!(s["scenarios"].as_array().unwrap().iter().all(|s| s["screen"]["url"] == "/update" || s["screen"] == "/update"), "{s}");
}

#[test]
fn no_caller_is_said_and_no_reader_is_suggested() {
    let r = Repo::new("none", &[("app/update.tsx", UPDATE)]);
    let v = r.edit("store.ts", "set({ count: 0 })", "set({ count: 1 })").review();
    assert_eq!(picks(&v), []);
    let a = action(&v, "empty");
    assert_eq!((&a["status"], &a["why"]), (&json!("unresolved"), &json!("no call to it was found")));
    let t = r.text(&["--review", "--diff", "HEAD"]);
    assert!(t.contains("no screen to check it on: no call to it was found"), "{t}");
    assert!(!t.contains("covers"), "{t}");
}

#[test]
fn state_keeps_its_readers() {
    let r = Repo::new("state", &[("app/update.tsx", UPDATE)]);
    let v = r.edit("store.ts", "'green'", "'blue'").review();
    assert_eq!(v["actions"], Value::Null);
    assert_eq!(picks(&v)[0].1, json!(["store.ts:useBag"]));
    // State and an action: the store row is covered, and the action's caller is opened, in one visit.
    let v = r.edit("store.ts", "s.count + 1", "s.count + 2").review();
    assert_eq!(picks(&v), [("/update".to_string(), json!(["store.ts:useBag"]), json!(["store.ts:useBag.add"]))]);
}

#[test]
fn a_store_of_state_only_keeps_its_readers() {
    let store = "import { create } from 'zustand'\nexport const useAsked = create(() => ({ ids: {}, n: 1 }))\n";
    let reads = "import { useAsked } from '../asked'\nexport default function Asked() { return useAsked((s) => s.ids) }\n";
    let r = Repo::new("plain", &[("asked.ts", store), ("app/asked.tsx", reads)]);
    let v = r.edit("asked.ts", "n: 1", "n: 2").review();
    assert_eq!(v["actions"], Value::Null);
    assert_eq!(picks(&v), [("/asked".to_string(), json!(["asked.ts:useAsked"]), Value::Null)]);
}

#[test]
fn an_action_called_by_another_goes_through_it() {
    let code = "import { useBag } from '../store'\nexport default function Two() { return <button onClick={useBag((s) => s.addTwice)} /> }\n";
    let a = with_screen("through", code);
    assert_eq!(a["status"], "called", "{a}");
    assert_eq!(a["callers"][0]["through"], json!(["useBag.addTwice"]));
}

#[test]
fn ways_to_call_an_action() {
    let s = |body: &str| format!("import {{ useBag }} from '../store'\nimport {{ useShallow }} from 'zustand/react/shallow'\nexport default function Edit() {{ {body} }}\n");
    is_called("selector", &s("const add = useBag((s) => s.add); return <button onClick={() => add()} />"));
    is_called("handler", &s("const add = useBag((s) => s.add); return <button onClick={add} />"));
    is_called("whole", &s("const { add } = useBag(); return <button onClick={add} />"));
    is_called("member", &s("const bag = useBag(); return <button onClick={() => bag.add?.()} />"));
    is_called("shallow", &s("const { more } = useBag(useShallow((s) => ({ more: s.add, n: s.count }))); return <button onClick={more} />"));
    is_called("array", &s("const [n, add] = useBag(useShallow((s) => [s.count, s.add])); return <button onClick={add}>{n}</button>"));
    is_called("effect", &s("const add = useBag((s) => s.add); useEffect(() => { add() }, [add]); return null"));
    is_called("rest", &s("const { count, ...bag } = useBag.getState(); return <button onClick={() => bag.add()} />"));
    is_called("getter", &s("const bag = useBag.getState; return <button onClick={() => bag().add()} />"));
    is_called("namespace", "import * as bag from '../store'\nexport default function Edit() { return <button onClick={() => bag.useBag.getState().add()} /> }\n");
}

#[test]
fn what_cannot_be_followed_is_not_claimed() {
    let s = |body: &str| format!("import {{ useBag }} from '../store'\nexport default function Edit() {{ {body} }}\n");
    is_lost("prop", &s("const add = useBag((s) => s.add); return <Row add={add} />"));
    is_lost("pass", &s("const bag = useBag(); return save(bag)"));
    is_lost("key", &s("return <button onClick={() => useBag.getState()[kind]()} />"));
    is_lost("wrap", &s("return <button onClick={() => call(useBag)} />"));
    // Reading other parts of the store is no lead at all.
    let a = with_screen("other", &s("const { count } = useBag(); return count"));
    assert_eq!(a["not_followed"], json!([]));
    // A local of the same name is another function.
    let a = with_screen("local", &s("const add = () => 1; return <button onClick={add}>{useBag((s) => s.count)}</button>"));
    assert_eq!((&a["status"], &a["not_followed"]), (&json!("unresolved"), &json!([])));
}

#[test]
fn a_hook_that_returns_the_action_leads_to_its_callers() {
    let hook = "import { useBag } from './store'\nexport const useCart = () => ({ n: useBag((s) => s.count), add: useBag((s) => s.add) })\n";
    let calls = "import { useCart } from '../cart'\nexport default function Edit() { const { add } = useCart(); return <button onClick={add} /> }\n";
    let reads = "import { useCart } from '../cart'\nexport default function Badge() { return useCart().n }\n";
    let r = Repo::new("hook", &[("cart.ts", hook), ("app/a-badge.tsx", reads), ("app/edit.tsx", calls)]);
    let v = r.target("store.ts:useBag.add");
    let a = action(&v, "add");
    // Only the screen that uses the action it returns, not the one that reads the count.
    let urls: Vec<&Value> = a["screens"].as_array().unwrap().iter().map(|s| &s["screen"]["url"]).collect();
    assert_eq!(urls, ["/edit"], "{a}");
    assert_eq!(a["callers"][0]["through"], json!(["useCart"]));
}

#[test]
fn another_store_that_calls_it_does_not_lend_its_readers() {
    let order = "import { create } from 'zustand'\nimport { useBag } from './store'\nexport const useOrder = create(() => ({\n  open: false,\n  send: () => useBag.getState().add(),\n}))\n";
    let reads = "import { useOrder } from '../order'\nexport default function Status() { return useOrder((s) => s.open) }\n";
    let sends = "import { useOrder } from '../order'\nexport default function Send() { return <button onClick={() => useOrder.getState().send()} /> }\n";
    let r = Repo::new("stores", &[("order.ts", order), ("app/a-status.tsx", reads)]);
    let a = action(&r.target("store.ts:useBag.add"), "add").clone();
    assert_eq!((&a["status"], &a["screens"]), (&json!("unresolved"), &json!([])), "{a}");
    r.write("app/send.tsx", sends);
    let a = action(&r.target("store.ts:useBag.add"), "add").clone();
    assert_eq!(a["screens"][0]["screen"]["url"], "/send");
    assert_eq!(a["screens"].as_array().unwrap().len(), 1);
    assert_eq!(a["callers"][0]["through"], json!(["useOrder.send"]));
}

#[test]
fn middleware_slices_and_nested_actions() {
    let slice = "export const createLines = (set, get) => ({\n  lines: [],\n  actions: {\n    push: () => set({}),\n  },\n})\n";
    let store = "import { create } from 'zustand'\nimport { persist } from 'zustand/middleware'\nimport { createLines } from './lines'\nexport const useCart = create()(persist((...a) => ({\n  ...createLines(...a),\n  wipe: () => a[0]({}),\n}), { name: 'cart', partialize: (s) => ({ lines: s.lines }) }))\n";
    let calls = "import { useCart } from '../cart'\nexport default function Edit() { const { push } = useCart((s) => s.actions); return <button onClick={push} /> }\n";
    let reads = "import { useCart } from '../cart'\nexport default function Lines() { return useCart((s) => s.lines) }\n";
    let r = Repo::new("slice", &[("lines.ts", slice), ("cart.ts", store), ("app/edit.tsx", calls), ("app/a-lines.tsx", reads)]);
    let v = r.edit("lines.ts", "push: () => set({})", "push: () => set({ lines: [1] })").review();
    assert_eq!(picks(&v), [("/edit".to_string(), json!([]), json!(["lines.ts:createLines.actions.push"]))]);
    let e = r.target("cart.ts:useCart.wipe");
    assert_eq!(action(&e, "wipe")["status"], "unresolved");
}

#[test]
fn a_store_that_cannot_be_read_is_said() {
    let store = "import { create } from 'zustand'\nexport const useOdd = create(\n  build(\n    1,\n  ),\n)\n";
    let reads = "import { useOdd } from '../odd'\nexport default function Odd() { return useOdd((s) => s.x) }\n";
    let r = Repo::new("odd", &[("odd.ts", store), ("app/odd.tsx", reads)]);
    let v = r.edit("odd.ts", "1", "2").review();
    assert_eq!(picks(&v), []);
    assert_eq!(v["actions"]["list"][0]["status"], "unresolved");
}

#[test]
fn a_target_names_an_action() {
    let r = Repo::new("target", &[("app/update.tsx", UPDATE)]);
    let v = run_in(&r.0, &["--impact", "store.ts:useBag.add"]).0;
    assert_eq!(action(&v, "add")["screens"][0]["screen"]["url"], "/update");
    let t = r.text(&["--impact", "store.ts:useBag.add"]);
    assert!(t.contains("open /update\n"), "{t}");
    let t = r.text(&["--review", "store.ts:useBag.nope"]);
    assert!(t.contains("store.ts:useBag has no action nope (it has add, addTwice, empty)"), "{t}");
    let t = r.text(&["--review", "app/total.tsx:Total.x"]);
    assert!(t.contains("not a Zustand store"), "{t}");
}

#[test]
fn a_barrel_and_a_default_export_are_the_store() {
    let barrel = "export { useBag as useCart } from '../store'\n";
    let calls = "import { useCart } from '../lib'\nexport default function Edit() { return <button onClick={() => useCart.getState().add()} /> }\n";
    let r = Repo::new("barrel", &[("lib/index.ts", barrel), ("app/edit.tsx", calls)]);
    let v = r.target("store.ts:useBag.add");
    assert_eq!(action(&v, "add")["screens"][0]["screen"]["url"], "/edit", "{}", v["actions"]);
    // A default import, under any name.
    let r = Repo::new("default", &[
        ("bag.ts", "import create from 'zustand'\nconst useB = create(() => ({ add: () => 1 }))\nexport default useB\n"),
        ("app/edit.tsx", "import useAny from '../bag'\nexport default function Edit() { return <button onClick={() => useAny.getState().add()} /> }\n"),
    ]);
    assert_eq!(action(&r.target("bag.ts:useB.add"), "add")["screens"][0]["screen"]["url"], "/edit");
}
