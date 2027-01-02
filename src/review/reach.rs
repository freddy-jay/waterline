//! "What could change" in the text of a review: how far each changed declaration reaches, and one chain that shows
//! why. In a large change this is most of the text, so there it is one line per reach, with the names that share it.

use std::collections::{BTreeMap, BTreeSet};

use waterline_core::{Hit, Tier, Timing};

use super::{Item, drawing_layouts, plural};
use crate::moved::Moved;
use crate::report::Report;
use crate::translations::Copy;

/// The most rows printed in full without `--all`.
const FULL: usize = 12;
/// The names listed for one reach in the short form.
const NAMES: usize = 6;

impl Report<'_> {
    /// `rows`: the places in `items` that reach something. `why`: the chain to show for one.
    pub(super) fn reach_text(&self, items: &[Item], rows: &[usize], copy: &Copy, why: &dyn Fn(usize) -> Option<Hit>, moved: &Moved, all: bool) {
        if rows.is_empty() {
            return;
        }
        if all || rows.len() <= FULL {
            println!("\n{}", self.b("What could change"));
            for &i in rows {
                self.reach_full(&items[i], copy, why(i), moved);
            }
            return;
        }
        println!("\n{}", self.b(&format!("What could change: {} changes, grouped by reach (--all prints each, with why)", rows.len())));
        // The same words can stand for other screens, so the key is the screens and layouts themselves.
        type Key = (String, Vec<(u32, u8, Option<String>)>, Vec<u32>, Vec<u32>);
        let mut groups: Vec<(Key, Vec<usize>)> = Vec::new();
        let mut at: BTreeMap<Key, usize> = BTreeMap::new();
        for &i in rows {
            let r = &items[i].impact;
            let sorted = |v: BTreeSet<u32>| v.into_iter().collect::<Vec<_>>();
            let draws: BTreeSet<_> = r.draws.iter().map(|h| (h.screen, h.timing as u8, h.platform.clone())).collect();
            let key = (
                self.reach_of(&items[i], copy) + &self.broad_tag(&items[i]),
                draws.into_iter().collect(),
                sorted(r.layouts.iter().filter(|l| l.tier == Tier::Draws).map(|l| l.layout).collect()),
                sorted(r.data.iter().map(|h| h.screen).collect()),
            );
            let g = *at.entry(key.clone()).or_insert(groups.len());
            if g == groups.len() {
                groups.push((key, Vec::new()));
            }
            groups[g].1.push(i);
        }
        for ((what, ..), of) in &groups {
            let mut names: Vec<String> = of.iter().take(NAMES).map(|&i| self.reach_name(&items[i])).collect();
            if of.len() > NAMES {
                names.push(format!("+{} more", of.len() - NAMES));
            }
            println!("  {what}: {}", names.join(", "));
        }
    }

    /// `sync (lib/sync.ts:2)`, or the file of a whole file or of several declarations.
    fn reach_name(&self, it: &Item) -> String {
        if it.whole_file || it.members.len() > 1 { self.label(it) } else { format!("{} {}", self.item_name(it.node), self.d(&format!("({})", self.item_at(it.node)))) }
    }

    /// How many screens, and how many shared layouts, may ask for a changed key of a row that is a dictionary.
    pub(super) fn asked_on(&self, copy: &Copy, it: &Item) -> (usize, usize) {
        self.dictionary(copy, it).map_or((0, 0), |d| d.asked_on())
    }

    /// `draws on 2 screens (2 URLs), 1 of them only on an event or effect`
    fn reach_of(&self, it: &Item, copy: &Copy) -> String {
        let r = &it.impact;
        let mut what = vec![format!("draws on {} ({} {})", plural(r.draws.len(), "screen"), self.urls(r), if self.urls(r) == 1 { "URL" } else { "URLs" })];
        let count = |t: Timing| r.draws.iter().filter(|h| h.timing == t).count();
        if count(Timing::Later) > 0 {
            what.push(format!("{} of them only on an event or effect", count(Timing::Later)));
        }
        if count(Timing::Unknown) > 0 {
            what.push(format!("{} maybe on an event", count(Timing::Unknown)));
        }
        if drawing_layouts(r) > 0 {
            what.push(plural(drawing_layouts(r), "shared layout"));
        }
        if r.draws.is_empty() && r.data.is_empty() && drawing_layouts(r) == 0 && !r.layouts.is_empty() {
            what.push(format!("run by {}", plural(r.layouts.len(), "shared layout")));
        }
        if !r.data.is_empty() {
            what.push(format!("{} get it as data", r.data.len()));
        }
        let (screens, layouts) = self.asked_on(copy, it);
        if r.draws.is_empty() && screens + layouts > 0 {
            let at: Vec<String> = [(screens, "on", "screen"), (layouts, "in", "shared layout")].iter().filter(|a| a.0 > 0).map(|(n, at, what)| format!("{at} {}", plural(*n, what))).collect();
            what[0] = format!("not imported by a screen; calls that may ask for its changed keys are {}", at.join(" and "));
        }
        what.join(", ")
    }

    fn reach_full(&self, it: &Item, copy: &Copy, why: Option<Hit>, moved: &Moved) {
        if it.whole_file {
            println!("  {}  {}{}", self.label(it), self.d("whole file"), self.broad_tag(it));
        } else if it.members.len() > 1 {
            let f = self.short(self.file(self.built.graph.node_file[it.node as usize]));
            println!("  {f}  {}{}", self.d(&format!("{} declarations", it.members.len())), self.broad_tag(it));
        } else {
            let from = moved.note(self, it.node).map_or(String::new(), |n| format!("  {n}"));
            println!("  {}  {}{}{from}", self.item_name(it.node), self.d(&self.item_at(it.node)), self.broad_tag(it));
        }
        println!("    {}", self.reach_of(it, copy));
        if let Some(d) = self.dictionary(copy, it).filter(|d| d.reason.is_none()) {
            let mut names: Vec<String> = d.keys.iter().take(8).map(|k| k.name.clone()).collect();
            if d.keys.len() > 8 {
                names.push(format!("+{}", d.keys.len() - 8));
            }
            println!("    {}", if names.is_empty() { "no changed text: only its format or order".into() } else { format!("changed keys: {}", names.join(", ")) });
        }
        if let Some(h) = why {
            println!("    why: {}  {}", self.screen_label(h.screen), self.d(&self.hops_text(&h.chain)));
        }
        if it.members.len() > 1 && !it.whole_file {
            println!("    {}", self.d(&format!("declarations: {}", self.member_names(it))));
            let notes = it.members.iter().filter_map(|&n| Some(format!("{} {}", self.item_name(n), moved.note(self, n)?)));
            for note in notes.take(8) {
                println!("    {note}");
            }
        }
    }
}
