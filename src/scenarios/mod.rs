//! `--scenarios`: how to check a change, as a short list of concrete visits. Each names a screen, a window width or
//! device, a language, a user role, an app state and the values to type, and says from which line it knows. Planned from
//! the graph `--review` builds; nothing is started and no file is written.
//!
//! The list stays short: one visit per layout, at the narrowest window that shows it, since that is where a layout
//! breaks first, with the longest language and extreme values at once. More roles and states add one visit each, and so
//! do changes whose tests are not known to hold at once: every visit in the list can be made.

pub mod config;
mod facts;
pub mod maestro;
pub mod playwright;
mod together;
mod widths;

use std::cell::RefCell;
use std::collections::BTreeSet;
use rustc_hash::FxHashMap as HashMap;

use anyhow::{Result, bail};
use serde_json::{Value, json};
use waterline_core::{ALL, mask_of_name};

use crate::report::{BUILD, Changed, Report, SCHEMA, Skipped, VERSION};
use crate::translations::{Copy, DIRS, language};
use facts::{Facts, Field, Read, Switch};
use together::Group;
use widths::At;

/// The narrowest phone still in use, and the height of the windows opened.
const NARROWEST: u32 = 320;
/// Layouts checked per screen: past this, the switches farthest from the change are left out (and counted).
const LAYOUTS: usize = 5;
/// A switch from this width on is one a tablet shows.
const TABLET: std::ops::RangeInclusive<u32> = 481..=1024;
/// The window widths of a phone held upright, and of a tablet either way.
const PHONES: std::ops::RangeInclusive<u32> = 320..=480;
const TABLETS: std::ops::RangeInclusive<u32> = 600..=1366;

/// One screen that `--review` picked, or that `--on` names.
pub struct Open {
    pub screen: u32,
    pub platforms: Vec<&'static str>,
    /// The ids of the changes it shows.
    pub covers: Vec<String>,
    /// The changed declarations behind each of them, and its chain from the screen.
    pub changes: Vec<Vec<u32>>,
    pub chains: Vec<Vec<u32>>,
    /// For changed dictionaries (see `translations`): the changed keys it shows, as lines and as JSON, and the ids whose
    /// file it only loads.
    pub copy_text: Vec<String>,
    pub copy: Value,
    pub file_only: Vec<String>,
    /// The declarations with those calls, and the languages of the changed dictionaries.
    pub callers: Vec<u32>,
    pub languages: Vec<String>,
}

/// A test on the way from the screen to the change that must hold (or not) for the change to draw.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Need {
    pub test: String,
    pub holds: bool,
    pub file: String,
    pub line: u32,
    /// The declaration that holds the test.
    pub site: u32,
    /// The build flags the test reads through a constant, which its text does not show.
    pub flags: Vec<Flag>,
}

/// A constant set from the build's environment: `const showBadge = process.env.EXPO_PUBLIC_BADGE === '1'`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Flag {
    pub name: String,
    /// What it is set to, as written.
    pub value: String,
    pub line: u32,
}

impl Need {
    /// `when showBadge`, `unless loading`.
    pub fn text(&self) -> String {
        format!("{} {}", if self.holds { "when" } else { "unless" }, self.test)
    }

    pub fn json(&self) -> Value {
        json!({
            "test": self.test, "holds": self.holds, "file": self.file, "line": self.line,
            "flags": self.flags.iter().map(|f| json!({ "name": f.name, "value": f.value, "line": f.line })).collect::<Vec<_>>(),
        })
    }

    /// The lines that say what must hold, after `lead`: the test, then where each build flag in it comes from.
    pub fn lines(&self, rep: &Report, lead: &str) -> Vec<String> {
        let file = rep.short(&self.file);
        let mut out = vec![format!("{lead} {}  {}", self.text(), rep.d(&format!("{file}:{}", self.line)))];
        out.extend(self.flags.iter().map(|f| format!("  build flag: {} = {}  {}", f.name, f.value, rep.d(&format!("{file}:{}", f.line)))));
        out
    }
}

/// One declaration on the way to a change that draws the next behind tests. All tests of one way must hold.
#[derive(Debug, Clone)]
pub struct Step {
    pub ways: Vec<Vec<Need>>,
    /// The change draws through this step only.
    pub only: bool,
}

#[derive(Debug, Clone)]
pub enum Window {
    /// A browser window.
    Size(u32, u32),
    /// A phone or tablet, whatever its size.
    Device(&'static str),
}

pub struct Scenario {
    pub id: String,
    pub screen: u32,
    pub url: String,
    /// What to open: the screen's path, or its URL when it has no parameter.
    pub path: Option<String>,
    pub platforms: Vec<&'static str>,
    pub window: Window,
    pub locale: Option<String>,
    pub role: Option<String>,
    pub state: Option<String>,
    pub needs: Vec<Need>,
    pub fields: Vec<(Field, String)>,
    pub covers: Vec<String>,
    /// Ids of visits that show the rest in the same window: whether their tests can hold at once with these is not
    /// known, so they are apart.
    pub uncertain_with: Vec<String>,
    /// Changes in `covers` that draw here in a way that was not read: `needs` may lack one of their tests.
    pub uncertain_needs: Vec<String>,
    /// Why this visit is in the list.
    pub why: String,
    pub switch: Option<Switch>,
}

pub struct Plan {
    pub scenarios: Vec<Scenario>,
    /// States the changed code draws, to reach by hand or name in `[verify]`: per screen URL.
    pub states: Vec<(String, facts::State)>,
    /// Roles the source compares with, when `[verify]` lists none.
    pub roles: Vec<String>,
    /// Per screen URL: layout switches left out of the list.
    pub left_out: Vec<(String, usize)>,
    /// Per screen URL: platforms where the change never shows on it, so no visit is planned.
    pub never: Vec<(String, Vec<&'static str>)>,
    /// Per screen URL and platforms: the changed copy it shows, as lines and as JSON, and the files it only loads.
    pub copy: Vec<(String, Vec<&'static str>, Vec<String>, Value, Vec<String>)>,
    /// Changes that no visit shows, with the screen's URL and the tests on the way: they fail in every window planned, or
    /// exclude each other.
    pub unplanned: Vec<(String, String, Vec<Need>)>,
}

/// The app's languages, from locale files in the graph and the usual directories: (code, size), by code.
fn locales(rep: &Report) -> Vec<(String, u64)> {
    let mut found: BTreeSet<String> = rep.built.graph.files.iter().filter(|f| language(f).is_some()).cloned().collect();
    // Files nothing imports by name (`messages/${locale}.json`).
    let app = &rep.cfg.app;
    for base in ["", "src", "public", "app"] {
        for d in DIRS {
            let dir = [app.as_str(), base, d].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("/");
            for e in std::fs::read_dir(rep.cfg.root.join(&dir)).into_iter().flatten().flatten() {
                let p = format!("{dir}/{}", e.file_name().to_string_lossy());
                if language(&p).is_none() {
                    continue;
                }
                if e.path().is_dir() {
                    found.extend(std::fs::read_dir(e.path()).into_iter().flatten().flatten().map(|x| format!("{p}/{}", x.file_name().to_string_lossy())));
                } else {
                    found.insert(p);
                }
            }
        }
    }
    let mut out: std::collections::BTreeMap<String, u64> = Default::default();
    for f in &found {
        let size = std::fs::metadata(rep.cfg.root.join(f)).map(|m| m.len()).unwrap_or(0);
        *out.entry(language(f).unwrap()).or_default() += size;
    }
    // Size stands for length, so a script of two or three bytes a letter counts per letter.
    out.into_iter()
        .map(|(c, n)| {
            let per = match &c[..2] {
                "ja" | "zh" | "ko" | "hi" | "th" | "bn" | "ta" => 3,
                "ru" | "uk" | "bg" | "el" | "ar" | "he" | "fa" | "sr" => 2,
                _ => 1,
            };
            (c, n / per)
        })
        .collect()
}

/// What the app ships on: `[verify] platforms`, else what its dependencies say. All three when they say nothing.
fn ships(rep: &Report) -> Vec<&'static str> {
    let all = ["web", "ios", "android"];
    if let Some(p) = &rep.cfg.verify.platforms {
        return all.into_iter().filter(|a| p.iter().any(|p| p == a)).collect();
    }
    let deps = crate::config::package_json(&rep.cfg.root.join(&rep.cfg.app)).map(|p| crate::config::dependency_names(&p)).unwrap_or_default();
    let has = |n: &str| deps.iter().any(|d| d == n);
    let native = has("react-native") || has("expo");
    let web = has("react-dom") || has("react-native-web") || has("next");
    match (web, native) {
        (true, false) => vec!["web"],
        (false, true) => vec!["ios", "android"],
        _ => all.to_vec(),
    }
}

/// The value to type in a field: the one `[verify.values]` gives for a word in its name, else the longest it takes.
fn extreme(f: &Field, values: &std::collections::BTreeMap<String, String>) -> String {
    let name = f.name.as_deref().unwrap_or(&f.element).to_lowercase();
    if let Some((_, v)) = values.iter().find(|(k, _)| name.contains(&k.to_lowercase())) {
        return v.clone();
    }
    let n = f.max_length.unwrap_or(if f.numeric { 4 } else { 60 }).clamp(1, 200) as usize;
    if f.numeric { "9".repeat(n.min(6)) } else { "Wolfeschlegelsteinhausenbergerdorff ".chars().cycle().take(n).collect::<String>().trim_end().to_string() }
}

fn slug(parts: &[&str]) -> String {
    let mut out = String::new();
    for c in parts.join("-").chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// A URL with a parameter (`/post/:id`, `/post/[id]`, `/files/*`) is not one that opens.
fn opens(url: &str) -> bool {
    !url.contains([':', '[', '*', '$'])
}

/// The layouts to check: a start width each, the narrowest first, with the switch it begins at. Only widths that show
/// the change.
fn layouts(facts: &Facts, widths: Option<&[u32]>, platforms: &[&str], shows: &dyn Fn(u32) -> bool) -> (Vec<(u32, Option<Switch>)>, usize) {
    if let Some(w) = widths {
        let set: BTreeSet<u32> = w.iter().copied().chain([NARROWEST]).filter(|&w| shows(w)).collect();
        return (set.into_iter().map(|w| (w, None)).collect(), 0);
    }
    let mut near: Vec<&Switch> = facts
        .switches
        .iter()
        .filter(|s| s.at > NARROWEST && shows(s.at) && platforms.iter().any(|p| waterline_core::label_has(s.platform.as_deref(), p)))
        .collect();
    near.sort_by_key(|s| (s.at, s.distance));
    near.dedup_by_key(|s| s.at);
    near.sort_by_key(|s| (s.distance, s.at));
    let left_out = near.len().saturating_sub(LAYOUTS - 1);
    near.truncate(LAYOUTS - 1);
    near.sort_by_key(|s| s.at);
    let mut out: Vec<(u32, Option<Switch>)> = if shows(NARROWEST) { vec![(NARROWEST, None)] } else { Vec::new() };
    out.extend(near.into_iter().map(|s| (s.at, Some(s.clone()))));
    (out, left_out)
}

/// True when both lists take the same values in the same fields, in whichever files they are.
fn same_typing(a: &[Field], b: &[Field]) -> bool {
    let key = |f: &Field| (f.element.clone(), f.name.clone(), f.numeric, f.max_length);
    a.iter().map(key).eq(b.iter().map(key))
}

/// One window or device to open a screen in.
#[derive(Clone)]
struct Visit {
    window: Window,
    platforms: Vec<&'static str>,
    why: String,
    switch: Option<Switch>,
    /// The window widths it may have.
    at: Vec<u32>,
    /// Carries the extra roles and states.
    main: bool,
}

pub fn plan(rep: &Report, opens_: &[Open]) -> Plan {
    let v = &rep.cfg.verify;
    let found = if v.locales.is_some() { Vec::new() } else { locales(rep) };
    let codes: Vec<String> = v.locales.clone().unwrap_or_else(|| found.iter().map(|l| l.0.clone()).collect());
    let longest = v.longest_locale.clone().or_else(|| found.iter().max_by_key(|l| l.1).map(|l| l.0.clone())).or_else(|| codes.last().cloned());
    // Text that is not translated shows in the usual language, when that is known.
    let usual = v.locales.as_ref().and_then(|l| l.first().cloned()).or_else(|| codes.iter().find(|c| *c == "en" || c.starts_with("en-") || c.starts_with("en_")).cloned());
    let ships = ships(rep);
    let mut read = Read::default();
    let seen = crate::states::Seen::new(rep);
    let mut out = Plan { scenarios: Vec::new(), states: Vec::new(), roles: Vec::new(), left_out: Vec::new(), never: Vec::new(), copy: Vec::new(), unplanned: Vec::new() };
    for o in opens_ {
        let on: Vec<&'static str> = o.platforms.iter().copied().filter(|p| ships.contains(p)).collect();
        if on.is_empty() {
            continue;
        }
        let s = &rep.built.graph.screens[o.screen as usize];
        let rule = v.rule(&s.url);
        if !o.copy_text.is_empty() {
            out.copy.push((s.url.clone(), on.clone(), o.copy_text.clone(), o.copy.clone(), o.file_only.clone()));
        }
        let above: Vec<u32> = {
            let mut v: Vec<u32> = o.callers.clone();
            for c in &o.chains {
                for &n in &c[..c.len().saturating_sub(1)] {
                    if !v.contains(&n) {
                        v.push(n);
                    }
                }
            }
            v
        };
        let f = facts::find(rep, &mut read, &o.changes.concat(), &above, ALL);
        let steps: Vec<Vec<Step>> = o.chains.iter().map(|c| rep.steps(&seen, c)).collect();
        let trees = together::Trees::default();
        let known: RefCell<HashMap<(u32, u8), Vec<usize>>> = RefCell::default();
        // The changes that some of these window widths can show on one of the platforms.
        let shown = |at: &[u32], on: &[&str]| -> BTreeSet<usize> {
            let one = |width: u32, on: u8| {
                let at = At { rep, read: &read, trees: &trees, width: f64::from(width), on };
                known.borrow_mut().entry((width, on)).or_insert_with(|| (0..steps.len()).filter(|&i| !at.ways(&steps[i]).0.is_empty()).collect()).clone()
            };
            on.iter().flat_map(|p| at.iter().flat_map(move |&w| one(w, mask_of_name(p)))).collect()
        };
        // Between two switches nothing changes, so a range of widths is as good as its ends and the switches in it.
        let turns = |range: std::ops::RangeInclusive<u32>| -> Vec<u32> {
            let turns = f.switches.iter().flat_map(|s| [s.at.saturating_sub(1), s.at]).filter(|w| range.contains(w));
            turns.chain([*range.start(), *range.end()]).collect::<BTreeSet<_>>().into_iter().collect()
        };
        let across = |range: std::ops::RangeInclusive<u32>, on: &[&str]| shown(&turns(range), on);
        // Changed copy shows only in its own language.
        let locale = match o.languages.first() {
            Some(l) if !longest.as_ref().is_some_and(|l| o.languages.contains(l)) => Some(l.clone()),
            Some(_) => longest.clone(),
            None if f.translated => longest.clone(),
            None => usual.clone(),
        };
        let roles = rule.and_then(|r| r.roles.as_ref()).unwrap_or(&v.roles);
        let states = rule.map(|r| r.states.as_slice()).unwrap_or_default();
        let (bands, left_out) = layouts(&f, v.widths.as_deref(), &["web"], &|w| !shown(&[w], &["web"]).is_empty());
        let native: Vec<&'static str> = on.iter().copied().filter(|p| *p != "web" && (!across(PHONES, &[p]).is_empty() || !across(TABLETS, &[p]).is_empty())).collect();
        let never: Vec<&'static str> = on.iter().copied().filter(|p| if *p == "web" { bands.is_empty() } else { !native.contains(p) }).collect();
        if !never.is_empty() {
            out.never.push((s.url.clone(), never));
        }
        if left_out > 0 && on.contains(&"web") {
            out.left_out.push((s.url.clone(), left_out));
        }
        for r in &f.roles {
            if v.roles.is_empty() && !out.roles.contains(r) {
                out.roles.push(r.clone());
            }
        }
        // The layout whose switch is nearest the change carries the extra roles and states.
        let main = bands.iter().enumerate().min_by_key(|(_, b)| b.1.as_ref().map_or(u32::MAX, |s| s.distance)).map_or(0, |b| b.0);
        let mut visits: Vec<Visit> = Vec::new();
        if on.contains(&"web") {
            for (i, (w, sw)) in bands.iter().enumerate() {
                let why = match sw {
                    Some(_) => format!("the layout switches at {w} px"),
                    None if *w == NARROWEST => "the narrowest phone".to_string(),
                    None => format!("{w} px is in [verify] widths"),
                };
                let window = Window::Size(*w, if *w < 600 { 844 } else { 900 });
                visits.push(Visit { window, platforms: vec!["web"], why, switch: sw.clone(), at: vec![*w], main: i == main });
            }
        }
        if !native.is_empty() {
            let (native_bands, _) = layouts(&f, v.widths.as_deref(), &native, &|_| true);
            let phone = across(PHONES, &native);
            let mut tablet = native_bands
                .iter()
                .filter(|b| TABLET.contains(&b.0) && (b.1.is_some() || v.widths.is_some()))
                .map(|(w, sw)| (format!("a tablet: the layout switches at {w}"), sw.clone(), (*w).max(*TABLETS.start())..=*TABLETS.end()))
                .find(|t| !across(t.2.clone(), &native).is_empty());
            // No switch asks for a tablet, but only a tablet shows some of it.
            if tablet.is_none() && !across(TABLETS, &native).is_subset(&phone) {
                tablet = Some(("a tablet".to_string(), None, TABLETS));
            }
            if !phone.is_empty() {
                visits.push(Visit { window: Window::Device("phone"), platforms: native.clone(), why: "a phone".into(), switch: None, at: turns(PHONES), main: tablet.is_none() });
            }
            if let Some((why, switch, range)) = tablet {
                visits.push(Visit { window: Window::Device("tablet"), platforms: native.clone(), why, switch, at: turns(range), main: true });
            }
        }
        let path = rule.and_then(|r| r.path.clone()).or_else(|| opens(&s.url).then(|| s.url.clone()));
        // One window gives a visit per group of changes that can show at once. Each types in the fields of its changes, on
        // its own platform. iOS and Android share a visit unless their changes, tests or fields differ.
        let mut typed: Vec<(Visit, Group, Vec<Field>)> = Vec::new();
        for w in visits {
            let first = typed.len();
            for &p in &w.platforms {
                let on = mask_of_name(p);
                let at: Vec<At> = w.at.iter().map(|&width| At { rep, read: &read, trees: &trees, width: f64::from(width), on }).collect();
                let groups = together::groups(&at, &steps);
                let mut places = Vec::new();
                for g in &groups {
                    let changes: Vec<u32> = g.shows.iter().flat_map(|&i| o.changes[i].iter().copied()).collect();
                    let fields = facts::find(rep, &mut read, &changes, &above, on).fields;
                    let same = |(v, h, f): &(Visit, Group, Vec<Field>)| !v.platforms.contains(&p) && h.shows == g.shows && h.needs == g.needs && h.unread == g.unread && same_typing(f, &fields);
                    match typed[first..].iter().position(same) {
                        Some(k) => {
                            typed[first + k].0.platforms.push(p);
                            places.push(first + k);
                        }
                        None => {
                            places.push(typed.len());
                            typed.push((Visit { platforms: vec![p], ..w.clone() }, Group { maybe: Vec::new(), ..g.clone() }, fields));
                        }
                    }
                }
                for (g, &k) in groups.iter().zip(&places) {
                    for &m in &g.maybe {
                        if !typed[k].1.maybe.contains(&places[m]) {
                            typed[k].1.maybe.push(places[m]);
                        }
                    }
                }
            }
        }
        for (i, id) in o.covers.iter().enumerate() {
            if !typed.iter().any(|t| t.1.shows.contains(&i)) && !out.unplanned.iter().any(|u| u.1 == *id) {
                let tests = steps[i].iter().filter_map(|s| s.ways.first()).flatten().cloned().collect::<BTreeSet<_>>();
                out.unplanned.push((s.url.clone(), id.clone(), tests.into_iter().collect()));
            }
        }
        let mut add = |(w, g, fields): &(Visit, Group, Vec<Field>), role: Option<&String>, state: Option<&String>, extra: Option<String>| {
            let window = match w.window {
                Window::Size(w, _) => w.to_string(),
                // The platform tells two visits of one device apart.
                Window::Device(d) if w.platforms.len() < native.len() => format!("{d}-{}", w.platforms.join("-")),
                Window::Device(d) => d.to_string(),
            };
            let base = if s.url == "/" { "home" } else { &s.url };
            let id = slug(&[base, &window, locale.as_deref().unwrap_or(""), role.map_or("", |r| r), state.map_or("", |r| r)]);
            let mut unique = id.clone();
            let mut i = 2;
            while out.scenarios.iter().any(|o| o.id == unique) {
                unique = format!("{id}-{i}");
                i += 1;
            }
            out.scenarios.push(Scenario {
                id: unique,
                screen: o.screen,
                url: s.url.clone(),
                path: path.clone(),
                platforms: w.platforms.clone(),
                window: w.window.clone(),
                locale: locale.clone(),
                role: role.cloned(),
                state: state.cloned(),
                needs: g.needs.clone(),
                fields: fields.iter().map(|f| (f.clone(), extreme(f, &v.values))).collect(),
                covers: g.shows.iter().map(|&i| o.covers[i].clone()).collect(),
                uncertain_with: Vec::new(),
                uncertain_needs: g.unread.iter().map(|&i| o.covers[i].clone()).collect(),
                why: extra.unwrap_or_else(|| w.why.clone()),
                switch: w.switch.clone(),
            });
            out.scenarios.len() - 1
        };
        // The visits made for one role and state, by their place in `typed`: they name each other.
        let mut sets: Vec<Vec<(usize, usize)>> = vec![typed.iter().enumerate().map(|(k, t)| (k, add(t, roles.first(), states.first(), None))).collect()];
        let main = || typed.iter().enumerate().filter(|(_, t)| t.0.main);
        for r in roles.iter().skip(1) {
            sets.push(main().map(|(k, t)| (k, add(t, Some(r), states.first(), Some(format!("another role: {r}"))))).collect());
        }
        for st in states.iter().skip(1) {
            sets.push(main().map(|(k, t)| (k, add(t, roles.first(), Some(st), Some(format!("another state: {st}"))))).collect());
        }
        for set in &sets {
            for &(k, at) in set {
                let ids = set.iter().filter(|x| typed[k].1.maybe.contains(&x.0)).map(|x| out.scenarios[x.1].id.clone()).collect();
                out.scenarios[at].uncertain_with = ids;
            }
        }
        for st in f.states {
            if !out.states.iter().any(|(u, x)| *u == s.url && x.kind == st.kind) {
                out.states.push((s.url.clone(), st));
            }
        }
    }
    // Another screen, or this one on another platform, may show it.
    let shown: BTreeSet<&String> = out.scenarios.iter().flat_map(|s| &s.covers).collect();
    out.unplanned.retain(|u| !shown.contains(&u.1));
    out
}

/// Only the screen at `url`, for `--on`.
pub fn only(rep: &Report, url: &str, opens: Vec<Open>) -> Result<Vec<Open>> {
    let g = &rep.built.graph;
    if !g.screens.iter().any(|s| s.url == url || s.id == url) {
        bail!("no screen {url}: see `waterline --doctor` for the screens found");
    }
    if opens.is_empty() {
        bail!("{url} does not draw the change");
    }
    Ok(opens)
}

impl Scenario {
    /// The first eight changes it covers, then `+N`; the JSON lists them all.
    pub(crate) fn covers_text(&self) -> String {
        let more = self.covers.len().saturating_sub(8);
        let shown = self.covers[..self.covers.len() - more].join(", ");
        if more > 0 { format!("{shown}, +{more}") } else { shown }
    }
}

impl Plan {
    pub fn json(&self, rep: &Report, changed: &[Changed], skipped: &[Skipped], uncovered: &[String], copy: &Copy) -> Value {
        let mut v = json!({
            "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
            "commit": rep.commit,
            "files": changed.iter().map(|c| json!({ "file": c.file, "note": c.note })).collect::<Vec<_>>(),
            "scenarios": self.scenarios.iter().map(|s| json!({
                "id": s.id,
                "screen": rep.screen_json(s.screen),
                "path": s.path,
                "platforms": s.platforms,
                "viewport": match s.window { Window::Size(w, h) => json!({ "width": w, "height": h }), Window::Device(_) => Value::Null },
                "device": match s.window { Window::Device(d) => json!(d), Window::Size(..) => Value::Null },
                "locale": s.locale,
                "role": s.role,
                "state": s.state,
                "needs": s.needs.iter().map(Need::json).collect::<Vec<_>>(),
                "fields": s.fields.iter().map(|(f, v)| json!({
                    "element": f.element, "name": f.name, "numeric": f.numeric, "max_length": f.max_length,
                    "value": v, "file": f.file, "line": f.line,
                })).collect::<Vec<_>>(),
                "sections": rep.cfg.verify.sections(&s.url, &s.platforms).map(|x| x.json()),
                "readable": rep.cfg.verify.readable(&s.url, &s.platforms),
                "covers": s.covers,
                "uncertain_with": s.uncertain_with,
                "uncertain_needs": s.uncertain_needs,
                "why": s.why,
                "switch": s.switch.as_ref().map(|w| json!({ "at": w.at, "test": w.test, "file": w.file, "line": w.line })),
            })).collect::<Vec<_>>(),
            "states": self.states.iter().map(|(u, s)| json!({ "url": u, "kind": s.kind, "test": s.test, "file": s.file, "line": s.line })).collect::<Vec<_>>(),
            "roles_in_source": self.roles,
            "left_out": self.left_out.iter().map(|(u, n)| json!({ "url": u, "switches": n })).collect::<Vec<_>>(),
            "never_shown": self.never.iter().map(|(u, p)| json!({ "url": u, "platforms": p })).collect::<Vec<_>>(),
            "unplanned": self.unplanned.iter().map(|(u, id, n)| json!({ "url": u, "change": id, "needs": n.iter().map(Need::json).collect::<Vec<_>>() })).collect::<Vec<_>>(),
            "uncovered": uncovered,
            "skipped": skipped.iter().map(|s| json!({ "file": s.file, "reason": s.reason })).collect::<Vec<_>>(),
        });
        if !self.copy.is_empty() {
            v["copy"] = self.copy.iter().map(|(url, platforms, _, keys, file_only)| json!({ "url": url, "platforms": platforms, "changed": keys, "file_only": file_only })).collect();
        }
        if copy.is_open() {
            v["copy_to_verify"] = copy.open_json(rep);
        }
        v
    }

    pub fn text(&self, rep: &Report, uncovered: &[String], copy: &Copy) {
        let n = self.scenarios.len();
        println!("{}", rep.b(&format!("Scenarios · {n} {}", if n == 1 { "visit" } else { "visits" })));
        if n == 0 && self.unplanned.is_empty() {
            println!("  No screen draws the change.");
        }
        // The visits that ask for the same, in all their windows. Two groups of changes on one screen take turns in the list.
        let apart = |s: &Scenario| -> Vec<&Scenario> { self.scenarios.iter().filter(|o| s.uncertain_with.contains(&o.id)).collect() };
        let changes = |s: &Scenario| -> BTreeSet<&str> { apart(s).iter().flat_map(|o| &o.covers).filter(|c| !s.covers.contains(c)).map(String::as_str).collect() };
        let mut blocks: Vec<Vec<&Scenario>> = Vec::new();
        for s in &self.scenarios {
            let alike = |o: &Scenario| {
                s.screen == o.screen && s.covers == o.covers && s.path == o.path && s.fields == o.fields && s.needs == o.needs && s.uncertain_needs == o.uncertain_needs && changes(s) == changes(o)
            };
            match blocks.iter_mut().find(|b| alike(b[0])) {
                Some(b) => b.push(s),
                None => blocks.push(vec![s]),
            }
        }
        for same in &blocks {
            let first = same[0];
            println!("\n{}  {}", rep.b(&rep.screen_label(first.screen)), rep.d(&format!("shows {}", first.covers_text())));
            if first.path.is_none() {
                println!("  {}", rep.d(&format!("needs a path to open: [[verify.screen]] url = {:?}, path = \"...\"", first.url)));
            }
            for s in same {
                let window = match s.window {
                    Window::Size(w, h) => format!("{w} x {h}"),
                    Window::Device(d) => format!("{} {d}", s.platforms.join(", ")),
                };
                let more: Vec<&str> = [&s.locale, &s.role, &s.state].into_iter().filter_map(|x| x.as_deref()).collect();
                let at = s.switch.as_ref().map(|w| format!(" ({} at {}:{})", w.test, rep.short(&w.file), w.line)).unwrap_or_default();
                println!("  {window}{}  {}", more.iter().map(|m| format!(" · {m}")).collect::<String>(), rep.d(&format!("{}{at}", s.why)));
            }
            for n in &first.needs {
                for l in n.lines(rep, "first:") {
                    println!("  {l}");
                }
            }
            if !first.uncertain_needs.is_empty() {
                println!("  not certain: {} also draws another way, and what that way needs was not read", first.uncertain_needs.join(", "));
            }
            let others = changes(first);
            if !others.is_empty() {
                let more = others.len().saturating_sub(4);
                let names = others.iter().take(4).copied().collect::<Vec<_>>().join(", ");
                let more = if more > 0 { format!(", +{more}") } else { String::new() };
                println!("  not certain: one visit might also show {names}{more}; the source does not tell, so they are apart");
            }
            if let Some(x) = same.iter().find_map(|s| rep.cfg.verify.sections(&s.url, &s.platforms)) {
                println!("  every {} must fit{}", x.each, x.below.as_ref().map_or(" in the window".into(), |b| format!(" below {b}")));
            }
            if let Some(r) = same.iter().map(|s| rep.cfg.verify.readable(&s.url, &s.platforms)).find(|r| !r.is_empty()) {
                println!("  readable in full: {}", r.join(", "));
            }
            for (f, v) in &first.fields {
                println!("  type {v:?} in {}  {}", f.name.as_ref().map_or(f.element.clone(), |n| format!("{} {n}", f.element)), rep.d(&format!("{}:{}", rep.short(&f.file), f.line)));
            }
        }
        if !self.copy.is_empty() {
            println!("\n{}", rep.b("Changed copy"));
            for (url, _, lines, ..) in &self.copy {
                for l in lines {
                    println!("  {url}  {l}");
                }
            }
        }
        copy.open_text(rep);
        if !self.unplanned.is_empty() {
            println!("\n{}", rep.b("No visit: the tests on the way fail in every window planned, or exclude each other"));
            for (u, id, needs) in &self.unplanned {
                println!("  {id} on {u}");
                for n in needs {
                    for l in n.lines(rep, "   ") {
                        println!("{l}");
                    }
                }
            }
        }
        if !self.states.is_empty() {
            println!("\n{}", rep.b("Also drawn by the change"));
            for (u, s) in &self.states {
                println!("  {} on {u}: {}  {}", s.kind, s.test, rep.d(&format!("{}:{}", rep.short(&s.file), s.line)));
            }
        }
        if !self.roles.is_empty() {
            println!("\nRoles in the source: {}. {}", self.roles.join(", "), rep.d("Set the ones to check in [verify] roles."));
        }
        for (u, n) in &self.left_out {
            println!("\n{u}: {n} more layout {} left out. {}", if *n == 1 { "switch" } else { "switches" }, rep.d("Set [verify] widths to choose."));
        }
        for (u, p) in &self.never {
            println!("\n{u} never shows the change on {}. {}", p.join(", "), rep.d("To check another screen there: --on URL."));
        }
        if !uncovered.is_empty() {
            println!("\n{}", rep.b("No scenario: no screen is known to show it"));
            for u in uncovered {
                println!("  {u}");
            }
        }
    }
}
