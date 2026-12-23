//! The other places a changed key is drawn, beside the screen a review picks. A tab title is written in a table and
//! read by the bar (`t(TABS[id].labelKey)`), so no call names it: a certain call on one screen must not hide that bar.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::Sure;
use crate::report::{Report, first_urls};

/// A layout sorts first: it is around every screen it wraps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    Layout(u32),
    Screen(u32),
}

/// The surest call for a key at a place.
#[derive(Debug, Clone)]
pub struct Asks {
    pub sure: Sure,
    pub why: Option<&'static str>,
    pub node: u32,
    pub line: u32,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Places(BTreeMap<Place, Asks>);

impl Places {
    /// Calls come in the surest first, so the first one of a place stays.
    pub fn add(&mut self, at: Place, asks: impl FnOnce() -> Asks) {
        self.0.entry(at).or_insert_with(asks);
    }

    /// The surest call at a place.
    pub fn at(&self, at: Place) -> Option<&Asks> {
        self.0.get(&at)
    }

    /// The places where a call names the key.
    pub fn certain(&self) -> impl Iterator<Item = Place> {
        self.0.iter().filter(|(_, a)| a.sure == Sure::Literal).map(|(p, _)| *p)
    }

    /// The places where the key may be asked for.
    pub fn possible(&self) -> impl Iterator<Item = Place> {
        self.0.iter().filter(|(_, a)| a.sure != Sure::Literal).map(|(p, _)| *p)
    }

    /// What a screen picked with a call of `best` does not say by itself: every shared layout, and the screens with a
    /// less sure call only.
    fn beside(&self, best: Sure) -> impl Iterator<Item = (Place, &Asks)> {
        self.0.iter().filter(move |(p, a)| matches!(p, Place::Layout(_)) || a.sure > best).map(|(p, a)| (*p, a))
    }

    /// Lines for a review: `tabs.cart may also be asked for in 1 shared layout: app/_layout.tsx (wraps 3)`, with the
    /// first call when it is not `shown`, the (node, line) already printed.
    pub fn text(&self, rep: &Report, key: &str, best: Sure, shown: (u32, u32)) -> Vec<String> {
        let mut out = Vec::new();
        for certain in [true, false] {
            let of: Vec<(Place, &Asks)> = self.beside(best).filter(|(_, a)| (a.sure == Sure::Literal) == certain).collect();
            let Some(asks) = of.first().map(|(_, a)| *a) else { continue };
            let at = said(rep, &of.iter().map(|(p, _)| *p).collect());
            let verb = match (certain, best) {
                (true, _) => "is asked for",
                (false, Sure::Literal) => "may also be asked for",
                (false, _) => "may be asked for",
            };
            let mut line = format!("{key} {verb} {}", at.join(" and "));
            if (asks.node, asks.line) != shown {
                let file = rep.short(rep.file(rep.built.graph.node_file[asks.node as usize]));
                let why = asks.why.map_or_else(String::new, |w| format!("  ({w})"));
                line += &format!("  {}  {}", asks.text, rep.d(&format!("{file}:{}{why}", asks.line)));
            }
            out.push(line);
        }
        out
    }

    pub fn json(&self, rep: &Report, best: Sure) -> Vec<Value> {
        let g = &rep.built.graph;
        self.beside(best)
            .map(|(p, a)| {
                let mut v = json!({
                    "match": a.sure.word(),
                    "why": a.why,
                    "call": a.text,
                    "file": rep.file(g.node_file[a.node as usize]),
                    "line": a.line,
                });
                match p {
                    Place::Layout(l) => {
                        let lay = &g.layouts[l as usize];
                        v["layout"] = json!({ "file": rep.file(lay.file), "wraps": lay.wraps.len() });
                    }
                    Place::Screen(s) => v["screen"] = json!(g.screens[s as usize].url),
                }
                v
            })
            .collect()
    }
}

/// `on 2 screens: /a, /b` and `in 1 shared layout: app/_layout.tsx (wraps 12)`, each only when there is one.
pub fn said(rep: &Report, places: &BTreeSet<Place>) -> Vec<String> {
    let mut urls: Vec<&str> = Vec::new();
    let mut layouts: Vec<String> = Vec::new();
    for p in places {
        match *p {
            Place::Screen(s) => urls.push(&rep.built.graph.screens[s as usize].url),
            Place::Layout(l) => layouts.push(rep.wraps_text(l)),
        }
    }
    let screens = urls.len();
    urls.sort_unstable();
    urls.dedup();
    let list = |n: usize, at: &str, what: &str, names: &[&str]| (n > 0).then(|| format!("{at} {n} {what}{}: {}", if n == 1 { "" } else { "s" }, first_urls(names)));
    let layouts: Vec<&str> = layouts.iter().map(String::as_str).collect();
    [list(screens, "on", "screen", &urls), list(layouts.len(), "in", "shared layout", &layouts)].into_iter().flatten().collect()
}
