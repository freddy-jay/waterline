//! Stores that `persist` (Zustand) keeps on the device: under which name, in which storage, and what happens to an old
//! copy after an update of the app.
//!
//! Only what the source says. The name and the storage are followed through constants and functions, and so is the call:
//! `create(kept('cart', creator))` with a `kept` of your own that calls `persist`.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use rayon::prelude::*;
use serde_json::{Value as Json, json};

use crate::device_storage::Shelf;
use crate::report::Report;
use crate::values::{Expr, Text, Value, Values};

/// How many calls and names stand between a store and its `persist`.
const DEPTH: u8 = 12;

/// How a store is kept.
#[derive(Debug, Clone, Default)]
pub struct Kept {
    /// The names it can have; empty when the source does not tell.
    pub keys: Vec<Text>,
    /// `AsyncStorage`, or what the code calls a storage of its own. Empty when the source does not tell.
    pub storages: Vec<String>,
    /// `0` when none is written, as in Zustand. None: not known.
    pub version: Option<String>,
    /// None: not known.
    pub migrate: Option<bool>,
    /// A `merge` of its own, which puts what was saved into the store. None: not known.
    pub merge: Option<bool>,
}

/// Whether the app keeps any store on the device. Most do not, and then no source is read.
pub fn used(rep: &Report) -> bool {
    rep.built.packages.values().flatten().any(|(spec, name)| is_persist(spec, name))
}

/// Those of `stores` that are kept on the device.
pub fn find(rep: &Report, stores: &[u32]) -> HashMap<u32, Kept> {
    if stores.is_empty() || !used(rep) {
        return HashMap::default();
    }
    let g = &rep.built.graph;
    let files: HashSet<String> = g.files.iter().cloned().collect();
    let values = Values::new(rep.cfg, &files);
    let one = |&n: &u32| {
        let store = Value::new(Expr::Name(g.node_name[n as usize].clone()), rep.file(g.node_file[n as usize]));
        Some((n, read(&values, &options(&values, &store, DEPTH)?)))
    };
    stores.par_iter().filter_map(one).collect()
}

fn is_persist(spec: &str, name: &str) -> bool {
    name == "persist" && (spec == "zustand/middleware" || spec.starts_with("zustand/middleware/"))
}

/// The options of the `persist` that a store is made with.
fn options(values: &Values, v: &Value, left: u8) -> Option<Value> {
    let left = left.checked_sub(1)?;
    let Expr::Call(f, args) = &v.expr else {
        return options(values, &values.written(v)?, left);
    };
    let heads = values.follow(&v.with((**f).clone()));
    if heads.iter().any(|h| matches!(&h.expr, Expr::Package(spec, name) if is_persist(spec, name))) {
        return Some(v.with(args.get(1).cloned().unwrap_or(Expr::Nothing)));
    }
    let entered = values.enter(v);
    let given = args.iter().map(|a| v.with(a.clone()));
    entered.into_iter().chain(given).find_map(|x| options(values, &x, left))
}

fn read(values: &Values, options: &Value) -> Kept {
    let mut out = Kept::default();
    // Options that can be one of several: the first that is an object.
    let Some(o) = values.follow(options).into_iter().find(|o| matches!(o.expr, Expr::Object(_))) else { return out };
    if values.has(&o, "name") != Some(false) {
        out.keys = values.texts(&o.member("name")).into_iter().filter(|t| !t.head.is_empty()).collect();
    }
    // `getStorage` is what older versions call it: a function that gives the storage.
    let storage = match (values.has(&o, "storage"), values.has(&o, "getStorage")) {
        (Some(true), _) => Some(o.member("storage")),
        (_, Some(true)) => Some(o.with(Expr::Call(std::sync::Arc::new(o.member("getStorage").expr), [].into()))),
        (Some(false), Some(false)) => {
            out.storages.push(Shelf::Local.name().into());
            None
        }
        _ => None,
    };
    if let Some(s) = storage {
        for one in values.follow(&s) {
            if let Some(shelf) = shelf(values, &one) {
                let name = shelf.name().to_string();
                if !out.storages.contains(&name) {
                    out.storages.push(name);
                }
            }
        }
        if out.storages.is_empty() {
            out.storages.extend(called(values, &s, DEPTH));
        }
    }
    out.version = match values.has(&o, "version") {
        Some(false) => Some("0".into()),
        Some(true) => match values.texts(&o.member("version")).as_slice() {
            [t] if t.whole => Some(t.head.clone()),
            _ => None,
        },
        None => None,
    };
    out.migrate = values.has(&o, "migrate");
    out.merge = values.has(&o, "merge");
    out
}

/// The storage that a value is: `AsyncStorage`, `window.localStorage`, or an object of the app's own whose `getItem`
/// reads one of them.
fn shelf(values: &Values, v: &Value) -> Option<Shelf> {
    match &v.expr {
        Expr::Package(spec, _) => Shelf::of_package(spec),
        Expr::Global(name) => Shelf::of_global(name),
        Expr::Object(_) => values.follow(&v.member("getItem")).iter().find_map(|get| match &get.expr {
            Expr::Func(f) => match &f.1 {
                Expr::Call(callee, _) => match &**callee {
                    // `localStorage.getItem(key)`: what the method is of.
                    Expr::Member(of, _) => values.follow(&get.with((**of).clone())).iter().find_map(direct),
                    _ => values.follow(&get.with((**callee).clone())).iter().find_map(direct),
                },
                _ => None,
            },
            _ => direct(get),
        }),
        _ => None,
    }
}

fn direct(v: &Value) -> Option<Shelf> {
    match &v.expr {
        Expr::Package(spec, _) => Shelf::of_package(spec),
        Expr::Global(name) => Shelf::of_global(name),
        _ => None,
    }
}

/// What the code calls a storage that is none of the known ones: `mmkvStorage`.
fn called(values: &Values, v: &Value, left: u8) -> Option<String> {
    let left = left.checked_sub(1)?;
    match &v.expr {
        Expr::Name(n) => Some(n.clone()),
        Expr::Func(f) => called(values, &v.with(f.1.clone()), left),
        Expr::Call(f, args) => match args.first() {
            Some(a) if values.follow(&v.with((**f).clone())).iter().any(|h| matches!(&h.expr, Expr::Package(_, n) if n == "createJSONStorage")) => called(values, &v.with(a.clone()), left),
            _ => called(values, &v.with((**f).clone()), left),
        },
        // `options.storage`: what is written there.
        Expr::Member(o, k) => {
            let of = values.follow(&v.with((**o).clone()));
            let written = of.iter().find_map(|o| match &o.expr {
                Expr::Object(ps) => ps.iter().rev().find(|p| p.0.as_ref() == Some(k)).map(|p| o.with(p.1.clone())),
                _ => None,
            });
            written.map_or_else(|| Some(k.clone()), |w| called(values, &w, left))
        }
        _ => None,
    }
}

impl Kept {
    /// Whether `name` asks for it: its name on the device, alone or as the list prints it.
    pub fn is(&self, name: &str) -> bool {
        self.keys.iter().any(|k| k.head == name || k.to_string() == name || self.storages.iter().any(|s| format!("{s} {k}") == name))
    }

    /// ` as 'cart' (AsyncStorage)`.
    pub fn place(&self) -> String {
        let keys: Vec<String> = self.keys.iter().map(Text::to_string).collect();
        let name = if keys.is_empty() { String::new() } else { format!(" as {}", keys.join(" or ")) };
        let storage = if self.storages.is_empty() { String::new() } else { format!(" ({})", self.storages.join(" or ")) };
        name + &storage
    }

    /// What Zustand does with an old copy.
    pub fn old_copies(&self) -> &'static str {
        match (self.version.as_deref(), self.migrate) {
            (None, _) | (_, None) => "its version or migrate could not be read",
            (Some("0"), Some(false)) => match self.merge {
                Some(false) => "no version and no migrate, so an old copy is loaded as it is",
                Some(true) => "no version and no migrate, so its own merge decides what is loaded from an old copy",
                None => "no version and no migrate, and whether it has a merge could not be read",
            },
            (Some("0"), Some(true)) => "migrate but no version, so migrate does not run on a copy without one",
            (Some(_), Some(false)) => "a version but no migrate, so a copy with another version is dropped",
            (Some(_), Some(true)) => "a version and a migrate, which runs on a copy with another version",
        }
    }

    pub fn json(&self) -> Json {
        json!({
            "names": self.keys.iter().map(Text::to_string).collect::<Vec<_>>(),
            "storages": self.storages,
            "version": self.version,
            "migrate": self.migrate,
            "merge": self.merge,
        })
    }
}
