//! `--review`: one compact report of a change for a reviewer or an agent. First a small set of screens (picked
//! greedily) that, opened, cover every changed declaration. Then, per changed declaration, how far it reaches and one
//! chain that shows why (`reach`).

mod reach;
mod started;

use std::collections::{BTreeMap, BTreeSet};

use rayon::prelude::*;
use waterline_core::{INIT, Impact, LayoutHit, Tier, Timing, WHOLE, label_has};
use serde_json::{Value, json};

use crate::actions::{Actions, results};
use crate::props::{Part, Parts, Props, Sure};
use crate::report::{BUILD, Changed, Report, SCHEMA, Skipped, VERSION};
use crate::scope::Left;
use crate::translations::{Copy, Shown};

/// One changed declaration, or one whole changed file, and what it reaches.
struct Item {
    /// The declaration; for a whole file, its first changed node.
    node: u32,
    whole_file: bool,
    impact: Impact,
    /// Every declaration in this row (the first is `node`): merged rows, or every changed node of a whole file.
    members: Vec<u32>,
    /// The screens each member draws on, in the order of `members`; empty for a whole file. `impact` is the first one's.
    draws: Vec<Vec<waterline_core::Hit>>,
}

/// A screen to open, the platform of its hit, and the items it covers.
struct Pick {
    screen: u32,
    platform: Option<String>,
    covers: Vec<usize>,
    /// The changed store actions it runs, by their place in `Actions::list`.
    runs: Vec<usize>,
    /// Tests that split the items it covers into states that never draw together (see `states`).
    splits: Vec<crate::states::Split>,
    /// For changed dictionaries: the changed keys it is picked for (see `translations`).
    copy: Shown,
    /// For an edit that only some callers show: the item, and what this screen's call says (see `props`).
    passes: Vec<Passes>,
    /// Callers of a changed function it covers that no picked screen draws (see `callers`).
    others: Vec<crate::callers::Other>,
    /// Stores the changes it covers write to, and the screens that show what they wrote (see `actions::results`).
    results: results::Found,
    /// It runs all it covers only on an event or effect, and is not known to show what that writes.
    later: bool,
    /// The screen to open before this one, which only starts the change: it shows the result (see `result_first`).
    first: Option<u32>,
    /// The layouts that start a change whose result this screen shows (see `started`).
    started: BTreeSet<u32>,
    /// The items among those changes.
    led: Vec<usize>,
    /// Picked for that alone.
    only_result: bool,
}

#[derive(PartialEq)]
struct Passes {
    item: usize,
    component: String,
    props: Vec<String>,
    sure: Sure,
    at: Option<(String, u32)>,
}

impl Pick {
    fn new(screen: u32, platform: Option<String>) -> Pick {
        Pick {
            screen,
            platform,
            covers: Vec::new(),
            runs: Vec::new(),
            splits: Vec::new(),
            copy: Shown::default(),
            passes: Vec::new(),
            others: Vec::new(),
            results: Default::default(),
            later: false,
            first: None,
            started: BTreeSet::new(),
            led: Vec::new(),
            only_result: false,
        }
    }

    /// Two picks with the same key say the same.
    fn key(&self) -> (u32, &[usize], &[usize], &Shown, &[Passes], &[crate::callers::Other], (&results::Found, bool, Option<u32>, &BTreeSet<u32>)) {
        (self.screen, &self.covers, &self.runs, &self.copy, &self.passes, &self.others, (&self.results, self.later, self.first, &self.started))
    }
}

/// One thing a screen must show to cover an item: the item itself, one changed key of a dictionary, or one edit that
/// shows only where a caller passes some prop.
struct Goal<'a> {
    item: usize,
    key: Option<usize>,
    /// The screens that show it, with the platform of each hit.
    on: Vec<(u32, &'a Option<String>)>,
    broad: bool,
}

impl Report<'_> {
    /// `[broad: 8/16 screens]`: how many screens draw it, of all of them. Broad is not every screen: only the screens
    /// counted show it.
    fn broad_tag(&self, it: &Item) -> String {
        if self.is_broad(it) {
            self.d(&format!(" [broad: {}/{} screens]", self.drawn_on(it), self.built.graph.screens.len()))
        } else {
            String::new()
        }
    }

    fn label(&self, it: &Item) -> String {
        if it.whole_file {
            return self.short(self.file(self.built.graph.node_file[it.node as usize])).to_string();
        }
        if it.members.len() > 1 {
            let f = self.short(self.file(self.built.graph.node_file[it.node as usize]));
            return format!("{f} ({} declarations)", it.members.len());
        }
        self.item_name(it.node)
    }

    /// The labels of the rows one screen covers. Rows of different files with the same label (a moved function and its
    /// re-export) also get their file, by the shortest end of its path that tells them apart: `greeting.ts:greet`.
    fn labels(&self, items: &[Item], covers: &[usize]) -> BTreeMap<usize, String> {
        let file = |i: usize| self.short(self.file(self.built.graph.node_file[items[i].node as usize]));
        let mut same: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for &i in covers {
            same.entry(self.label(&items[i])).or_default().push(i);
        }
        let mut out = BTreeMap::new();
        for (label, rows) in same {
            for &i in &rows {
                let others: Vec<&str> = rows.iter().map(|&o| file(o)).filter(|&f| f != file(i)).collect();
                let name = if others.is_empty() { label.clone() } else { format!("{}:{label}", short_end(file(i), &others)) };
                out.insert(i, name);
            }
        }
        out
    }

    /// Rows of one file whose impact is the same become one row. The key is what the row reports: the screens drawn
    /// on which platforms and when, the drawing layouts, the data screens, and (only when nothing else is reached) the
    /// types screens.
    fn merge(&self, seen: &crate::states::Seen, items: Vec<Item>, actions: &Actions) -> Vec<Item> {
        type Key = (u32, Vec<(u32, u8, Option<String>)>, Vec<u32>, Vec<u32>, Vec<u32>);
        let ids = |v: Vec<u32>| v.into_iter().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
        let key = |it: &Item| -> Key {
            let r = &it.impact;
            // The timing and the platform are part of the key: a row never mixes a change that draws with one that runs
            // later, or one drawn on the web with one drawn on iOS.
            let draws: Vec<(u32, u8, Option<String>)> =
                r.draws.iter().map(|h| (h.screen, h.timing as u8, h.platform.clone())).collect::<BTreeSet<_>>().into_iter().collect();
            let layouts = ids(r.layouts.iter().filter(|l| l.tier == Tier::Draws).map(|l| l.layout).collect());
            let data = ids(r.data.iter().map(|h| h.screen).collect());
            let reached = !draws.is_empty() || !layouts.is_empty() || !data.is_empty();
            let types = if reached { vec![] } else { ids(r.types.iter().map(|h| h.screen).collect()) };
            (self.built.graph.node_file[it.node as usize], draws, layouts, data, types)
        };
        let mut out: Vec<Item> = Vec::new();
        let mut at: BTreeMap<Key, usize> = BTreeMap::new();
        for mut it in items {
            if it.whole_file {
                out.push(it);
                continue;
            }
            it.draws = vec![it.impact.draws.clone()];
            // A store with a changed action keeps its own row.
            if actions.concerns(it.node) {
                out.push(it);
                continue;
            }
            match at.entry(key(&it)) {
                // Two declarations a screen draws in different states stay two rows, so the review can name each.
                std::collections::btree_map::Entry::Occupied(e) if !self.split_apart(seen, &out[*e.get()].draws, &it.impact.draws) => {
                    let k = *e.get();
                    out[k].members.extend(it.members);
                    out[k].draws.extend(it.draws);
                }
                std::collections::btree_map::Entry::Occupied(_) => out.push(it),
                std::collections::btree_map::Entry::Vacant(e) => {
                    e.insert(out.len());
                    out.push(it);
                }
            }
        }
        out
    }

    /// True when a screen (of the first few both reach) draws `draws` in another state than one of `row`.
    fn split_apart(&self, seen: &crate::states::Seen, row: &[Vec<waterline_core::Hit>], draws: &[waterline_core::Hit]) -> bool {
        draws.iter().take(4).any(|h| {
            row.iter().any(|other| {
                other.iter().find(|o| o.screen == h.screen).is_some_and(|o| {
                    let on = |p: &&str| label_has(o.platform.as_deref(), p) && label_has(h.platform.as_deref(), p);
                    let platforms: Vec<&str> = ["ios", "android", "web"].into_iter().filter(on).collect();
                    !self.splits(seen, &[(0, &o.chain), (1, &h.chain)], &platforms).is_empty()
                })
            })
        })
    }

    /// `a, b, c` for the first eight members, then `+N`.
    fn member_names(&self, it: &Item) -> String {
        let mut names: Vec<String> = it.members.iter().take(8).map(|&n| self.item_name(n)).collect();
        if it.members.len() > 8 {
            names.push(format!("+{}", it.members.len() - 8));
        }
        names.join(", ")
    }

    fn item_name(&self, nd: u32) -> String {
        let name = &self.built.graph.node_name[nd as usize];
        if name == INIT || name == WHOLE { "(top-level code)".into() } else { name.clone() }
    }

    fn item_at(&self, nd: u32) -> String {
        let g = &self.built.graph;
        let f = self.short(self.file(g.node_file[nd as usize]));
        self.line_of(nd).map_or(f.to_string(), |l| format!("{f}:{l}"))
    }

    /// The screens that draw it.
    fn drawn_on(&self, it: &Item) -> usize {
        it.impact.draws.iter().map(|h| h.screen).collect::<BTreeSet<_>>().len()
    }

    /// A declaration drawn on at least half of all screens, and on at least 8: many screens show it, so it does not
    /// drive which screens to check.
    fn is_broad(&self, it: &Item) -> bool {
        self.is_many(self.drawn_on(it))
    }

    /// At least half of the app's screens.
    pub(crate) fn is_many(&self, screens: usize) -> bool {
        screens >= 8 && screens * 2 >= self.built.graph.screens.len()
    }

    /// The changed keys of a row that is a dictionary.
    fn dictionary<'c>(&self, copy: &'c Copy, it: &Item) -> Option<&'c crate::translations::Dictionary> {
        if it.whole_file { copy.of(self.file(self.built.graph.node_file[it.node as usize])) } else { None }
    }

    /// What to show on a platform: each item, and for a dictionary each changed key a call asks for in its place. A
    /// dictionary with no such key there stays one goal: any screen that loads it. An edit that shows only where a caller
    /// passes some prop is a goal of its own, on the screens that show it best. When a row has no other edit, a screen
    /// that misses them all does not cover it, as long as another screen may show one.
    fn goals<'a>(&self, copy: &'a Copy, items: &'a [Item], actions: &Actions, props: &Props, plat: &str) -> Vec<Goal<'a>> {
        let mut out = Vec::new();
        for (item, it) in items.iter().enumerate().filter(|(_, it)| !replaced(it, actions)) {
            let before = out.len();
            for (k, key) in self.dictionary(copy, it).iter().flat_map(|d| d.keys.iter().enumerate()) {
                let on: Vec<(u32, &Option<String>)> = key.on(plat).into_iter().map(|s| (s.screen, &s.platform)).collect();
                if !on.is_empty() {
                    let broad = self.is_many(on.iter().map(|h| h.0).collect::<BTreeSet<_>>().len());
                    out.push(Goal { item, key: Some(k), on, broad });
                }
            }
            if out.len() == before {
                let mut on: Vec<(u32, &Option<String>)> = it.impact.draws.iter().filter(|h| label_has(h.platform.as_deref(), plat)).map(|h| (h.screen, &h.platform)).collect();
                let many = |on: &[(u32, &Option<String>)]| self.is_many(on.iter().map(|h| h.0).collect::<BTreeSet<_>>().len());
                let of = props_of(props, it);
                let best: Vec<(Sure, Vec<_>)> = of
                    .iter()
                    .flat_map(|p| &p.parts)
                    .map(|p| (p.best(plat), p))
                    .filter(|(best, _)| *best > Sure::No)
                    .map(|(best, p)| (best, on.iter().copied().filter(|h| p.on(h.0, plat).sure == best).collect()))
                    .collect();
                let only = of.len() == it.members.len() && of.iter().all(|p| p.only) && best.iter().any(|b| !b.1.is_empty());
                if only {
                    on.retain(|h| best.iter().any(|b| b.1.contains(h)));
                }
                let broad = if only { many(&on) } else { self.is_broad(it) };
                out.push(Goal { item, key: None, on, broad });
                // Not worth a screen of its own when no caller is known to pass it.
                for (_, on) in best.into_iter().filter(|(sure, on)| *sure >= Sure::Value && !on.is_empty()) {
                    let broad = many(&on);
                    out.push(Goal { item, key: None, on, broad });
                }
            }
        }
        out
    }

    /// The covered items of `goals`, in order, and what they say of changed copy.
    fn covered(&self, copy: &Copy, items: &[Item], goals: &[&Goal]) -> (Vec<usize>, Shown) {
        let covers: BTreeSet<usize> = goals.iter().map(|g| g.item).collect();
        let keys = goals.iter().filter_map(|g| Some((g.item, g.key?))).collect::<BTreeSet<_>>().into_iter().collect();
        let file_only = goals.iter().filter(|g| g.key.is_none() && self.only_loads(copy, &items[g.item])).map(|g| g.item).collect();
        (covers.into_iter().collect(), Shown { keys, file_only })
    }

    /// A screen that shows this row as a file only: its copy changed, and no changed key is matched to the screen.
    fn only_loads(&self, copy: &Copy, it: &Item) -> bool {
        self.dictionary(copy, it).is_some_and(|d| !d.same_text())
    }

    /// The way from a screen to what an item changes on it: to the call for a changed key, else to the change.
    fn chain_on<'a>(&self, copy: &'a Copy, items: &'a [Item], shown: &Shown, i: usize, screen: u32, plat: &str) -> Option<&'a [u32]> {
        let keys = shown.keys.iter().filter(|k| k.0 == i).map(|k| k.1);
        let file = self.file(self.built.graph.node_file[items[i].node as usize]);
        copy.chain(file, keys, screen, plat).or_else(|| {
            let hits = items[i].impact.draws.iter().filter(|h| h.screen == screen && label_has(h.platform.as_deref(), plat));
            hits.min_by_key(|h| h.chain.len()).map(|h| h.chain.as_slice())
        })
    }

    /// Per platform (`ios`, `android`, `web`): a small set of screens (greedy, not always the smallest) that together
    /// draw every changed declaration that reaches a screen on it, and for a changed dictionary ask for its changed
    /// keys. A hit counts only when its platform label includes the platform, so a screen reached by one of two twin
    /// files never stands in for the other. Each entry: screen, the platform of its hit for the first item it covers,
    /// the items it covers. A store changed only in its actions is covered by no screen that draws it: a screen that
    /// calls each action is picked instead, first of all.
    fn to_verify(&self, seen: &crate::states::Seen, items: &[Item], actions: &Actions, copy: &Copy, props: &Props) -> Vec<(&'static str, Vec<Pick>)> {
        ["ios", "android", "web"]
            .into_par_iter()
            .map(|plat| {
                let goals = self.goals(copy, items, actions, props, plat);
                let broad: Vec<bool> = goals.iter().map(|g| g.broad).collect();
                let mut covers: BTreeMap<u32, BTreeSet<usize>> = BTreeMap::new();
                let mut hit_platform: BTreeMap<(u32, usize), Option<String>> = BTreeMap::new();
                for (i, goal) in goals.iter().enumerate() {
                    for &(screen, platform) in &goal.on {
                        covers.entry(screen).or_default().insert(i);
                        hit_platform.insert((screen, i), platform.clone());
                    }
                }
                // Props the edits also read, and the screens that pass them: they break ties.
                let more: Vec<(usize, &Part)> =
                    items.iter().enumerate().flat_map(|(i, it)| props_of(props, it).into_iter().flat_map(|p| &p.more).map(move |p| (i, p))).collect();
                let passes_more = |screen: u32, left: &BTreeSet<usize>| {
                    more.iter().filter(|(i, p)| left.iter().any(|&g| goals[g].item == *i) && p.on(screen, plat).sure >= Sure::Value).count()
                };
                // Broad items (many screens show them) do not drive the pick: cover the others first.
                let mut left: BTreeSet<usize> = covers.values().flatten().copied().filter(|&i| !broad[i]).collect();
                let mut out = self.callers_to_open(actions, plat, &covers, &mut left);
                for p in out.iter_mut().filter(|p| !p.covers.is_empty()) {
                    p.platform = hit_platform[&(p.screen, p.covers[0])].clone();
                }
                while !left.is_empty() {
                    let Some((&s, set)) =
                        covers.iter().max_by_key(|(s, c)| (c.intersection(&left).count(), passes_more(**s, &left), std::cmp::Reverse(**s)))
                    else {
                        break;
                    };
                    let got: Vec<usize> = set.intersection(&left).copied().collect();
                    if got.is_empty() {
                        break;
                    }
                    for i in &got {
                        left.remove(i);
                    }
                    let platform = hit_platform[&(s, got[0])].clone();
                    out.push(Pick { covers: got, ..Pick::new(s, platform) });
                }
                // A broad item is covered when a picked screen shows it; else the screen that shows most of the rest.
                let mut rest: BTreeSet<usize> = covers.values().flatten().copied().filter(|&i| broad[i]).collect();
                for &i in rest.clone().iter() {
                    if let Some(p) = out.iter_mut().find(|p| covers.get(&p.screen).is_some_and(|c| c.contains(&i))) {
                        p.covers.push(i);
                        p.covers.sort_unstable();
                        p.platform = hit_platform[&(p.screen, p.covers[0])].clone();
                        rest.remove(&i);
                    }
                }
                while !rest.is_empty() {
                    let Some((&s, set)) =
                        covers.iter().max_by_key(|(s, c)| (c.intersection(&rest).count(), passes_more(**s, &rest), std::cmp::Reverse(**s)))
                    else {
                        break;
                    };
                    let got: Vec<usize> = set.intersection(&rest).copied().collect();
                    if got.is_empty() {
                        break;
                    }
                    for i in &got {
                        rest.remove(i);
                    }
                    let platform = hit_platform[&(s, got[0])].clone();
                    out.push(Pick { covers: got, ..Pick::new(s, platform) });
                }
                // From goals to the items they stand for.
                for p in &mut out {
                    (p.covers, p.copy) = self.covered(copy, items, &p.covers.iter().map(|&i| &goals[i]).collect::<Vec<_>>());
                }
                self.cover_layouts(copy, items, actions, plat, &mut out);
                // Changes one screen covers may sit in branches that never draw together.
                for p in out.iter_mut().filter(|p| p.covers.len() > 1) {
                    let chains: Vec<(usize, &[u32])> = p
                        .covers
                        .iter()
                        .filter_map(|&i| Some((i, self.chain_on(copy, items, &p.copy, i, p.screen, plat)?)))
                        .collect();
                    p.splits = self.splits(seen, &chains, &[plat]);
                }
                // What each pick's calls say of the edits it covers.
                for p in &mut out {
                    for &i in &p.covers {
                        for part in props_of(props, &items[i]).into_iter().flat_map(|x| &x.parts) {
                            let n = part.on(p.screen, plat);
                            if n.sure == part.best(plat) {
                                let at = n.at.map(|(f, l)| (f.to_string(), l));
                                p.passes.push(Passes { item: i, component: n.component.to_string(), props: n.props.to_vec(), sure: n.sure, at });
                            }
                        }
                    }
                }
                (plat, out)
            })
            .collect()
    }

    /// A change that reaches only layouts is covered by a picked screen one of its layouts wraps.
    fn cover_layouts(&self, copy: &Copy, items: &[Item], actions: &Actions, plat: &str, picks: &mut [Pick]) {
        let g = &self.built.graph;
        for (i, it) in items.iter().enumerate() {
            if !it.impact.draws.is_empty() || picks.iter().any(|p| p.covers.contains(&i)) || replaced(it, actions) {
                continue;
            }
            let wraps = |screen: u32| it.impact.layouts.iter().any(|l| label_has(l.platform.as_deref(), plat) && g.layouts[l.layout as usize].wraps.contains(&screen));
            for p in picks.iter_mut().filter(|p| wraps(p.screen)) {
                p.covers.push(i);
                p.covers.sort_unstable();
                if self.only_loads(copy, it) {
                    p.copy.file_only.push(i);
                }
            }
        }
    }

    /// The screens to open for the changed store actions on a platform: greedy, the screen that runs the most of them,
    /// then the one that also shows the most of `left` (taken out of it), then the shortest way to a caller.
    fn callers_to_open(&self, actions: &Actions, plat: &str, covers: &BTreeMap<u32, BTreeSet<usize>>, left: &mut BTreeSet<usize>) -> Vec<Pick> {
        type Runs<'h> = BTreeMap<usize, &'h crate::actions::Hit>;
        let mut runs: BTreeMap<u32, Runs> = BTreeMap::new();
        for (a, action) in actions.list.iter().enumerate() {
            for h in action.hits.iter().filter(|h| label_has(h.platform.as_deref(), plat)) {
                runs.entry(h.screen).or_default().entry(a).or_insert(h);
            }
        }
        let mut todo: BTreeSet<usize> = runs.values().flat_map(|r| r.keys().copied()).collect();
        let mut out = Vec::new();
        while !todo.is_empty() {
            let rank = |(s, r): &(&u32, &Runs)| {
                let new: Vec<_> = r.iter().filter(|(a, _)| todo.contains(a)).map(|(_, h)| h.chain.len()).collect();
                let also = covers.get(*s).map_or(0, |c| c.intersection(left).count());
                (new.len(), also, std::cmp::Reverse((new.iter().sum::<usize>(), **s)))
            };
            let Some((&screen, r)) = runs.iter().max_by_key(rank) else { break };
            let new: Vec<usize> = r.keys().copied().filter(|a| todo.remove(a)).collect();
            if new.is_empty() {
                break;
            }
            let shows: Vec<usize> = covers.get(&screen).map_or(Vec::new(), |c| c.intersection(left).copied().collect());
            left.retain(|i| !shows.contains(i));
            let platform = r[&new[0]].platform.clone();
            out.push(Pick { covers: shows, runs: new, ..Pick::new(screen, platform) });
        }
        out
    }

    /// Note on each pick the callers of the changed functions it covers that no pick of its platform draws. A broad row
    /// has too many callers to name.
    fn add_others(&self, items: &[Item], verify: &mut [(&'static str, Vec<Pick>)]) {
        let mut callers = crate::callers::Callers::new(self);
        for (plat, picks) in verify {
            let picked: BTreeSet<u32> = picks.iter().map(|p| p.screen).collect();
            let mut done = BTreeSet::new();
            for p in picks {
                for &i in p.covers.iter().filter(|&&i| !self.is_broad(&items[i]) && done.insert(i)) {
                    let on = items[i].impact.draws.iter().map(|h| h.screen).collect();
                    for o in callers.missed(&items[i].members, &on, &picked, plat) {
                        // One line for a caller of functions in two rows.
                        match p.others.iter_mut().find(|x| x.caller == o.caller) {
                            Some(x) => x.uses.extend(o.uses),
                            None => p.others.push(o),
                        }
                    }
                }
            }
        }
    }

    /// Note on each pick the screens that show what its changes write, when no pick of its platform does. Then `add_started`.
    fn add_results(&self, items: &[Item], verify: &mut [(&'static str, Vec<Pick>)], actions: &Actions, copy: &Copy) -> BTreeMap<usize, results::Found> {
        let files = self.built.graph.files.iter().cloned().collect();
        let mut found = results::Results::new(self, actions, &files);
        let covered = verify.iter().flat_map(|(_, picks)| picks).flat_map(|p| &p.covers).map(|&i| &items[i]);
        let in_layouts = items.iter().filter(|it| it.impact.draws.is_empty() && !it.impact.layouts.is_empty() && !replaced(it, actions));
        found.fills_ahead(covered.chain(in_layouts).flat_map(|it| &it.members).copied());
        for (plat, picks) in verify.iter_mut() {
            let picked: BTreeSet<u32> = picks.iter().map(|p| p.screen).collect();
            let mut done = BTreeSet::new();
            for p in picks {
                let decls = p.covers.iter().filter(|&&i| done.insert(i)).flat_map(|&i| &items[i].members).map(|&n| results::Writer::Decl(n));
                let writers: Vec<_> = decls.chain(p.runs.iter().map(|&a| results::Writer::Action(a))).collect();
                p.results = found.missed(&writers, &picked, plat);
                let on_event = |&i: &usize| {
                    let mut hits = items[i].impact.draws.iter().filter(|h| h.screen == p.screen && label_has(h.platform.as_deref(), plat)).peekable();
                    hits.peek().is_some() && hits.all(|h| h.timing == Timing::Later)
                };
                p.later = !p.results.on_pick && !p.covers.is_empty() && p.covers.iter().all(on_event);
                p.first = self.result_first(items, p, actions, plat);
            }
        }
        self.add_started(items, verify, actions, copy, &mut found)
    }

    /// The screen that shows the result of a pick's changes, when it says more than the picked one: they are shared code
    /// that the picked screen only starts, on an event or effect or as half of the app does. Not when the change also
    /// touches what the picked screen draws, or the file of a component on it (what its button does).
    fn result_first(&self, items: &[Item], p: &Pick, actions: &Actions, plat: &str) -> Option<u32> {
        let (screen, shown) = p.results.lead(self)?;
        let g = &self.built.graph;
        let component = |n: u32| {
            let name = &g.node_name[n as usize];
            name == "default" || name.starts_with(|c: char| c.is_uppercase())
        };
        let on = |platform: &Option<String>| label_has(platform.as_deref(), plat);
        let own = |it: &Item| {
            // A shared function that also runs while drawing, such as a hook that half of the app uses.
            let started = |timing: Timing| timing == Timing::Later || (self.is_broad(it) && it.members.iter().all(|&n| shown.is_by(&self.decl_id(n))));
            let beside = |chain: &[u32]| chain.iter().any(|&n| !it.members.contains(&n) && component(n) && g.node_file[n as usize] == g.node_file[it.node as usize]);
            let mut hits = it.impact.draws.iter().filter(|h| h.screen == p.screen && on(&h.platform));
            let mut around = it.impact.layouts.iter().filter(|l| l.tier == Tier::Draws && on(&l.platform) && g.layouts[l.layout as usize].wraps.contains(&p.screen));
            hits.any(|h| !started(h.timing) || beside(&h.chain)) || around.any(|l| !started(l.timing))
        };
        let same = g.screens[screen as usize].url == g.screens[p.screen as usize].url;
        (!same && !items.iter().any(|it| !replaced(it, actions) && own(it))).then_some(screen)
    }

    /// Items that reach no screen but reach a layout, and no screen picked above sits under that layout.
    fn uncovered<'a>(&self, items: &'a [Item], verify: &[(&str, Vec<Pick>)], actions: &Actions) -> Vec<(usize, &'a Item)> {
        let covered = |i: usize| verify.iter().any(|(_, picks)| picks.iter().any(|p| p.covers.contains(&i)));
        (0..items.len())
            .filter(|&i| items[i].impact.draws.is_empty() && !items[i].impact.layouts.is_empty() && !covered(i) && !replaced(&items[i], actions))
            .map(|i| (i, &items[i]))
            .collect()
    }

    /// A pick's splits as JSON: the test, where it is, and the rows drawn on each side.
    fn splits_json(&self, items: &[Item], p: &Pick, compact: bool) -> Value {
        let side = |v: &[(usize, u32)]| -> Value {
            if compact {
                json!(v.iter().map(|&(i, _)| self.row_id(&items[i])).collect::<Vec<_>>())
            } else {
                json!(v.iter().map(|&(i, l)| json!({ "id": self.row_id(&items[i]), "line": l })).collect::<Vec<_>>())
            }
        };
        Value::Array(
            p.splits
                .iter()
                .map(|s| {
                    let mut v = json!({ "test": s.test, "line": s.line, "when_true": side(&s.yes), "otherwise": side(&s.no) });
                    if !compact {
                        v["site"] = json!({ "id": self.decl_id(s.site), "file": self.file(self.built.graph.node_file[s.site as usize]) });
                    }
                    v
                })
                .collect(),
        )
    }

    /// `TableField (src/app/index.tsx:12) when wide (src/app/index.tsx:8); CompactField (src/app/index.tsx:19) otherwise`.
    fn split_text(&self, labels: &BTreeMap<usize, String>, s: &crate::states::Split) -> String {
        let f = self.short(self.file(self.built.graph.node_file[s.site as usize]));
        let side = |v: &[(usize, u32)]| v.iter().map(|&(i, l)| format!("{} ({f}:{l})", labels[&i])).collect::<Vec<_>>().join(", ");
        let test = if s.test.chars().count() > 40 { format!("{}…", s.test.chars().take(39).collect::<String>()) } else { s.test.clone() };
        format!("{} when {test} ({f}:{}); {} otherwise", side(&s.yes), s.line, side(&s.no))
    }

    /// What a pick's calls pass to the changed components, as JSON.
    fn passes_json(&self, items: &[Item], p: &Pick) -> Value {
        Value::Array(
            p.passes
                .iter()
                .map(|n| {
                    json!({
                        "id": self.row_id(&items[n.item]), "component": n.component, "with": n.props, "shown": n.sure.name(),
                        "file": n.at.as_ref().map(|a| &a.0), "line": n.at.as_ref().map(|a| a.1),
                    })
                })
                .collect(),
        )
    }

    /// `passes warning to Field (app/profile.tsx:2)`
    fn passes_text(&self, n: &Passes) -> String {
        let (c, with) = (&n.component, n.props.join(", "));
        let at = n.at.as_ref().map(|(f, l)| format!(" ({}:{l})", self.short(f))).unwrap_or_default();
        match n.sure {
            Sure::Yes => format!("an edit shows only with {with}: this screen's {c} has it{at}"),
            Sure::Value => format!("an edit shows only with {with}: this screen's {c} is given it, with a value the source does not tell{at}"),
            Sure::Unknown => format!("an edit shows only with {with}: not known whether this screen's {c} has it{at}"),
            Sure::No => format!("an edit shows only with {with}: no screen found whose {c} has it"),
        }
    }

    fn layout_json(&self, l: &LayoutHit) -> Value {
        let lay = &self.built.graph.layouts[l.layout as usize];
        json!({
            "file": self.file(lay.file),
            "tier": if l.tier == Tier::Draws { "draw" } else { "run" },
            "wraps": lay.wraps.len(),
            "platform": l.platform,
            "timing": l.timing,
        })
    }

    fn layout_text(&self, l: &LayoutHit) -> String {
        let lay = &self.built.graph.layouts[l.layout as usize];
        let mut t = format!("{} ({})", self.short(self.file(lay.file)), if l.tier == Tier::Draws { "draws it" } else { "runs it" });
        if let Some(p) = &l.platform {
            t += &format!(" [{p} only]");
        }
        t += &self.timing_tag(l.timing);
        t
    }

    fn url_set(&self, r: &Impact) -> BTreeSet<&str> {
        let g = &self.built.graph;
        r.draws.iter().map(|h| g.screens[h.screen as usize].url.as_str()).collect()
    }

    fn urls(&self, r: &Impact) -> usize {
        self.url_set(r).len()
    }

    /// The id of a row: its file when it is a whole file, else its first declaration.
    fn row_id(&self, it: &Item) -> String {
        if it.whole_file { self.file(self.built.graph.node_file[it.node as usize]).to_string() } else { self.decl_id(it.node) }
    }

    fn add_keys(&self, copy: &Copy, it: &Item, row: &mut Value) {
        if let Some(d) = self.dictionary(copy, it).filter(|d| d.reason.is_none()) {
            row["changed_keys"] = json!(d.keys.iter().map(|k| &k.name).collect::<Vec<_>>());
        }
    }

    /// The rows of a review: one per changed declaration or whole changed file, the widest first, alike ones merged.
    fn items(&self, seen: &crate::states::Seen, starts: &[u32], changed: &[Changed], actions: &Actions) -> Vec<Item> {
        let g = &self.built.graph;
        // A whole changed file is one item; a file changed in places gives one item per changed declaration.
        let whole: BTreeSet<&str> = changed.iter().filter(|c| c.names.is_none()).map(|c| c.file.as_str()).collect();
        let mut groups: BTreeMap<(u32, Option<u32>), Vec<u32>> = BTreeMap::new();
        for &n in starts {
            let f = g.node_file[n as usize];
            let key = if whole.contains(self.file(f)) { (f, None) } else { (f, Some(n)) };
            groups.entry(key).or_default().push(n);
        }
        let mut items: Vec<Item> = groups
            .into_iter()
            .collect::<Vec<_>>()
            .into_par_iter()
            .map(|((_, one), nodes)| Item { node: nodes[0], whole_file: one.is_none(), impact: self.engine.impact(&nodes), members: nodes.clone(), draws: Vec::new() })
            .collect();
        // Widest first.
        items.sort_by_key(|it| (std::cmp::Reverse(it.impact.draws.len()), it.node));
        self.merge(seen, items, actions)
    }

    /// The screens to open to see a change, for `--scenarios`: the ones the review picks, or only the one at `on`. With
    /// the ids of the changes that no screen draws.
    pub(crate) fn to_open(&self, starts: &[u32], changed: &[Changed], on: Option<&str>, actions: &Actions, copy: &Copy, props: &Props) -> (Vec<crate::scenarios::Open>, Vec<String>) {
        let g = &self.built.graph;
        let seen = crate::states::Seen::new(self);
        let items = self.items(&seen, starts, changed, actions);
        type Open = (u32, Vec<usize>, Vec<usize>, Shown);
        let picks: Vec<(&'static str, Vec<Open>)> = match on {
            None => {
                let v = self.to_verify(&seen, &items, actions, copy, props).into_iter();
                v.map(|(p, v)| (p, v.into_iter().map(|p| (p.screen, p.covers, p.runs, p.copy)).collect())).collect()
            }
            Some(url) => ["ios", "android", "web"]
                .into_iter()
                .map(|plat| {
                    let at = |screen: u32| g.screens[screen as usize].url == url || g.screens[screen as usize].id == url;
                    // The screen is given, so every change it draws counts, whatever its calls pass.
                    let mut goals = self.goals(copy, &items, actions, &Props::default(), plat);
                    // A dictionary whose keys are asked for elsewhere is still loaded here.
                    for (item, it) in items.iter().enumerate() {
                        if self.only_loads(copy, it) && !goals.iter().any(|x| x.item == item && x.on.iter().any(|h| at(h.0))) {
                            let on = it.impact.draws.iter().filter(|h| label_has(h.platform.as_deref(), plat)).map(|h| (h.screen, &h.platform)).collect();
                            goals.push(Goal { item, key: None, on, broad: false });
                        }
                    }
                    let mut v: BTreeMap<u32, Vec<&Goal>> = BTreeMap::new();
                    let mut runs: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
                    for (i, a) in actions.list.iter().enumerate() {
                        for h in a.hits.iter().filter(|h| label_has(h.platform.as_deref(), plat) && at(h.screen)) {
                            let of = runs.entry(h.screen).or_default();
                            if !of.contains(&i) {
                                of.push(i);
                                v.entry(h.screen).or_default();
                            }
                        }
                    }
                    for goal in &goals {
                        for h in &goal.on {
                            if at(h.0) {
                                v.entry(h.0).or_default().push(goal);
                            }
                        }
                    }
                    // One URL shown in several tab stacks is one screen to open.
                    let one = v.into_iter().take(1).map(|(screen, goals)| {
                        let (covers, shown) = self.covered(copy, &items, &goals);
                        (screen, covers, runs.remove(&screen).unwrap_or_default(), shown)
                    });
                    (plat, one.collect())
                })
                .collect(),
        };
        let file_of = |i: usize| self.file(g.node_file[items[i].node as usize]);
        let mut out: Vec<crate::scenarios::Open> = Vec::new();
        for (plat, list) in picks {
            for (screen, covers, runs, shown) in list {
                let (mut ids, mut changes, mut chains) = (Vec::new(), Vec::new(), Vec::new());
                let shortest = |draws: &[waterline_core::Hit]| {
                    let hits = draws.iter().filter(|h| h.screen == screen && label_has(h.platform.as_deref(), plat));
                    hits.min_by_key(|h| h.chain.len()).map(|h| h.chain.clone())
                };
                for &i in &covers {
                    let it = &items[i];
                    if it.whole_file {
                        ids.push(self.row_id(it));
                        changes.push(it.members.clone());
                        chains.push(self.chain_on(copy, &items, &shown, i, screen, plat).map(<[u32]>::to_vec).unwrap_or_default());
                        continue;
                    }
                    // Declarations in one row can hang on different tests, so each keeps its own chain.
                    for (&n, draws) in it.members.iter().zip(&it.draws) {
                        ids.push(self.decl_id(n));
                        changes.push(vec![n]);
                        chains.push(shortest(draws).unwrap_or_default());
                    }
                }
                // An action shows where it is called: the caller stands for the change.
                for a in runs.iter().map(|&a| &actions.list[a]) {
                    let hit = a.hits.iter().find(|h| h.screen == screen && label_has(h.platform.as_deref(), plat));
                    ids.push(a.id(self));
                    changes.push(hit.map(|h| vec![a.callers[h.caller].node]).unwrap_or_default());
                    chains.push(hit.map(|h| h.chain.clone()).unwrap_or_default());
                }
                let copy_text = copy.shown_text(self, &shown, screen, plat, &file_of);
                match out.iter_mut().find(|o| o.screen == screen && o.changes == changes && o.chains == chains && o.copy_text == copy_text) {
                    Some(o) => o.platforms.push(plat),
                    None => out.push(crate::scenarios::Open {
                        screen,
                        platforms: vec![plat],
                        covers: ids,
                        changes,
                        chains,
                        copy_text,
                        copy: copy.shown_json(self, &shown, screen, plat, &file_of),
                        callers: copy.callers(&shown, screen, plat, &file_of),
                        languages: copy.languages(&shown, &file_of),
                        file_only: shown.file_only.iter().map(|&i| self.row_id(&items[i])).collect(),
                    }),
                }
            }
        }
        let none = items
            .iter()
            .filter(|it| it.impact.draws.is_empty() && !replaced(it, actions) && self.dictionary(copy, it).is_none_or(|d| d.asked_on() == (0, 0)))
            .flat_map(|it| if it.whole_file { vec![self.row_id(it)] } else { it.members.iter().map(|&n| self.decl_id(n)).collect() })
            .chain(actions.gaps(self))
            .collect();
        (out, none)
    }

    pub fn review(&self, starts: &[u32], changed: &[Changed], skipped: &[Skipped], left: Left, base: Option<(&str, &str)>, as_json: bool, all: bool, compact: bool, copy: &Copy, props: &Props, extra: &crate::report::Extras) {
        let g = &self.built.graph;
        let seen = crate::states::Seen::new(self);
        let actions = &extra.actions;
        let items = self.items(&seen, starts, changed, actions);
        let mut verify = self.to_verify(&seen, &items, actions, copy, props);
        self.add_others(&items, &mut verify);
        let unclear = self.add_results(&items, &mut verify, actions, copy);
        let file_of = |i: usize| self.file(g.node_file[items[i].node as usize]);
        // What a picked screen says of changed copy.
        let add_copy = |v: &mut Value, p: &Pick, plat: &str| {
            if !p.copy.keys.is_empty() {
                v["copy"] = copy.shown_json(self, &p.copy, p.screen, plat, &file_of);
            }
            if !p.copy.file_only.is_empty() {
                v["file_only"] = json!(p.copy.file_only.iter().map(|&i| self.row_id(&items[i])).collect::<Vec<_>>());
            }
        };
        // Why: the shortest chain on the screen picked to check it, so the report shows the path the reviewer opens.
        // The native set first, then web.
        let checked_on = |i: usize| verify.iter().flat_map(|(_, picks)| picks).find(|p| p.covers.contains(&i)).map(|p| p.screen);
        let why = |i: usize| {
            let r = &items[i].impact;
            r.draws
                .iter()
                .filter(|h| checked_on(i).is_none_or(|s| h.screen == s))
                .min_by_key(|h| (h.chain.len(), h.screen))
                .cloned()
        };
        let running_layouts = |r: &Impact| r.layouts.len() - drawing_layouts(r);
        let decls_json = |it: &Item| -> Vec<Value> {
            it.members.iter().map(|&n| json!({ "id": self.decl_id(n), "name": self.item_name(n), "line": self.line_of(n) })).collect()
        };

        let starts_json = |p: &Pick| json!(p.started.iter().map(|&l| self.file(g.layouts[l as usize].file)).collect::<Vec<_>>());
        // What an uncovered row writes, when it is not clear which screen shows it.
        let add_unclear = |v: &mut Value, i: usize| {
            let Some(f) = unclear.get(&i) else { return };
            if !f.list.is_empty() {
                v["shows_result"] = results::json(self, &f.list, compact);
            }
            if !f.wide.is_empty() {
                v["not_followed"] = results::wide_json(self, &f.wide);
            }
            if f.none {
                v["no_result"] = json!(true);
            }
        };

        let runs_json = |p: &Pick| json!(p.runs.iter().map(|&a| actions.list[a].id(self)).collect::<Vec<_>>());

        if compact {
            let row_json = |it: &Item| {
                let r = &it.impact;
                let urls = self.url_set(r);
                let mut row = json!({
                    "id": self.row_id(it),
                    "file": self.file(g.node_file[it.node as usize]),
                    "declarations": decls_json(it),
                    "timing": row_timing(r),
                    "draws": r.draws.len(),
                    "url_count": urls.len(),
                    "urls": urls.iter().take(10).collect::<Vec<_>>(),
                    "urls_more": urls.len().saturating_sub(10),
                    "layouts_draw": drawing_layouts(r),
                    "layouts_run": running_layouts(r),
                    "data": r.data.len(),
                    "types": r.types.len(),
                });
                if self.is_broad(it) {
                    row["broad"] = json!(true);
                }
                self.add_keys(copy, it, &mut row);
                row
            };
            let v = json!({
                "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
                "base": base.map(|b| b.0),
                "merge_base": base.map(|b| b.1),
                "commit": self.commit,
                "changed": items.iter().map(row_json).collect::<Vec<_>>(),
                "verify": verify.iter().map(|(plat, picks)| (plat.to_string(), Value::Array(picks.iter().map(|p| {
                    let mut v = json!({
                        "url": g.screens[p.screen as usize].url,
                        "covers": p.covers.iter().map(|&i| self.row_id(&items[i])).collect::<Vec<_>>(),
                    });
                    if !p.runs.is_empty() {
                        v["runs"] = runs_json(p);
                    }
                    if !p.splits.is_empty() {
                        v["states"] = self.splits_json(&items, p, true);
                    }
                    add_copy(&mut v, p, plat);
                    if !p.passes.is_empty() {
                        v["passes"] = self.passes_json(&items, p);
                    }
                    if !p.started.is_empty() {
                        v["started_by"] = starts_json(p);
                    }
                    if let Some(s) = p.first {
                        v["look_first"] = json!(g.screens[s as usize].url);
                    }
                    if p.later {
                        v["later"] = json!(true);
                    }
                    if !p.results.list.is_empty() {
                        v["shows_result"] = results::json(self, &p.results.list, true);
                    }
                    if !p.results.wide.is_empty() {
                        v["not_followed"] = results::wide_json(self, &p.results.wide);
                    }
                    if p.later && p.results.none {
                        v["no_result"] = json!(true);
                    }
                    if !p.others.is_empty() {
                        v["other_callers"] = crate::callers::json(self, &p.others, true);
                        v["other_callers_more"] = json!(crate::callers::left_out(&p.others));
                    }
                    v
                }).collect()))).collect::<serde_json::Map<String, Value>>(),
                "verify_same": same_on_all(&verify),
                "uncovered": self.uncovered(&items, &verify, actions).iter().map(|&(i, it)| {
                    let mut v = json!({
                        "id": self.row_id(it),
                        "layouts": it.impact.layouts.iter().map(|l| self.layout_json(l)).collect::<Vec<_>>(),
                        "contexts": crate::contexts::find(self, &it.members).json(self, true),
                    });
                    add_unclear(&mut v, i);
                    v
                }).collect::<Vec<_>>(),
                "skipped": skipped.len(),
            });
            let mut v = v;
            if copy.is_open() {
                v["copy_to_verify"] = copy.open_json(self);
            }
            extra.add_json(self, &mut v, true);
            println!("{}", serde_json::to_string(&v).unwrap());
            return;
        }

        if as_json {
            let changed_json: Vec<Value> = items
                .iter()
                .enumerate()
                .map(|(i, it)| {
                    let r = &it.impact;
                    let urls = self.url_set(r);
                    let mut row = json!({
                        "file": self.file(g.node_file[it.node as usize]),
                        "declaration": if it.whole_file { Value::Null } else { json!(self.item_name(it.node)) },
                        "id": self.row_id(it),
                        "line": if it.whole_file { None } else { self.line_of(it.node) },
                        "declarations": decls_json(it),
                        "draws": r.draws.len(),
                        "timing": row_timing(r),
                        "later": r.draws.iter().filter(|h| h.timing == Timing::Later).count(),
                        "unknown": r.draws.iter().filter(|h| h.timing == Timing::Unknown).count(),
                        "url_count": urls.len(),
                        "urls": urls.iter().take(10).collect::<Vec<_>>(),
                        "urls_more": urls.len().saturating_sub(10),
                        "layouts_draw": drawing_layouts(r),
                        "layouts_run": running_layouts(r),
                        "data": r.data.len(),
                        "types": r.types.len(),
                        "why": why(i).map(|h| json!({ "screen": self.screen_json(h.screen), "chain": self.hops_json(&h.chain) })),
                    });
                    if self.is_broad(it) {
                        row["broad"] = json!(true);
                    }
                    self.add_keys(copy, it, &mut row);
                    if all {
                        let screens = |hs: &[waterline_core::Hit]| hs.iter().map(|h| self.screen_json(h.screen)).collect::<Vec<_>>();
                        row["screens"] = json!({
                            "draws": screens(&r.draws),
                            "data": screens(&r.data),
                            "types": screens(&r.types),
                            "layouts": r.layouts.iter().map(|l| self.layout_json(l)).collect::<Vec<_>>(),
                        });
                    }
                    row
                })
                .collect();
            let verify_json: serde_json::Map<String, Value> = verify
                .iter()
                .map(|(plat, picks)| {
                    let list: Vec<Value> = picks
                        .iter()
                        .map(|p| {
                            let mut v = json!({
                                "screen": self.screen_json(p.screen),
                                "platform": p.platform,
                                "covers": p.covers.iter().map(|&i| self.row_id(&items[i])).collect::<Vec<_>>(),
                            });
                            if !p.runs.is_empty() {
                                v["runs"] = runs_json(p);
                            }
                            if !p.splits.is_empty() {
                                v["states"] = self.splits_json(&items, p, false);
                            }
                            add_copy(&mut v, p, plat);
                            if !p.passes.is_empty() {
                                v["passes"] = self.passes_json(&items, p);
                            }
                            if !p.started.is_empty() {
                                v["started_by"] = starts_json(p);
                            }
                            if let Some(s) = p.first {
                                v["look_first"] = self.screen_json(s);
                            }
                            if p.later {
                                v["later"] = json!(true);
                            }
                            if !p.results.list.is_empty() {
                                v["shows_result"] = results::json(self, &p.results.list, false);
                            }
                            if !p.results.wide.is_empty() {
                                v["not_followed"] = results::wide_json(self, &p.results.wide);
                            }
                            if p.later && p.results.none {
                                v["no_result"] = json!(true);
                            }
                            if !p.others.is_empty() {
                                v["other_callers"] = crate::callers::json(self, &p.others, false);
                            }
                            v
                        })
                        .collect();
                    (plat.to_string(), Value::Array(list))
                })
                .collect();
            let uncovered_json: Vec<Value> = self
                .uncovered(&items, &verify, actions)
                .iter()
                .map(|&(i, it)| {
                    let mut v = json!({
                        "id": self.row_id(it),
                        "file": self.file(g.node_file[it.node as usize]),
                        "declaration": if it.whole_file { Value::Null } else { json!(self.item_name(it.node)) },
                        "line": if it.whole_file { None } else { self.line_of(it.node) },
                        "layouts": it.impact.layouts.iter().map(|l| self.layout_json(l)).collect::<Vec<_>>(),
                        "contexts": crate::contexts::find(self, &it.members).json(self, false),
                    });
                    add_unclear(&mut v, i);
                    v
                })
                .collect();
            let v = json!({
                "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
                "base": base.map(|b| b.0),
                "merge_base": base.map(|b| b.1),
                "commit": self.commit,
                "files": changed.iter().map(|c| json!({ "file": c.file, "note": c.note })).collect::<Vec<_>>(),
                "changed": changed_json,
                "verify": verify_json,
                "verify_same": same_on_all(&verify),
                "uncovered": uncovered_json,
                "skipped": skipped.iter().map(|s| json!({ "file": s.file, "reason": s.reason })).collect::<Vec<_>>(),
            });
            let mut v = v;
            if copy.is_open() {
                v["copy_to_verify"] = copy.open_json(self);
            }
            extra.add_json(self, &mut v, false);
            println!("{}", serde_json::to_string_pretty(&v).unwrap());
            return;
        }

        println!("{}", self.b(&crate::scope::head(changed.len(), skipped.len(), left, base)));
        if let Some(s) = &extra.stacked {
            println!("{}", s.text());
        }
        if let Some((r, new)) = &extra.recent {
            println!("{}", r.text(new.len()));
        }
        let quiet: Vec<&Changed> = changed.iter().filter(|c| c.note.as_deref().is_some_and(|n| n == crate::report::QUIET || n.starts_with(crate::members::UNREAD))).collect();
        let asked_on = |it: &Item| self.asked_on(copy, it);
        let reaches = |it: &Item| asked_on(it) != (0, 0) || !it.impact.draws.is_empty() || drawing_layouts(&it.impact) > 0 || !it.impact.data.is_empty();
        // What a layout only runs is told here when no list below names it.
        let led: BTreeSet<usize> = verify.iter().flat_map(|(_, picks)| picks).flat_map(|p| p.led.iter().filter(|i| p.covers.contains(i))).copied().collect();
        let reach: Vec<usize> = (0..items.len()).filter(|&i| reaches(&items[i]) || led.contains(&i)).collect();
        let none: Vec<&Item> = items.iter().filter(|it| !reaches(it) && it.impact.layouts.is_empty()).collect();
        if verify.iter().any(|(_, picks)| !picks.is_empty()) {
            // Platforms with the same set share a line.
            let mut sets: Vec<(Vec<&str>, &Vec<Pick>)> = Vec::new();
            for (plat, picks) in &verify {
                match sets.iter_mut().find(|(_, p)| p.iter().map(Pick::key).eq(picks.iter().map(Pick::key))) {
                    Some((names, _)) => names.push(plat),
                    None => sets.push((vec![plat], picks)),
                }
            }
            sets.retain(|(_, p)| !p.is_empty());
            let of = |only: bool| verify.iter().flat_map(|(_, picks)| picks).filter(move |p| p.only_result == only);
            let covering: BTreeSet<u32> = of(false).map(|p| p.screen).collect();
            let n = covering.len();
            let states = verify.iter().any(|(_, picks)| picks.iter().any(|p| !p.splits.is_empty()));
            let in_states = if states { ", some in more than one state" } else { "" };
            let what = if actions.has_gaps() { "some of the changes" } else { "the changes that reach a screen" };
            let unsure = verify.iter().any(|(plat, picks)| picks.iter().any(|p| copy.is_unsure(&p.copy, p.screen, plat, &file_of)));
            let but = match (copy.is_open(), unsure) {
                (true, _) => ", but not all changed copy",
                (_, true) => ", some changed copy only maybe",
                _ => "",
            };
            let shows = match of(false).filter_map(|p| p.first).chain(of(true).map(|p| p.screen).filter(|s| !covering.contains(s))).collect::<BTreeSet<_>>().len() {
                1 if n == 0 => "1 screen shows the result".into(),
                more if n == 0 => format!("{more} screens show the result"),
                0 => String::new(),
                1 => ", and 1 more shows the result".into(),
                n => format!(", and {n} more show the result"),
            };
            let covers = match n {
                0 => String::new(),
                1 => format!("1 screen covers {what}{in_states}{but}"),
                n => format!("{n} screens cover {what}{in_states}{but}"),
            };
            println!("\n{}", self.b(&format!("What to check: {covers}{shows}")));
            for (names_of, picks) in sets {
                let label = if names_of.len() == verify.len() { "all platforms".to_string() } else { names_of.join(", ") };
                let mut screens: Vec<String> = Vec::new();
                for p in picks {
                    let first = p.first.map(|s| self.screen_label(s)).filter(|s| !screens.contains(s));
                    screens.extend(first);
                    let own = self.screen_label(p.screen);
                    if !p.only_result || !screens.contains(&own) {
                        screens.push(own);
                    }
                }
                println!("  {label}: {}", screens.join(", "));
                for p in picks {
                    let results = results::text(self, &p.results.list, all);
                    if let Some(s) = p.first {
                        println!("    {}  {}", self.screen_label(s), self.d(&format!("shows the result of what {} starts", self.screen_label(p.screen))));
                        for line in results.iter().filter(|_| p.started.is_empty()) {
                            println!("      {line}");
                        }
                    }
                    if !p.started.is_empty() {
                        println!("    {}  {}", self.screen_label(p.screen), self.d(&format!("shows the result of what {} starts", self.layout_names(&p.started))));
                        for line in &results {
                            println!("      {line}");
                        }
                    }
                    let starts = if p.first.is_some() { "starts it, " } else { "" };
                    let labels = self.labels(&items, &p.covers);
                    let names: Vec<String> = p.covers.iter().filter(|i| !p.led.contains(i)).map(|&i| format!("{}{}", labels[&i], self.broad_tag(&items[i]))).collect();
                    if !names.is_empty() {
                        println!("    {}  {}", self.screen_label(p.screen), self.d(&format!("{starts}covers {}", names.join(", "))));
                    }
                    for line in copy.shown_text(self, &p.copy, p.screen, names_of[0], &file_of) {
                        println!("      {line}");
                    }
                    for n in &p.passes {
                        println!("      {}", self.passes_text(n));
                    }
                    if p.later {
                        println!("      runs the change only on an event or effect: opening the screen may not show it");
                    }
                    if p.later && p.results.none {
                        println!("      no screen found that shows what it saves");
                    }
                    for line in crate::callers::text(self, &p.others, all) {
                        println!("      {line}");
                    }
                    // What a layout runs is told above.
                    for &a in p.runs.iter().filter(|&&a| !actions.list[a].hits.is_empty()) {
                        println!("    {}  {}", self.screen_label(p.screen), self.d(&format!("{starts}runs {}", actions.list[a].pick_text(self, p.screen))));
                    }
                    for line in results.iter().filter(|_| p.first.is_none() && p.started.is_empty()) {
                        println!("      {line}");
                    }
                    if p.later || all {
                        for line in results::wide_text(self, &p.results.wide, all) {
                            println!("      {line}");
                        }
                    }
                    for sp in &p.splits {
                        println!("      2 states: {}", self.split_text(&labels, sp));
                    }
                    if !p.splits.is_empty() {
                        println!("      {}", self.d("one visit shows one state; which one a platform or width shows is not known"));
                    }
                }
            }
        }
        let uncovered = self.uncovered(&items, &verify, actions);
        if !uncovered.is_empty() {
            println!("\n{}", self.b("Not covered by these screens"));
            for (i, it) in uncovered {
                let at = if it.whole_file { "whole file".to_string() } else { self.item_at(it.node) };
                println!("  {}  {}", self.label(it), self.d(&at));
                for l in &it.impact.layouts {
                    println!("    {}", self.layout_text(l));
                }
                for l in crate::contexts::find(self, &it.members).lines(self) {
                    println!("    {l}");
                }
                if let Some(f) = unclear.get(&i) {
                    for l in results::text(self, &f.list, all).into_iter().chain(results::wide_text(self, &f.wide, all)) {
                        println!("    {l}");
                    }
                    if f.none {
                        println!("    no screen found that shows what it saves");
                    }
                }
            }
        }
        copy.open_text(self);
        self.reach_text(&items, &reach, copy, &why, &extra.same.moved, all);
        if !none.is_empty() || !quiet.is_empty() {
            println!("\n{}", self.b("Reaches no screen"));
            for it in &none {
                let r = &it.impact;
                let why = if !r.types.is_empty() { format!("types only, {}", plural(r.types.len(), "screen")) } else if self.built.loose.contains(&g.node_file[it.node as usize]) { "nothing imports it: loaded at run time, or not used".into() } else { "not used by a screen".into() };
                if it.members.len() > 1 && !it.whole_file {
                    let f = self.short(self.file(g.node_file[it.node as usize]));
                    let n = format!("{} declarations: {}", it.members.len(), self.member_names(it));
                    println!("  {f}  {}", self.d(&format!("{n}  {why}")));
                    continue;
                }
                let at = if it.whole_file { "whole file".to_string() } else { self.item_at(it.node) };
                println!("  {}  {}", self.label(it), self.d(&format!("{at}  {why}")));
            }
            for c in quiet {
                println!("  {}  {}", self.short(&c.file), self.d(c.note.as_deref().unwrap_or_default()));
            }
        }
        crate::top_level::text(self);
        self.text_skipped(skipped);
        extra.text(self, all);
    }
}

/// How many shared layouts draw it.
fn drawing_layouts(r: &Impact) -> usize {
    r.layouts.iter().filter(|l| l.tier == Tier::Draws).count()
}

/// A store row that no screen covers by drawing it: only its actions changed.
fn replaced(it: &Item, actions: &Actions) -> bool {
    !it.whole_file && actions.replaces(it.node)
}

/// All three platforms list the same screens and none is platform-limited: read one list.
fn same_on_all(verify: &[(&str, Vec<Pick>)]) -> bool {
    let same = |a: &[Pick], b: &[Pick]| a.iter().map(Pick::key).eq(b.iter().map(Pick::key));
    verify.iter().all(|(_, picks)| same(picks, &verify[0].1) && picks.iter().all(|p| p.platform.is_none()))
}

/// What is known of the edits to each declaration of a row (see `props`); nothing for a whole file.
fn props_of<'p>(props: &'p Props, it: &Item) -> Vec<&'p Parts> {
    if it.whole_file { Vec::new() } else { it.members.iter().filter_map(|&n| props.of(n)).collect() }
}

/// When a row's change runs: `render` when any screen draws it, else `unknown` when one may, else `later`; None when
/// it reaches no screen.
fn row_timing(r: &Impact) -> Option<Timing> {
    let any = |t: Timing| r.draws.iter().any(|h| h.timing == t);
    if r.draws.is_empty() {
        None
    } else if any(Timing::Render) {
        Some(Timing::Render)
    } else if any(Timing::Unknown) {
        Some(Timing::Unknown)
    } else {
        Some(Timing::Later)
    }
}

/// The shortest end of `path`, in whole parts, that no other path ends with; all of it when each end is shared.
fn short_end<'p>(path: &'p str, others: &[&str]) -> &'p str {
    let ends = |o: &str, end: &str| o.strip_suffix(end).is_some_and(|rest| rest.is_empty() || rest.ends_with('/'));
    path.rmatch_indices('/').map(|(at, _)| &path[at + 1..]).find(|end| !others.iter().any(|o| ends(o, end))).unwrap_or(path)
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_end_tells_paths_apart() {
        assert_eq!(short_end("lib/greeting.ts", &["lib/words.ts"]), "greeting.ts");
        assert_eq!(short_end("lib/a/index.ts", &["lib/b/index.ts"]), "a/index.ts");
        // Whole parts only: `mywords.ts` does not end with `words.ts`.
        assert_eq!(short_end("lib/words.ts", &["lib/mywords.ts"]), "words.ts");
        assert_eq!(short_end("words.ts", &["lib/words.ts"]), "words.ts");
        assert_eq!(short_end("lib/words.ts", &["words.ts"]), "lib/words.ts");
    }
}
