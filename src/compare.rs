//! `--review --compare A B`: which screens draw both changes, and which draw only one. A question asked before an
//! edit (change a shared primitive or its callers?), so it uses every screen the graph reaches, not the few a
//! review picks to cover the change, and it never runs from a hook.
//!
//! Platforms stay apart: a screen that draws A only on ios and B only on web is in "A only" (ios) and "B only"
//! (web), not in "both", since no platform runs the two together there.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use waterline_core::{ALL, label_platforms};

use crate::report::{Changed, Report};

/// The platforms as bits (web 1, ios 2, android 4) and the label a hit gives them.
fn label(mask: u8) -> Option<&'static str> {
    match mask {
        ALL => None,
        1 => Some("web"),
        2 => Some("ios"),
        4 => Some("android"),
        6 => Some("native"),
        5 => Some("not ios"),
        3 => Some("not android"),
        _ => Some("none"),
    }
}

/// One side of the comparison: the target as given and the platforms each screen draws it on.
pub struct Side {
    pub target: String,
    pub changed: Vec<Changed>,
    /// Screen index to platform mask; every screen that draws the change.
    pub screens: BTreeMap<u32, u8>,
}

impl Side {
    pub fn new(rep: &Report, target: &str, starts: &[u32], changed: Vec<Changed>) -> Side {
        let impact = rep.engine.impact(starts);
        let mut screens = BTreeMap::new();
        for h in &impact.draws {
            *screens.entry(h.screen).or_insert(0) |= label_platforms(h.platform.as_deref());
        }
        Side { target: target.to_string(), changed, screens }
    }

    /// Qualified ids of what the target names: `file:name`, or the file for a whole file.
    fn ids(&self) -> Vec<String> {
        self.changed
            .iter()
            .flat_map(|c| match &c.names {
                Some(names) => names.iter().map(|n| format!("{}:{n}", c.file)).collect(),
                None => vec![c.file.clone()],
            })
            .collect()
    }
}

/// A group as shown: its name, its JSON key and its (screen, platforms).
type Group<'s> = (String, &'static str, &'s [(u32, u8)]);

/// The three groups, each a list of (screen, platforms).
pub struct Comparison {
    pub both: Vec<(u32, u8)>,
    pub a_only: Vec<(u32, u8)>,
    pub b_only: Vec<(u32, u8)>,
}

/// Split the screens: per screen, the platforms both draw on are "both", the rest of each side's are its own.
pub fn compare(a: &Side, b: &Side) -> Comparison {
    let mut out = Comparison { both: Vec::new(), a_only: Vec::new(), b_only: Vec::new() };
    let mut all: Vec<u32> = a.screens.keys().chain(b.screens.keys()).copied().collect();
    all.sort_unstable();
    all.dedup();
    for s in all {
        let ma = a.screens.get(&s).copied().unwrap_or(0);
        let mb = b.screens.get(&s).copied().unwrap_or(0);
        for (group, mask) in [(&mut out.both, ma & mb), (&mut out.a_only, ma & !mb), (&mut out.b_only, mb & !ma)] {
            if mask != 0 {
                group.push((s, mask));
            }
        }
    }
    out
}

impl Comparison {
    fn groups<'s>(&'s self, a: &Side, b: &Side) -> [Group<'s>; 3] {
        // Two targets with one name (`a/Button.tsx:Button`, `b/Button.tsx:Button`) are told apart in full.
        let (na, nb) = match (short_name(&a.target), short_name(&b.target)) {
            (x, y) if x == y => (a.target.as_str(), b.target.as_str()),
            names => names,
        };
        [
            ("Both".to_string(), "both", &self.both[..]),
            (format!("{na} only"), "a_only", &self.a_only[..]),
            (format!("{nb} only"), "b_only", &self.b_only[..]),
        ]
    }

    pub fn json(&self, rep: &Report, a: &Side, b: &Side) -> Value {
        let screens = &rep.built.graph.screens;
        let side = |s: &Side| json!({ "target": s.target, "ids": s.ids(), "screens": s.screens.len() });
        let groups: Vec<Value> = self
            .groups(a, b)
            .iter()
            .map(|(_, key, hits)| {
                let list: Vec<Value> = hits
                    .iter()
                    .map(|&(s, m)| json!({ "id": screens[s as usize].id, "url": screens[s as usize].url, "platform": label(m) }))
                    .collect();
                json!({
                    "group": key,
                    "screens": hits.len(),
                    "urls": unique_urls(rep, hits),
                    "example": list.first().cloned(),
                    "list": list,
                })
            })
            .collect();
        json!({ "schema": 1, "waterline": env!("CARGO_PKG_VERSION"), "a": side(a), "b": side(b), "groups": groups })
    }

    pub fn text(&self, rep: &Report, a: &Side, b: &Side, all: bool) {
        let screens = &rep.built.graph.screens;
        println!("{}", rep.b(&format!("Compare · {} and {}", a.target, b.target)));
        println!("{}", rep.d("Screens that draw each change, over the whole graph."));
        println!();
        let groups = self.groups(a, b);
        let width = groups.iter().map(|(n, _, _)| n.len()).max().unwrap_or(0);
        for (name, _, hits) in &groups {
            let urls = unique_urls(rep, hits);
            let count = if urls == hits.len() {
                plural(hits.len(), "screen")
            } else {
                format!("{} ({})", plural(hits.len(), "screen"), plural(urls, "URL"))
            };
            let shown = if all { hits.len() } else { hits.len().min(3) };
            let list: Vec<String> = hits[..shown]
                .iter()
                .map(|&(s, m)| match label(m) {
                    Some(p) => format!("{} ({p})", screens[s as usize].url),
                    None => screens[s as usize].url.clone(),
                })
                .collect();
            let more = if hits.len() > shown { rep.d(&format!(" and {} more", hits.len() - shown)) } else { String::new() };
            println!("  {name:<width$}  {count:<20} {}{more}", list.join(", "));
        }
        if !all && groups.iter().any(|(_, _, h)| h.len() > 3) {
            println!();
            println!("{}", rep.d("--all lists every screen; --json gives them all."));
        }
    }
}

fn unique_urls(rep: &Report, hits: &[(u32, u8)]) -> usize {
    let screens = &rep.built.graph.screens;
    let mut urls: Vec<&str> = hits.iter().map(|&(s, _)| screens[s as usize].url.as_str()).collect();
    urls.sort_unstable();
    urls.dedup();
    urls.len()
}

/// `ui/Picker.tsx:Picker` is `Picker`, `ui/Picker.tsx` is `Picker.tsx`.
fn short_name(target: &str) -> &str {
    match target.rsplit_once(':') {
        Some((_, s)) if !s.is_empty() && !s.contains('/') => s,
        _ => target.rsplit('/').next().unwrap_or(target),
    }
}

pub(crate) fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side(screens: &[(u32, u8)]) -> Side {
        Side { target: String::new(), changed: Vec::new(), screens: screens.iter().copied().collect() }
    }

    #[test]
    fn platforms_split_a_shared_url() {
        // Screen 0: both on every platform. Screen 1: A on ios only, B on web only. Screen 2: A only.
        let a = side(&[(0, ALL), (1, 2), (2, ALL)]);
        let b = side(&[(0, ALL), (1, 1)]);
        let c = compare(&a, &b);
        assert_eq!(c.both, [(0, ALL)]);
        assert_eq!(c.a_only, [(1, 2), (2, ALL)]);
        assert_eq!(c.b_only, [(1, 1)]);
    }

    #[test]
    fn a_subset_leaves_one_group_empty() {
        let a = side(&[(0, ALL)]);
        let b = side(&[(0, ALL), (1, ALL)]);
        let c = compare(&a, &b);
        assert_eq!((c.both.len(), c.a_only.len(), c.b_only.len()), (1, 0, 1));
    }

    #[test]
    fn short_names() {
        assert_eq!(short_name("ui/Picker.tsx:Picker"), "Picker");
        assert_eq!(short_name("ui/Picker.tsx"), "Picker.tsx");
    }
}
