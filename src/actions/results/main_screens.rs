//! `[verify.shown_on]`: the screens where people look at what a store holds. Many screens may read it, and the source
//! cannot say which one is the main one.

use crate::actions::makes_store;
use crate::report::Report;

/// The screens the config names for a store, by URL. Empty when it names none.
pub fn of<'r>(rep: &'r Report, store: u32) -> &'r [String] {
    let named = &rep.cfg.verify.shown_on;
    if named.is_empty() { &[] } else { named.get(&rep.decl_id(store)).map_or(&[], |u| u.as_slice()) }
}

pub fn has(rep: &Report, urls: &[String], screen: u32) -> bool {
    urls.contains(&rep.built.graph.screens[screen as usize].url)
}

/// The entries that name no store or no screen, for `--doctor`.
pub fn problems(rep: &Report) -> Vec<String> {
    let named = &rep.cfg.verify.shown_on;
    if named.is_empty() {
        return Vec::new();
    }
    let g = &rep.built.graph;
    let stores: Vec<String> = (0..g.node_name.len() as u32).filter(|&n| makes_store(rep, n)).map(|n| rep.decl_id(n)).collect();
    let mut out = Vec::new();
    for (store, urls) in named {
        if !stores.contains(store) {
            out.push(format!("verify.shown_on {store:?}: no such store (write file:name, the path from the repository root)"));
        }
        for u in urls.iter().filter(|u| !g.screens.iter().any(|s| s.url == **u)) {
            out.push(format!("verify.shown_on {store:?}: no screen {u}"));
        }
    }
    out
}
