//! `--review`: one compact report of a change for a reviewer or an agent. Per changed declaration: how far it
//! reaches and one chain that shows why. Then a small set of screens (picked greedily) that, opened, cover every
//! changed declaration.

use std::collections::{BTreeMap, BTreeSet};

use waterline_core::{INIT, Impact, LayoutHit, Tier, Timing, WHOLE, label_has};
use serde_json::{Value, json};

use crate::actions::Actions;
use crate::report::{BUILD, Changed, Report, SCHEMA, Skipped, VERSION};
use crate::scope::Left;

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
        let n = self.drawn_on(it);
        n >= 8 && n * 2 >= self.built.graph.screens.len()
    }

    /// Per platform (`ios`, `android`, `web`): a small set of screens (greedy, not always the smallest) that together
    /// draw every changed declaration that reaches a screen on it. A hit counts only when its platform label includes
    /// the platform, so a screen reached by one of two twin files never stands in for the other. Each entry: screen,
    /// the platform of its hit for the first item it covers, the items it covers. A store changed only in its actions is
    /// covered by no screen that draws it: a screen that calls each action is picked instead, first of all.
    fn to_verify(&self, seen: &crate::states::Seen, items: &[Item], actions: &Actions) -> Vec<(&'static str, Vec<Pick>)> {
        let broad: Vec<bool> = items.iter().map(|it| self.is_broad(it)).collect();
        ["ios", "android", "web"]
            .into_iter()
            .map(|plat| {
                let mut covers: BTreeMap<u32, BTreeSet<usize>> = BTreeMap::new();
                let mut hit_platform: BTreeMap<(u32, usize), Option<String>> = BTreeMap::new();
                for (i, it) in items.iter().enumerate().filter(|(_, it)| !replaced(it, actions)) {
                    for h in it.impact.draws.iter().filter(|h| label_has(h.platform.as_deref(), plat)) {
                        covers.entry(h.screen).or_default().insert(i);
                        hit_platform.insert((h.screen, i), h.platform.clone());
                    }
                }
                // Broad items (many screens show them) do not drive the pick: cover the others first.
                let mut left: BTreeSet<usize> = covers.values().flatten().copied().filter(|&i| !broad[i]).collect();
                let mut out = self.callers_to_open(actions, plat, &covers, &mut left);
                for p in out.iter_mut().filter(|p| !p.covers.is_empty()) {
                    p.platform = hit_platform[&(p.screen, p.covers[0])].clone();
                }
                while !left.is_empty() {
                    let Some((&s, set)) =
                        covers.iter().max_by_key(|(s, c)| (c.intersection(&left).count(), std::cmp::Reverse(**s)))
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
                    out.push(Pick { screen: s, platform, covers: got, runs: Vec::new(), splits: Vec::new() });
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
                        covers.iter().max_by_key(|(s, c)| (c.intersection(&rest).count(), std::cmp::Reverse(**s)))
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
                    out.push(Pick { screen: s, platform, covers: got, runs: Vec::new(), splits: Vec::new() });
                }
                // A change that reaches only layouts is covered by a picked screen one of its layouts wraps.
                let g = &self.built.graph;
                for (i, it) in items.iter().enumerate() {
                    if !it.impact.draws.is_empty() || replaced(it, actions) {
                        continue;
                    }
                    let wraps = |screen: u32| {
                        it.impact.layouts.iter().any(|l| {
                            label_has(l.platform.as_deref(), plat) && g.layouts[l.layout as usize].wraps.contains(&screen)
                        })
                    };
                    for p in out.iter_mut().filter(|p| wraps(p.screen)) {
                        p.covers.push(i);
                        p.covers.sort_unstable();
                    }
                }
                // Changes one screen covers may sit in branches that never draw together.
                for p in out.iter_mut().filter(|p| p.covers.len() > 1) {
                    let chains: Vec<(usize, &[u32])> = p
                        .covers
                        .iter()
                        .filter_map(|&i| {
                            items[i]
                                .impact
                                .draws
                                .iter()
                                .filter(|h| h.screen == p.screen && label_has(h.platform.as_deref(), plat))
                                .min_by_key(|h| h.chain.len())
                                .map(|h| (i, h.chain.as_slice()))
                        })
                        .collect();
                    p.splits = self.splits(seen, &chains, &[plat]);
                }
                (plat, out)
            })
            .collect()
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
            out.push(Pick { screen, platform: r[&new[0]].platform.clone(), covers: shows, runs: new, splits: Vec::new() });
        }
        out
    }

    /// Items that reach no screen but reach a layout, and no screen picked above sits under that layout.
    fn uncovered<'a>(&self, items: &'a [Item], verify: &[(&str, Vec<Pick>)], actions: &Actions) -> Vec<&'a Item> {
        let covered = |i: usize| verify.iter().any(|(_, picks)| picks.iter().any(|p| p.covers.contains(&i)));
        (0..items.len())
            .filter(|&i| items[i].impact.draws.is_empty() && !items[i].impact.layouts.is_empty() && !covered(i) && !replaced(&items[i], actions))
            .map(|i| &items[i])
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
            .map(|((_, one), nodes)| Item { node: nodes[0], whole_file: one.is_none(), impact: self.engine.impact(&nodes), members: nodes.clone(), draws: Vec::new() })
            .collect();
        // Widest first.
        items.sort_by_key(|it| (std::cmp::Reverse(it.impact.draws.len()), it.node));
        self.merge(seen, items, actions)
    }

    /// The screens to open to see a change, for `--scenarios`: the ones the review picks, or only the one at `on`. With
    /// the ids of the changes that no screen draws.
    pub(crate) fn to_open(&self, starts: &[u32], changed: &[Changed], on: Option<&str>, actions: &Actions) -> (Vec<crate::scenarios::Open>, Vec<String>) {
        let g = &self.built.graph;
        let seen = crate::states::Seen::new(self);
        let items = self.items(&seen, starts, changed, actions);
        type Open = (u32, Vec<usize>, Vec<usize>);
        let picks: Vec<(&'static str, Vec<Open>)> = match on {
            None => {
                let v = self.to_verify(&seen, &items, actions).into_iter();
                v.map(|(p, v)| (p, v.into_iter().map(|p| (p.screen, p.covers, p.runs)).collect())).collect()
            }
            Some(url) => ["ios", "android", "web"]
                .into_iter()
                .map(|plat| {
                    let mut v: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
                    let mut runs: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
                    for (i, a) in actions.list.iter().enumerate() {
                        for h in a.hits.iter().filter(|h| label_has(h.platform.as_deref(), plat)) {
                            let s = &g.screens[h.screen as usize];
                            let of = runs.entry(h.screen).or_default();
                            if (s.url == url || s.id == url) && !of.contains(&i) {
                                of.push(i);
                                v.entry(h.screen).or_default();
                            }
                        }
                    }
                    for (i, it) in items.iter().enumerate().filter(|(_, it)| !replaced(it, actions)) {
                        for h in it.impact.draws.iter().filter(|h| label_has(h.platform.as_deref(), plat)) {
                            let s = &g.screens[h.screen as usize];
                            let of = v.entry(h.screen).or_default();
                            if (s.url == url || s.id == url) && !of.contains(&i) {
                                of.push(i);
                            }
                        }
                    }
                    // One URL shown in several tab stacks is one screen to open.
                    let open = v.into_iter().map(|(s, covers)| (s, covers, runs.remove(&s).unwrap_or_default()));
                    (plat, open.filter(|x| !x.1.is_empty() || !x.2.is_empty()).take(1).collect())
                })
                .collect(),
        };
        let mut out: Vec<crate::scenarios::Open> = Vec::new();
        for (plat, list) in picks {
            for (screen, covers, runs) in list {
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
                        chains.push(shortest(&it.impact.draws).unwrap_or_default());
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
                match out.iter_mut().find(|o| o.screen == screen && o.changes == changes && o.chains == chains) {
                    Some(o) => o.platforms.push(plat),
                    None => out.push(crate::scenarios::Open {
                        screen,
                        platforms: vec![plat],
                        covers: ids,
                        changes,
                        chains,
                    }),
                }
            }
        }
        let none = items
            .iter()
            .filter(|it| it.impact.draws.is_empty() && !replaced(it, actions))
            .flat_map(|it| if it.whole_file { vec![self.row_id(it)] } else { it.members.iter().map(|&n| self.decl_id(n)).collect() })
            .chain(actions.gaps(self))
            .collect();
        (out, none)
    }

    pub fn review(&self, starts: &[u32], changed: &[Changed], skipped: &[Skipped], left: Left, base: Option<(&str, &str)>, as_json: bool, all: bool, compact: bool, extra: &crate::report::Extras) {
        let g = &self.built.graph;
        let seen = crate::states::Seen::new(self);
        let actions = &extra.actions;
        let items = self.items(&seen, starts, changed, actions);
        let verify = self.to_verify(&seen, &items, actions);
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
        let drawing_layouts = |r: &Impact| r.layouts.iter().filter(|l| l.tier == Tier::Draws).count();
        let running_layouts = |r: &Impact| r.layouts.len() - drawing_layouts(r);
        let decls_json = |it: &Item| -> Vec<Value> {
            it.members.iter().map(|&n| json!({ "id": self.decl_id(n), "name": self.item_name(n), "line": self.line_of(n) })).collect()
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
                    v
                }).collect()))).collect::<serde_json::Map<String, Value>>(),
                "verify_same": same_on_all(&verify),
                "uncovered": self.uncovered(&items, &verify, actions).iter().map(|it| json!({
                    "id": self.row_id(it),
                    "layouts": it.impact.layouts.iter().map(|l| self.layout_json(l)).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "skipped": skipped.len(),
            });
            let mut v = v;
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
                            v
                        })
                        .collect();
                    (plat.to_string(), Value::Array(list))
                })
                .collect();
            let uncovered_json: Vec<Value> = self
                .uncovered(&items, &verify, actions)
                .iter()
                .map(|it| {
                    json!({
                        "id": self.row_id(it),
                        "file": self.file(g.node_file[it.node as usize]),
                        "declaration": if it.whole_file { Value::Null } else { json!(self.item_name(it.node)) },
                        "line": if it.whole_file { None } else { self.line_of(it.node) },
                        "layouts": it.impact.layouts.iter().map(|l| self.layout_json(l)).collect::<Vec<_>>(),
                    })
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
            extra.add_json(self, &mut v, false);
            println!("{}", serde_json::to_string_pretty(&v).unwrap());
            return;
        }

        println!("{}", self.b(&crate::scope::head(changed.len(), skipped.len(), left, base)));
        let quiet: Vec<&Changed> = changed.iter().filter(|c| c.note.as_deref() == Some("imports or comments only")).collect();
        let reaches = |it: &Item| !it.impact.draws.is_empty() || drawing_layouts(&it.impact) > 0 || !it.impact.data.is_empty();
        let reach: Vec<usize> = (0..items.len()).filter(|&i| reaches(&items[i])).collect();
        let none: Vec<&Item> = items.iter().filter(|it| !reaches(it) && it.impact.layouts.is_empty()).collect();
        if !reach.is_empty() {
            println!("\n{}", self.b("What could change"));
        }
        for &i in &reach {
            let it = &items[i];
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
            if !r.data.is_empty() {
                what.push(format!("{} get it as data", r.data.len()));
            }
            if it.whole_file {
                println!("  {}  {}{}", self.label(it), self.d("whole file"), self.broad_tag(it));
            } else if it.members.len() > 1 {
                let f = self.short(self.file(g.node_file[it.node as usize]));
                println!("  {f}  {}{}", self.d(&format!("{} declarations", it.members.len())), self.broad_tag(it));
            } else {
                println!("  {}  {}{}", self.item_name(it.node), self.d(&self.item_at(it.node)), self.broad_tag(it));
            }
            println!("    {}", what.join(", "));
            if let Some(h) = why(i) {
                println!("    why: {}  {}", self.screen_label(h.screen), self.d(&self.hops_text(&h.chain)));
            }
            if it.members.len() > 1 && !it.whole_file {
                println!("    {}", self.d(&format!("declarations: {}", self.member_names(it))));
            }
        }
        if verify.iter().any(|(_, picks)| !picks.is_empty()) {
            // Platforms with the same set share a line.
            let key = |picks: &Vec<Pick>| picks.iter().map(|p| (p.screen, p.covers.clone(), p.runs.clone())).collect::<Vec<_>>();
            let mut sets: Vec<(Vec<&str>, &Vec<Pick>)> = Vec::new();
            for (plat, picks) in &verify {
                match sets.iter_mut().find(|(_, p)| key(p) == key(picks)) {
                    Some((names, _)) => names.push(plat),
                    None => sets.push((vec![plat], picks)),
                }
            }
            sets.retain(|(_, p)| !p.is_empty());
            let n = verify.iter().flat_map(|(_, picks)| picks.iter().map(|p| p.screen)).collect::<BTreeSet<_>>().len();
            let states = verify.iter().any(|(_, picks)| picks.iter().any(|p| !p.splits.is_empty()));
            let in_states = if states { ", some in more than one state" } else { "" };
            let what = if actions.has_gaps() { "some of the changes" } else { "the changes that reach a screen" };
            println!("\n{}", self.b(&format!("What to check: {} {what}{in_states}", if n == 1 { "1 screen covers".to_string() } else { format!("{n} screens cover") })));
            for (names, picks) in sets {
                let label = if names.len() == verify.len() { "all platforms".to_string() } else { names.join(", ") };
                let screens: Vec<String> = picks.iter().map(|p| self.screen_label(p.screen)).collect();
                println!("  {label}: {}", screens.join(", "));
                for p in picks {
                    let labels = self.labels(&items, &p.covers);
                    let names: Vec<String> = p.covers.iter().map(|&i| format!("{}{}", labels[&i], self.broad_tag(&items[i]))).collect();
                    if !names.is_empty() {
                        println!("    {}  {}", self.screen_label(p.screen), self.d(&format!("covers {}", names.join(", "))));
                    }
                    for &a in &p.runs {
                        println!("    {}  {}", self.screen_label(p.screen), self.d(&format!("runs {}", actions.list[a].pick_text(self, p.screen))));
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
            for it in uncovered {
                let at = if it.whole_file { "whole file".to_string() } else { self.item_at(it.node) };
                println!("  {}  {}", self.label(it), self.d(&at));
                for l in &it.impact.layouts {
                    println!("    {}", self.layout_text(l));
                }
            }
        }
        if !none.is_empty() || !quiet.is_empty() {
            println!("\n{}", self.b("Reaches no screen"));
            for it in &none {
                let r = &it.impact;
                let why = if !r.types.is_empty() { format!("types only, {}", plural(r.types.len(), "screen")) } else { "not used by a screen".into() };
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
                println!("  {}  {}", self.short(&c.file), self.d("imports or comments only"));
            }
        }
        self.text_skipped(skipped);
        extra.text(self, all);
    }
}

/// A store row that no screen covers by drawing it: only its actions changed.
fn replaced(it: &Item, actions: &Actions) -> bool {
    !it.whole_file && actions.replaces(it.node)
}

/// All three platforms list the same screens and none is platform-limited: read one list.
fn same_on_all(verify: &[(&str, Vec<Pick>)]) -> bool {
    let key = |picks: &Vec<Pick>| picks.iter().map(|p| (p.screen, p.covers.clone(), p.runs.clone())).collect::<Vec<_>>();
    verify.iter().all(|(_, picks)| key(picks) == key(&verify[0].1) && picks.iter().all(|p| p.platform.is_none()))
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
