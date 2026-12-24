//! `--covers`: a list that should be complete (drawings, manual test cases, help pages), checked against the app's
//! screens and popups. It answers the opposite of `--journeys`: not whether a flow holds, but what the list leaves out.
//!
//! ```json
//! { "covers": [ { "name": "Export", "is": ["sheet:ExportSheet", "alert:ExportFailed"] } ],
//!   "skip": [ { "is": "screen:/privacy", "why": "public page" } ] }
//! ```

pub mod since;

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashMap as HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use super::edges::{Edges, To};
use super::{Surfaces, journeys, short_list};
use crate::report::Report;

/// One id, or a list of them.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Ids {
    One(String),
    Many(Vec<String>),
}

impl Ids {
    fn iter(&self) -> impl Iterator<Item = &String> {
        match self {
            Ids::One(id) => std::slice::from_ref(id),
            Ids::Many(ids) => ids,
        }
        .iter()
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cover {
    name: String,
    is: Ids,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Skip {
    is: Ids,
    why: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    covers: Vec<Cover>,
    #[serde(default)]
    skip: Vec<Skip>,
}

pub fn load(path: &Path) -> Result<File> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("in {}", path.display()))
}

/// A screen or a popup, and what the file says of it.
struct Item {
    id: String,
    to: To,
    /// The entries of `covers` that name it.
    by: BTreeSet<String>,
    /// Why it is left out on purpose.
    skip: Option<String>,
}

impl Item {
    fn is_missing(&self) -> bool {
        self.by.is_empty() && self.skip.is_none()
    }

    fn is_screen(&self) -> bool {
        matches!(self.to, To::Screen(_))
    }
}

/// An entry of the file that is wrong: its name (`skip` for one of those), the id as written, and why.
struct Problem {
    entry: String,
    id: String,
    why: String,
}

pub struct Covered {
    items: Vec<Item>,
    problems: Vec<Problem>,
}

/// How many of the screens, or of the popups: all, covered, skipped, missing.
struct Count {
    all: usize,
    covered: usize,
    skipped: usize,
    missing: usize,
}

pub fn check(rep: &Report, s: &Surfaces, file: &File) -> Covered {
    // Screens by URL, as ids name them: two screens at one URL are one.
    let mut urls: BTreeMap<&str, u32> = BTreeMap::new();
    for (i, sc) in rep.built.graph.screens.iter().enumerate() {
        urls.entry(&sc.url).or_insert(i as u32);
    }
    let screens = urls.into_iter().map(|(url, i)| (format!("screen:{url}"), To::Screen(i)));
    let popups = s.list.iter().enumerate().map(|(i, x)| (x.id.clone(), To::Surface(i)));
    let mut items: Vec<Item> =
        screens.chain(popups).map(|(id, to)| Item { id, to, by: BTreeSet::new(), skip: None }).collect();
    let at: HashMap<String, usize> = items.iter().enumerate().map(|(i, x)| (x.id.clone(), i)).collect();
    let mut problems = Vec::new();
    let mut find = |entry: &str, id: &str| match journeys::node(rep, s, id) {
        Ok(found) => at.get(&found).copied(),
        Err(why) => {
            problems.push(Problem { entry: entry.to_string(), id: id.to_string(), why });
            None
        }
    };
    for c in &file.covers {
        for i in c.is.iter().filter_map(|id| find(&c.name, id)) {
            items[i].by.insert(c.name.clone());
        }
    }
    for k in &file.skip {
        for i in k.is.iter().filter_map(|id| find("skip", id)) {
            items[i].skip = Some(k.why.clone());
        }
    }
    for x in items.iter().filter(|x| x.skip.is_some() && !x.by.is_empty()) {
        let by: Vec<&str> = x.by.iter().map(String::as_str).collect();
        problems.push(Problem { entry: "skip".into(), id: x.id.clone(), why: format!("is also covered by {}", by.join(", ")) });
    }
    Covered { items, problems }
}

impl Covered {
    /// Nothing is missing, and every entry names something.
    pub fn ok(&self) -> bool {
        self.problems.is_empty() && !self.items.iter().any(Item::is_missing)
    }

    fn count(&self, screens: bool) -> Count {
        let of = || self.items.iter().filter(|x| x.is_screen() == screens);
        let covered = of().filter(|x| !x.by.is_empty()).count();
        let missing = of().filter(|x| x.is_missing()).count();
        Count { all: of().count(), covered, skipped: of().count() - covered - missing, missing }
    }

    fn problems_text(&self, rep: &Report) {
        if !self.problems.is_empty() {
            println!("\n{}", rep.b(&format!("Entries to fix: {}", self.problems.len())));
            for p in &self.problems {
                println!("  {}: {}  {}", p.entry, p.id, p.why);
            }
        }
    }

    fn problems_json(&self) -> Vec<Value> {
        self.problems.iter().map(|p| json!({ "entry": p.entry, "id": p.id, "problem": p.why })).collect()
    }

    pub fn text(&self, rep: &Report, s: &Surfaces, edges: &Edges, all: bool) {
        let n = self.items.iter().filter(|x| x.is_missing()).count();
        println!("{}", rep.b(&if n == 0 { "Coverage: nothing is missing".to_string() } else { format!("Coverage: {n} missing") }));
        for (what, screens) in [("screens", true), ("popups", false)] {
            let c = self.count(screens);
            println!("  {what}: {} of {} covered, {} skipped, {} missing", c.covered, c.all, c.skipped, c.missing);
        }
        let mut cache = HashMap::default();
        for (what, screens) in [("Screens", true), ("Popups", false)] {
            let missing: Vec<&Item> = self.items.iter().filter(|x| x.is_missing() && x.is_screen() == screens).collect();
            if missing.is_empty() {
                continue;
            }
            println!("\n{}", rep.b(&format!("{what} in neither list: {}", missing.len())));
            for x in missing {
                let from = opened_from(rep, s, edges, x, &mut cache);
                let how = if !from.is_empty() {
                    format!("opened from {}", if all { from.join(", ") } else { short_list(&from) })
                } else {
                    match shown_on(rep, s, x) {
                        None => "no screen opens it".to_string(),
                        Some(on) if on.is_empty() => "on no screen".to_string(),
                        Some(on) => format!("on {}", if all { on.join(", ") } else { short_list(&on) }),
                    }
                };
                let (file, line) = place(rep, s, x);
                let at = line.map_or(rep.short(file).to_string(), |l| format!("{}:{l}", rep.short(file)));
                println!("  {}  {}", x.id, rep.d(&format!("{at}  {how}")));
            }
        }
        self.problems_text(rep);
        if all {
            let skipped: Vec<(&str, &str)> =
                self.items.iter().filter(|x| x.by.is_empty()).filter_map(|x| Some((x.id.as_str(), x.skip.as_deref()?))).collect();
            if !skipped.is_empty() {
                println!("\n{}", rep.b(&format!("Skipped: {}", skipped.len())));
                for (id, why) in skipped {
                    println!("  {id}  {}", rep.d(why));
                }
            }
        }
    }

    pub fn json(&self, rep: &Report, s: &Surfaces, edges: &Edges) -> Value {
        let mut cache = HashMap::default();
        let count = |screens| {
            let c = self.count(screens);
            json!({ "count": c.all, "covered": c.covered, "skipped": c.skipped, "missing": c.missing })
        };
        let missing: Vec<Value> = self
            .items
            .iter()
            .filter(|x| x.is_missing())
            .map(|x| {
                let (file, line) = place(rep, s, x);
                json!({
                    "id": x.id,
                    "file": file,
                    "line": line,
                    "opened_from": opened_from(rep, s, edges, x, &mut cache),
                    "shown_on": shown_on(rep, s, x),
                })
            })
            .collect();
        json!({
            "schema": crate::report::SCHEMA,
            "waterline": crate::report::VERSION,
            "ok": self.ok(),
            "screens": count(true),
            "popups": count(false),
            "missing": missing,
            "covered": self.items.iter().filter(|x| !x.by.is_empty()).map(|x| json!({ "id": x.id, "by": x.by })).collect::<Vec<_>>(),
            "skipped": self.items.iter().filter(|x| x.by.is_empty()).filter_map(|x| Some(json!({ "id": x.id, "why": x.skip.as_ref()? }))).collect::<Vec<_>>(),
            "problems": self.problems_json(),
        })
    }
}

/// Where it is written.
fn place<'r>(rep: &'r Report, s: &Surfaces, x: &Item) -> (&'r str, Option<u32>) {
    let g = &rep.built.graph;
    match x.to {
        To::Screen(i) => (g.screens[i as usize].files.first().map_or("", |&f| rep.file(f)), None),
        To::Surface(i) => {
            let n = s.list[i].nodes[0];
            (rep.file(g.node_file[n as usize]), rep.line_of(n))
        }
    }
}

/// The screens and popups with a move that opens it; for a screen, also those whose code holds its path in a table.
fn opened_from(rep: &Report, s: &Surfaces, edges: &Edges, x: &Item, cache: &mut HashMap<u32, Vec<String>>) -> Vec<String> {
    let screens = &rep.built.graph.screens;
    // Two screens at one URL are one item here.
    let same: Vec<u32> = match x.to {
        To::Screen(i) => (0..screens.len() as u32).filter(|&o| screens[o as usize].url == screens[i as usize].url).collect(),
        To::Surface(_) => Vec::new(),
    };
    let tos: Vec<To> = if same.is_empty() { vec![x.to] } else { same.iter().map(|&i| To::Screen(i)).collect() };
    let mut out: BTreeSet<String> =
        tos.into_iter().flat_map(|t| edges.reaching(t)).flat_map(|e| Edges::from_ids(rep, s, e.owner, cache)).collect();
    out.extend(same.iter().flat_map(|&i| rep.openers_of(i)).map(|o| format!("screen:{}", screens[o as usize].url)));
    out.remove(&x.id);
    out.into_iter().collect()
}

/// The screens a popup shows on; None for a screen.
fn shown_on(rep: &Report, s: &Surfaces, x: &Item) -> Option<Vec<String>> {
    let To::Surface(i) = x.to else { return None };
    Some(Surfaces::urls(rep, &s.place(rep, &s.list[i])).into_iter().map(|u| format!("screen:{u}")).collect())
}
