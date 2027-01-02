//! `--test-plan` on an answer that is saved after a wait, though what it was asked for may have changed.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const CART: &str = "import { create } from 'zustand';
import { db } from '../lib/db';
export const useCart = create((set, get) => ({
  cartId: null,
  guests: [],
  settings: {},
  byCart: {},
  setGuests: (guests) => set({ guests }),
  setChecked: (cartId, guests) => set((s) => (s.cartId === cartId ? { guests } : s)),
  setSettings: (settings) => set({ settings }),
  close: () => set({ cartId: null, guests: [] }),
  load: async () => {
    const rows = await db.list(get().cartId);
    set({ guests: rows });
  },
  loadOnce: async () => {
    const { cartId } = get();
    const rows = await db.list(cartId);
    if (get().cartId === cartId) set({ guests: rows });
  },
}));
";

/// Each is the body of a function in a file of its own lines.
const QUIET: &[(&str, &str)] = &[
    ("readAgain", "const { cartId } = useCart.getState(); const rows = await db.list(cartId); if (!rows || useCart.getState().cartId !== cartId) return; useCart.getState().setGuests(rows);"),
    ("updater", "const { cartId } = useCart.getState(); const rows = await db.list(cartId); useCart.setState((s) => (s.cartId === cartId ? { guests: rows } : s));"),
    ("byAction", "const { cartId } = useCart.getState(); const rows = await db.list(cartId); useCart.getState().setChecked(cartId, rows);"),
    ("byKey", "const { cartId } = useCart.getState(); const rows = await db.list(cartId); useCart.setState((s) => ({ byCart: { ...s.byCart, [cartId]: rows } }));"),
    ("counter", "const run = ++latestRun; const { cartId } = useCart.getState(); const rows = await db.list(cartId); if (run !== latestRun) return; useCart.setState({ guests: rows });"),
    ("cancelled", "const { cartId } = useCart.getState(); const rows = await db.list(cartId); if (signal.aborted) return; useCart.setState({ guests: rows });"),
    ("withSignal", "const { cartId } = useCart.getState(); const rows = await db.list(cartId, { signal }); useCart.setState({ guests: rows });"),
    ("localCheck", "const { cartId } = useCart.getState(); const still = () => useCart.getState().cartId === cartId; const rows = await db.list(cartId); if (!still()) return; useCart.setState({ guests: rows });"),
    ("noAnswer", "const { cartId } = useCart.getState(); await db.list(cartId); useCart.setState({ guests: [] });"),
    ("onlyThoseThere", "const { cartId } = useCart.getState(); const row = await db.list(cartId); useCart.setState((s) => ({ guests: s.guests.map((g) => (g.id === row.id ? row : g)) }));"),
    ("noWait", "const { cartId } = useCart.getState(); const rows = db.list(cartId); useCart.setState({ guests: rows });"),
    ("notAsked", "const { cartId } = useCart.getState(); if (!cartId) return; const rows = await db.list(); useCart.setState({ guests: rows });"),
    ("setting", "const { settings } = useCart.getState(); const rows = await db.list(settings.sort); useCart.setState({ guests: rows });"),
    ("neverChanges", "const { byCart } = useCart.getState(); const rows = await db.list(byCart); useCart.setState({ guests: rows });"),
    ("otherWay", "const { cartId } = useCart.getState(); if (signal) { await db.list(cartId); return; } else { useCart.setState({ guests: [cartId] }); }"),
];

const LOUD: &[(&str, &str)] = &[
    ("refresh", "const { cartId } = useCart.getState(); const { data } = await db.list(cartId); if (!data) return; useCart.getState().setGuests(data.map((g) => g.name));"),
    ("whole", "const state = useCart.getState(); const url = `/carts/${state.cartId}`; const rows = await db.list(url); useCart.setState({ guests: rows });"),
    ("then", "const { cartId } = useCart.getState(); db.list(cartId).then((rows) => useCart.setState({ guests: rows }));"),
    ("inLoop", "const { cartId } = useCart.getState(); const all = []; for (const p of [1, 2]) { const page = await db.list(cartId, p); all.push(...page); } useCart.setState({ guests: all });"),
    ("waitsAgain", "const { cartId } = useCart.getState(); const rows = await db.list(cartId); if (useCart.getState().cartId !== cartId) return; const more = await db.more(rows); useCart.setState({ guests: more.concat(rows) });"),
    // The check is on a way that ends.
    ("checkedElsewhere", "const { cartId } = useCart.getState(); const rows = await db.list(cartId); if (!rows) { await db.more(); return; } useCart.setState({ guests: rows });"),
];

fn app(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-late-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let code = |list: &[(&str, &str)]| {
        let of = |(name, body): &(&str, &str)| format!("export async function {name}(signal) {{\n  {}\n}}\n", body.replace("; ", ";\n  "));
        format!("import {{ db }} from './db';\nimport {{ useCart }} from '../store/cart';\nlet latestRun = 0;\n{}", list.iter().map(of).collect::<String>())
    };
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*"}}"#.to_string()),
        ("waterline.toml", "adapter = \"expo-router\"\n".into()),
        ("store/cart.ts", CART.into()),
        ("lib/db.ts", "export const db = connect('u');\n".into()),
        ("lib/loud.ts", code(LOUD)),
        ("lib/quiet.ts", code(QUIET)),
        ("app/cart.tsx", "import { useCart } from '../store/cart';\nimport { refresh } from '../lib/loud';\nexport default function Cart() {\n  const close = useCart((s) => s.close);\n  const set = useCart((s) => s.setSettings);\n  return <Button onPress={() => { refresh(); close(); set({}); }} />;\n}\n".into()),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

/// The late answers of each declaration of a file, by name.
fn late(dir: &Path, file: &str) -> Vec<(String, Value)> {
    let (v, code) = run_in(dir, &["--test-plan", file]);
    assert_eq!(code, 0, "{v}");
    let of = |i: &Value| (i["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string(), i["late_answers"].clone());
    v["plan"].as_array().unwrap().iter().map(of).collect()
}

#[test]
fn says_it() {
    let dir = app("loud");
    let found = late(&dir, "lib/loud.ts");
    for (name, _) in LOUD {
        let l = &found.iter().find(|f| f.0 == *name).unwrap().1;
        assert_eq!(l.as_array().unwrap().len(), 1, "{name}: {l}");
        assert_eq!((&l[0]["store"], &l[0]["asks_with"], &l[0]["writes"]), (&json!("store/cart.ts:useCart"), &json!(["cartId"]), &json!(["guests"])), "{name}");
        assert_eq!(l[0]["changed_by"], json!([{ "id": "store/cart.ts:useCart.close", "line": 11, "clears": true }]), "{name}");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", "lib/loud.ts:refresh"]).output().unwrap();
    let t = String::from_utf8(out.stdout).unwrap();
    let want = "  Waits between reading and writing
    :5  reads cartId of useCart, :6 waits, :8 writes guests of useCart; cartId is not read again after the wait
      test: let close (store/cart.ts:11) clear it while the answer is out
";
    assert!(t.contains(want), "{t}");
}

#[test]
fn stays_quiet() {
    let found = late(&app("quiet"), "lib/quiet.ts");
    for (name, _) in QUIET {
        assert_eq!(found.iter().find(|f| f.0 == *name).unwrap().1, json!([]), "{name}");
    }
}

#[test]
fn in_an_action_of_the_store() {
    let found = late(&app("action"), "store/cart.ts:useCart.load");
    assert_eq!(found.len(), 1);
    let l = &found[0].1[0];
    assert_eq!((&l["read"], &l["wait"], &l["write"]), (&json!(13), &json!(13), &json!(14)), "{l}");
    assert_eq!(late(&app("action-once"), "store/cart.ts:useCart.loadOnce")[0].1, json!([]));
}

#[test]
fn only_changed_functions_of_a_diff() {
    let dir = app("diff");
    let git = |args: &[&str]| assert!(Command::new("git").current_dir(&dir).args(["-c", "user.name=a", "-c", "user.email=a@example.com", "-c", "core.hooksPath=/dev/null"]).args(args).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "one"]);
    let file = dir.join("store/cart.ts");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("byCart: {},", "byCart: { a: 1 },")).unwrap();
    let count = |dir: &Path| {
        let (v, _) = run_in(dir, &["--test-plan", "--diff", "HEAD"]);
        v["plan"].as_array().unwrap().iter().map(|i| i["late_answers"].as_array().unwrap().len()).sum::<usize>()
    };
    assert_eq!(count(&dir), 0);
    std::fs::write(&file, text.replace("set({ guests: rows });\n  },\n  loadOnce", "set({ guests: rows ?? [] });\n  },\n  loadOnce")).unwrap();
    assert_eq!(count(&dir), 1);
}
