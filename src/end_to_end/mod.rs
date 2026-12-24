//! `--test-plan`, end to end beside Playwright: the Maestro flows that open a screen the change reaches, the rows of a
//! written list of manual checks that name one, and the reached screens that nothing opens.
//!
//! As with a Playwright spec, a flow is **inferred**: it opens the screen's link, which does not prove that it meets the
//! change. Nothing is run.

mod maestro;
mod manual;

use std::collections::BTreeMap;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::playwright;
use crate::report::Report;
use crate::routes::{self, Adapter};

/// `[tests]` in `waterline.toml`.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// Directories of Maestro flows, in place of `.maestro` at the root and in the app.
    pub maestro: Option<Vec<String>>,
    /// Text files (TSV, CSV, a Markdown table) of manual checks, one per line.
    #[serde(default)]
    pub manual: Vec<String>,
    /// Packages whose use only a device can show, and what they do (see `test_plan::device`). `""`: not this one.
    #[serde(default)]
    pub device: BTreeMap<String, String>,
}

impl Rules {
    pub fn check(mut self) -> Result<Rules> {
        for (key, list) in [("maestro", self.maestro.as_mut()), ("manual", Some(&mut self.manual))] {
            for p in list.into_iter().flatten() {
                *p = p.trim().trim_start_matches("./").trim_end_matches('/').to_string();
                if p.is_empty() || p.starts_with('/') || p.split('/').any(|s| s == "..") {
                    bail!("tests.{key}: write paths from the repo root");
                }
            }
        }
        Ok(self)
    }
}

/// A link a flow opens.
pub struct Visit {
    /// In the flow itself: the `openLink`, or the `runFlow` that leads to it.
    pub line: u32,
    /// As written, with the variables the flow sets filled in.
    pub url: String,
    /// The flow that holds the `openLink`, when it is another one.
    pub via: Option<String>,
    /// It is in a `runFlow` with a `when`.
    pub conditional: bool,
    pub screens: Vec<u32>,
}

pub struct Flow {
    pub file: String,
    pub visits: Vec<Visit>,
    distance: usize,
}

/// A manual check that names an affected screen.
pub struct Row {
    pub file: String,
    pub line: u32,
    pub text: String,
    pub screens: Vec<u32>,
}

pub struct EndToEnd {
    pub flows: Vec<Flow>,
    pub rows: Vec<Row>,
    /// What `[tests]` names that is not there.
    pub missing: Vec<String>,
    /// Reached screens that no spec, flow or row was found to open.
    pub unopened: Vec<u32>,
    /// Address checks of Playwright specs that may be on one of those, as file, line, the check and the screens it fits.
    pub unclear: Vec<(String, u32, String, Vec<u32>)>,
}

/// The app path of a link: `shop:///s7` and `shop://s7` open `/s7`. None for a web address elsewhere, or for the scheme
/// of another app when the app's own are known.
fn app_path(url: &str, schemes: &[String]) -> Option<String> {
    let (scheme, rest) = match url.split_once("://") {
        None | Some(("http" | "https", _)) => return playwright::app_path(url).map(String::from),
        Some(x) => x,
    };
    if scheme.is_empty() || !scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)) {
        return None;
    }
    // Expo Go and a development build: `exp://127.0.0.1:8081/--/s7`.
    let rest = match rest.split_once("/--/") {
        Some((_, path)) if scheme.starts_with("exp") => path,
        _ if schemes.is_empty() || schemes.iter().any(|s| s == scheme) => rest,
        _ => return None,
    };
    let path = rest.split(['?', '#']).next().unwrap_or("");
    Some(format!("/{}", path.trim_start_matches('/')))
}

/// The screens each path opens, looked up once: many rows and flows name the same ones.
struct Router<'a> {
    rep: &'a Report<'a>,
    adapter: Box<dyn Adapter>,
    known: HashMap<String, Vec<u32>>,
}

impl Router<'_> {
    fn opened(&mut self, path: &str) -> &[u32] {
        if !self.known.contains_key(path) {
            let screens = playwright::opened(self.rep, self.adapter.as_ref(), path);
            self.known.insert(path.to_string(), screens);
        }
        &self.known[path]
    }
}

/// `screens`: those the change reaches. `suggested`: the Playwright specs, which open some of them.
pub fn find(rep: &Report, starts: &[u32], screens: &[u32], suggested: &playwright::Suggestions) -> EndToEnd {
    let rules = &rep.cfg.end_to_end;
    let mut out = EndToEnd { flows: Vec::new(), rows: Vec::new(), missing: Vec::new(), unopened: Vec::new(), unclear: Vec::new() };
    let there = |p: &&String| rep.cfg.root.join(p).exists();
    out.missing.extend(rules.maestro.iter().flatten().chain(&rules.manual).filter(|p| !there(p)).cloned());
    let Ok(adapter) = routes::adapter(rep.cfg) else { return out };
    if screens.is_empty() {
        return out;
    }
    let mut router = Router { rep, adapter, known: HashMap::default() };
    let schemes = crate::scenarios::maestro::schemes(rep.cfg);
    let on_phone = playwright::affected(rep, starts, &["ios", "android"]);
    out.flows = flows(&mut router, &schemes, &on_phone);
    let reached: HashSet<u32> = screens.iter().copied().collect();
    for file in &rules.manual {
        let Ok(text) = std::fs::read_to_string(rep.cfg.root.join(file)) else { continue };
        for r in manual::rows(&text) {
            let paths = r.paths.iter().filter_map(|p| app_path(p, &schemes));
            let mut hit: Vec<u32> = paths.flat_map(|p| router.opened(&p).to_vec()).filter(|s| reached.contains(s)).collect();
            hit.sort_unstable();
            hit.dedup();
            if !hit.is_empty() {
                out.rows.push(Row { file: file.clone(), line: r.line, text: r.text, screens: hit });
            }
        }
    }
    let opened: HashSet<u32> = out.flows.iter().flat_map(|f| &f.visits).flat_map(|v| &v.screens).chain(out.rows.iter().flat_map(|r| &r.screens)).copied().collect();
    out.unopened = screens.iter().copied().filter(|s| !opened.contains(s) && !suggested.opened.contains(s)).collect();
    let may = |fits: &[u32]| if fits.is_empty() { !out.unopened.is_empty() } else { fits.iter().any(|s| out.unopened.contains(s)) };
    out.unclear = suggested.unclear.iter().filter(|u| may(&u.fits)).map(|u| (u.file.clone(), u.line, u.url.clone(), u.fits.clone())).collect();
    out
}

fn flows(router: &mut Router, schemes: &[String], affected: &HashMap<u32, usize>) -> Vec<Flow> {
    let mut out: Vec<Flow> = Vec::new();
    if affected.is_empty() {
        return out;
    }
    for (file, links) in maestro::read(router.rep.cfg) {
        let mut seen = HashSet::default();
        let mut visits = Vec::new();
        for l in links {
            let Some(path) = app_path(&l.path, schemes) else { continue };
            let screens: Vec<u32> = router.opened(&path).iter().copied().filter(|s| affected.contains_key(s)).collect();
            if !screens.is_empty() && seen.insert(path) {
                visits.push(Visit { line: l.line, url: l.url, via: l.via, conditional: l.conditional, screens });
            }
        }
        if let Some(distance) = visits.iter().flat_map(|v| &v.screens).map(|s| affected[s]).min() {
            out.push(Flow { file, visits, distance });
        }
    }
    out.sort_by(|a, b| (a.distance, &a.file).cmp(&(b.distance, &b.file)));
    out
}

fn urls(rep: &Report, screens: &[u32]) -> Vec<String> {
    screens.iter().map(|&s| rep.built.graph.screens[s as usize].url.clone()).collect()
}

/// The first `limit`, and how many more there are.
fn first(list: &[String], limit: usize) -> String {
    let more = list.len().saturating_sub(limit);
    let shown = list[..list.len() - more].join(", ");
    if more > 0 { format!("{shown}, +{more} more") } else { shown }
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

impl EndToEnd {
    /// `reached`: how many screens the change reaches.
    pub fn text(&self, rep: &Report, all: bool, reached: usize) {
        let limit = |n: usize| if all { usize::MAX } else { n };
        let more = |total: usize, shown: usize| {
            if total > shown {
                println!("    {}", rep.d(&format!("+{} more (--all lists them)", total - shown)));
            }
        };
        if !self.flows.is_empty() {
            println!("  {} {} may visit it, not confirmed", rep.b("Maestro:"), plural(self.flows.len(), "existing flow"));
            for f in self.flows.iter().take(limit(5)) {
                let mut why: Vec<String> = f.visits.iter().take(limit(3)).map(|v| {
                    let via = v.via.as_ref().map_or(String::new(), |f| format!(" through {f}"));
                    format!("opens {} at line {}{via}{}", v.url, v.line, if v.conditional { ", under a condition" } else { "" })
                }).collect();
                if f.visits.len() > limit(3) {
                    why.push(format!("+{} more", f.visits.len() - 3));
                }
                println!("    {}  {}", f.file, rep.d(&format!("inferred: {}", why.join("; "))));
            }
            more(self.flows.len(), limit(5));
        }
        if !self.rows.is_empty() {
            println!("  {} {} a screen it reaches", rep.b("Manual checks:"), if self.rows.len() == 1 { "1 row names".to_string() } else { format!("{} rows name", self.rows.len()) });
            for r in self.rows.iter().take(limit(8)) {
                println!("    {}  {}", rep.d(&format!("{}:{}", r.file, r.line)), r.text);
            }
            more(self.rows.len(), limit(8));
        }
        if !self.unopened.is_empty() {
            let list = urls(rep, &self.unopened);
            let shown = first(&list, limit(20));
            let head = format!("No spec, flow or manual check found that opens {} of {}", list.len(), plural(reached, "screen"));
            println!("  {}: {shown}", rep.b(&head));
            let (unread, fit): (Vec<_>, Vec<_>) = self.unclear.iter().partition(|u| u.3.is_empty());
            for (file, line, url, fits) in fit.iter().take(limit(3)) {
                println!("    {}", rep.d(&format!("a click may: {file}:{line} checks the address {url}, which fits {}", first(&urls(rep, fits), limit(4)))));
            }
            if fit.len() > limit(3) {
                println!("    {}", rep.d(&format!("+{} more (--all lists them)", fit.len() - 3)));
            }
            if !unread.is_empty() {
                let at: Vec<String> = unread.iter().map(|(file, line, ..)| format!("{file}:{line}")).collect();
                println!("    {}", rep.d(&format!("{} could not be read: {}", plural(at.len(), "address check"), first(&at, limit(3)))));
            }
        }
        for m in &self.missing {
            println!("  {}", rep.d(&format!("[tests] {m} is not there; fix it in waterline.toml")));
        }
    }

    pub fn json(&self, rep: &Report) -> Value {
        json!({
            "maestro": self.flows.iter().map(|f| json!({
                "file": f.file,
                "coverage": "inferred",
                "visits": f.visits.iter().map(|v| json!({
                    "line": v.line,
                    "url": v.url,
                    "via": v.via,
                    "conditional": v.conditional,
                    "screens": urls(rep, &v.screens),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "manual": self.rows.iter().map(|r| json!({ "file": r.file, "line": r.line, "text": r.text, "screens": urls(rep, &r.screens) })).collect::<Vec<_>>(),
            "unopened": urls(rep, &self.unopened),
            "unclear": self.unclear.iter().map(|(file, line, url, fits)| json!({ "file": file, "line": line, "url": url, "fits": urls(rep, fits) })).collect::<Vec<_>>(),
            "missing": self.missing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_of_the_app() {
        let own = ["shop".to_string()];
        let path = |u: &str| app_path(u, &own);
        assert_eq!(path("shop:///s7?a=1"), Some("/s7".into()));
        assert_eq!(path("shop://post/7"), Some("/post/7".into()));
        assert_eq!(path("shop://"), Some("/".into()));
        assert_eq!(path("exp://127.0.0.1:8081/--/s7"), Some("/s7".into()));
        assert_eq!(path("/s7"), Some("/s7".into()));
        assert_eq!(path("other://s7"), None);
        assert_eq!(path("https://example.com/s7"), None);
        assert_eq!(path("~://s7"), None);
        assert_eq!(app_path("other://s7", &[]), Some("/s7".into()));
    }

    #[test]
    fn paths_stay_in_the_repo() {
        let r = |p: &str| Rules { maestro: Some(vec![p.into()]), ..Default::default() }.check();
        assert_eq!(r("./e2e/phone/").unwrap().maestro.unwrap(), ["e2e/phone"]);
        assert!(r("../x").is_err() && r("/x").is_err() && r(" ").is_err());
    }
}
