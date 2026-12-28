//! Stores that `persist` (Zustand) keeps on the device: under which name, in which storage, and what happens to an old
//! copy after an update of the app.
//!
//! Only what the source says. The name and the storage are followed through constants and functions, and so is the call:
//! `create(kept('cart', creator))` with a `kept` of your own that calls `persist`.

mod own;

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_allocator::Allocator;
use rayon::prelude::*;
use serde_json::{Value as Json, json};

use crate::device_storage::Shelf;
use crate::play::{Code, Guess};
use crate::report::Report;
use crate::values::{Expr, Text, Value, Values};

/// How many calls and names stand between a store and its `persist`.
const DEPTH: u8 = 12;

/// What the code calls a storage, and the file that calls it so.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Named {
    name: String,
    file: String,
}

/// The names of a storage of the app's own. Empty: it has none, or the source does not tell.
type Own = Vec<Named>;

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
    let mut found: Vec<(u32, (Kept, Option<Own>))> = stores.par_iter().filter_map(one).collect();
    // What is behind the storages of the app's own: many stores share one.
    let alloc = Allocator::default();
    let code = Code::new(rep, &alloc, Guess::AsWritten);
    let mut behind: HashMap<Named, Vec<String>> = HashMap::default();
    for (n, (kept, own)) in found.iter_mut() {
        let Some(own) = own else { continue };
        // One written inside the options is in the declaration of the store.
        let store = Named { name: g.node_name[*n as usize].clone(), file: rep.file(g.node_file[*n as usize]).into() };
        let inside = own.is_empty();
        for at in if inside { std::slice::from_ref(&store) } else { own.as_slice() } {
            let places = behind.entry(at.clone()).or_insert_with(|| own::behind(&code, &at.file, &at.name, inside));
            kept.storages.extend(places.iter().filter(|p| !kept.storages.contains(p)).cloned().collect::<Vec<_>>());
        }
        if kept.storages.is_empty() {
            kept.storages.extend(own.first().map(|o| o.name.clone()));
        }
    }
    found.into_iter().map(|(n, (kept, _))| (n, kept)).collect()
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

/// How a store is kept, and the storage of the app's own that is still to be looked into.
fn read(values: &Values, options: &Value) -> (Kept, Option<Own>) {
    let mut out = Kept::default();
    // Options that can be one of several: the first that is an object.
    let Some(o) = values.follow(options).into_iter().find(|o| matches!(o.expr, Expr::Object(_))) else { return (out, None) };
    if values.has(&o, "name") != Some(false) {
        out.keys = values.texts(&o.member("name")).into_iter().filter(|t| !t.head.is_empty()).collect();
    }
    // `getStorage` is what older versions call it: a function that gives the storage.
    let mut own = None;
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
        let all = values.follow(&s);
        for shelf in all.iter().filter_map(shelf) {
            let name = shelf.name().to_string();
            if !out.storages.contains(&name) {
                out.storages.push(name);
            }
        }
        if all.iter().any(|one| shelf(one).is_none()) {
            let mut names = Vec::new();
            called(values, &s, DEPTH, &mut names);
            own = Some(names);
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
    (out, own)
}

/// The storage that a value is: `AsyncStorage`, `window.localStorage`.
fn shelf(v: &Value) -> Option<Shelf> {
    match &v.expr {
        Expr::Package(spec, _) => Shelf::of_package(spec),
        Expr::Global(name) => Shelf::of_global(name),
        _ => None,
    }
}

/// What the code calls a storage that is none of the known ones: `mmkvStorage`. More than one when it is a choice.
fn called(values: &Values, v: &Value, left: u8, out: &mut Vec<Named>) {
    let Some(left) = left.checked_sub(1) else { return };
    let mut name = |n: &String| out.push(Named { name: n.clone(), file: v.file.to_string() });
    match &v.expr {
        Expr::Name(n) => name(n),
        Expr::Either(all) => all.iter().for_each(|e| called(values, &v.with(e.clone()), left, out)),
        Expr::Func(f) => called(values, &v.with(f.1.clone()), left, out),
        Expr::Call(f, args) => match args.first() {
            Some(a) if values.follow(&v.with((**f).clone())).iter().any(|h| matches!(&h.expr, Expr::Package(_, n) if n == "createJSONStorage")) => called(values, &v.with(a.clone()), left, out),
            _ => called(values, &v.with((**f).clone()), left, out),
        },
        // `options.storage`: what is written there.
        Expr::Member(o, k) => {
            let of = values.follow(&v.with((**o).clone()));
            let written = of.iter().find_map(|o| match &o.expr {
                Expr::Object(ps) => ps.iter().rev().find(|p| p.0.as_ref() == Some(k)).map(|p| o.with(p.1.clone())),
                _ => None,
            });
            match written {
                Some(w) => called(values, &w, left, out),
                None => name(k),
            }
        }
        _ => {}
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
