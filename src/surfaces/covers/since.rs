//! `--covers FILE --diff BASE`: the changed screens and popups that no entry opens, and the entries to do again.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use serde_json::{Value, json};

use super::{Covered, Item, To, opened_from, place, shown_on};
use crate::changes::shown::Shown;
use crate::changes::{Changes, Diff};
use crate::report::Report;
use crate::surfaces::edges::Edges;
use crate::surfaces::{Surfaces, short_list};

/// A screen or a popup with a change of its own.
struct Hit<'c> {
    item: &'c Item,
    /// The names of what changed, those that show in the fewest places first.
    names: Vec<String>,
    opened_from: Vec<String>,
    /// None for a screen.
    shown_on: Option<Vec<String>>,
}

pub struct Since<'c> {
    covered: &'c Covered,
    shown: Shown,
    hits: Vec<Hit<'c>>,
    /// By entry: the changed ids it opens.
    again: BTreeMap<&'c str, Vec<&'c str>>,
    /// By entry that opens none: the screens it names that show a changed popup.
    beside: BTreeMap<&'c str, BTreeSet<&'c str>>,
    /// What the answer cannot vouch for.
    changes: Changes<'c>,
}

impl<'c> Since<'c> {
    pub fn find(rep: &'c Report, s: &Surfaces, edges: &Edges, covered: &'c Covered, diff: &'c Diff<'c>) -> Since<'c> {
        let changes = Changes::new(rep, diff);
        let shown = changes.shown(s, edges);
        let mut cache = HashMap::default();
        let mut hits = Vec::new();
        for item in &covered.items {
            let names = match item.to {
                To::Screen(i) => shown.screens.get(&rep.built.graph.screens[i as usize].url),
                To::Surface(i) => shown.popups.get(&i),
            };
            if let Some(names) = names {
                let mut seen = HashSet::default();
                let names = names.iter().map(|x| x.1.clone()).filter(|x| seen.insert(x.clone())).collect();
                hits.push(Hit { item, names, opened_from: opened_from(rep, s, edges, item, &mut cache), shown_on: shown_on(rep, s, item) });
            }
        }
        // Popups first: a list of checks names the screens, and misses what opens on them.
        hits.sort_by_key(|h| h.item.is_screen());
        let mut again: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for h in &hits {
            for by in &h.item.by {
                again.entry(by).or_default().push(&h.item.id);
            }
        }
        let mut beside: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for x in covered.items.iter().filter(|x| hits.iter().any(|h| h.shown_on.as_ref().is_some_and(|on| on.contains(&x.id)))) {
            for by in x.by.iter().filter(|b| !again.contains_key(b.as_str())) {
                beside.entry(by).or_default().insert(&x.id);
            }
        }
        Since { covered, shown, hits, again, beside, changes }
    }

    /// Some entry opens every changed screen and popup, or the list skips it on purpose.
    pub fn ok(&self) -> bool {
        !self.hits.iter().any(|h| h.item.is_missing())
    }

    pub fn text(&self, rep: &Report, s: &Surfaces, base: &str, all: bool) {
        let count = |n: usize, what: &str| format!("{n} changed {what}{}", if n == 1 { "" } else { "s" });
        let screens = self.hits.iter().filter(|h| h.item.is_screen()).count();
        println!(
            "{}",
            rep.b(&format!("Coverage of the changes since {base}: {}, {}", count(self.hits.len() - screens, "popup"), count(screens, "screen")))
        );
        let title = |t: &str, n: usize| println!("\n{}", rep.b(&format!("{t}: {n}")));
        let list = |v: &[String]| if all { v.join(", ") } else { short_list(v) };
        let changed = |h: &Hit| println!("    {}", rep.d(&format!("changed: {}", list(&h.names))));
        let open: Vec<&Hit> = self.hits.iter().filter(|h| h.item.is_missing()).collect();
        title("No entry opens it", open.len());
        for h in open {
            let (file, line) = place(rep, s, h.item);
            let at = line.map_or(rep.short(file).to_string(), |l| format!("{}:{l}", rep.short(file)));
            let how = match &h.shown_on {
                _ if !h.opened_from.is_empty() => format!("opened from {}", list(&h.opened_from)),
                Some(on) if !on.is_empty() => format!("on {}", list(on)),
                Some(_) => "on no screen".to_string(),
                None => "no screen opens it".to_string(),
            };
            println!("  {}  {}", h.item.id, rep.d(&format!("{at}  {how}")));
            changed(h);
        }
        let skipped: Vec<(&Hit, &str)> = self.hits.iter().filter(|h| h.item.by.is_empty()).filter_map(|h| Some((h, h.item.skip.as_deref()?))).collect();
        if !skipped.is_empty() {
            title("Changed, but skipped in the list", skipped.len());
            for (h, why) in skipped {
                println!("  {}  {}", h.item.id, rep.d(why));
                changed(h);
            }
        }
        title("Entries to do again", self.again.len());
        for (by, ids) in &self.again {
            println!("  {by}  {}", rep.d(&format!("({})", ids.join(", "))));
        }
        if !self.beside.is_empty() {
            title("On the same screen, but not through the change", self.beside.len());
            for (by, ids) in &self.beside {
                println!("  {by}  {}", rep.d(&format!("({})", ids.iter().copied().collect::<Vec<_>>().join(", "))));
            }
        }
        if !self.shown.broad.is_empty() {
            title("Changes on half of the screens or more, not counted above", self.shown.broad.len());
            let most = if all { usize::MAX } else { 10 };
            for b in self.shown.broad.iter().take(most) {
                println!("  {}  {}", b.name, rep.d(&format!("{}  {} of {} screens", rep.short(&b.file), b.screens, self.shown.all)));
            }
            if self.shown.broad.len() > most {
                println!("  {}", rep.d(&format!("+{} more (--all lists them)", self.shown.broad.len() - most)));
            }
        }
        let mut open = self.changes.not_checked(all);
        if !self.shown.behind.is_empty() {
            let names: Vec<String> = self.shown.behind.iter().cloned().collect();
            open.insert(0, format!("only runs behind screens, through shared state or a side-effect import: {}", list(&names)));
        }
        if !open.is_empty() {
            println!("\n{}", rep.b("Not checked"));
            open.iter().for_each(|l| println!("  {l}"));
        }
        self.covered.problems_text(rep);
    }

    pub fn json(&self, rep: &Report, s: &Surfaces, diff: &Diff) -> Value {
        let changed: Vec<Value> = self
            .hits
            .iter()
            .map(|h| {
                let (file, line) = place(rep, s, h.item);
                json!({
                    "id": h.item.id,
                    "file": file,
                    "line": line,
                    "changes": h.names,
                    "opened_from": h.opened_from,
                    "shown_on": h.shown_on,
                    "by": h.item.by,
                    "skipped": h.item.skip,
                })
            })
            .collect();
        let mut not_checked = self.changes.not_checked_json();
        not_checked["behind"] = json!(self.shown.behind);
        json!({
            "schema": crate::report::SCHEMA,
            "waterline": crate::report::VERSION,
            "base": { "ref": diff.base, "commit": diff.since },
            "ok": self.ok(),
            "changed": changed,
            "missing": self.hits.iter().filter(|h| h.item.is_missing()).map(|h| &h.item.id).collect::<Vec<_>>(),
            "again": self.again.iter().map(|(e, ids)| json!({ "entry": e, "through": ids })).collect::<Vec<_>>(),
            "same_screen": self.beside.iter().map(|(e, ids)| json!({ "entry": e, "screens": ids })).collect::<Vec<_>>(),
            "broad": self.shown.broad.iter().map(|b| json!({ "name": b.name, "file": b.file, "screens": b.screens })).collect::<Vec<_>>(),
            "screen_count": self.shown.all,
            "not_checked": not_checked,
            "problems": self.covered.problems_json(),
        })
    }
}
