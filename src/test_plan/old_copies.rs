//! A changed store that `persist` keeps on the device: after an update, the app loads what an older version saved.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::Item;
use crate::persisted::{self, Kept};
use crate::report::Report;

pub fn find(rep: &Report, items: &[Item]) -> Vec<(u32, Kept)> {
    let stores: BTreeSet<u32> = items.iter().map(|i| i.node).filter(|&n| crate::actions::makes_store(rep, n)).collect();
    let mut out: Vec<(u32, Kept)> = persisted::find(rep, &stores.into_iter().collect::<Vec<_>>()).into_iter().collect();
    out.sort_by_key(|k| rep.decl_id(k.0));
    out
}

pub fn text(rep: &Report, list: &[(u32, Kept)], few: usize) {
    if list.is_empty() {
        return;
    }
    println!("  Old copies of this stay on devices");
    for (n, k) in list.iter().take(few) {
        println!("    {}  kept{}  {}", rep.b(&rep.decl_id(*n)), k.place(), rep.d(k.old_copies()));
    }
    if list.len() > few {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", list.len() - few)));
    }
}

pub fn json(rep: &Report, list: &[(u32, Kept)]) -> Value {
    list.iter().map(|(n, k)| json!({ "id": rep.decl_id(*n), "on_device": k.json() })).collect()
}
