//! Changed texts in the brief and the agent hook. A dictionary of `[translations]` reaches every screen that loads it,
//! so counting it with the code would call nearly every new text broad. It is counted apart: the screens with a call
//! that names a changed key, the shared layouts with one, the places that may ask for one, and the keys no call names.

use std::collections::{BTreeMap, BTreeSet};

use waterline_core::Impact;

use crate::diff::Touched;
use crate::report::{Changed, Report};
use crate::translations::places::{Place, said as places_said};
use crate::translations::{self, dictionary_language};

/// A change with its dictionaries taken out.
pub struct Apart {
    /// Changed files that are no dictionary.
    pub files: usize,
    /// The changed declarations of those files.
    pub code: Vec<u32>,
    /// What those files reach.
    pub impact: Impact,
    /// What to say of the changed texts; None when none changed.
    pub texts: Option<String>,
    /// Without `[translations]`: the setting to name, when one changed JSON file alone makes the change broad.
    pub hint: Option<String>,
}

/// `since`: the commit the change is read against. Without one (files named by hand) the question is what the file
/// reaches, so a dictionary counts as any other file.
pub fn apart(rep: &Report, touched: &Touched, starts: &[u32], changed: &[Changed], since: Option<&str>) -> Apart {
    let g = &rep.built.graph;
    let rules = rep.cfg.translations.as_ref().filter(|_| since.is_some());
    let is_text = |f: &str| rules.is_some_and(|r| r.is_dictionary(f));
    let code: Vec<u32> = starts.iter().copied().filter(|&n| !is_text(rep.file(g.node_file[n as usize]))).collect();
    let files = changed.iter().filter(|c| !is_text(&c.file)).count();
    let texts = if files < changed.len() { said(rep, touched, changed, since) } else { None };
    Apart { files, impact: rep.engine.impact(&code), code, texts, hint: hint(rep, changed) }
}

/// The key as one text, whatever its language: `locales/en.json` and `locales/it.json` hold the same ones, so the
/// language is left out of the path.
fn text_of(file: &str) -> String {
    let Some(lang) = dictionary_language(file) else { return file.to_string() };
    file.split('/').map(|p| if p == lang || p.strip_suffix(".json") == Some(&lang) { "*" } else { p }).collect::<Vec<_>>().join("/")
}

fn said(rep: &Report, touched: &Touched, changed: &[Changed], since: Option<&str>) -> Option<String> {
    let copy = translations::find(rep, touched, changed, since);
    // Each text, and whether a call that names it is on a screen or in a layout.
    let mut texts: BTreeMap<(String, &str), bool> = BTreeMap::new();
    let mut certain: BTreeSet<Place> = BTreeSet::new();
    let mut possible: BTreeSet<Place> = BTreeSet::new();
    let mut unread: Vec<String> = Vec::new();
    for (file, d) in copy.configured(rep) {
        if let Some(r) = &d.reason {
            unread.push(format!("{}: {r}", rep.short(file)));
        }
        for k in &d.keys {
            *texts.entry((text_of(file), &k.name)).or_default() |= k.places.certain().next().is_some();
            certain.extend(k.places.certain());
            possible.extend(k.places.possible());
        }
    }
    let mut out = Vec::new();
    if !texts.is_empty() {
        out.push(format!("{} {} changed", texts.len(), if texts.len() == 1 { "text" } else { "texts" }));
    }
    out.extend(places_said(rep, &certain).iter().map(|at| format!("asked for {at}")));
    possible.retain(|p| !certain.contains(p));
    let may = if certain.is_empty() { "may be asked for" } else { "may also be asked for" };
    out.extend(places_said(rep, &possible).iter().map(|at| format!("{may} {at}")));
    match texts.values().filter(|on| !**on).count() {
        0 => {}
        1 => out.push("1 changed key not matched to a screen for certain".into()),
        n => out.push(format!("{n} changed keys not matched to a screen for certain")),
    }
    if let Some(first) = unread.first() {
        let more = unread.len() - 1;
        out.push(format!("{first}{}", if more > 0 { format!(" (+{more} more files)") } else { String::new() }));
    }
    (!out.is_empty()).then(|| out.join(" · "))
}

fn hint(rep: &Report, changed: &[Changed]) -> Option<String> {
    if rep.cfg.translations.is_some() {
        return None;
    }
    let file = changed.iter().filter(|c| c.names.is_none() && c.file.ends_with(".json")).find(|c| {
        let nodes = rep.built.file_index.get(&c.file).map(|&fi| &rep.engine.file_nodes[fi as usize]);
        nodes.is_some_and(|n| rep.is_broad_impact(&rep.engine.impact(n)))
    })?;
    Some(format!(
        "If {} holds translations, set [translations] in {}: only the screens that ask for a changed key are then counted.",
        rep.short(&file.file),
        crate::config::CONFIG_FILE
    ))
}
