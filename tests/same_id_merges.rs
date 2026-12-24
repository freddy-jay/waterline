//! `--test-plan` on a change that keeps an item's id and makes it about something else: the merges that match by that id.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const CART: &str = "import { create } from 'zustand';
export const useCart = create((set) => ({
  lines: [],
  swapProduct: (id, productId) => set((s) => ({ lines: s.lines.map((l) => (l.id === id ? { ...l, productId } : l)) })),
  setCount: (id, count) => set((s) => ({ lines: s.lines.map((l) => (l.id === id ? { ...l, count } : l)) })),
  clearProduct: (id) => set((s) => ({ lines: s.lines.map((l) => (l.id === id ? { ...l, productId: null } : l)) })),
  replaceLine: (id, productId) => set((s) => ({ lines: s.lines.map((l) => (l.id === id ? { ...l, id: newId(), productId } : l)) })),
  freshLine: (id, productId) => set((s) => ({ lines: s.lines.map((l) => { const { id: old, ...rest } = l; return old === id ? { ...rest, productId } : l; }) })),
  renameProduct: (from, to) => set((s) => ({ lines: s.lines.map((l) => (l.productId === from ? { ...l, productId: to } : l)) })),
  linkLine: (id, remoteId) => set((s) => ({ lines: s.lines.map((l) => (l.id === id ? { ...l, remoteId } : l)) })),
  swapInPlace: (id, productId) => set((s) => { const line = s.lines.find((l) => l.id === id); line.productId = productId; return { lines: [...s.lines] }; }),
}));
";

const LISTS: &str = "export function mergeById(mine, theirs, both) {
  const byId = new Map(mine.map((x) => [x.id, x]));
  return theirs.map((x) => (byId.has(x.id) ? both(byId.get(x.id), x) : x));
}
";

const SYNC: &str = "import { mergeById } from './lists';
import { useCart } from './cart';
export const mergeCarts = (mine, theirs) =>
  mergeById(mine.lines, theirs.lines, (m, t) => ({ ...m, productId: t.productId, count: m.count + t.count }));
export const pull = (theirs) => useCart.setState({ lines: mergeCarts(useCart.getState(), theirs) });
";

/// Another store with a list of the same name.
const DRAFT: &str = "import { create } from 'zustand';
export const useDraft = create((set) => ({
  lines: [],
  swapDraft: (id, productId) => set((s) => ({ lines: s.lines.map((l) => (l.id === id ? { ...l, productId } : l)) })),
}));
";

const PAGE: &str = "import { useCart } from '../lib/cart';
import { useDraft } from '../lib/draft';
import { pull } from '../lib/sync';
export default function Page() {
  const swap = useCart((s) => s.swapProduct);
  const draft = useDraft((s) => s.swapDraft);
  return <Button onPress={() => { swap('1', '2'); draft('1', '2'); }} onLongPress={() => pull({ lines: [] })} />;
}
";

fn app(tag: &str, sync: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-merges-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, t) in [
        ("package.json", r#"{"dependencies":{"expo-router":"*","zustand":"*"}}"#),
        ("lib/cart.ts", CART),
        ("lib/draft.ts", DRAFT),
        ("lib/lists.ts", LISTS),
        ("lib/sync.ts", sync),
        ("app/index.tsx", PAGE),
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    dir
}

fn mixed(dir: &Path, target: &str) -> Value {
    let (v, code) = run_in(dir, &["--test-plan", target]);
    assert_eq!(code, 0, "{v}");
    v["plan"][0]["mixed_by_merge"].clone()
}

const SWAP: &str = "lib/cart.ts:useCart.swapProduct";

#[test]
fn names_the_merge_through_a_helper_with_a_callback() {
    let dir = app("helper", SYNC);
    let want = json!([{ "fields": ["productId"], "line": 4, "merge": "lib/sync.ts:mergeCarts", "file": "lib/sync.ts", "merge_line": 4, "by": "id", "combines": ["count"] }]);
    assert_eq!(mixed(&dir, SWAP), want);
    assert_eq!(mixed(&dir, "lib/cart.ts:useCart.swapInPlace")[0]["merge"], "lib/sync.ts:mergeCarts");
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&dir).args(["--test-plan", SWAP]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Changes productId, keeps id  :4\n    lib/sync.ts:mergeCarts:4  matches by id, takes productId from one copy and count from both\n"), "{text}");
}

#[test]
fn says_nothing_of_other_edits() {
    let dir = app("edits", SYNC);
    // Another count or no product, a new id, a product with another id, the line's own id elsewhere.
    for a in ["setCount", "clearProduct", "replaceLine", "freshLine", "renameProduct", "linkLine"] {
        assert_eq!(mixed(&dir, &format!("lib/cart.ts:useCart.{a}")), json!([]), "{a}");
    }
    assert_eq!(mixed(&dir, "lib/draft.ts:useDraft.swapDraft"), json!([]), "a list of another store");
}

#[test]
fn reads_merges_written_in_other_ways() {
    let ways = [
        ("loop", "  const byId = new Map(mine.lines.map((l) => [l.id, l]));
  const out = [];
  for (const t of theirs.lines) {
    const m = byId.get(t.id);
    out.push(m ? { ...t, count: m.count + t.count } : t);
  }
  return out;"),
        ("find", "  return mine.lines.map((m) => {
    const t = theirs.lines.find((x) => x.id === m.id);
    return t ? { ...m, notes: [...m.notes, ...t.notes] } : m;
  });"),
        ("in place", "  const out = mine.lines.map((l) => ({ ...l }));
  for (const t of theirs.lines) {
    const m = out.find((x) => x.id === t.id);
    if (m) m.count += t.count;
  }
  return out;"),
        ("constant", "  return mine.lines.map((m) => {
    const t = theirs.lines.find((x) => x.id === m.id);
    if (!t) return m;
    const counts = join(m.counts, t.counts);
    return { ...newest(m, t), counts: counts.all };
  });"),
    ];
    for (way, body) in ways {
        let sync = format!("import {{ useCart }} from './cart';\nexport function mergeCarts(mine, theirs) {{\n{body}\n}}\nexport const pull = (theirs) => useCart.setState({{ lines: mergeCarts(useCart.getState(), theirs) }});\n");
        let dir = app(&way.replace(' ', "-"), &sync);
        assert_eq!(mixed(&dir, SWAP)[0]["merge"], "lib/sync.ts:mergeCarts", "{way}");
    }
}

#[test]
fn says_nothing_of_merges_that_mix_nothing() {
    let ways = [
        ("compares", "(m, t) => (m.productId === t.productId ? { ...m, count: m.count + t.count } : t)"),
        ("chooses", "(m, t) => ({ ...m, productId: t.productId, count: t.count ?? m.count })"),
        ("one-copy", "(m, t) => ({ ...m, count: t.count })"),
        ("product-of-both", "(m, t) => ({ id: m.id, count: m.count + t.count })"),
    ];
    for (way, both) in ways {
        let dir = app(way, &SYNC.replace("(m, t) => ({ ...m, productId: t.productId, count: m.count + t.count })", both));
        assert_eq!(mixed(&dir, SWAP), json!([]), "{way}");
    }
    // By another field than the id that stays.
    let dir = app("by-product", &SYNC.replace("./lists", "./byProduct"));
    std::fs::write(dir.join("lib/byProduct.ts"), LISTS.replace("x.id", "x.productId")).unwrap();
    assert_eq!(mixed(&dir, SWAP), json!([]));
}

#[test]
fn with_a_diff_only_the_changed_function_counts() {
    let dir = app("diff", SYNC);
    let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap().status.success());
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "a"]);
    let changed = |from: &str, to: &str| {
        std::fs::write(dir.join("lib/cart.ts"), CART.replace(from, to)).unwrap();
        let (v, code) = run_in(&dir, &["--test-plan", "--diff", "main"]);
        assert_eq!(code, 0, "{v}");
        v["plan"].as_array().unwrap().iter().map(|i| i["mixed_by_merge"].as_array().unwrap().len()).sum::<usize>()
    };
    assert_eq!(changed("{ ...l, count }", "{ ...l, count: count + 1 }"), 0);
    assert_eq!(changed("{ ...l, productId } : l)) })),\n  setCount", "{ ...l, productId, name: '' } : l)) })),\n  setCount"), 1);
}
