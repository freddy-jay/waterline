//! The impact engine of waterline. It knows the declaration graph and the screens, nothing about parsing or frameworks.
//! The CLI uses it natively; the HTML map runs the same code as WASM, so the two always agree.

use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::VecDeque;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use rustc_hash::{FxHashMap, FxHashSet};

pub const INIT: &str = "(module)";
pub const WHOLE: &str = "*";
/// Edge flags: the low bits of each stored edge.
pub const TYPE_ONLY: u32 = 1;
/// A side-effect import (`import './setup'`): the importer runs the target's top-level code, it does not draw it.
pub const SIDE_EFFECT: u32 = 2;
/// A reference made only inside an event handler or an effect: the screen runs the target later, it does not draw it.
pub const LATER: u32 = 4;
/// Bits 3 to 5: the platforms an edge runs on, as a mask (web 1, ios 2, android 4), shifted by 3. 0 is no limit. An
/// edge gets a limit from a `Platform.OS` guard, or from resolving an import to a platform file (`./x` to `x.web.tsx`).
pub const PLATFORM_BITS: u32 = 7 << 3;
pub const PLATFORMS: [&str; 4] = ["web", "ios", "android", "native"];
pub const SHIFT: u32 = 6;
/// Builder only, never stored in an edge (bits 0 to 5 are all taken, and `SHIFT` stays): a reference inside a local
/// function that escapes where its timing cannot be proved (returned from a hook, passed as a plain prop). The graph
/// lists these edges in `Graph::maybe`.
pub const MAYBE_LATER: u32 = 1 << 31;
/// Builder only, like `MAYBE_LATER`: every way of the edge is a dynamic `import()`. The graph lists these edges in
/// `Graph::lazy`.
pub const LAZY: u32 = 1 << 30;
/// Walk only, never stored in an edge: in `skip`, stop at the files of a screen (see `Graph::layouts_mount`).
const PAGES: u32 = 1 << 29;
const FLAGS: u32 = TYPE_ONLY | SIDE_EFFECT | LATER | PLATFORM_BITS;

/// The edge flag for a platform guard (`web`, `ios`, `android` or `native`).
pub fn platform_flag(p: Option<&str>) -> u32 {
    p.map_or(0, |p| mask_flag(mask_of_name(p)))
}

/// The edge flag for a set of platforms (bits as in `file_platforms`): none for all of them.
pub fn mask_flag(m: u8) -> u32 {
    if m & ALL == ALL || m == 0 { 0 } else { (m as u32) << 3 }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Screen {
    /// Unique key: the URL, prefixed with its stack group when the same URL exists in several groups.
    pub id: String,
    pub url: String,
    /// The section it is listed under (a tab, a route group), or empty for the root.
    pub section: String,
    /// Tab stacks the screen is shown in (several for an expo-router `(a,b)` group).
    pub tabs: Vec<String>,
    pub files: Vec<u32>,
    /// The `(module)` node of each file: the screen itself.
    pub nodes: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Layout {
    pub file: u32,
    pub node: u32,
    /// Screens it wraps.
    pub wraps: Vec<u32>,
}

/// The declaration graph. Edges are stored once, forward, as CSR: `edges[edge_start[n]..edge_start[n + 1]]`, each
/// `target << SHIFT | flags` (`TYPE_ONLY`, `SIDE_EFFECT`, `LATER`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Graph {
    pub files: Vec<String>,
    pub node_file: Vec<u32>,
    pub node_name: Vec<String>,
    pub edge_start: Vec<u32>,
    pub edges: Vec<u32>,
    pub screens: Vec<Screen>,
    pub layouts: Vec<Layout>,
    /// The layouts import the screens they wrap (a hand-written router), so a change they reach only through a screen
    /// is the screen's, not theirs.
    #[serde(default)]
    pub layouts_mount: bool,
    /// (node, screens a link literal in it opens).
    pub links: Vec<(u32, Vec<u32>)>,
    /// Files that are shared state: a screen reached only through one gets the change as data.
    pub hub_files: Vec<u32>,
    /// Edges `(from, to)` made by a reference inside a function that escapes: it may run on an event, or while drawing.
    #[serde(default)]
    pub maybe: Vec<(u32, u32)>,
    /// Edges `(from, to)` made only by dynamic `import()`: the target loads when the code runs, not with the importer.
    /// The walks do not read it; it is for module-level views such as import cycles. Not sent to the HTML map.
    #[serde(default, skip_serializing)]
    pub lazy: Vec<(u32, u32)>,
}

/// Indexes derived from a `Graph`, built once.
pub struct Engine<'g> {
    pub g: &'g Graph,
    rev_start: Vec<u32>,
    rev: Vec<u32>,
    pub file_nodes: Vec<Vec<u32>>,
    hub: Vec<bool>,
    /// By file: a screen's own. Filled only with `Graph::layouts_mount`.
    page: Vec<bool>,
    maybe: FxHashSet<(u32, u32)>,
    /// Several when one file is served at several addresses.
    screens_of_node: FxHashMap<u32, Vec<u32>>,
    layout_of_node: FxHashMap<u32, u32>,
    linkers: Vec<Vec<u32>>,
    file_platform: Vec<u8>,
    /// Some edge is limited to some platforms: only then are the per-platform walks needed.
    limited: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Draws,
    Data,
    Types,
}

/// When a change in the draws tier runs: while the screen draws, only on an event or effect, or it cannot be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Timing {
    Render,
    Later,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub screen: u32,
    /// Screen first, changed declaration last.
    pub chain: Vec<u32>,
    /// The platforms the screen runs the change on, over every path to it: `None` for all, else `web`, `native`, ...
    /// `mixed` when no one platform has a path of its own.
    pub platform: Option<String>,
    pub tier: Tier,
    /// In the draws tier: `Later` when every chain to the screen passes through an event handler or an effect (the
    /// screen runs the change on a tap, a timer or an effect, not while it draws); `Unknown` when the drawn chains all
    /// pass through a function that escapes (returned from a hook, a plain prop). `Render` otherwise and in other tiers.
    pub timing: Timing,
    /// For the data tier: where the chain stops being drawn: the hub node it passes through, or the file a
    /// side-effect import runs.
    pub via: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LayoutHit {
    pub layout: u32,
    pub chain: Vec<u32>,
    /// `Draws`: it draws the change around the screens it wraps. `Data`: it only runs it (through shared state or
    /// a side-effect import), so behaviour under it can change.
    pub tier: Tier,
    /// As for a screen hit: the platform the chain is for.
    pub platform: Option<String>,
    /// As for a screen hit.
    pub timing: Timing,
}

#[derive(Debug, Clone, Serialize)]
pub struct Linked {
    pub screen: u32,
    /// (screen that opens it, chain from that screen to the declaration holding the link)
    pub from: Vec<(u32, Vec<u32>)>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Impact {
    pub draws: Vec<Hit>,
    pub data: Vec<Hit>,
    pub types: Vec<Hit>,
    pub layouts: Vec<LayoutHit>,
    pub linked_from: Vec<Linked>,
}

pub fn platform_of(path: &str) -> Option<&'static str> {
    let stem = path.rsplit_once('.')?.0;
    ["web", "ios", "android", "native"]
        .into_iter()
        .find(|p| stem.strip_suffix(p).is_some_and(|s| s.ends_with('.')))
}

/// The platforms as bits: web 1, ios 2, android 4. `native` is ios and android.
pub const ALL: u8 = 7;

pub fn mask_of_name(p: &str) -> u8 {
    match p {
        "web" => 1,
        "ios" => 2,
        "android" => 4,
        "native" => 6,
        _ => ALL,
    }
}

/// The platforms a label stands for: none is all, `native` is ios and android, `not ios` is android and web, `mixed`
/// (no platform runs the whole chain) is all, so nothing is left out.
pub fn label_platforms(label: Option<&str>) -> u8 {
    match label {
        None | Some("mixed") => ALL,
        Some("not ios") => 5,
        Some("not android") => 3,
        Some(p) => mask_of_name(p),
    }
}

/// True when the label includes `platform` (`web`, `ios` or `android`).
pub fn label_has(label: Option<&str>, platform: &str) -> bool {
    label_platforms(label) & mask_of_name(platform) != 0
}

fn mask_label(m: u8) -> Option<String> {
    match m {
        ALL => None,
        0 => Some("mixed".into()),
        1 => Some("web".into()),
        2 => Some("ios".into()),
        4 => Some("android".into()),
        6 => Some("native".into()),
        5 => Some("not ios".into()),
        _ => Some("not android".into()),
    }
}

/// The platforms each file runs on: from its suffix, or, for a plain file with suffixed twins (same directory and
/// name), the platforms its twins leave over (`index.tsx` next to `index.web.tsx` is native, next to `index.ios.tsx`
/// it is android and web).
pub fn file_platforms(files: &[String]) -> Vec<u8> {
    let split = |path: &str| -> (String, Option<&'static str>) {
        let stem = path.rsplit_once('.').map_or(path, |(s, _)| s);
        match platform_of(path) {
            Some(p) => (stem[..stem.len() - p.len() - 1].to_string(), Some(p)),
            None => (stem.to_string(), None),
        }
    };
    let mut taken: HashMap<String, u8> = HashMap::default();
    for f in files {
        if let (base, Some(p)) = split(f) {
            *taken.entry(base).or_default() |= mask_of_name(p);
        }
    }
    files
        .iter()
        .map(|f| match split(f) {
            (_, Some(p)) => mask_of_name(p),
            (base, None) => match ALL & !taken.get(&base).copied().unwrap_or(0) {
                0 => ALL,
                m => m,
            },
        })
        .collect()
}

impl<'g> Engine<'g> {
    pub fn new(g: &'g Graph) -> Self {
        let n = g.node_file.len();
        let mut count = vec![0u32; n + 1];
        for &e in &g.edges {
            count[(e >> SHIFT) as usize + 1] += 1;
        }
        for i in 0..n {
            count[i + 1] += count[i];
        }
        let rev_start = count.clone();
        let mut fill = count;
        let mut rev = vec![0u32; g.edges.len()];
        for from in 0..n {
            for &e in &g.edges[g.edge_start[from] as usize..g.edge_start[from + 1] as usize] {
                let to = (e >> SHIFT) as usize;
                rev[fill[to] as usize] = (from as u32) << SHIFT | (e & FLAGS);
                fill[to] += 1;
            }
        }
        let mut file_nodes = vec![Vec::new(); g.files.len()];
        for (nd, &f) in g.node_file.iter().enumerate() {
            file_nodes[f as usize].push(nd as u32);
        }
        let mut hub = vec![false; g.files.len()];
        for &f in &g.hub_files {
            hub[f as usize] = true;
        }
        let mut page = Vec::new();
        if g.layouts_mount {
            page = vec![false; g.files.len()];
            for &f in g.screens.iter().flat_map(|s| &s.files) {
                page[f as usize] = true;
            }
        }
        let mut screens_of_node: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for (si, s) in g.screens.iter().enumerate() {
            for &nd in &s.nodes {
                screens_of_node.entry(nd).or_default().push(si as u32);
            }
        }
        let layout_of_node = g
            .layouts
            .iter()
            .enumerate()
            .map(|(li, l)| (l.node, li as u32))
            .collect();
        let mut linkers = vec![Vec::new(); g.screens.len()];
        for (nd, screens) in &g.links {
            for &s in screens {
                linkers[s as usize].push(*nd);
            }
        }
        Engine {
            g,
            rev_start,
            rev,
            file_nodes,
            hub,
            page,
            maybe: g.maybe.iter().copied().collect(),
            screens_of_node,
            layout_of_node,
            linkers,
            file_platform: file_platforms(&g.files),
            limited: g.edges.iter().any(|e| e & PLATFORM_BITS != 0),
        }
    }

    /// The platform label of a file, as `platform` on a hit gives it.
    pub fn file_label(&self, file: u32) -> Option<String> {
        mask_label(self.file_platform[file as usize])
    }

    /// The platforms a route node runs on: those whose walk reached it (every platform when no edge is limited and
    /// the tier's own walk reached it), and its own file allows (`settings.web.tsx`).
    fn route_mask(&self, nd: u32, walks: Option<&[Walk; 3]>, tier: &Walk) -> u8 {
        let reached = if let Some(walks) = walks {
            [1u8, 2, 4].iter().zip(walks).filter(|(_, w)| w.has(nd)).fold(0, |m, (p, _)| m | p)
        } else if tier.has(nd) {
            ALL
        } else {
            0
        };
        reached & self.file_platform[self.g.node_file[nd as usize] as usize]
    }

    /// One walk per platform (web, ios, android), over the edges that run on it, as `reach_by` does for `tier`.
    /// None when `base` (the same walk over all edges) met no platform-limited edge: each platform walk would be
    /// `base` itself.
    fn per_platform(&self, starts: &[u32], with_types: bool, near: bool, skip: u32, base: &Walk) -> Option<[Walk; 3]> {
        if !self.limited || !base.limited {
            return None;
        }
        Some([1u8, 2, 4].map(|p| self.reach_by(starts, with_types, near, skip, p)))
    }

    /// The platforms a whole chain (screen first, as `Walk::chain` gives it) runs on: those its route file and every
    /// edge on it run on. A platform file further down is limited by the edges into it (an import that resolves to
    /// `x.ios.tsx` runs on ios; an explicit `./x.web` import runs wherever its importer does).
    fn chain_mask(&self, chain: &[u32]) -> u8 {
        let route = chain.first().map_or(ALL, |&nd| self.file_platform[self.g.node_file[nd as usize] as usize]);
        chain.windows(2).fold(route, |m, w| {
            let edges = self
                .deps(w[0])
                .filter(|&(to, _)| to == w[1])
                .fold(0u8, |e, (_, flags)| e | match ((flags & PLATFORM_BITS) >> 3) as u8 { 0 => ALL, a => a });
            m & edges
        })
    }

    /// A chain to one of `nodes` that runs on a platform of `mask`, from that platform's walk.
    fn platform_chain(&self, nodes: &[u32], mask: u8, walks: &[Walk; 3]) -> Option<Vec<u32>> {
        [1u8, 2, 4].iter().zip(walks).filter(|(p, _)| mask & **p != 0).find_map(|(p, w)| {
            nodes
                .iter()
                .find(|n| w.has(**n) && self.file_platform[self.g.node_file[**n as usize] as usize] & p != 0)
                .map(|&n| w.chain(n))
        })
    }

    /// When a hit at `nodes` (a screen's route nodes, or a layout's node) runs, with the chain that shows it. `d`
    /// leaves out events and effects, `s` also unknown callbacks, `w` is the tier's walk. With `per` (the same three
    /// walks once per platform, over the edges that run on it), only platforms of `mask` count, each over its own
    /// walks and the nodes whose file runs on it: the earliest timing any of them reaches wins, so a path that no
    /// platform runs never sets it.
    fn witness(&self, nodes: &[u32], mask: u8, (d, s, w): (&Walk, &Walk, &Walk), per: Option<[(&Walk, &Walk, &Walk); 3]>) -> Option<(Timing, Vec<u32>)> {
        let pick = |nodes: &mut dyn Iterator<Item = u32>, d: &Walk, s: &Walk, w: &Walk| {
            let nodes: Vec<u32> = nodes.collect();
            if let Some(&n) = nodes.iter().find(|n| s.has(**n)) {
                Some((Timing::Render, s.chain(n)))
            } else if let Some(&n) = nodes.iter().find(|n| d.has(**n)) {
                Some((Timing::Unknown, d.chain(n)))
            } else {
                nodes.iter().find(|n| w.has(**n)).map(|&n| (Timing::Later, w.chain(n)))
            }
        };
        let Some(per) = per else {
            return pick(&mut nodes.iter().copied(), d, s, w);
        };
        let rank = |t: &Timing| match t {
            Timing::Render => 0,
            Timing::Unknown => 1,
            Timing::Later => 2,
        };
        [1u8, 2, 4]
            .into_iter()
            .zip(per)
            .filter(|(p, _)| mask & p != 0)
            .filter_map(|(p, (d, s, w))| {
                let mut on = nodes.iter().copied().filter(|&n| self.file_platform[self.g.node_file[n as usize] as usize] & p != 0);
                pick(&mut on, d, s, w)
            })
            .min_by_key(|(t, _)| rank(t))
    }

    /// The screens whose route file `nd` stands for.
    fn screens_of(&self, nd: u32) -> &[u32] {
        self.screens_of_node.get(&nd).map_or(&[], Vec::as_slice)
    }

    pub fn is_hub(&self, nd: u32) -> bool {
        self.hub[self.g.node_file[nd as usize] as usize]
    }

    /// (target, flags) of each edge out of `nd`.
    pub fn deps(&self, nd: u32) -> impl Iterator<Item = (u32, u32)> + '_ {
        let (a, b) = (
            self.g.edge_start[nd as usize] as usize,
            self.g.edge_start[nd as usize + 1] as usize,
        );
        self.g.edges[a..b].iter().map(|&e| (e >> SHIFT, e & FLAGS))
    }

    fn dependents(&self, nd: u32) -> impl Iterator<Item = (u32, u32)> + '_ {
        let (a, b) = (
            self.rev_start[nd as usize] as usize,
            self.rev_start[nd as usize + 1] as usize,
        );
        self.rev[a..b].iter().map(|&e| (e >> SHIFT, e & FLAGS))
    }

    /// Reverse breadth-first walk from `starts`: what depends on them. Returns parent pointers and the visit order, so the first chain found to a node is a shortest one.
    /// `near`: do not pass through a hub file (unless the walk started there) or a side-effect import: what is reached
    /// is drawn, not only run.
    fn reach(&self, starts: &[u32], with_types: bool, near: bool) -> Walk {
        self.reach_by(starts, with_types, near, 0, 0)
    }

    /// `skip`: also leave out edges with any of these flags (`LATER`), and with `PAGES` every edge into a screen's
    /// file. `plat`: when not 0, leave out edges that do not run on that platform bit.
    fn reach_by(&self, starts: &[u32], with_types: bool, near: bool, skip: u32, plat: u8) -> Walk {
        self.reach_with(starts, with_types, near, skip, plat, false)
    }

    /// As `reach_by`; `no_maybe`: also leave out the edges in `Graph::maybe`.
    fn reach_with(&self, starts: &[u32], with_types: bool, near: bool, skip: u32, plat: u8, no_maybe: bool) -> Walk {
        let mut w = Walk::new(self.g.node_file.len());
        for &s in starts {
            if !w.has(s) {
                w.parent[s as usize] = START;
                w.order.push(s);
            }
        }
        let mut i = 0;
        while i < w.order.len() {
            let cur = w.order[i];
            i += 1;
            if near && w.parent[cur as usize] != START && self.is_hub(cur) {
                continue;
            }
            if skip & PAGES != 0 && self.page.get(self.g.node_file[cur as usize] as usize) == Some(&true) {
                continue;
            }
            for (from, flags) in self.dependents(cur) {
                if (flags & TYPE_ONLY != 0 && !with_types)
                    || (near && flags & SIDE_EFFECT != 0)
                    || flags & skip != 0
                    || (no_maybe && self.maybe.contains(&(from, cur)))
                {
                    continue;
                }
                let allowed = ((flags & PLATFORM_BITS) >> 3) as u8;
                if allowed != 0 && allowed != 7 {
                    if plat != 0 && allowed & plat == 0 {
                        continue;
                    }
                    w.limited = true;
                }
                if w.has(from) {
                    continue;
                }
                w.parent[from as usize] = cur + 1;
                w.order.push(from);
            }
        }
        w
    }

    /// These declarations and all that use them, directly or not, stores and modules that only run included.
    pub fn users(&self, starts: &[u32]) -> HashSet<u32> {
        self.reach(starts, false, false).order.iter().copied().collect()
    }

    pub fn impact(&self, starts: &[u32]) -> Impact {
        self.impact_of(starts, false)
    }

    /// As `impact`, but only what draws the change: `draws`, and the layouts of that tier. Several times cheaper.
    pub fn drawn_by(&self, starts: &[u32]) -> Impact {
        self.impact_of(starts, true)
    }

    fn impact_of(&self, starts: &[u32], draws_only: bool) -> Impact {
        let near = self.reach(starts, false, true);
        let drawn = self.reach_by(starts, false, true, LATER, 0);
        let sure = self.reach_with(starts, false, true, LATER, 0, true);
        let timing = |nodes: &[u32]| {
            if !nodes.iter().any(|n| drawn.has(*n)) {
                Timing::Later
            } else if !nodes.iter().any(|n| sure.has(*n)) {
                Timing::Unknown
            } else {
                Timing::Render
            }
        };

        let (value, all) = if draws_only {
            (self.reach(&[], false, false), self.reach(&[], true, false))
        } else {
            (self.reach(starts, false, false), self.reach(starts, true, false))
        };
        let mut out = Impact::default();
        let mut seen = HashSet::default();
        // The same walks once per platform, over the edges that run on it.
        let by_platform = [
            self.per_platform(starts, false, true, 0, &near),
            self.per_platform(starts, false, false, 0, &value),
            self.per_platform(starts, true, false, 0, &all),
        ];
        let drawn_by_platform = by_platform[0].as_ref().map(|_| self.timed_by_platform(starts, true, 0));

        for ((walk, tier), plats) in [(&near, Tier::Draws), (&value, Tier::Data), (&all, Tier::Types)]
            .into_iter()
            .zip(&by_platform)
        {
            for (nd, si) in walk.order.iter().flat_map(|&nd| self.screens_of(nd).iter().map(move |&si| (nd, si))) {
                if seen.contains(&si) {
                    continue;
                }
                let screen_nodes = &self.g.screens[si as usize].nodes;
                let mask = screen_nodes.iter().fold(0, |m, &n| m | self.route_mask(n, plats.as_ref(), walk));
                // No platform runs a whole chain to it (`x.web.tsx` reached only through `y.ios.tsx`): not a hit.
                if mask == 0 {
                    continue;
                }
                seen.insert(si);
                // The chain shown is the witness of the hit: a screen that draws the change while it draws has a chain
                // with no event or effect on it. Timing and chain come from paths that run on a platform of the hit.
                let (timing, chain) = if tier == Tier::Draws {
                    self.witness(screen_nodes, mask, (&drawn, &sure, walk), per(plats.as_ref(), drawn_by_platform.as_ref()))
                        .unwrap_or_else(|| (timing(screen_nodes), walk.chain(nd)))
                } else {
                    let chain = walk.chain(nd);
                    // The chain shown runs on a platform the hit is for, not on one the hit leaves out.
                    let chain = match plats {
                        Some(walks) if self.chain_mask(&chain) & mask == 0 => {
                            self.platform_chain(screen_nodes, mask, walks).unwrap_or(chain)
                        }
                        _ => chain,
                    };
                    (Timing::Render, chain)
                };
                let via = if tier == Tier::Data {
                    self.via(&chain)
                } else {
                    None
                };
                let hit = Hit {
                    screen: si,
                    timing,
                    chain,
                    platform: mask_label(mask),
                    tier,
                    via,
                };
                match tier {
                    Tier::Draws => out.draws.push(hit),
                    Tier::Data => out.data.push(hit),
                    Tier::Types => out.types.push(hit),
                }
            }
        }
        let [near_plats, value_plats, _] = by_platform;
        let walks = LayoutWalks { near, value, drawn, sure, near_plats, value_plats, timed: drawn_by_platform };
        // Layouts that import their screens are walked for on their own, stopping at the screens.
        if !self.g.layouts_mount {
            out.layouts = self.layout_hits(starts, 0, walks);
        } else if [&walks.near, &walks.value].iter().any(|w| w.order.iter().any(|n| self.layout_of_node.contains_key(n))) {
            out.layouts = self.layout_hits(starts, PAGES, self.layout_walks(starts, PAGES, draws_only));
        }
        out.layouts.sort_by_key(|l| {
            (
                l.tier != Tier::Draws,
                self.g.layouts[l.layout as usize].wraps.len(),
                l.layout,
            )
        });
        if draws_only {
            return out;
        }

        let mut changed: Vec<u32> = starts
            .iter()
            .flat_map(|&nd| self.screens_of(nd).iter().copied())
            .collect();
        changed.sort();
        changed.dedup();
        for si in changed {
            let p = self.reach(&self.linkers[si as usize], false, true);
            let mut from: Vec<(u32, Vec<u32>)> = Vec::new();
            let mut got = HashSet::default();
            for &nd in &p.order {
                for &s2 in self.screens_of(nd) {
                    if s2 != si && got.insert(s2) {
                        from.push((s2, p.chain(nd)));
                    }
                }
            }
            out.linked_from.push(Linked { screen: si, from });
        }
        out
    }

    /// When each platform runs the change, over its own edges: without events and effects, then also without unknown
    /// callbacks.
    fn timed_by_platform(&self, starts: &[u32], near: bool, skip: u32) -> [(Walk, Walk); 3] {
        let skip = LATER | skip;
        [1u8, 2, 4].map(|p| (self.reach_by(starts, false, near, skip, p), self.reach_with(starts, false, near, skip, p, true)))
    }

    /// The walks `layout_hits` reads, with `skip` added to each.
    fn layout_walks(&self, starts: &[u32], skip: u32, draws_only: bool) -> LayoutWalks {
        let near = self.reach_by(starts, false, true, skip, 0);
        let value = self.reach_by(if draws_only { &[] } else { starts }, false, false, skip, 0);
        let near_plats = self.per_platform(starts, false, true, skip, &near);
        LayoutWalks {
            drawn: self.reach_by(starts, false, true, LATER | skip, 0),
            sure: self.reach_with(starts, false, true, LATER | skip, 0, true),
            timed: near_plats.as_ref().map(|_| self.timed_by_platform(starts, true, skip)),
            value_plats: self.per_platform(starts, false, false, skip, &value),
            near_plats,
            near,
            value,
        }
    }

    /// The layouts `w` reaches, each once, with the chain that shows it. `skip` is the one `w` was walked with.
    fn layout_hits(&self, starts: &[u32], skip: u32, w: LayoutWalks) -> Vec<LayoutHit> {
        let mut out = Vec::new();
        let mut seen_layouts = HashSet::default();
        // A layout that only runs the change (through a side-effect import) has a timing too: the same walks over
        // every edge, without events and effects, then without unknown callbacks. Built only when such a layout exists.
        let near_layouts: HashSet<u32> = w.near.order.iter().filter_map(|n| self.layout_of_node.get(n).copied()).collect();
        let runs_any = w.value.order.iter().any(|n| self.layout_of_node.get(n).is_some_and(|li| !near_layouts.contains(li)));
        let run_walks = runs_any.then(|| {
            (self.reach_by(starts, false, false, LATER | skip, 0), self.reach_with(starts, false, false, LATER | skip, 0, true))
        });
        let run_by_platform = run_walks.as_ref().and(w.value_plats.as_ref()).map(|_| self.timed_by_platform(starts, false, skip));
        for ((walk, tier), plats) in [(&w.near, Tier::Draws), (&w.value, Tier::Data)].into_iter().zip([&w.near_plats, &w.value_plats]) {
            let (d, s, timed) = match (&run_walks, tier) {
                (Some((d, s)), Tier::Data) => (d, s, run_by_platform.as_ref()),
                _ => (&w.drawn, &w.sure, w.timed.as_ref()),
            };
            for &nd in &walk.order {
                if let Some(&li) = self.layout_of_node.get(&nd) {
                    let mask = self.route_mask(nd, plats.as_ref(), walk);
                    if mask != 0 && seen_layouts.insert(li) {
                        let Some((t, chain)) = self.witness(&[nd], mask, (d, s, walk), per(plats.as_ref(), timed)) else {
                            continue;
                        };
                        out.push(LayoutHit {
                            layout: li,
                            platform: mask_label(mask),
                            timing: t,
                            chain,
                            tier,
                        });
                    }
                }
            }
        }
        out
    }

    /// The first hub on a chain (not at its ends), else the target of its first side-effect import edge.
    fn via(&self, chain: &[u32]) -> Option<u32> {
        let inner = chain.len().saturating_sub(1);
        if let Some(&h) = chain[1.min(inner)..inner].iter().find(|&&c| self.is_hub(c)) {
            return Some(h);
        }
        chain.windows(2).find_map(|w| {
            self.deps(w[0])
                .any(|(to, f)| to == w[1] && f & SIDE_EFFECT != 0)
                .then_some(w[1])
        })
    }

    /// Forward walk from a screen over value edges, stores not expanded: the declarations it is built from.
    pub fn built_nodes(&self, si: u32) -> HashSet<u32> {
        let s = &self.g.screens[si as usize];
        let mut seen: HashSet<u32> = s.nodes.iter().copied().collect();
        let mut queue: VecDeque<(u32, bool)> = s.nodes.iter().map(|&n| (n, true)).collect();
        while let Some((cur, is_start)) = queue.pop_front() {
            if !is_start && self.is_hub(cur) {
                continue;
            }
            for (to, flags) in self.deps(cur) {
                if flags & !PLATFORM_BITS == 0 && seen.insert(to) {
                    queue.push_back((to, false));
                }
            }
        }
        seen
    }

    /// For each screen, the files it draws from; and for each file, how many screens draw from it.
    pub fn closures(&self) -> (Vec<Vec<u32>>, Vec<u32>) {
        let mut counts = vec![0u32; self.g.files.len()];
        let per: Vec<Vec<u32>> = (0..self.g.screens.len() as u32)
            .map(|si| {
                let mut files: Vec<u32> = self
                    .built_nodes(si)
                    .into_iter()
                    .map(|n| self.g.node_file[n as usize])
                    .collect();
                files.sort_unstable();
                files.dedup();
                for &f in &files {
                    counts[f as usize] += 1;
                }
                files
            })
            .collect();
        (per, counts)
    }

    /// How many screens draw from each declaration.
    pub fn node_counts(&self) -> Vec<u32> {
        let mut counts = vec![0u32; self.g.node_file.len()];
        for si in 0..self.g.screens.len() as u32 {
            for n in self.built_nodes(si) {
                counts[n as usize] += 1;
            }
        }
        counts
    }

    /// Group a node chain into hops of one file each: (file, declaration names).
    pub fn hops(&self, chain: &[u32]) -> Vec<(u32, Vec<String>)> {
        let mut hops: Vec<(u32, Vec<String>)> = Vec::new();
        for &nd in chain {
            let f = self.g.node_file[nd as usize];
            let name = &self.g.node_name[nd as usize];
            let named = name != INIT && name != WHOLE;
            match hops.last_mut() {
                Some((lf, names)) if *lf == f => {
                    if named {
                        names.push(name.clone());
                    }
                }
                _ => hops.push((
                    f,
                    if named {
                        vec![name.clone()]
                    } else {
                        Vec::new()
                    },
                )),
            }
        }
        hops
    }
}

/// In `Walk::parent`, a node the walk started at.
const START: u32 = u32::MAX;

#[derive(Debug)]
struct Walk {
    /// Per node, the one it was met from, plus 1; 0 when it was not met. A report makes many walks and node ids are
    /// dense, so a list beats a map.
    parent: Vec<u32>,
    order: Vec<u32>,
    /// It followed or met an edge that runs on some platforms only.
    limited: bool,
}

/// The walks that say which layouts a change reaches and when: `near` for what is drawn, `value` for what only runs.
/// The per-platform ones are there when an edge limited to some platforms was met.
struct LayoutWalks {
    near: Walk,
    value: Walk,
    drawn: Walk,
    sure: Walk,
    near_plats: Option<[Walk; 3]>,
    value_plats: Option<[Walk; 3]>,
    timed: Option<[(Walk, Walk); 3]>,
}

/// Each platform's (drawn, sure, tier) walks, as `Engine::witness` takes them; none unless both are there.
fn per<'a>(walks: Option<&'a [Walk; 3]>, timed: Option<&'a [(Walk, Walk); 3]>) -> Option<[(&'a Walk, &'a Walk, &'a Walk); 3]> {
    let (w, t) = (walks?, timed?);
    Some([0, 1, 2].map(|i| (&t[i].0, &t[i].1, &w[i])))
}

thread_local! {
    /// The lists of finished walks, all zeros again: clearing the few nodes a walk met is much less work than a new list.
    static SPARE: RefCell<Vec<Vec<u32>>> = const { RefCell::new(Vec::new()) };
}

/// Lists a thread keeps for its next walks. A query has about this many walks at the same time.
const SPARES: usize = 32;

impl Drop for Walk {
    fn drop(&mut self) {
        let mut parent = std::mem::take(&mut self.parent);
        for &n in &self.order {
            parent[n as usize] = 0;
        }
        // The thread may be ending: then the list is freed.
        let _ = SPARE.try_with(|s| {
            let mut s = s.borrow_mut();
            if s.len() < SPARES {
                s.push(parent);
            }
        });
    }
}

impl Walk {
    fn new(nodes: usize) -> Walk {
        // A list of another length is from another graph.
        let spare = SPARE.with(|s| s.borrow_mut().pop()).filter(|p| p.len() == nodes);
        Walk { parent: spare.unwrap_or_else(|| vec![0; nodes]), order: Vec::new(), limited: false }
    }

    fn has(&self, nd: u32) -> bool {
        self.parent[nd as usize] != 0
    }

    fn chain(&self, nd: u32) -> Vec<u32> {
        let mut out = vec![nd];
        let mut x = nd;
        loop {
            match self.parent[x as usize] {
                0 | START => return out,
                p => x = p - 1,
            }
            out.push(x);
        }
    }
}

/// The engine for the HTML map. JSON in, JSON out, over linear memory: `alloc` a buffer, write the input,
/// call a function with (pointer, length); it returns the output length, read from `out_ptr()`.
#[cfg(target_arch = "wasm32")]
mod wasm {
    use super::{Engine, Graph};
    use std::cell::{OnceCell, RefCell};

    thread_local! {
        static ENGINE: OnceCell<Engine<'static>> = const { OnceCell::new() };
        static OUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn alloc(len: usize) -> *mut u8 {
        let mut v = Vec::<u8>::with_capacity(len);
        let p = v.as_mut_ptr();
        std::mem::forget(v);
        p
    }

    fn take(ptr: *mut u8, len: usize) -> Vec<u8> {
        // SAFETY: `ptr` comes from `alloc(len)` and the caller wrote `len` bytes to it.
        unsafe { Vec::from_raw_parts(ptr, len, len) }
    }

    fn out(v: impl serde::Serialize) -> usize {
        OUT.with(|o| {
            let mut o = o.borrow_mut();
            *o = serde_json::to_vec(&v).unwrap();
            o.len()
        })
    }

    fn with<T>(f: impl FnOnce(&Engine<'static>) -> T) -> T {
        ENGINE.with(|e| f(e.get().expect("load the graph first")))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn out_ptr() -> *const u8 {
        OUT.with(|o| o.borrow().as_ptr())
    }

    /// The graph JSON, as the CLI wrote it. Returns 1 when it parsed.
    #[unsafe(no_mangle)]
    pub extern "C" fn load(ptr: *mut u8, len: usize) -> u32 {
        let Ok(g) = serde_json::from_slice::<Graph>(&take(ptr, len)) else {
            return 0;
        };
        let g: &'static Graph = Box::leak(Box::new(g));
        ENGINE.with(|e| e.set(Engine::new(g)).is_ok() as u32)
    }

    /// Input: the changed node ids. Output: the `Impact`.
    #[unsafe(no_mangle)]
    pub extern "C" fn impact(ptr: *mut u8, len: usize) -> usize {
        let starts: Vec<u32> = serde_json::from_slice(&take(ptr, len)).unwrap_or_default();
        out(with(|e| e.impact(&starts)))
    }

    /// Output: the nodes a screen draws from.
    #[unsafe(no_mangle)]
    pub extern "C" fn built_nodes(si: u32) -> usize {
        out(with(|e| e.built_nodes(si)))
    }

    /// Input: a node chain. Output: its hops, `[[file, [names]]]`.
    #[unsafe(no_mangle)]
    pub extern "C" fn hops(ptr: *mut u8, len: usize) -> usize {
        let chain: Vec<u32> = serde_json::from_slice(&take(ptr, len)).unwrap_or_default();
        out(with(|e| e.hops(&chain)))
    }
}
