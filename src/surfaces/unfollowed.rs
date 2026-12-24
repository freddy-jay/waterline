//! What no control is known to open: screens and popups that waterline found but has no move to. A missing opener is
//! either really not there (a tab, a deep link, dead code) or written in a way that is not followed, so the reports say
//! it instead of leaving it out.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use serde_json::{Value, json};

use super::Surfaces;
use super::edges::{Edges, To};
use crate::report::Report;

pub struct Unfollowed<'b> {
    /// Screens that no code links to, and that nothing opens.
    pub unlinked: Vec<&'b str>,
    /// Screens whose path is in the code of another screen, with no known control.
    pub no_control: Vec<&'b str>,
    /// Whether the app has a screen at `/`, where it starts.
    pub home: bool,
    /// Popups that nothing opens.
    pub popups: Vec<&'b str>,
}

pub fn find<'b>(rep: &'b Report, s: &'b Surfaces, edges: &Edges) -> Unfollowed<'b> {
    let mut out = Unfollowed { home: rep.built.graph.screens.iter().any(|s| s.url == "/"), unlinked: vec![], no_control: vec![], popups: vec![] };
    let screens: HashSet<u32> = edges.list.iter().filter_map(|e| if let To::Screen(i) = e.to { Some(i) } else { None }).collect();
    let popups: HashSet<usize> = edges.list.iter().filter_map(|e| if let To::Surface(i) = e.to { Some(i) } else { None }).collect();
    for (i, sc) in (0u32..).zip(&rep.built.graph.screens) {
        // The app starts at `/`.
        if screens.contains(&i) || sc.url == "/" {
            continue;
        }
        let linked = rep.openers_of(i).into_iter().any(|o| o != i);
        if linked { &mut out.no_control } else { &mut out.unlinked }.push(sc.url.as_str());
    }
    out.popups = s.list.iter().enumerate().filter(|(i, _)| !popups.contains(i)).map(|(_, x)| x.id.as_str()).collect();
    for l in [&mut out.unlinked, &mut out.no_control, &mut out.popups] {
        l.sort_unstable();
        l.dedup();
    }
    out
}

/// The screens with the path of this one in their code, that none of its known moves leaves from.
pub fn openers<'b>(rep: &'b Report, s: &Surfaces, si: u32, edges: &Edges) -> Vec<&'b str> {
    let mut cache = HashMap::default();
    let known: HashSet<String> =
        edges.reaching(To::Screen(si)).into_iter().flat_map(|e| Edges::from_ids(rep, s, e.owner, &mut cache)).collect();
    let own = rep.built.graph.screens[si as usize].url.as_str();
    let urls = rep.openers_of(si).into_iter().map(|o| rep.built.graph.screens[o as usize].url.as_str());
    let mut out: Vec<&str> = urls.filter(|u| *u != own && !known.contains(&format!("screen:{u}"))).collect();
    out.sort_unstable();
    out.dedup();
    out
}

impl Unfollowed<'_> {
    pub fn json(&self) -> Value {
        json!({ "screens_not_linked": self.unlinked, "screens_without_control": self.no_control, "popups_without_opener": self.popups })
    }

    pub fn text(&self, rep: &Report, s: &Surfaces) -> String {
        let (screens, popups) = (rep.built.graph.screens.len(), s.list.len());
        let mut out = format!("\n{}\n", rep.b("No known opener"));
        let mut line = |list: &[&str], of: usize, what: &str| {
            if list.is_empty() {
                return;
            }
            let more = list.len().saturating_sub(12);
            let more = if more > 0 { format!(" +{more} more (`--doctor --json` lists them all)") } else { String::new() };
            out += &format!("  {} of {of} {what}\n    {}{more}\n", list.len(), list[..list.len().min(12)].join(", "));
        };
        // An app whose screens are not opened by path has no links to list.
        let none = !self.unlinked.is_empty() && self.unlinked.len() + usize::from(self.home) == screens;
        line(if none { &[] } else { &self.unlinked }, screens, "screens: no link found (a tab, a deep link, or a link written in a way that is not followed)");
        line(&self.no_control, screens, "screens: linked to, but the control that opens them was not found");
        line(&self.popups, popups, "popups: nothing found that opens them");
        if none {
            out += &format!("  no link to any of the {screens} screens was found\n");
        }
        if self.unlinked.is_empty() && self.no_control.is_empty() && self.popups.is_empty() {
            out += &format!("  none: every one of {screens} screens and {popups} popups has one\n");
        }
        out
    }
}
