//! The changes sorted by the smallest thing that shows them: a popup when nothing outside popups draws the change,
//! else the screen. A change on at least half of the screens stands apart, as naming them all says nothing.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use waterline_core::Tier;

use super::Changes;
use crate::surfaces::Surfaces;
use crate::surfaces::edges::{Edges, To};
use crate::translations::places::Place;

/// A change on at least half of the screens.
pub struct Broad {
    pub name: String,
    pub file: String,
    pub screens: usize,
}

/// The names of changes, each after how many places show it: what is special to a place comes first.
pub type Names = BTreeSet<(usize, String)>;

#[derive(Default)]
pub struct Shown {
    /// By URL: what changed there.
    pub screens: BTreeMap<String, Names>,
    /// The same by the popup's place in `Surfaces::list`.
    pub popups: BTreeMap<usize, Names>,
    pub broad: Vec<Broad>,
    /// Changes that screens or popups only run, through shared state or a side-effect import.
    pub behind: BTreeSet<String>,
    /// The number of addresses in the app.
    pub all: usize,
}

/// Where one change is drawn.
#[derive(Default)]
struct At<'r> {
    urls: BTreeSet<&'r str>,
    popups: BTreeSet<usize>,
}

impl Shown {
    fn add(&mut self, name: String, file: &str, at: At) {
        if at.urls.len() >= 2 && at.urls.len() * 2 >= self.all {
            self.broad.push(Broad { name, file: file.to_string(), screens: at.urls.len() });
        } else if !at.urls.is_empty() {
            let n = at.urls.len();
            for u in at.urls {
                self.screens.entry(u.to_string()).or_default().insert((n, name.clone()));
            }
        } else {
            let n = at.popups.len();
            for p in at.popups {
                self.popups.entry(p).or_default().insert((n, name.clone()));
            }
        }
    }
}

impl<'r> Changes<'r> {
    pub fn shown(&self, surfaces: &Surfaces, edges: &Edges) -> Shown {
        let rep = self.rep;
        let g = &rep.built.graph;
        let mut out = Shown { all: g.screens.iter().map(|s| &s.url).collect::<HashSet<_>>().len(), ..Default::default() };
        // The code that is a popup and nothing else.
        let mut popup_of: HashMap<u32, Vec<usize>> = HashMap::default();
        for (i, s) in surfaces.list.iter().enumerate() {
            for &n in s.inside.iter().chain(s.nodes.iter().filter(|_| s.is_named())) {
                popup_of.entry(n).or_default().push(i);
            }
        }
        let outside = |n: u32| popup_of.contains_key(&n);
        let screens: Vec<HashSet<u32>> = g.screens.iter().map(|s| self.walker.shown(&s.nodes, &outside)).collect();
        let pages: HashSet<u32> = if g.layouts_mount { g.screens.iter().flat_map(|s| &s.files).copied().collect() } else { HashSet::default() };
        let layouts: Vec<HashSet<u32>> =
            g.layouts.iter().map(|l| self.walker.shown(&[l.node], &|n| outside(n) || pages.contains(&g.node_file[n as usize]))).collect();
        let mut own: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
        for (&n, of) in &popup_of {
            for &i in of {
                own.entry(i).or_default().push(n);
            }
        }
        // A popup inside a popup is its own.
        let popups: Vec<(usize, HashSet<u32>)> =
            own.iter().map(|(&i, nodes)| (i, self.walker.shown(nodes, &|n| popup_of.get(&n).is_some_and(|of| !of.contains(&i))))).collect();

        let wraps = |l: usize| g.layouts[l].wraps.iter().map(|&s| g.screens[s as usize].url.as_str());
        let named: HashSet<u32> = self.starts.iter().filter(|&&n| g.node_name[n as usize] != waterline_core::INIT).map(|&n| g.node_file[n as usize]).collect();
        for &n in &self.starts {
            let fi = g.node_file[n as usize];
            // The top-level code of a new or whole file is its imports: the other declarations say more.
            if g.node_name[n as usize] == waterline_core::INIT && named.contains(&fi) && !rep.top.contains_key(rep.file(fi)) {
                continue;
            }
            let mut at = At::default();
            // Of a route file, an export the router reads by name counts too.
            at.urls.extend(g.screens.iter().zip(&screens).filter(|(s, on)| on.contains(&n) || s.files.contains(&fi)).map(|(s, _)| s.url.as_str()));
            at.urls.extend((0..layouts.len()).filter(|&l| layouts[l].contains(&n)).flat_map(wraps));
            at.popups.extend(popups.iter().filter(|(_, on)| on.contains(&n)).map(|(i, _)| *i));
            if at.urls.is_empty() && at.popups.is_empty() {
                let hit = rep.engine.impact(&[n]);
                if !hit.data.is_empty() || hit.layouts.iter().any(|l| l.tier == Tier::Data) {
                    out.behind.insert(self.name(n));
                }
                continue;
            }
            out.add(self.name(n), rep.file(fi), at);
        }

        // A text shows where a call asks for it.
        let mut texts: BTreeMap<&str, (&str, At)> = BTreeMap::new();
        for (file, d) in self.copy.configured(rep) {
            for k in &d.keys {
                let (_, at) = texts.entry(&k.name).or_insert_with(|| (file, At::default()));
                for p in k.places.certain().chain(k.places.possible()) {
                    match p {
                        Place::Layout(l) => at.urls.extend(wraps(l as usize)),
                        Place::Screen(s) => {
                            let node = k.places.at(p).map_or(u32::MAX, |a| a.node);
                            let of: Vec<usize> = popups.iter().filter(|(_, on)| on.contains(&node)).map(|(i, _)| *i).collect();
                            if screens[s as usize].contains(&node) || of.is_empty() {
                                at.urls.insert(&g.screens[s as usize].url);
                            } else {
                                at.popups.extend(of);
                            }
                        }
                    }
                }
            }
        }
        for (key, (file, at)) in texts {
            out.add(key.to_string(), file, at);
        }

        // A popup written inside a component (an alert) has no code of its own: it changed when the line that shows it did.
        for e in &edges.list {
            let To::Surface(i) = e.to else { continue };
            let s = &surfaces.list[i];
            let file = rep.file(g.node_file[e.owner as usize]);
            if s.is_named() || s.kind == "notice" || !self.starts.contains(&e.owner) {
                continue;
            }
            if self.diff.touched.get(file).is_some_and(|lines| lines.as_ref().is_none_or(|l| l.contains(&e.line))) {
                out.popups.entry(i).or_default().insert((1, self.name(e.owner)));
            }
        }
        out.broad.sort_by(|a, b| b.screens.cmp(&a.screens).then_with(|| (&a.file, &a.name).cmp(&(&b.file, &b.name))));
        out
    }
}
