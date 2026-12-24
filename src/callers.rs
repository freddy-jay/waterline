//! Other callers of a changed function. A function two components use can be right in one and wrong in the other, as
//! each calls it at its own moment. The screens a review picks may show only one of them, so the review names the
//! callers that none of its screens draws, each with a screen that does.
//!
//! Only functions, hooks and other lowercase names: a changed component looks the same whoever draws it, up to its
//! props (see `props`). A store is left out too: its readers are not callers.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use serde_json::{Value, json};
use waterline_core::{Hit, PLATFORM_BITS, TYPE_ONLY, label_has, mask_of_name};

use crate::report::Report;

/// The callers named in the text and in compact JSON.
const FIRST: usize = 3;
const FIRST_COMPACT: usize = 10;

/// A caller that no picked screen draws.
#[derive(PartialEq)]
pub struct Other {
    pub caller: u32,
    /// The changed functions it uses.
    pub uses: Vec<u32>,
    /// The nearest screen that draws it, and how many more do.
    pub screen: u32,
    pub more: usize,
}

pub struct Callers<'r> {
    rep: &'r Report<'r>,
    /// Per node, what uses it at runtime, with the edge's flags. Filled on the first question.
    users: Vec<Vec<(u32, u32)>>,
    draws: HashMap<u32, Vec<Hit>>,
}

impl<'r> Callers<'r> {
    pub fn new(rep: &'r Report<'r>) -> Callers<'r> {
        Callers { rep, users: Vec::new(), draws: HashMap::default() }
    }

    fn asks(&self, n: u32) -> bool {
        let name = &self.rep.built.graph.node_name[n as usize];
        name != "default" && name.starts_with(|c: char| c.is_lowercase()) && !self.rep.engine.is_hub(n) && !crate::actions::makes_store(self.rep, n)
    }

    /// The declarations that use `n` on a platform, through re-exports.
    fn users_of(&mut self, n: u32, plat: &str) -> BTreeSet<u32> {
        let rep = self.rep;
        if self.users.is_empty() {
            self.users = vec![Vec::new(); rep.built.graph.node_file.len()];
            for from in 0..self.users.len() as u32 {
                for (to, flags) in rep.engine.deps(from).filter(|(_, f)| f & TYPE_ONLY == 0) {
                    self.users[to as usize].push((from, flags));
                }
            }
        }
        let runs = |flags: u32| {
            let on = ((flags & PLATFORM_BITS) >> 3) as u8;
            on == 0 || on & mask_of_name(plat) != 0
        };
        let (mut out, mut seen, mut todo) = (BTreeSet::new(), HashSet::from_iter([n]), vec![n]);
        while let Some(x) = todo.pop() {
            for &(from, _) in self.users[x as usize].iter().filter(|(_, f)| runs(*f)) {
                if !seen.insert(from) {
                    continue;
                }
                if rep.built.reexports.contains(&from) { todo.push(from) } else { out.insert(from); }
            }
        }
        out
    }

    /// The callers of `changed` that none of the `picked` screens draws. `on`: the screens the change itself reaches.
    pub fn missed(&mut self, changed: &[u32], on: &BTreeSet<u32>, picked: &BTreeSet<u32>, plat: &str) -> Vec<Other> {
        let mut by: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &n in changed.iter().filter(|&&n| self.asks(n)).collect::<Vec<_>>() {
            for u in self.users_of(n, plat).into_iter().filter(|u| !changed.contains(u)) {
                by.entry(u).or_default().push(n);
            }
        }
        let mut out = Vec::new();
        for (caller, uses) in by {
            let rep = self.rep;
            let hits = self.draws.entry(caller).or_insert_with(|| rep.engine.impact(&[caller]).draws);
            let mut hits: Vec<&Hit> = hits.iter().filter(|h| on.contains(&h.screen) && label_has(h.platform.as_deref(), plat)).collect();
            if hits.iter().any(|h| picked.contains(&h.screen)) {
                continue;
            }
            hits.sort_by_key(|h| (h.chain.len(), h.screen));
            if let Some(h) = hits.first() {
                out.push(Other { caller, uses, screen: h.screen, more: hits.len() - 1 });
            }
        }
        out
    }
}

pub fn json(rep: &Report, list: &[Other], compact: bool) -> Value {
    let one = |o: &Other| {
        let mut v = json!({
            "id": rep.decl_id(o.caller), "uses": o.uses.iter().map(|&n| rep.decl_id(n)).collect::<Vec<_>>(), "screens_more": o.more,
        });
        if compact {
            v["url"] = json!(rep.built.graph.screens[o.screen as usize].url);
        } else {
            v["screen"] = rep.screen_json(o.screen);
        }
        v
    };
    json!(list.iter().take(if compact { FIRST_COMPACT } else { usize::MAX }).map(one).collect::<Vec<_>>())
}

/// How many callers the compact list leaves out.
pub fn left_out(list: &[Other]) -> usize {
    list.len().saturating_sub(FIRST_COMPACT)
}

/// `not covered: Picker (parts/Picker.tsx:2) also uses startAt, on /b`, one line per caller.
pub fn text(rep: &Report, list: &[Other], all: bool) -> Vec<String> {
    let first = if all { usize::MAX } else { FIRST };
    let name = |n: u32| match rep.built.graph.node_name[n as usize].as_str() {
        waterline_core::INIT => "(top-level code)",
        n => n,
    };
    let mut out: Vec<String> = list
        .iter()
        .take(first)
        .map(|o| {
            let file = rep.short(rep.file(rep.built.graph.node_file[o.caller as usize]));
            let at = rep.line_of(o.caller).map_or(file.to_string(), |l| format!("{file}:{l}"));
            // Functions of one name in two files also get their file.
            let used = |n: u32| match o.uses.iter().any(|&x| x != n && name(x) == name(n)) {
                true => format!("{} ({})", name(n), rep.short(rep.file(rep.built.graph.node_file[n as usize]))),
                false => name(n).to_string(),
            };
            let mut uses: Vec<String> = o.uses.iter().take(3).map(|&n| used(n)).collect();
            if o.uses.len() > 3 {
                uses.push(format!("+{}", o.uses.len() - 3));
            }
            let screens = if o.more == 0 { String::new() } else { format!(" (+{} more)", o.more) };
            format!("not covered: {} ({at}) also uses {}, on {}{screens}", name(o.caller), uses.join(", "), rep.screen_label(o.screen))
        })
        .collect();
    if list.len() > first {
        let more = list.len() - first;
        out.push(format!("not covered: +{more} more caller{} (--all lists them)", if more == 1 { "" } else { "s" }));
    }
    out
}
