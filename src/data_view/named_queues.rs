//! `[verify] queues` in `waterline.toml`: what waits to be sent, for an app whose names do not say so. An entry is a store
//! (`src/box.ts:useOrderBox`), one part of its state (`src/box.ts:useOrderBox.finishes`), or a key on the device, alone or
//! as `--data` prints it (`AsyncStorage 'order-box'`).

use std::collections::{BTreeMap, BTreeSet};

use crate::actions::makes_store;
use crate::device_storage::{self, Shelf};
use crate::report::Report;
use crate::values::Text;

/// What the config names of a store: some parts of its state, or all of it (`whole`).
#[derive(Default)]
pub struct Named {
    pub whole: bool,
    pub parts: BTreeSet<String>,
}

/// The stores that the config names, and the entries that are none: keys, or a mistake.
fn read<'a>(rep: &'a Report<'_>) -> (BTreeMap<u32, Named>, Vec<&'a str>) {
    let (mut stores, mut others) = (BTreeMap::<u32, Named>::new(), Vec::new());
    let named = &rep.cfg.verify.queues;
    if named.is_empty() {
        return (stores, others);
    }
    let all: BTreeMap<String, u32> = (0..rep.built.graph.node_name.len() as u32).filter(|&n| makes_store(rep, n)).map(|n| (rep.decl_id(n), n)).collect();
    for q in named {
        if let Some(&n) = all.get(q) {
            stores.entry(n).or_default().whole = true;
        } else if let Some((store, part)) = q.rsplit_once('.')
            && let Some(&n) = all.get(store)
        {
            stores.entry(n).or_default().parts.insert(part.to_string());
        } else {
            others.push(q.as_str());
        }
    }
    (stores, others)
}

pub fn stores(rep: &Report) -> BTreeMap<u32, Named> {
    read(rep).0
}

/// Whether the config names this key.
pub fn has_key(rep: &Report, shelf: Shelf, key: &Text) -> bool {
    rep.cfg.verify.queues.iter().any(|q| is(q, shelf, key))
}

fn is(entry: &str, shelf: Shelf, key: &Text) -> bool {
    key.whole && entry == key.head || entry == key.to_string() || entry == format!("{} {key}", shelf.name())
}

/// Whether the config names something else than a store: the keys on the device must then be read.
pub fn names_a_key(rep: &Report) -> bool {
    !read(rep).1.is_empty()
}

/// The entries that name nothing, for `--doctor`.
pub fn problems(rep: &Report) -> Vec<String> {
    let (stores, mut left) = read(rep);
    let mut out = Vec::new();
    for (n, named) in stores {
        let text = std::fs::read_to_string(rep.cfg.root.join(rep.file(rep.built.graph.node_file[n as usize]))).unwrap_or_default();
        let has = |part: &str| text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).any(|w| w == part);
        out.extend(named.parts.iter().filter(|p| !has(p)).map(|p| format!("verify.queues \"{}.{p}\": the store has no {p}", rep.decl_id(n))));
    }
    if left.is_empty() {
        return out;
    }
    let keys = device_storage::uses(rep);
    left.retain(|q| !keys.iter().any(|u| is(q, u.shelf, &u.key)));
    out.extend(left.into_iter().map(|q| format!("verify.queues {q:?}: no such store or key on the device (write file:name for a store, and a key as --data prints it)")));
    out
}
