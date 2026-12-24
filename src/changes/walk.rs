//! What a screen, a layout or a popup is built from, walked forward from its own code, with how each declaration runs
//! there and the shortest chain to it. The same rules as `Engine::impact`, which walks the other way: shared state (a
//! hub) and side-effect imports only hand data on, and an edge runs on the platforms it is limited to.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use waterline_core::{ALL, LATER, PLATFORM_BITS, SIDE_EFFECT, TYPE_ONLY, file_platforms};

use crate::report::Report;

/// How a declaration runs there, the nearest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Runs {
    /// While it draws.
    Drawn,
    /// Maybe while it draws, maybe on an event.
    Maybe,
    /// On an event or an effect.
    Later,
    /// Through shared state or a side-effect import: nothing of it is drawn.
    Behind,
}

const LEVELS: [Runs; 4] = [Runs::Drawn, Runs::Maybe, Runs::Later, Runs::Behind];

pub struct Found {
    pub runs: Runs,
    /// The platforms it runs on: web 1, ios 2, android 4.
    mask: u8,
    /// From the start to the declaration.
    pub chain: Vec<u32>,
}

impl Found {
    /// As `Hit::platform` names it; None for every platform.
    pub fn platform(&self) -> Option<&'static str> {
        [None, Some("web"), Some("ios"), Some("not android"), Some("android"), Some("not ios"), Some("native"), None][self.mask as usize & 7]
    }
}

pub struct Walker<'r> {
    rep: &'r Report<'r>,
    maybe: HashSet<(u32, u32)>,
    platforms: Vec<u8>,
    /// Some file or edge is for some platforms only.
    limited: bool,
}

impl<'r> Walker<'r> {
    pub fn new(rep: &'r Report<'r>) -> Self {
        let g = &rep.built.graph;
        let platforms = file_platforms(&g.files);
        let limited = platforms.iter().any(|&p| p != ALL) || g.edges.iter().any(|e| e & PLATFORM_BITS != 0);
        Walker { rep, maybe: g.maybe.iter().copied().collect(), platforms, limited }
    }

    /// Everything `starts` reach. `skip`: declarations not to walk into.
    pub fn from(&self, starts: &[u32], skip: &dyn Fn(u32) -> bool) -> HashMap<u32, Found> {
        let mut out: HashMap<u32, Found> = HashMap::default();
        let each: &[u8] = if self.limited { &[1, 2, 4] } else { &[ALL] };
        for &plat in each {
            let mut seen: HashSet<u32> = HashSet::default();
            for runs in LEVELS {
                let (order, parent) = self.level(starts, skip, runs, plat);
                for n in order {
                    if !seen.insert(n) {
                        continue;
                    }
                    let behind = runs == Runs::Behind;
                    match out.get_mut(&n) {
                        // Drawn on one platform and only data on another: drawn, on the first.
                        Some(f) if (f.runs == Runs::Behind) == behind => {
                            f.mask |= plat;
                            if runs < f.runs {
                                (f.runs, f.chain) = (runs, chain(&parent, n));
                            }
                        }
                        Some(f) if behind || f.runs != Runs::Behind => {}
                        _ => {
                            out.insert(n, Found { runs, mask: plat, chain: chain(&parent, n) });
                        }
                    }
                }
            }
        }
        out
    }

    /// The declarations `starts` draw or run on an event, on any platform: `from` without `Runs::Behind` and the chains.
    pub fn shown(&self, starts: &[u32], skip: &dyn Fn(u32) -> bool) -> HashSet<u32> {
        let each: &[u8] = if self.limited { &[1, 2, 4] } else { &[ALL] };
        each.iter().flat_map(|&p| self.level(starts, skip, Runs::Later, p).0).collect()
    }

    fn level(&self, starts: &[u32], skip: &dyn Fn(u32) -> bool, runs: Runs, plat: u8) -> (Vec<u32>, HashMap<u32, u32>) {
        // In the order they are met, and what each was met from (`u32::MAX` for a start).
        let g = &self.rep.built.graph;
        let without = TYPE_ONLY | if runs == Runs::Behind { 0 } else { SIDE_EFFECT } | if runs < Runs::Later { LATER } else { 0 };
        let mut parent: HashMap<u32, u32> = HashMap::default();
        let mut order: Vec<u32> = Vec::new();
        for &s in starts {
            if self.platforms[g.node_file[s as usize] as usize] & plat != 0 && parent.insert(s, u32::MAX).is_none() {
                order.push(s);
            }
        }
        let mut i = 0;
        while i < order.len() {
            let cur = order[i];
            i += 1;
            if runs != Runs::Behind && parent[&cur] != u32::MAX && self.rep.engine.is_hub(cur) {
                continue;
            }
            for (to, flags) in self.rep.engine.deps(cur) {
                let on = ((flags & PLATFORM_BITS) >> 3) as u8;
                if flags & without != 0
                    || (on != 0 && on & plat == 0)
                    || (runs == Runs::Drawn && self.maybe.contains(&(cur, to)))
                    || parent.contains_key(&to)
                    || skip(to)
                {
                    continue;
                }
                parent.insert(to, cur);
                order.push(to);
            }
        }
        (order, parent)
    }
}

fn chain(parent: &HashMap<u32, u32>, n: u32) -> Vec<u32> {
    let mut out = vec![n];
    while let Some(&p) = parent.get(out.last().unwrap()).filter(|&&p| p != u32::MAX) {
        out.push(p);
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use waterline_core::{Engine, Timing};

    use super::*;
    use crate::config::Config;

    /// The walk from each screen finds what the engine finds from each declaration, and says the same of it.
    #[test]
    fn agrees_with_the_engine() {
        let mut checked = 0;
        for app in ["expo", "awkward", "next", "system", "states", "flags"] {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(app);
            let cfg = Config::load(&root, None).unwrap();
            let adapter = crate::routes::adapter(&cfg).unwrap();
            let built = crate::graph::build(&cfg, adapter.as_ref()).unwrap();
            let engine = Engine::new(&built.graph);
            let rep = Report { cfg: &cfg, built: &built, engine: &engine, top: &crate::top_level::NONE, ms: 0, commit: String::new(), color: false };
            let g = &built.graph;
            let walker = Walker::new(&rep);
            let from: Vec<_> = g.screens.iter().map(|s| walker.from(&s.nodes, &|_| false)).collect();
            for n in 0..g.node_file.len() as u32 {
                let hit = engine.impact(&[n]);
                for (si, found) in from.iter().enumerate() {
                    let want = hit.draws.iter().chain(&hit.data).find(|h| h.screen == si as u32).map(|h| {
                        let runs = match (h.tier, h.timing) {
                            (waterline_core::Tier::Data, _) => Runs::Behind,
                            (_, Timing::Render) => Runs::Drawn,
                            (_, Timing::Unknown) => Runs::Maybe,
                            (_, Timing::Later) => Runs::Later,
                        };
                        (runs, h.platform.as_deref())
                    });
                    let got = found.get(&n).map(|f| (f.runs, f.platform()));
                    assert_eq!(got, want, "{app}: {} from {}", rep.decl_id(n), g.screens[si].url);
                    checked += usize::from(want.is_some());
                }
            }
        }
        assert!(checked > 200, "{checked}");
    }
}
