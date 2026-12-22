//! The layouts a change reaches, for `--impact`. A layout has no URL, so it is no entry point, but a break in it shows
//! on every screen it wraps: it is listed on its own, with those screens, apart from the screens that reach the change
//! themselves.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use waterline_core::label_platforms;

use super::{At, Reach, Sure, label_of, name_of, roles, sure_of, via_hub};
use crate::report::Report;

pub struct LayoutHit {
    /// Index in the graph's layouts.
    pub layout: u32,
    pub sure: Sure,
    /// The platforms it runs the change on: none for all, else `web`, `native`, ... as on a screen hit.
    pub platform: Option<String>,
    /// The screens it wraps that run on one of those platforms.
    pub screens: Vec<u32>,
    /// Layout first, change last.
    pub chain: Vec<u32>,
}

/// Whether a layout reaches the change by itself. One that imports the screens it wraps (`Graph::layouts_mount`) also
/// has a chain to every change in a screen, through that screen's file: that one is the screen's.
pub fn is_own(rep: &Report, chain: &[u32]) -> bool {
    let g = &rep.built.graph;
    !g.layouts_mount || !chain.iter().any(|&n| g.screens.iter().any(|s| s.files.contains(&g.node_file[n as usize])))
}

pub fn find(rep: &Report, starts: &[u32], walks: [(&Reach, Sure); 4]) -> Vec<LayoutHit> {
    let g = &rep.built.graph;
    let reached: Vec<(u32, Sure, Vec<u32>)> = (0..g.layouts.len() as u32)
        .filter_map(|l| sure_of(rep, &[g.layouts[l as usize].node], walks).map(|(sure, chain)| (l, sure, chain)))
        .collect();
    // The engine names the platforms a layout runs the change on, as in the other reports. Types run on none.
    let runs = reached.iter().any(|(_, sure, _)| *sure != Sure::Types);
    let known = if runs { rep.engine.impact(starts).layouts } else { Vec::new() };
    let mut out: Vec<LayoutHit> = reached
        .into_iter()
        .filter_map(|(layout, sure, chain)| {
            let known = known.iter().find(|k| k.layout == layout);
            // The shortest chain may pass through a screen when another does not: the engine has looked for that one.
            let chain = if is_own(rep, &chain) { chain } else { known?.chain.clone() };
            let platform = known.and_then(|k| k.platform.clone());
            let on = label_platforms(platform.as_deref());
            let shows = |si: u32| g.screens[si as usize].files.iter().any(|&f| label_platforms(rep.engine.file_label(f).as_deref()) & on != 0);
            let screens = g.layouts[layout as usize].wraps.iter().copied().filter(|&si| shows(si)).collect();
            Some(LayoutHit { layout, sure, platform, screens, chain })
        })
        .collect();
    out.sort_by_key(|h| (h.sure, std::cmp::Reverse(h.screens.len()), h.layout));
    out
}

pub fn file<'r>(rep: &'r Report, layout: u32) -> &'r str {
    rep.file(rep.built.graph.layouts[layout as usize].file)
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The ones that run the change, not only through shared state or types.
pub fn running(hits: &[LayoutHit]) -> Vec<&LayoutHit> {
    hits.iter().filter(|h| h.sure <= Sure::Inferred).collect()
}

/// The screens under any of the layouts, each once.
fn under(hits: &[&LayoutHit]) -> usize {
    hits.iter().flat_map(|h| &h.screens).collect::<BTreeSet<_>>().len()
}

/// For the headline: `1 layout around 2 screens`.
pub fn headline(hits: &[LayoutHit]) -> Vec<String> {
    let runs = running(hits);
    let shared = hits.iter().filter(|h| h.sure == Sure::Shared).count();
    let mut out = Vec::new();
    if !runs.is_empty() {
        out.push(format!("{} around {}", plural(runs.len(), "layout"), plural(under(&runs), "screen")));
    }
    if shared > 0 {
        out.push(format!("{} only through shared state", plural(shared, "layout")));
    }
    out
}

/// The layouts under "What could break", each with the first screens it wraps.
pub fn text(rep: &Report, hits: &[LayoutHit], all: bool, limit: usize) {
    let runs = running(hits);
    if !runs.is_empty() {
        println!("  {} {}", rep.b("layouts:"), runs.len());
    }
    for h in runs.iter().take(limit) {
        let n = if all { usize::MAX } else { 4 };
        let mut urls: Vec<String> = h.screens.iter().take(n).map(|&si| label_of(rep, At::Screen(si))).collect();
        if h.screens.len() > urls.len() {
            urls.push(format!("+{} more", h.screens.len() - urls.len()));
        }
        let list = if urls.is_empty() { String::new() } else { format!(": {}", urls.join(", ")) };
        let on = h.platform.as_ref().map_or(String::new(), |p| format!(" [{p} only]"));
        println!("    {}{on}  {}  wraps {}{list}", file(rep, h.layout), rep.d(h.sure.word()), plural(h.screens.len(), "screen"));
        println!("      {} {}", rep.d("why:"), rep.hops_text(&h.chain));
    }
    if runs.len() > limit {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", runs.len() - limit)));
    }
    if all {
        for h in hits.iter().filter(|h| h.sure == Sure::Shared) {
            println!("  layout {}  {}", file(rep, h.layout), rep.d(&via_hub(rep, &h.chain)));
        }
    }
}

/// Who would notice: `people on the 2 screens that app/_layout.tsx wraps`.
pub fn who(rep: &Report, hits: &[&LayoutHit]) -> String {
    let screens = plural(under(hits), "screen");
    match hits {
        [one] => format!("people on the {screens} that {} wraps", file(rep, one.layout)),
        many => format!("people on the {screens} that {} layouts wrap", many.len()),
    }
}

/// How to check it by hand: one screen it wraps shows it.
fn check(rep: &Report, h: &LayoutHit) -> Option<String> {
    let on = h.platform.as_ref().map_or(String::new(), |p| format!(" [{p} only]"));
    h.screens.first().map(|&si| format!("open {}, which {} wraps{on}", name_of(rep, At::Screen(si)), file(rep, h.layout)))
}

/// The checks for the layouts that none of the screens in `opened` shows already. A layout limited to some platforms
/// always gets its own: the screens are listed without the platform to open them on.
pub fn checks(rep: &Report, hits: &[&LayoutHit], opened: &[u32]) -> Vec<String> {
    let shown = |h: &LayoutHit| h.platform.is_none() && h.screens.iter().any(|si| opened.contains(si));
    hits.iter().filter(|h| !shown(h)).filter_map(|h| check(rep, h)).collect()
}

/// The rows of `json` without the chain, and with the wrapped screens only counted in `wraps`.
pub fn compact(rep: &Report, hits: &[LayoutHit]) -> Vec<Value> {
    let mut rows = json(rep, hits);
    for r in rows.iter_mut().filter_map(Value::as_object_mut) {
        r.remove("chain");
        r.remove("screens");
    }
    rows
}

pub fn json(rep: &Report, hits: &[LayoutHit]) -> Vec<Value> {
    hits.iter()
        .map(|h| {
            json!({
                "file": file(rep, h.layout),
                "sure": h.sure.word(),
                "platform": h.platform,
                "wraps": h.screens.len(),
                "screens": h.screens.iter().map(|&si| name_of(rep, At::Screen(si))).collect::<Vec<_>>(),
                "who": if h.sure == Sure::Types { Value::Null } else { json!(who(rep, &[h])) },
                "roles": roles(rep, &h.chain),
                "check": check(rep, h),
                "chain": rep.hops_json(&h.chain),
            })
        })
        .collect()
}
