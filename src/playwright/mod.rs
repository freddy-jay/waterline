//! Existing Playwright specs that visit what a change reaches. A browser test drives the app by URL and imports none of
//! it, so `test_reach` cannot see it. These are suggestions, never counted with the tests that run the change:
//!
//! - **inferred**: the spec opens an affected screen's URL, written in a `goto('/session')`; a
//!   value known only at runtime (`/post/${id}`) opens the dynamic route. A spec that arrives by a click counts when it
//!   checks the address (`toHaveURL`, `waitForURL`) and that fits one route only (see `address`);
//! - **configured**: `[[playwright]]` in `waterline.toml` maps the spec to a route or journey the change reaches.
//!
//! Neither proves that the spec meets the change: a visit can stop at sign-in, or never show the changed part. A spec
//! that imports the change is **confirmed**, and stays with the other tests. A spec whose visits are all skipped
//! (`test.skip`, see `skips`) is listed apart and left out of the command: a default run is not known to take them.

mod address;
mod read;
mod run;
mod site;
mod skips;

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use waterline_core::{TYPE_ONLY, file_platforms, label_has, mask_of_name};

use crate::config::{Config, is_test_file};
use crate::report::Report;
use crate::routes::{self, most_specific};
use crate::test_reach::Run;

pub use read::app_path;
pub use run::commands;
use address::Address;
use skips::{Skip, skipped};

/// One `[[playwright]]` table: a spec and what it walks.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    /// The spec file, from the repo root.
    pub spec: String,
    /// Screens it visits, by URL as `--review` prints it: `/post/[id]`.
    #[serde(default)]
    pub routes: Vec<String>,
    /// Journeys it walks, by name or `persona/name`, from `waterline.journeys.json`.
    #[serde(default)]
    pub journeys: Vec<String>,
}

pub fn from_file(list: Option<Vec<Mapping>>) -> Result<Vec<Mapping>> {
    let mut out: Vec<Mapping> = Vec::new();
    for mut m in list.unwrap_or_default() {
        m.spec = m.spec.trim().trim_start_matches("./").to_string();
        if m.spec.is_empty() {
            bail!("playwright: every entry needs a spec");
        }
        if out.iter().any(|o| o.spec == m.spec) {
            bail!("playwright: two entries for {}", m.spec);
        }
        if m.routes.is_empty() && m.journeys.is_empty() {
            bail!("playwright {}: list what it visits in routes (screen URLs) or journeys (journey names)", m.spec);
        }
        out.push(m);
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Coverage {
    Configured,
    Inferred,
}

impl Coverage {
    fn word(self) -> &'static str {
        match self {
            Coverage::Configured => "configured",
            Coverage::Inferred => "inferred",
        }
    }
}

/// A `goto` of an affected screen, its URL written in place, or a check that the spec is on it.
pub struct Visit {
    /// Not a `goto`: the spec comes there by a click or a redirect, and checks the address.
    pub checked: bool,
    pub line: u32,
    /// As the spec writes it.
    pub url: String,
    pub screens: Vec<u32>,
    pub skips: Vec<Skip>,
}

pub struct Suggestion {
    pub file: String,
    pub coverage: Coverage,
    pub visits: Vec<Visit>,
    /// Affected routes the config maps it to, as written.
    pub routes: Vec<String>,
    /// Affected journeys the config maps it to, with the first step the change reaches.
    pub journeys: Vec<(String, String)>,
    /// What can skip the whole file.
    skips: Vec<Skip>,
    /// Hops from the nearest affected screen to the change, to list the nearest first.
    distance: usize,
}

impl Suggestion {
    /// None of what makes it a suggestion can be counted on in a default run.
    fn skipped(&self) -> bool {
        let mapped = !(self.routes.is_empty() && self.journeys.is_empty());
        skipped(&self.skips) || (!mapped && self.visits.iter().all(|v| skipped(&v.skips)))
    }

    /// The skips on the file and on its visits, by line.
    fn all_skips(&self) -> Vec<&Skip> {
        self.skips.iter().chain(self.visits.iter().flat_map(|v| &v.skips)).collect::<BTreeSet<_>>().into_iter().collect()
    }
}

/// An address check that does not say which screen the spec is on.
pub struct Unclear {
    pub file: String,
    pub line: u32,
    /// As the spec writes it.
    pub url: String,
    /// The screens it fits, an affected one among them. None when it can't be read.
    pub fits: Vec<u32>,
}

/// Something a `[[playwright]]` entry names that is not there.
pub struct Unresolved {
    pub spec: String,
    /// `spec`, `route` or `journey`.
    pub kind: &'static str,
    pub name: String,
    pub why: String,
}

#[derive(Default)]
pub struct Suggestions {
    pub list: Vec<Suggestion>,
    /// Those a `test.skip` or `test.fixme` leaves out: no cover in a default run, and not in `run`.
    pub skipped: Vec<Suggestion>,
    /// Affected screens that a spec which is not skipped opens or is mapped to, the confirmed specs too.
    pub opened: HashSet<u32>,
    pub unclear: Vec<Unclear>,
    pub unresolved: Vec<Unresolved>,
    pub run: Vec<Run>,
}

/// The screens that draw the change on any of `platforms`, with the hops from each to it.
pub fn affected(rep: &Report, starts: &[u32], platforms: &[&str]) -> HashMap<u32, usize> {
    let hit = rep.engine.impact(starts);
    let on = |label: Option<&str>| platforms.iter().any(|p| label_has(label, p));
    let mut out: HashMap<u32, usize> = HashMap::default();
    let mut add = |s: u32, hops: usize| {
        out.entry(s).and_modify(|d| *d = hops.min(*d)).or_insert(hops);
    };
    for h in hit.draws.iter().filter(|h| on(h.platform.as_deref())) {
        add(h.screen, h.chain.len());
    }
    for l in hit.layouts.iter().filter(|l| l.tier == waterline_core::Tier::Draws && on(l.platform.as_deref())) {
        for &s in &rep.built.graph.layouts[l.layout as usize].wraps {
            add(s, l.chain.len() + 1);
        }
    }
    out
}

/// The declarations that reach the change at runtime in a browser, not through shared state.
fn near(rep: &Report, starts: &[u32]) -> HashSet<u32> {
    let g = &rep.built.graph;
    let web = mask_of_name("web");
    let plats = file_platforms(&g.files);
    let runs = |n: u32| plats[g.node_file[n as usize] as usize] & web != 0;
    let mut rev: Vec<Vec<u32>> = vec![Vec::new(); g.node_file.len()];
    for from in 0..g.node_file.len() as u32 {
        for (to, flags) in rep.engine.deps(from) {
            if flags & TYPE_ONLY == 0 {
                rev[to as usize].push(from);
            }
        }
    }
    let mut seen: HashSet<u32> = starts.iter().copied().filter(|&n| runs(n)).collect();
    let mut stack: Vec<u32> = seen.iter().copied().collect();
    let from: HashSet<u32> = seen.clone();
    while let Some(n) = stack.pop() {
        if rep.engine.is_hub(n) && !from.contains(&n) {
            continue;
        }
        for &p in &rev[n as usize] {
            if runs(p) && seen.insert(p) {
                stack.push(p);
            }
        }
    }
    seen
}

/// The screens a literal path opens, as the app's router picks them.
pub fn opened(rep: &Report, adapter: &dyn routes::Adapter, path: &str) -> Vec<u32> {
    let g = &rep.built.graph;
    let all: Vec<u32> = (0..g.screens.len() as u32)
        .filter(|&s| adapter.opens(path, &g.screens[s as usize].url))
        .collect();
    most_specific(path, all, |s| g.screens[s as usize].url.as_str())
}

/// `confirmed`: test files that already count as running the change.
pub fn find(rep: &Report, starts: &[u32], confirmed: &HashSet<String>) -> Suggestions {
    let g = &rep.built.graph;
    let maps = &rep.cfg.playwright;
    let screens = affected(rep, starts, &["web"]);
    let mut found: BTreeMap<String, Suggestion> = BTreeMap::new();
    let mut unresolved = Vec::new();
    let mut reached: HashSet<u32> = HashSet::default();
    let mut unclear = Vec::new();
    let blank = |file: &str, coverage| Suggestion { file: file.to_string(), coverage, visits: vec![], routes: vec![], journeys: vec![], skips: vec![], distance: usize::MAX };

    let journeys = maps.iter().any(|m| !m.journeys.is_empty()).then(|| (crate::refresh::journey_steps(rep), near(rep, starts)));
    for m in maps {
        let mut miss = |kind, name: &str, why: String| unresolved.push(Unresolved { spec: m.spec.clone(), kind, name: name.to_string(), why });
        let exists = rep.cfg.root.join(&m.spec).is_file();
        if !exists {
            miss("spec", &m.spec, "not a file".into());
        }
        let mut s = blank(&m.spec, Coverage::Configured);
        let mut walks: Vec<u32> = Vec::new();
        for r in &m.routes {
            let named: Vec<u32> = (0..g.screens.len() as u32).filter(|&i| g.screens[i as usize].url == *r || g.screens[i as usize].id == *r).collect();
            if named.is_empty() {
                miss("route", r, "not a screen".into());
            }
            if let Some(d) = named.iter().filter_map(|i| screens.get(i)).min() {
                s.distance = s.distance.min(*d);
                s.routes.push(r.clone());
            }
            walks.extend(named);
        }
        for j in &m.journeys {
            let (all, near) = journeys.as_ref().unwrap();
            match all.as_ref().map_err(Clone::clone).and_then(|all| crate::refresh::named(all, j)) {
                Err(why) => miss("journey", j, why),
                Ok(steps) => {
                    let urls: HashSet<&str> = steps.iter().filter_map(|(id, _)| id.strip_prefix("screen:")).collect();
                    walks.extend((0..g.screens.len() as u32).filter(|&i| urls.contains(g.screens[i as usize].url.as_str())));
                    if let Some((id, _)) = steps.iter().find(|(_, nodes)| nodes.iter().any(|n| near.contains(n))) {
                        s.journeys.push((j.clone(), id.clone()));
                    }
                }
            }
        }
        if !exists || (s.routes.is_empty() && s.journeys.is_empty()) {
            continue;
        }
        s.skips = std::fs::read_to_string(rep.cfg.root.join(&m.spec)).map(|t| read::spec(&m.spec, &t, None).skips).unwrap_or_default();
        if !skipped(&s.skips) {
            reached.extend(walks.into_iter().filter(|i| screens.contains_key(i)));
        }
        if !confirmed.contains(&m.spec) {
            found.insert(m.spec.clone(), s);
        }
    }

    if !screens.is_empty()
        && let Ok(adapter) = routes::adapter(rep.cfg)
    {
        let mut files: Vec<String> = rep.built.tests.iter().map(|&t| rep.file(t).to_string()).filter(|f| is_test_file(f)).collect();
        files.extend(read::discover(rep.cfg));
        files.sort();
        files.dedup();
        let texts: Vec<(String, String)> = files
            .into_par_iter()
            .filter_map(|f| {
                let text = std::fs::read_to_string(rep.cfg.root.join(&f)).ok()?;
                if !["goto", "toHaveURL", "waitForURL"].iter().any(|w| text.contains(w)) {
                    return None;
                }
                Some((f, text))
            })
            .collect();
        let dir = |f: &str| Path::new(f).parent().unwrap_or(Path::new("")).to_path_buf();
        let mut apps: HashMap<PathBuf, Option<site::App>> = HashMap::default();
        for (f, _) in &texts {
            apps.entry(dir(f)).or_insert_with_key(|d| read::app_of(&rep.cfg.root, d));
        }
        let visits: Vec<(String, read::Spec)> = texts
            .into_par_iter()
            .filter_map(|(f, text)| {
                let s = read::spec(&f, &text, apps[&dir(&f)].as_ref());
                (!s.gotos.is_empty() || !s.checks.is_empty()).then_some((f, s))
            })
            .collect();
        let all: Vec<Vec<&str>> = g.screens.iter().map(|s| routes::segments(&s.url)).collect();
        let mut known: HashMap<Address, Vec<u32>> = HashMap::default();
        let mut specs = read::Specs::new(rep.cfg);
        for (file, spec) in visits {
            let mut gotos = spec.gotos;
            // Of several visits to one path, the first that runs.
            gotos.sort_by_key(|g| skipped(&g.skips));
            let mut seen = HashSet::default();
            let mut visits: Vec<Visit> = gotos
                .into_iter()
                .filter_map(|read::Goto { line, url, opens, skips }| {
                    let path = read::app_path(&opens)?;
                    if !seen.insert(path.to_string()) {
                        return None;
                    }
                    let hit: Vec<u32> = opened(rep, adapter.as_ref(), path).into_iter().filter(|s| screens.contains_key(s)).collect();
                    (!hit.is_empty()).then_some(Visit { line, url, screens: hit, skips, checked: false })
                })
                .collect();
            let mut vague = Vec::new();
            let mut checks = spec.checks;
            checks.sort_by_key(|c| skipped(&c.skips));
            for read::Check { line, url, address, skips } in checks {
                let unread = address == Address::Unread;
                // Many specs check the same few pages.
                let fits = known.entry(address).or_insert_with_key(|a| match a {
                    Address::Path(p) => read::app_path(p).map_or(Vec::new(), |p| opened(rep, adapter.as_ref(), p)),
                    Address::Pattern(p) => p.fits(&all).into_iter().map(|i| i as u32).collect(),
                    Address::Unread => Vec::new(),
                });
                let hit: Vec<u32> = fits.iter().copied().filter(|s| screens.contains_key(s)).collect();
                if hit.is_empty() && !unread {
                    continue;
                }
                let one = fits.first().is_some_and(|&a| fits.iter().all(|&b| all[a as usize] == all[b as usize]));
                if !one {
                    if !skipped(&skips) {
                        vague.push(Unclear { file: file.clone(), line, url, fits: fits.clone() });
                    }
                // A visit that is known already, and runs if this does.
                } else if !visits.iter().any(|v| (skipped(&skips) || !skipped(&v.skips)) && hit.iter().all(|s| v.screens.contains(s))) {
                    visits.push(Visit { line, url, screens: hit, skips, checked: true });
                }
            }
            // The config says where this one goes.
            if !maps.iter().any(|m| m.spec == file) && !vague.is_empty() && specs.is_spec(&file) {
                vague.sort_by_key(|u| u.line);
                unclear.extend(vague);
            }
            visits.sort_by_key(|v| v.line);
            let Some(d) = visits.iter().flat_map(|v| &v.screens).map(|s| screens[s]).min() else { continue };
            if !specs.is_spec(&file) {
                continue;
            }
            reached.extend(visits.iter().filter(|v| !skipped(&v.skips)).flat_map(|v| &v.screens));
            // It is with the other tests already.
            if confirmed.contains(&file) {
                continue;
            }
            let s = found.entry(file.clone()).or_insert_with(|| blank(&file, Coverage::Inferred));
            s.distance = s.distance.min(d);
            s.visits = visits;
            s.skips = spec.skips;
        }
    }
    let mut list: Vec<Suggestion> = found.into_values().collect();
    list.sort_by(|a, b| (a.coverage, a.distance, &a.file).cmp(&(b.coverage, b.distance, &b.file)));
    let (skipped, list): (Vec<_>, Vec<_>) = list.into_iter().partition(Suggestion::skipped);
    let run = commands(rep.cfg, &list.iter().map(|s| s.file.clone()).collect::<Vec<_>>());
    Suggestions { list, skipped, opened: reached, unclear, unresolved, run }
}

/// Test files in two: those Playwright runs, and the rest.
pub fn split(cfg: &Config, files: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut specs = read::Specs::new(cfg);
    files.into_iter().partition(|f| specs.is_spec(f))
}

impl Suggestions {
    /// Why each spec is suggested, in one line.
    fn why(s: &Suggestion, all: bool) -> String {
        let mut out: Vec<String> = s.routes.iter().map(|r| format!("mapped to {r}")).collect();
        out.extend(s.journeys.iter().map(|(j, step)| format!("mapped to journey {j}, step {step}")));
        // In a spec that runs, a visit that does not says so.
        let runs = !s.skipped();
        out.extend(s.visits.iter().map(|v| {
            let skips = if runs { v.skips.iter().map(|s| format!(", {}", s.text())).collect() } else { String::new() };
            let how = if v.checked { "checks the address" } else { "opens" };
            format!("{how} {} at line {}{skips}", v.url, v.line)
        }));
        let limit = if all { usize::MAX } else { 3 };
        let more = out.len().saturating_sub(limit);
        out.truncate(limit);
        if more > 0 {
            out.push(format!("+{more} more"));
        }
        out.join("; ")
    }

    /// Nothing when there is nothing to suggest. `indent`: the section's own indentation.
    pub fn text(&self, rep: &Report, all: bool, indent: &str, limit: usize) {
        if !self.list.is_empty() {
            let n = self.list.len();
            println!("{indent}{} {n} existing {} may visit it, not confirmed", rep.b("Playwright:"), if n == 1 { "spec" } else { "specs" });
            let limit = if all { usize::MAX } else { limit };
            for s in self.list.iter().take(limit) {
                println!("{indent}  {}  {}", s.file, rep.d(&format!("{}: {}", s.coverage.word(), Self::why(s, all))));
            }
            if n > limit {
                println!("{indent}  {}", rep.d(&format!("+{} more (--all lists them)", n - limit)));
            }
            println!("{indent}  {}", rep.d("a visit can stop at sign-in, or never show the changed part"));
            for r in &self.run {
                println!("{indent}  {} {}", rep.d("run:"), r.command);
            }
        }
        if !self.skipped.is_empty() {
            let n = self.skipped.len();
            println!("{indent}{} {n} {} it, no cover in a default run", rep.b("Playwright, skipped:"), if n == 1 { "spec that may visit" } else { "specs that may visit" });
            let limit = if all { usize::MAX } else { limit };
            for s in self.skipped.iter().take(limit) {
                let skips: Vec<String> = s.all_skips().into_iter().take(limit.min(3)).map(Skip::text).collect();
                println!("{indent}  {}  {}", s.file, rep.d(&format!("{}; {}: {}", skips.join("; "), s.coverage.word(), Self::why(s, all))));
            }
            if n > limit {
                println!("{indent}  {}", rep.d(&format!("+{} more (--all lists them)", n - limit)));
            }
        }
        for u in &self.unresolved {
            println!("{indent}{}", rep.d(&format!("[[playwright]] {}: {} {} is {}; fix it in waterline.toml", u.spec, u.kind, u.name, u.why)));
        }
    }

    pub fn json(&self, rep: &Report) -> Value {
        let skip = |s: &Skip| json!({ "line": s.line, "when": s.when, "reason": s.reason, "covers": s.covers, "sometimes": s.sometimes });
        let spec = |s: &Suggestion| json!({
                "file": s.file,
                "coverage": s.coverage.word(),
                "visits": s.visits.iter().map(|v| json!({
                    "line": v.line,
                    "url": v.url,
                    "by": if v.checked { "address" } else { "goto" },
                    "screens": v.screens.iter().map(|&i| rep.built.graph.screens[i as usize].url.as_str()).collect::<Vec<_>>(),
                    "skipped": skipped(&v.skips),
                })).collect::<Vec<_>>(),
                "routes": s.routes,
                "journeys": s.journeys.iter().map(|(j, step)| json!({ "journey": j, "step": step })).collect::<Vec<_>>(),
                "skips": s.all_skips().into_iter().map(skip).collect::<Vec<_>>(),
        });
        json!({
            "suggested": self.list.iter().map(spec).collect::<Vec<_>>(),
            "skipped": self.skipped.iter().map(spec).collect::<Vec<_>>(),
            "run": self.run.iter().map(|r| json!({ "dir": r.dir, "runner": r.runner, "command": r.command, "files": r.files })).collect::<Vec<_>>(),
            "unresolved": self.unresolved.iter().map(|u| json!({ "spec": u.spec, "kind": u.kind, "name": u.name, "reason": u.why })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mappings_need_a_spec_and_something_it_visits() {
        let m = |spec: &str, routes: &[&str]| Mapping { spec: spec.into(), routes: routes.iter().map(|r| r.to_string()).collect(), journeys: vec![] };
        assert!(from_file(None).unwrap().is_empty());
        assert!(from_file(Some(vec![m(" ", &["/a"])])).is_err());
        assert!(from_file(Some(vec![m("a.spec.ts", &[])])).is_err());
        assert!(from_file(Some(vec![m("a.spec.ts", &["/a"]), m("./a.spec.ts", &["/b"])])).is_err());
        assert_eq!(from_file(Some(vec![m("./a.spec.ts", &["/a"])])).unwrap()[0].spec, "a.spec.ts");
    }
}
