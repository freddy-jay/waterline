//! The surface layer: what a user meets that is not a route. Bottom sheets, menus, modals and dialogs, alerts,
//! toasts and notice cards become nodes of their own, so "what does this screen open?" and "where can this sheet be
//! opened from?" have an answer.
//!
//! How a surface is found, every rule configurable under `[surfaces]` in waterline.toml:
//! - A named surface: a component whose name ends in a surface suffix (`FinishSheet`, `RowMenu`, `DeleteDialog`)
//!   and that renders a primitive of a kind (`Sheet`, `Modal`, `Menu`, from a package or the app's own) or another
//!   named surface. `XContent` is part of `X`, and a platform file (`X.ios.tsx`) is the same surface.
//! - A call: `Alert.alert('Delete set?')`, or a configured wrapper (`confirmDelete({ title: 'Delete set?' })`),
//!   is `alert:<Owner>/<title>`, where the owner is the declaration that makes the call.
//! - A primitive drawn by a component that is no named surface: `<Modal title="Finish?" />` in `Workout` is
//!   `modal:Workout/Finish?`, or `modal:Workout` with no title.
//! - A notice: each key of a configured object of cards is `notice:<key>`. The object is a top-level `const`
//!   (`src/notices.ts:CARDS`) or a local of a function (`src/NoticeSlot.tsx:NoticeSlot.cards`), and the components
//!   its values draw are inside the notice. A spec that matches nothing is a problem, reported by `--surfaces` and
//!   `--doctor`.
//!
//! A surface is on the screens that draw one of its nodes, as any declaration is. Which control opens it comes later.

pub mod covers;
pub mod edges;
pub mod far;
mod fields;
pub mod items;
pub mod journeys;
pub mod scan;
pub mod scope;
pub mod texts;
pub mod titles;
pub mod triggers;
pub mod unfollowed;
pub mod wrappers;

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use waterline_core::{INIT, TYPE_ONLY};

use crate::report::Report;
use edges::{Edges, To};

/// The kinds of surface, in the order they are listed.
pub const KINDS: [&str; 6] = ["sheet", "menu", "modal", "alert", "toast", "notice"];

/// `[surfaces]` as written in waterline.toml. Every key is optional; a given list replaces the default.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RulesFile {
    /// Kind to the component names that are that kind of primitive: `sheet = ["Sheet", "ActionSheet"]`.
    pub primitives: Option<BTreeMap<String, Vec<String>>>,
    /// Kind to the calls that show one: `alert = ["Alert.alert", "confirmDelete"]`.
    pub calls: Option<BTreeMap<String, Vec<String>>>,
    /// Name endings that make a component a named surface.
    pub suffixes: Option<Vec<String>>,
    /// Objects of notice cards, as `file:Name` or `file:Function.name`: each key is a notice.
    pub notices: Option<Vec<String>>,
    /// A JSON file of translations (`src/locales/en.json`) that labels a control written as `t('key')`.
    pub locale: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Rules {
    pub primitives: Vec<(String, Vec<String>)>,
    pub calls: Vec<(String, Vec<String>)>,
    pub suffixes: Vec<String>,
    pub notices: Vec<String>,
    pub locale: Option<String>,
}

const DEFAULT_PRIMITIVES: [(&str, &[&str]); 4] = [
    ("sheet", &["Sheet", "BottomSheet", "BottomSheetModal", "ActionSheet"]),
    ("menu", &["Menu", "ContextMenu", "DropdownMenu"]),
    ("modal", &["Modal", "Dialog"]),
    ("toast", &["Toast"]),
];
const DEFAULT_CALLS: [(&str, &[&str]); 2] = [("alert", &["Alert.alert", "Alert.prompt"]), ("toast", &["Toast.show"])];
const DEFAULT_SUFFIXES: [&str; 9] = ["Sheet", "Menu", "Dialog", "Modal", "Toast", "Popover", "Picker", "Prompt", "Viewer"];

/// The kind a suffix stands for when the primitive it renders does not say.
fn suffix_kind(suffix: &str) -> &'static str {
    match suffix {
        "Sheet" | "Picker" => "sheet",
        "Menu" | "Popover" => "menu",
        "Toast" => "toast",
        "Prompt" => "alert",
        _ => "modal",
    }
}

impl Rules {
    pub fn from_file(f: Option<RulesFile>) -> Result<Rules> {
        let f = f.unwrap_or_default();
        let table = |given: Option<BTreeMap<String, Vec<String>>>, default: &[(&str, &[&str])], what: &str| -> Result<Vec<(String, Vec<String>)>> {
            let t: Vec<(String, Vec<String>)> = match given {
                Some(t) => t.into_iter().collect(),
                None => default.iter().map(|(k, v)| (k.to_string(), v.iter().map(|s| s.to_string()).collect())).collect(),
            };
            for (k, _) in &t {
                if !KINDS.contains(&k.as_str()) {
                    bail!("surfaces.{what}.{k}: not a surface kind (one of {})", KINDS.join(", "));
                }
            }
            Ok(t)
        };
        Ok(Rules {
            primitives: table(f.primitives, &DEFAULT_PRIMITIVES, "primitives")?,
            calls: table(f.calls, &DEFAULT_CALLS, "calls")?,
            suffixes: f.suffixes.unwrap_or_else(|| DEFAULT_SUFFIXES.iter().map(|s| s.to_string()).collect()),
            notices: f.notices.unwrap_or_default(),
            locale: f.locale,
        })
    }

    fn primitive_kind(&self, name: &str) -> Option<&str> {
        self.primitives.iter().find(|(_, names)| names.iter().any(|n| n == name)).map(|(k, _)| k.as_str())
    }

    fn call_kind(&self, callee: &str) -> Option<&str> {
        self.calls.iter().find(|(_, names)| names.iter().any(|n| n == callee)).map(|(k, _)| k.as_str())
    }

    /// What to configure before a popup of that id can exist: its kind has no notices, or no primitives and no calls.
    pub fn missing(&self, id: &str) -> Option<String> {
        let (kind, _) = id.split_once(':')?;
        if !KINDS.contains(&kind) {
            return None;
        }
        if kind == "notice" {
            return self.notices.is_empty().then(|| "no notices are configured; name them with `notices` under `[surfaces]`".into());
        }
        let has = |t: &[(String, Vec<String>)]| t.iter().any(|(k, names)| k == kind && !names.is_empty());
        (!has(&self.primitives) && !has(&self.calls))
            .then(|| format!("no {kind} is configured; name its components in `primitives` or its calls in `calls` under `[surfaces]`"))
    }

    /// The surface name a component stands for (`FinishSheetContent` is `FinishSheet`) and its suffix, when its
    /// name ends in one.
    fn named<'n>(&self, name: &'n str) -> Option<(&'n str, &str)> {
        let base = name.strip_suffix("Content").unwrap_or(name);
        self.suffixes.iter().find(|s| base.len() > s.len() && base.ends_with(s.as_str())).map(|s| (base, s.as_str()))
    }
}

#[derive(Debug, Clone)]
pub struct Surface {
    pub id: String,
    pub kind: &'static str,
    /// `FinishSheet`, `Delete set?`, or the notice key.
    pub name: String,
    /// The declarations that are this surface (its platform files and `XContent` parts), or that show it.
    pub nodes: Vec<u32>,
    /// What found it: `renders Sheet`, `calls Alert.alert`, `key of CARDS`.
    pub how: String,
    /// Declarations whose moves leave from it: for a notice the components its card draws (`ResumeCard`), for a
    /// drawn primitive the component when it draws only popups.
    pub inside: Vec<u32>,
    /// Other ids a journey may use for it: `alert:<helper>/<title>`, or the id with no title or with its key.
    pub aliases: Vec<String>,
}

impl Surface {
    /// A component of its own (`FinishSheet`), not a call or a key: its declarations are the popup itself.
    pub fn is_named(&self) -> bool {
        self.how.starts_with("renders")
    }
}

pub struct Surfaces {
    pub list: Vec<Surface>,
    /// Translation keys to text, from the configured locale file.
    pub locale: Option<Value>,
    /// Configured rules that matched nothing or clash: `notices: src/x.tsx:cards: ...`.
    pub problems: Vec<String>,
}

fn kind_static(k: &str) -> &'static str {
    KINDS.iter().find(|x| **x == k).copied().unwrap_or("modal")
}

fn is_component(name: &str) -> bool {
    name != INIT && name.starts_with(|c: char| c.is_ascii_uppercase()) && name.chars().any(|c| c.is_ascii_lowercase())
}

/// `app/workout.tsx` is `workout`: the owner name of a call at a file's top level.
fn file_stem(f: &str) -> &str {
    f.rsplit('/').next().unwrap_or("").split('.').next().unwrap_or("")
}

/// The declarations a screen's code reaches at runtime.
fn reach(rep: &Report, si: u32) -> HashSet<u32> {
    let mut seen: HashSet<u32> = rep.built.graph.screens[si as usize].nodes.iter().copied().collect();
    let mut stack: Vec<u32> = seen.iter().copied().collect();
    while let Some(n) = stack.pop() {
        for (t, f) in rep.engine.deps(n) {
            if f & TYPE_ONLY == 0 && seen.insert(t) {
                stack.push(t);
            }
        }
    }
    seen
}

fn dir_of(f: &str) -> &str {
    f.rsplit_once('/').map_or("", |(d, _)| d)
}

/// The name a call or an element is listed under: its declaration, or the file at the top level.
fn owner_name<'r>(rep: &'r Report, n: u32) -> &'r str {
    match rep.built.graph.node_name[n as usize].as_str() {
        INIT => file_stem(rep.file(rep.built.graph.node_file[n as usize])),
        name => name,
    }
}

fn id_of(kind: &str, owner: &str, title: Option<&str>) -> String {
    match title {
        Some(t) => format!("{kind}:{owner}/{t}"),
        None => format!("{kind}:{owner}"),
    }
}

/// `a.b.c` in nested JSON, or the flat key.
pub fn lookup(v: &Value, key: &str) -> Option<String> {
    if let Some(s) = v.get(key).and_then(Value::as_str) {
        return Some(s.to_string());
    }
    key.split('.').try_fold(v, |v, k| v.get(k)).and_then(Value::as_str).map(String::from)
}

/// Translation keys to text, from the configured locale file.
pub fn locale(rep: &Report) -> Option<Value> {
    let text = std::fs::read_to_string(rep.cfg.root.join(rep.cfg.surfaces.locale.as_ref()?)).ok()?;
    serde_json::from_str(&text).ok()
}

/// A title as a reader sees it: `t(key)` resolved through the locale, when it can be.
fn shown_title(locale: Option<&Value>, title: &str) -> String {
    let key = title.strip_prefix("t(").and_then(|r| r.strip_suffix(')'));
    key.and_then(|k| lookup(locale?, k)).unwrap_or_else(|| title.to_string())
}

/// Packages of icons, where `Menu` is a picture and not a menu.
fn is_icons(spec: &str) -> bool {
    ["icon", "lucide", "phosphor", "feather"].iter().any(|w| spec.contains(w))
}

pub fn find<'r>(rep: &'r Report) -> Surfaces {
    let g = &rep.built.graph;
    let rules = &rep.cfg.surfaces;
    let file_of = |n: u32| rep.file(g.node_file[n as usize]);
    let runtime = |n: u32| rep.engine.deps(n).filter(|(_, f)| f & TYPE_ONLY == 0).map(|(t, _)| t);
    // The primitive kinds a node renders directly: a package component or an app declaration of that name.
    let renders = |n: u32| -> Vec<(&'r str, String)> {
        let mut out: Vec<(&'r str, String)> = Vec::new();
        for (spec, imported) in rep.built.packages.get(&n).into_iter().flatten() {
            if let Some(k) = rules.primitive_kind(imported).filter(|_| !is_icons(spec)) {
                out.push((k, imported.clone()));
            }
        }
        for t in runtime(n) {
            let name = &g.node_name[t as usize];
            if let Some(k) = rules.primitive_kind(name) {
                out.push((k, name.clone()));
            }
        }
        out
    };

    // How deep a node draws an element of that name: its least depth, or none.
    let depth = |n: u32, name: &str| -> Option<u32> {
        rep.built.elements.get(&n).into_iter().flatten().filter(|(e, ..)| e == name).map(|(_, d, _)| *d).min()
    };
    // Of the primitives a named surface renders, the one of its suffix's kind (`ShareSheet` rendering `Sheet`, with a
    // `PopUp` for a row), else the outermost.
    let outermost = |n: u32, found: Vec<(&'r str, String)>| -> Option<(&'r str, String)> {
        let own = rules.named(&g.node_name[n as usize]).map(|(_, s)| suffix_kind(s));
        let by_depth = |(_, name): &(&str, String)| depth(n, name).unwrap_or(u32::MAX);
        let suffixed: Vec<&(&str, String)> = found.iter().filter(|(k, _)| Some(*k) == own).collect();
        match suffixed.into_iter().min_by_key(|x| by_depth(x)) {
            Some(x) => Some(x.clone()),
            None => found.into_iter().min_by_key(by_depth),
        }
    };

    // Named surfaces: components ending in a suffix that render a primitive, or another named surface (repeat until
    // nothing is added, so `FinishSheet` around `ConfirmSheet` around `Sheet` is found).
    let candidates: Vec<u32> = (0..g.node_name.len() as u32)
        .filter(|&n| {
            let name = &g.node_name[n as usize];
            let f = file_of(n);
            is_component(name)
                && rules.named(name).is_some()
                && rules.primitive_kind(name).is_none()
                && !rep.built.reexports.contains(&n)
                && !crate::config::is_test_file(f)
        })
        .collect();
    let mut kind_of: HashMap<u32, (&str, String)> = HashMap::default();
    loop {
        let mut added = false;
        for &n in &candidates {
            if kind_of.contains_key(&n) {
                continue;
            }
            let found = outermost(n, renders(n)).or_else(|| {
                runtime(n).find_map(|t| kind_of.get(&t).map(|(k, _)| (*k, g.node_name[t as usize].clone())))
            });
            if let Some((k, via)) = found {
                // A suffix that names a kind wins over a generic primitive (`DeletePrompt` rendering `Modal`).
                let (_, suffix) = rules.named(&g.node_name[n as usize]).unwrap();
                let k = if suffix == "Prompt" { "alert" } else { k };
                kind_of.insert(n, (k, format!("renders {via}")));
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    // A suffix whose primitive kind is unknown falls back to the suffix's kind; `XContent` and platform files of one
    // surface share a key: (directory, surface name).
    let mut by_key: BTreeMap<(String, String), Surface> = BTreeMap::new();
    let mut named: Vec<u32> = kind_of.keys().copied().collect();
    named.sort_unstable();
    for n in named {
        let (k, how) = &kind_of[&n];
        let (base, suffix) = rules.named(&g.node_name[n as usize]).unwrap();
        let k = if rules.primitives.iter().any(|(pk, _)| pk == k) { *k } else { suffix_kind(suffix) };
        let key = (dir_of(file_of(n)).to_string(), base.to_string());
        let s = by_key.entry(key).or_insert_with(|| Surface {
            id: String::new(),
            kind: kind_static(k),
            name: base.to_string(),
            nodes: Vec::new(),
            how: how.clone(),
            inside: Vec::new(),
            aliases: Vec::new(),
        });
        s.nodes.push(n);
    }
    // A part that renders no primitive itself joins its surface: `FinishSheetContent`, or a `FinishSheet.web.tsx`
    // that draws plain elements.
    for &n in &candidates {
        if kind_of.contains_key(&n) {
            continue;
        }
        let (base, _) = rules.named(&g.node_name[n as usize]).unwrap();
        if let Some(s) = by_key.get_mut(&(dir_of(file_of(n)).to_string(), base.to_string())) {
            s.nodes.push(n);
        }
    }
    // The plain file's declaration leads (it is where the surface is listed), then platform files, then parts.
    for s in by_key.values_mut() {
        s.nodes.sort_by_key(|&n| (waterline_core::platform_of(file_of(n)).is_some(), n));
        if let Some((_, how)) = kind_of.get(&s.nodes[0]) {
            s.how = how.clone();
        }
    }
    // The id is `kind:Name`, with the directory when two surfaces share it.
    let mut list: Vec<Surface> = Vec::new();
    let mut count: HashMap<String, usize> = HashMap::default();
    for s in by_key.values() {
        *count.entry(format!("{}:{}", s.kind, s.name)).or_default() += 1;
    }
    for ((dir, _), mut s) in by_key {
        let short = format!("{}:{}", s.kind, s.name);
        s.id = if count[&short] > 1 { format!("{}:{dir}/{}", s.kind, s.name) } else { short };
        list.push(s);
    }

    // Calls and drawn primitives: one surface per (kind, owner, title).
    let locale: Option<Value> = locale(rep);
    let mut titled: BTreeMap<String, Surface> = BTreeMap::new();
    let mut add = |n: u32, k: &str, raw: Option<&String>, how: String, helper: Option<&str>| -> String {
        let owner = owner_name(rep, n);
        let title = raw.map(|t| shown_title(locale.as_ref(), t));
        let id = id_of(k, owner, title.as_deref());
        let s = titled.entry(id.clone()).or_insert_with(|| Surface {
            id: id.clone(),
            kind: kind_static(k),
            name: title.clone().unwrap_or_else(|| owner.to_string()),
            nodes: Vec::new(),
            how,
            inside: Vec::new(),
            aliases: Vec::new(),
        });
        if !s.nodes.contains(&n) {
            s.nodes.push(n);
        }
        let mut also = vec![id_of(k, owner, None), id_of(k, owner, raw.map(String::as_str))];
        also.extend(helper.map(|h| id_of(k, h, title.as_deref())));
        for a in also {
            if a != id && !s.aliases.contains(&a) {
                s.aliases.push(a);
            }
        }
        id
    };
    let mut callers: Vec<u32> = rep.built.calls.keys().copied().collect();
    callers.sort_unstable();
    for n in callers {
        for (callee, title) in &rep.built.calls[&n] {
            let Some(k) = rules.call_kind(callee) else { continue };
            // `alert:confirmDelete/<title>` names it too; `Alert.alert` is no helper.
            let helper = (!callee.contains('.')).then_some(callee.as_str());
            add(n, k, title.as_ref(), format!("calls {callee}"), helper);
        }
    }
    let mut roots: Vec<(String, u32)> = Vec::new();
    for n in 0..g.node_name.len() as u32 {
        let name = &g.node_name[n as usize];
        let Some(elements) = rep.built.elements.get(&n) else { continue };
        if !is_component(name)
            || rules.named(name).is_some()
            || rules.primitive_kind(name).is_some()
            || rep.built.reexports.contains(&n)
            || crate::config::is_test_file(file_of(n))
        {
            continue;
        }
        let prims = renders(n);
        // Per outermost element of the component, the surface it is.
        let mut top: BTreeSet<Option<String>> = BTreeSet::new();
        for (element, depth, title) in elements {
            // `<DropdownMenu.Root>` is its `DropdownMenu`; the titles of its other parts are items, not popups.
            let (base, part) = element.split_once('.').map_or((element.as_str(), false), |(b, _)| (b, true));
            let id = prims
                .iter()
                .find(|(_, p)| p == base)
                .map(|(k, p)| add(n, k, title.as_ref().filter(|_| !part), format!("draws {p}"), None));
            if *depth == 0 {
                top.insert(id);
            }
        }
        // A component that is only popups (one, or a dialog or a sheet by the window's size): showing it opens them, and
        // its moves leave from them.
        if !top.contains(&None) {
            roots.extend(top.into_iter().flatten().map(|id| (id, n)));
        }
    }
    for (id, n) in roots {
        if let Some(s) = titled.get_mut(&id) {
            s.inside.push(n);
        }
    }
    list.extend(titled.into_values());

    // Notices: the keys of each configured object of cards, each with the components its value draws.
    let mut problems = Vec::new();
    let mut from_spec: HashMap<String, &str> = HashMap::default();
    for spec in &rules.notices {
        let (owner, name, keys) = match notice(rep, spec) {
            Ok(found) => found,
            Err(why) => {
                problems.push(format!("notices: {spec}: {why}"));
                continue;
            }
        };
        let fi = g.node_file[owner as usize];
        let near: Vec<u32> = rep.engine.deps(owner).map(|(t, _)| t).chain(rep.engine.file_nodes[fi as usize].iter().copied()).collect();
        for (key, drawn) in keys {
            if let Some(first) = from_spec.get(key) {
                problems.push(format!("notices: {spec}: `{key}` is already notice:{key}, from {first}"));
                continue;
            }
            from_spec.insert(key.clone(), spec);
            let mut inside: Vec<u32> = drawn
                .iter()
                .filter_map(|d| {
                    let d = d.rsplit('.').next().unwrap_or(d);
                    near.iter().copied().find(|&t| t != owner && g.node_name[t as usize] == d)
                })
                .collect();
            inside.sort_unstable();
            inside.dedup();
            list.push(Surface {
                id: format!("notice:{key}"),
                kind: "notice",
                name: key.clone(),
                nodes: vec![owner],
                how: format!("key of {name}"),
                inside,
                aliases: Vec::new(),
            });
        }
    }
    list.sort_by(|a, b| (KINDS.iter().position(|k| *k == a.kind), &a.id).cmp(&(KINDS.iter().position(|k| *k == b.kind), &b.id)));
    Surfaces { list, locale, problems }
}

/// The source file a notice spec names: its path from the repo root, from a source root or from the app, with or
/// without the extension, or the one file whose path ends with it.
fn notice_file(rep: &Report, file: &str) -> Result<u32, String> {
    let file = file.trim_start_matches("./").trim_end_matches('/');
    let idx = &rep.built.file_index;
    const EXTS: [&str; 7] = ["", ".tsx", ".ts", ".jsx", ".js", "/index.tsx", "/index.ts"];
    let mut bases = vec![file.to_string()];
    let roots = rep.cfg.sources.iter().chain(std::iter::once(&rep.cfg.app));
    bases.extend(roots.filter(|r| !r.is_empty() && *r != ".").map(|r| format!("{}/{file}", r.trim_end_matches('/'))));
    for b in &bases {
        if let Some(&fi) = EXTS.iter().find_map(|e| idx.get(&format!("{b}{e}"))) {
            return Ok(fi);
        }
    }
    let mut ends: Vec<&str> =
        idx.keys().filter(|k| EXTS.iter().any(|e| k.ends_with(&format!("/{file}{e}")))).map(String::as_str).collect();
    ends.sort_unstable();
    match ends.as_slice() {
        [one] => Ok(idx[*one]),
        [] => Err(format!("no source file {file} (give its path from the repo root)")),
        many => Err(format!("{file} could be {} (give its path from the repo root)", many.join(" or "))),
    }
}

/// A notice spec (`file:Name` or `file:Function.name`) resolved to the declaration that holds the object, the
/// object's name and its keys; or why it matches nothing, naming the part that failed.
pub fn notice<'r>(rep: &'r Report, spec: &str) -> Result<(u32, &'r str, &'r scan::Keys), String> {
    let g = &rep.built.graph;
    let Some((file, name)) = spec.rsplit_once(':') else {
        return Err("not `file:Name` (as `src/notices.ts:CARDS` or `src/NoticeSlot.tsx:NoticeSlot.cards`)".into());
    };
    let fi = notice_file(rep, file)?;
    let short = rep.short(rep.file(fi));
    let nodes = &rep.engine.file_nodes[fi as usize];
    let held = |n: u32, obj: &str| {
        rep.built.objects.get(&n).and_then(|os| os.iter().find(|(o, _)| o == obj)).map(|(o, keys)| (n, o.as_str(), keys))
    };
    let named = |n: &&u32, x: &str| g.node_name[**n as usize] == x;
    if let Some((func, local)) = name.split_once('.') {
        let funcs: Vec<u32> = nodes.iter().filter(|n| named(n, func)).copied().collect();
        if funcs.is_empty() {
            return Err(format!("{short} declares no {func}"));
        }
        return funcs.into_iter().find_map(|n| held(n, local)).ok_or_else(|| format!("{func} in {short} holds no object literal `{local}`"));
    }
    // The top-level `const Name = { ... }`, else the one declaration that holds a local object of that name.
    if let Some(found) = nodes.iter().filter(|n| named(n, name)).find_map(|&n| held(n, name)) {
        return Ok(found);
    }
    let holders: Vec<_> = nodes.iter().filter_map(|&n| held(n, name)).collect();
    match holders.as_slice() {
        [one] => Ok(*one),
        [] if nodes.iter().any(|n| named(&n, name)) => Err(format!("{name} in {short} is not an object literal")),
        [] => Err(format!("{short} has no object `{name}`")),
        many => Err(format!(
            "{} declarations of {short} hold `{name}` ({}): write `Function.{name}`",
            many.len(),
            many.iter().map(|(n, ..)| g.node_name[*n as usize].as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// A surface's place in the app: the screens that draw one of its nodes.
struct Placed {
    /// (screen, platform label, timing, chain).
    screens: Vec<(u32, Option<String>, waterline_core::Timing, Vec<u32>)>,
}

impl Surfaces {
    /// The surface of that id, else those that go by it as an alias.
    pub fn named(&self, id: &str) -> Vec<&Surface> {
        match self.list.iter().find(|s| s.id == id) {
            Some(s) => vec![s],
            None => self.list.iter().filter(|s| s.aliases.iter().any(|a| a == id)).collect(),
        }
    }

    /// The one surface an id or an alias names.
    pub fn get(&self, id: &str) -> Option<&Surface> {
        match self.named(id).as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }

    fn place(&self, rep: &Report, s: &Surface) -> Placed {
        let impact = rep.engine.impact(&s.nodes);
        let mut seen = HashSet::default();
        let screens = impact
            .draws
            .iter()
            .filter(|h| seen.insert(h.screen))
            .map(|h| (h.screen, h.platform.clone(), h.timing, h.chain.clone()))
            .collect();
        Placed { screens }
    }

    /// The screens that show it.
    pub fn screens_of(&self, rep: &Report, s: &Surface) -> Vec<u32> {
        self.place(rep, s).screens.into_iter().map(|x| x.0).collect()
    }

    fn at(rep: &Report, n: u32) -> String {
        format!("{}:{}", rep.short(rep.file(rep.built.graph.node_file[n as usize])), rep.line_of(n).unwrap_or(1))
    }

    fn urls(rep: &Report, p: &Placed) -> Vec<String> {
        let set: BTreeSet<&str> = p.screens.iter().map(|(s, ..)| rep.built.graph.screens[*s as usize].url.as_str()).collect();
        set.into_iter().map(String::from).collect()
    }

    /// `--surfaces`: every surface by kind, with where it is defined and the screens that show it.
    pub fn text(&self, rep: &Report, all: bool) {
        println!("{}", rep.b(&format!("Surfaces: {} (popups and cards that are not routes)", self.list.len())));
        for kind in KINDS {
            let of: Vec<&Surface> = self.list.iter().filter(|s| s.kind == kind).collect();
            if of.is_empty() {
                continue;
            }
            println!("\n{}", rep.b(&format!("{kind}: {}", of.len())));
            for s in of {
                let p = self.place(rep, s);
                let urls = Self::urls(rep, &p);
                let shown = if all { urls.len() } else { urls.len().min(3) };
                let more = if urls.len() > shown { format!(" and {} more", urls.len() - shown) } else { String::new() };
                let on = match urls.len() {
                    0 => "on no screen".to_string(),
                    1 => format!("on 1 screen: {}", urls[0]),
                    n => format!("on {n} screens: {}{more}", urls[..shown].join(", ")),
                };
                println!("  {}  {}  {}", s.id, rep.d(&Self::at(rep, s.nodes[0])), rep.d(&format!("{}; {on}", s.how)));
            }
        }
        if self.list.is_empty() {
            println!("{}", rep.d("None found. [surfaces] in waterline.toml names the primitives, calls and notice cards."));
        }
        if !self.problems.is_empty() {
            println!("\n{}", rep.b(&format!("Problems with [surfaces]: {}", self.problems.len())));
            for p in &self.problems {
                println!("  {p}");
            }
        }
    }

    fn entry(&self, rep: &Report, s: &Surface, chains: bool) -> Value {
        let p = self.place(rep, s);
        let urls = Self::urls(rep, &p);
        let mut v = json!({
            "id": s.id,
            "kind": s.kind,
            "name": s.name,
            "how": s.how,
            "declarations": s.nodes.iter().map(|&n| json!({ "id": rep.decl_id(n), "line": rep.line_of(n) })).collect::<Vec<_>>(),
            "screens": p.screens.len(),
            "url_count": urls.len(),
            "urls": urls,
        });
        if chains {
            v["shown_on"] = p
                .screens
                .iter()
                .map(|(si, plat, timing, chain)| {
                    let sc = &rep.built.graph.screens[*si as usize];
                    json!({ "url": sc.url, "id": sc.id, "platform": plat, "timing": timing, "chain": rep.hops_json(chain) })
                })
                .collect();
        }
        v
    }

    pub fn json(&self, rep: &Report, edges: &Edges) -> Value {
        json!({
            "schema": crate::report::SCHEMA,
            "waterline": crate::report::VERSION,
            "surfaces": self.list.iter().map(|s| self.entry(rep, s, false)).collect::<Vec<_>>(),
            "edges": edges.all_json(rep, self),
            "problems": self.problems,
        })
    }

    fn index(&self, s: &Surface) -> usize {
        self.list.iter().position(|x| x.id == s.id).unwrap_or(usize::MAX)
    }

    /// `--surface ID`: one surface, with each screen that shows it and the chain why.
    pub fn one_text(&self, rep: &Report, s: &Surface, edges: &Edges) {
        println!("{}", rep.b(&format!("{}  ({})", s.id, s.how)));
        for &n in &s.nodes {
            println!("  {}", rep.d(&format!("{}  {}", rep.built.graph.node_name[n as usize], Self::at(rep, n))));
        }
        let p = self.place(rep, s);
        let n = p.screens.len();
        println!("\n{}", rep.b(&format!("Shown on {n} screen{}", if n == 1 { "" } else { "s" })));
        for (si, plat, timing, chain) in &p.screens {
            let sc = &rep.built.graph.screens[*si as usize];
            let on = plat.as_ref().map_or(String::new(), |pl| rep.d(&format!(" [{pl} only]")));
            println!("  {}{on}{}", sc.url, rep.timing_tag(*timing));
            println!("    {}", rep.d(&rep.hops_text(chain)));
        }
        let by = edges.reaching(To::Surface(self.index(s)));
        if !by.is_empty() {
            println!("\n{}", rep.b(&format!("Opened by {}", by.len())));
            let mut cache = HashMap::default();
            for e in by {
                let to = Edges::to_id(rep, self, e.to);
                let from: Vec<String> = Edges::from_ids(rep, self, e.owner, &mut cache).into_iter().filter(|f| *f != to).collect();
                println!(
                    "  {}  {}",
                    edges.trigger_text(e.trigger),
                    rep.d(&format!("{}  on {}", Edges::at(rep, e), short_list(&from)))
                );
            }
        }
    }

    pub fn one_json(&self, rep: &Report, s: &Surface, edges: &Edges) -> Value {
        let mut v = self.entry(rep, s, true);
        let mut cache = HashMap::default();
        v["opened_by"] = edges.reaching(To::Surface(self.index(s))).into_iter().map(|e| edges.json(rep, self, e, &mut cache)).collect();
        json!({ "schema": crate::report::SCHEMA, "waterline": crate::report::VERSION, "surface": v })
    }

    /// The surfaces a screen can show: those with a node the screen's code reaches at runtime.
    pub fn on_screen(&self, rep: &Report, si: u32) -> Vec<&Surface> {
        let seen = reach(rep, si);
        self.list.iter().filter(|s| s.nodes.iter().any(|n| seen.contains(n))).collect()
    }

    /// The popups a screen can show, the moves it makes (with the control) and the moves into it.
    pub fn screen_text(&self, rep: &Report, si: u32, edges: &Edges) -> String {
        let mut out = String::new();
        let on = self.on_screen(rep, si);
        if !on.is_empty() {
            out += &format!("\n{}\n", rep.b(&format!("Popups and cards: {}", on.len())));
            let here = edges.made_on(rep, si);
            for s in on {
                let unknown = if !here.iter().any(|e| e.to == To::Surface(self.index(s))) { "  no known opener" } else { "" };
                out += &format!("  {}  {}{unknown}\n", s.id, rep.d(&Self::at(rep, s.nodes[0])));
            }
        }
        let opens = edges.made_on(rep, si);
        if !opens.is_empty() {
            out += &format!("\n{}\n", rep.b(&format!("Opens: {}", opens.len())));
            let mut cache = HashMap::default();
            for e in opens {
                let to = Edges::to_id(rep, self, e.to);
                let inside = Edges::from_ids(rep, self, e.owner, &mut cache)
                    .into_iter()
                    .filter(|f| !f.starts_with("screen:") && *f != to)
                    .collect::<Vec<_>>();
                let inside = if inside.is_empty() { String::new() } else { format!("  in {}", inside.join(", ")) };
                out += &format!(
                    "  {}  {} {}  {}\n",
                    edges.trigger_text(e.trigger),
                    e.via,
                    Edges::to_id(rep, self, e.to),
                    rep.d(&format!("{}{inside}", Edges::at(rep, e)))
                );
            }
        }
        let into = edges.reaching(To::Screen(si));
        if !into.is_empty() {
            out += &format!("\n{}\n", rep.b(&format!("Reached from: {}", into.len())));
            let mut cache = HashMap::default();
            for e in into {
                let from = Edges::from_ids(rep, self, e.owner, &mut cache);
                out += &format!(
                    "  {}  {} {}  {}\n",
                    short_list(&from),
                    edges.trigger_text(e.trigger),
                    e.via,
                    rep.d(&Edges::at(rep, e))
                );
            }
        }
        let rest = unfollowed::openers(rep, self, si, edges);
        if !rest.is_empty() {
            let more = rest.len().saturating_sub(12);
            let more = if more > 0 { format!(" +{more}") } else { String::new() };
            out += &format!("\n{}\n  {}{more}\n", rep.b(&format!("Linked from, control not found: {}", rest.len())), rest[..rest.len().min(12)].join(", "));
        }
        out
    }

    pub fn screen_json(&self, rep: &Report, si: u32, edges: &Edges) -> (Value, Value, Value) {
        let here = edges.made_on(rep, si);
        let opened = |s: &Surface| here.iter().any(|e| e.to == To::Surface(self.index(s)));
        let popups =
            self.on_screen(rep, si).iter().map(|s| json!({ "id": s.id, "kind": s.kind, "name": s.name, "opener_found": opened(s) })).collect();
        let mut cache = HashMap::default();
        let opens = edges.made_on(rep, si).into_iter().map(|e| edges.json(rep, self, e, &mut cache)).collect();
        let into = edges.reaching(To::Screen(si)).into_iter().map(|e| edges.json(rep, self, e, &mut cache)).collect();
        (popups, opens, into)
    }
}

/// Ids for a line of text: the first three, then a count.
fn short_list(ids: &[String]) -> String {
    match ids.len() {
        0 => "nowhere".to_string(),
        n if n <= 3 => ids.join(", "),
        n => format!("{} and {} more", ids[..3].join(", "), n - 3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_surfaces_merge_content_and_need_a_longer_name() {
        let r = Rules::from_file(None).unwrap();
        assert_eq!(r.named("FinishSheet"), Some(("FinishSheet", "Sheet")));
        assert_eq!(r.named("FinishSheetContent"), Some(("FinishSheet", "Sheet")));
        assert_eq!(r.named("Sheet"), None);
        assert_eq!(r.named("Header"), None);
        assert_eq!(r.primitive_kind("BottomSheet"), Some("sheet"));
        assert_eq!(r.call_kind("Alert.alert"), Some("alert"));
    }

    #[test]
    fn an_id_of_a_kind_with_nothing_configured_says_what_to_configure() {
        let r = Rules::from_file(None).unwrap();
        assert!(r.missing("notice:unpaid").unwrap().starts_with("no notices are configured"));
        for id in ["toast:Home", "alert:Home", "sheet:Nope", "screen:/", "nope:Home", "Home"] {
            assert_eq!(r.missing(id), None, "{id}");
        }
        let only = |kind: &str, name: &str| Some([(kind.to_string(), vec![name.to_string()])].into_iter().collect());
        let f = RulesFile {
            primitives: only("sheet", "Sheet"),
            calls: only("alert", "Alert.alert"),
            notices: Some(vec!["src/cards.tsx:CARDS".into()]),
            ..Default::default()
        };
        let r = Rules::from_file(Some(f)).unwrap();
        assert!(r.missing("toast:Home").unwrap().starts_with("no toast is configured"));
        for id in ["notice:unpaid", "alert:Home", "sheet:Nope"] {
            assert_eq!(r.missing(id), None, "{id}");
        }
    }

    #[test]
    fn an_unknown_kind_is_an_error() {
        let f = RulesFile { primitives: Some([("popup".to_string(), vec![])].into_iter().collect()), ..Default::default() };
        assert!(Rules::from_file(Some(f)).is_err());
    }
}
