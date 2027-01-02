//! Code that only a shared layout starts, such as a sync in an effect of the root layout. No screen draws it, so none is
//! picked for it, but the screen that shows what it writes is the one to open (see `actions::results`).

use std::collections::{BTreeMap, BTreeSet};

use rayon::prelude::*;
use waterline_core::{Impact, LayoutHit, Tier, label_has};

use super::{Item, Pick, replaced};
use crate::actions::Actions;
use crate::actions::results::{Found, Results, Writer};
use crate::report::Report;
use crate::translations::Copy;

const PLATFORMS: [&str; 3] = ["ios", "android", "web"];

/// One change that only layouts start on a platform: a row of the review, or a changed store action.
struct Start<'a> {
    item: Option<usize>,
    action: Option<usize>,
    writers: Vec<Writer>,
    layouts: Vec<&'a LayoutHit>,
}

impl Report<'_> {
    /// Whether the layout runs the change itself. One that only reads a store which the change is part of does not.
    fn starts(&self, l: &LayoutHit, changed: &[u32]) -> bool {
        let g = &self.built.graph;
        l.tier == Tier::Draws || !l.chain.iter().any(|n| !changed.contains(n) && g.hub_files.contains(&g.node_file[*n as usize]))
    }

    fn starting<'a>(&self, hits: &'a [LayoutHit], changed: &[u32], plat: &str) -> Vec<&'a LayoutHit> {
        hits.iter().filter(|l| label_has(l.platform.as_deref(), plat) && self.starts(l, changed)).collect()
    }

    /// Picks the screens that show the result of what only layouts start. Gives what is known of the rows for which it is
    /// not clear which screen that is, by row.
    pub(super) fn add_started(&self, items: &[Item], verify: &mut [(&'static str, Vec<Pick>)], actions: &Actions, copy: &Copy, found: &mut Results) -> BTreeMap<usize, Found> {
        let mut unclear: BTreeMap<usize, Found> = BTreeMap::new();
        let none = BTreeSet::new();
        for (plat, picks) in verify {
            let covered = |i: usize, picks: &[Pick]| picks.iter().any(|p| p.covers.contains(&i));
            let rows = items.iter().enumerate().filter(|&(i, it)| it.impact.draws.is_empty() && !covered(i, picks) && !replaced(it, actions)).map(|(i, it)| Start {
                item: Some(i),
                action: None,
                writers: it.members.iter().map(|&n| Writer::Decl(n)).collect(),
                layouts: self.starting(&it.impact.layouts, &it.members, plat),
            });
            let runs = actions.list.iter().enumerate().map(|(a, action)| Start { item: None, action: Some(a), writers: vec![Writer::Action(a)], layouts: self.starting(&action.layouts, &[], plat) });
            let starts: Vec<Start> = rows.chain(runs).filter(|s| !s.layouts.is_empty()).collect();
            let before = picks.len();
            // What each new pick shows, by its place after the others.
            let mut writers: Vec<Vec<Writer>> = Vec::new();
            for s in starts {
                let result = found.missed(&s.writers, &none, plat);
                let Some(screen) = result.lead(self).map(|l| l.0) else {
                    if let Some(i) = s.item {
                        let known = unclear.entry(i).or_default();
                        if known.list.is_empty() && known.wide.is_empty() {
                            *known = result;
                        }
                    }
                    continue;
                };
                let at = picks.iter().position(|p| p.screen == screen).unwrap_or_else(|| {
                    picks.push(Pick::new(screen, s.layouts[0].platform.clone()));
                    picks.last_mut().unwrap().only_result = true;
                    writers.push(Vec::new());
                    picks.len() - 1
                });
                let p = &mut picks[at];
                p.started.extend(s.layouts.iter().map(|l| l.layout));
                p.led.extend(s.item);
                // Opening it starts the change too.
                if s.layouts.iter().any(|l| self.built.graph.layouts[l.layout as usize].wraps.contains(&screen)) {
                    p.covers.extend(s.item);
                    p.runs.extend(s.action);
                }
                match at.checked_sub(before) {
                    Some(new) => writers[new].extend(s.writers),
                    None => p.results.list.extend(result.list),
                }
            }
            let new = &mut picks[before..];
            self.cover_layouts(copy, items, actions, plat, new);
            for (p, mut writers) in new.iter_mut().zip(writers) {
                p.covers.sort_unstable();
                for w in p.covers.iter().flat_map(|&i| &items[i].members).map(|&n| Writer::Decl(n)) {
                    if !writers.contains(&w) {
                        writers.push(w);
                    }
                }
                p.results = found.missed(&writers, &none, plat);
            }
        }
        unclear
    }

    /// `src/app/_layout.tsx, src/app/(shop)/_layout.tsx`
    pub(super) fn layout_names(&self, layouts: &BTreeSet<u32>) -> String {
        layouts.iter().map(|&l| self.short(self.file(self.built.graph.layouts[l as usize].file))).collect::<Vec<_>>().join(", ")
    }

    /// For the brief: `Shows the result of what src/app/_layout.tsx starts (inferred): /orders.` `all`: what the changed
    /// declarations `code` reach together.
    pub(crate) fn started_text(&self, code: &[u32], all: &Impact) -> Option<String> {
        if all.layouts.is_empty() {
            return None;
        }
        let only = |&n: &u32| {
            let r = self.engine.impact(&[n]);
            (r.draws.is_empty() && !r.layouts.is_empty()).then_some((n, r.layouts))
        };
        let list: Vec<(u32, Vec<LayoutHit>)> = code.par_iter().filter_map(only).collect();
        if list.is_empty() {
            return None;
        }
        let actions = Actions::default();
        let files = self.built.graph.files.iter().cloned().collect();
        let mut found = Results::new(self, &actions, &files);
        found.fills_ahead(list.iter().map(|l| l.0));
        let (mut layouts, mut urls) = (BTreeSet::new(), Vec::new());
        for plat in PLATFORMS {
            for (n, hits) in &list {
                let starting = self.starting(hits, &[*n], plat);
                if starting.is_empty() {
                    continue;
                }
                if let Some((screen, _)) = found.missed(&[Writer::Decl(*n)], &BTreeSet::new(), plat).lead(self) {
                    layouts.extend(starting.iter().map(|l| l.layout));
                    let url = self.screen_label(screen);
                    if !urls.contains(&url) {
                        urls.push(url);
                    }
                }
            }
        }
        let show = if urls.len() == 1 { "Shows" } else { "Show" };
        let more = if urls.len() > 3 { format!(" +{} more", urls.len() - 3) } else { String::new() };
        urls.truncate(3);
        (!urls.is_empty()).then(|| format!("{show} the result of what {} starts (inferred): {}{more}.", self.layout_names(&layouts), urls.join(", ")))
    }
}
