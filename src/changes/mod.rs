//! `--screen URL --diff BASE` and `--surface ID --diff BASE`: what changed behind one screen or popup since BASE, or
//! that nothing did. `--review` goes from a change to its screens; this starts at the screen, and counts the database.
//!
//! The changed declarations are the ones every other report reads (`from_diff`). Each that the screen's code reaches is
//! a row: how it runs there, the chain to it and the commits that changed it.

mod commits;
pub mod shown;
mod unchecked;
mod walk;

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Result, bail};
use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::{INIT, WHOLE};

use crate::diff::Touched;
use crate::report::{BUILD, Changed, Report, SCHEMA, Skipped, VERSION};
use crate::surfaces::{self, Surface};
use crate::translations::places::{Asks, Place};
use crate::translations::{self, Copy, Sure};
use commits::{Commits, History};
use unchecked::Unchecked;
use walk::{Found, Runs, Walker};

/// How many changes to list without `--all`.
const MOST: usize = 20;

/// What changed since the base, as `main` reads it for every report.
pub struct Diff<'r> {
    /// The base as given.
    pub base: &'r str,
    /// The commit the change is read against.
    pub since: &'r str,
    pub text: &'r str,
    pub touched: &'r Touched,
    pub starts: &'r [u32],
    pub changed: &'r [Changed],
    pub skipped: &'r [Skipped],
}

pub struct Changes<'r> {
    rep: &'r Report<'r>,
    diff: &'r Diff<'r>,
    /// The changed declarations; a dictionary of `[translations]` is in `copy` instead.
    starts: Vec<u32>,
    copy: Copy,
    unchecked: Unchecked,
    walker: Walker<'r>,
    history: History<'r>,
}

/// One change that the screen or popup reaches.
struct Row {
    /// None for a text of a dictionary.
    node: Option<u32>,
    name: String,
    file: String,
    line: Option<u32>,
    /// The lines to ask the commits of; None for the whole file.
    lines: Option<(u32, u32)>,
    runs: Runs,
    platform: Option<&'static str>,
    /// A link on the chain is known by name only.
    inferred: bool,
    chain: Vec<u32>,
}

pub struct Answer {
    what: String,
    /// Said under the name: why more than the popup counts.
    note: Option<String>,
    rows: Vec<Row>,
    /// Changes in the layouts that wrap a screen, which are not in `rows`.
    around: Vec<Row>,
    /// Texts that may show in a popup: the screens they are on show it, but the call is elsewhere.
    texts_near: usize,
    reach: HashSet<u32>,
}

impl<'r> Changes<'r> {
    pub fn new(rep: &'r Report<'r>, diff: &'r Diff<'r>) -> Self {
        let g = &rep.built.graph;
        let is_text = |n: &u32| rep.cfg.translations.as_ref().is_some_and(|t| t.is_dictionary(rep.file(g.node_file[*n as usize])));
        let mut starts: Vec<u32> = diff.starts.iter().copied().filter(|n| !is_text(n)).collect();
        for f in unchecked::binaries(rep, diff.text) {
            starts.extend(&rep.engine.file_nodes[rep.built.file_index[&f] as usize]);
        }
        // `from_diff` adds a route file's top-level code for any change in it: only a change to that code counts.
        let names: HashMap<&str, Option<&Vec<String>>> = diff.changed.iter().map(|c| (c.file.as_str(), c.names.as_ref())).collect();
        starts.retain(|&n| {
            let of = names.get(rep.file(g.node_file[n as usize])).copied().flatten();
            g.node_name[n as usize] != INIT || of.is_none_or(|x| x.iter().any(|x| x == INIT))
        });
        starts.sort_unstable();
        starts.dedup();
        Changes {
            rep,
            diff,
            starts,
            copy: translations::find(rep, diff.touched, diff.changed, Some(diff.since)),
            unchecked: Unchecked::find(rep, diff.since, diff.text, diff.changed, diff.skipped),
            walker: Walker::new(rep),
            history: History::new(&rep.cfg.root, diff.since),
        }
    }

    fn is_inferred(&self, chain: &[u32]) -> bool {
        let Some(s) = &self.rep.built.system else { return false };
        chain.windows(2).any(|w| s.inferred.contains(&(w[0], w[1])))
    }

    /// A declaration's name for people; the file's for an image or a dictionary.
    fn name(&self, n: u32) -> String {
        let g = &self.rep.built.graph;
        match g.node_name[n as usize].as_str() {
            INIT => "top-level code".to_string(),
            WHOLE => self.rep.file(g.node_file[n as usize]).rsplit('/').next().unwrap_or("").to_string(),
            x => x.to_string(),
        }
    }

    fn row(&self, n: u32, runs: Runs, platform: Option<&'static str>, chain: Vec<u32>) -> Row {
        let g = &self.rep.built.graph;
        let file = self.rep.file(g.node_file[n as usize]).to_string();
        let name = self.name(n);
        let lines = self.rep.built.ranges.get(&file).and_then(|r| r.iter().find(|(x, ..)| *x == g.node_name[n as usize])).map(|r| (r.1, r.2));
        Row { node: Some(n), name, line: lines.map(|l| l.0), lines, file, runs, platform, inferred: self.is_inferred(&chain), chain }
    }

    /// The changed declarations among `found`. `own`: files that count whole, each with the declaration that stands
    /// for it: a route file's changed exports may be read by the router, by name.
    fn rows(&self, found: &HashMap<u32, Found>, own: &HashMap<u32, u32>) -> Vec<Row> {
        let g = &self.rep.built.graph;
        let is_init = |n: u32| g.node_name[n as usize] == INIT;
        let mut out: Vec<Row> = Vec::new();
        for &n in &self.starts {
            match (found.get(&n), own.get(&g.node_file[n as usize])) {
                (Some(f), _) => out.push(self.row(n, f.runs, f.platform(), f.chain.clone())),
                (None, Some(&root)) => out.push(self.row(n, Runs::Drawn, None, vec![root, n])),
                _ => {}
            }
        }
        // The top-level code of a new or whole file is its imports: the other declarations say more.
        let named: HashSet<u32> = out.iter().filter_map(|r| r.node).filter(|&n| !is_init(n)).map(|n| g.node_file[n as usize]).collect();
        out.retain(|r| r.node.is_none_or(|n| !is_init(n) || !named.contains(&g.node_file[n as usize])));
        out
    }

    /// The changed texts that a call in `place` asks for, one row for all languages.
    fn texts(&self, place: Place, only: &dyn Fn(&Asks) -> bool) -> (Vec<Row>, usize) {
        let mut rows: BTreeMap<&str, Row> = BTreeMap::new();
        let mut near: HashSet<&str> = HashSet::new();
        for (file, d) in self.copy.configured(self.rep) {
            for k in &d.keys {
                let Some(asks) = k.places.at(place) else { continue };
                if !only(asks) {
                    near.insert(&k.name);
                } else if !rows.contains_key(k.name.as_str()) {
                    let line = self.line_of_key(file, &k.name);
                    rows.insert(&k.name, Row {
                        node: None,
                        name: k.name.clone(),
                        file: file.clone(),
                        line,
                        // The whole file would name commits for other texts.
                        lines: Some(line.map_or((0, 0), |l| (l, l))),
                        runs: Runs::Drawn,
                        platform: None,
                        inferred: asks.sure != Sure::Literal,
                        chain: vec![asks.node],
                    });
                }
            }
        }
        (rows.into_values().collect(), near.len())
    }

    /// The changed line that holds a key of a dictionary, when only one can.
    fn line_of_key(&self, file: &str, key: &str) -> Option<u32> {
        let text = std::fs::read_to_string(self.rep.cfg.root.join(file)).ok()?;
        let lines = self.diff.touched.get(file)?.as_ref();
        // Nested, or flat with the dots in the name.
        let names = [key, key.rsplit('.').next().unwrap_or(key)].map(|k| format!("\"{k}\""));
        let is_key = |l: &str| names.iter().any(|n| l.trim_start().strip_prefix(n.as_str()).is_some_and(|r| r.trim_start().starts_with(':')));
        let mut at = text.lines().zip(1u32..).filter(|(l, n)| lines.is_none_or(|t| t.contains(n)) && is_key(l)).map(|x| x.1);
        let first = at.next()?;
        at.next().is_none().then_some(first)
    }

    fn sort(&self, rows: &mut [Row]) {
        // What the screen uses itself says more than what is ten components down.
        let key = |r: &Row| (r.runs, r.chain.len());
        rows.sort_by(|a, b| key(a).cmp(&key(b)).then_with(|| (&a.file, a.line, &a.name).cmp(&(&b.file, b.line, &b.name))));
    }

    pub fn of_screen(&self, si: u32) -> Answer {
        let g = &self.rep.built.graph;
        let s = &g.screens[si as usize];
        let found = self.walker.from(&s.nodes, &|_| false);
        let own = s.nodes.iter().map(|&n| (g.node_file[n as usize], n)).collect();
        let mut rows = self.rows(&found, &own);
        rows.extend(self.texts(Place::Screen(si), &|_| true).0);

        let pages: HashSet<u32> = if g.layouts_mount { g.screens.iter().flat_map(|s| &s.files).copied().collect() } else { HashSet::new() };
        let mut around: Vec<Row> = Vec::new();
        let mut had: HashSet<(String, String)> = rows.iter().map(|r| (r.file.clone(), r.name.clone())).collect();
        for (li, l) in g.layouts.iter().enumerate().filter(|(_, l)| l.wraps.contains(&si)) {
            let found = self.walker.from(&[l.node], &|n| pages.contains(&g.node_file[n as usize]));
            let more = self.rows(&found, &HashMap::new()).into_iter().chain(self.texts(Place::Layout(li as u32), &|_| true).0);
            around.extend(more.filter(|r| had.insert((r.file.clone(), r.name.clone()))));
        }
        self.sort(&mut rows);
        self.sort(&mut around);
        Answer { what: self.rep.screen_label(si), note: None, rows, around, texts_near: 0, reach: found.into_keys().collect() }
    }

    /// `screens`: those that show the popup.
    pub fn of_popup(&self, s: &Surface, screens: &[u32]) -> Answer {
        // A notice is what its card draws. Any other popup without a component of its own is written inside one, and which part of
        // that component is the popup's is not known.
        let card = s.kind == "notice" && !s.inside.is_empty();
        let found = self.walker.from(if card { &s.inside } else { &s.nodes }, &|_| false);
        let mut rows = self.rows(&found, &HashMap::new());
        let mut had = HashSet::new();
        let mut near = 0;
        for &si in screens {
            let (texts, others) = self.texts(Place::Screen(si), &|a| found.contains_key(&a.node));
            rows.extend(texts.into_iter().filter(|r| had.insert(r.name.clone())));
            near = near.max(others);
        }
        self.sort(&mut rows);
        let note = (!s.is_named() && !card).then(|| {
            let of: Vec<String> = s.nodes.iter().map(|&n| self.name(n)).collect();
            format!("It is written inside {}, so every change behind that counts.", of.join(" and "))
        });
        Answer { what: s.id.clone(), note, rows, around: Vec::new(), texts_near: near, reach: found.into_keys().collect() }
    }

    fn commits(&self, rows: &[&Row]) -> Vec<Commits> {
        rows.par_iter()
            .map(|r| if r.lines == Some((0, 0)) { Commits::default() } else { self.history.of(&r.file, r.lines) })
            .collect()
    }

    fn row_text(&self, r: &Row, c: &Commits) {
        let rep = self.rep;
        let at = r.line.map_or(rep.short(&r.file).to_string(), |l| format!("{}:{l}", rep.short(&r.file)));
        let mut tags = String::new();
        if let Some(p) = r.platform {
            tags += &format!(" [{p} only]");
        }
        tags += match r.runs {
            Runs::Drawn => "",
            Runs::Maybe => " [maybe on an event]",
            Runs::Later => " [on an event or effect]",
            Runs::Behind => " [behind it: through shared state or a side-effect import]",
        };
        if r.inferred {
            tags += if r.node.is_some() { " [inferred: a link known by name only]" } else { " [maybe asked for]" };
        }
        println!("  {}  {}{}", r.name, rep.d(&at), rep.d(&tags));
        for x in c.list.iter().take(3) {
            println!("    {}   {}", x.subject, rep.d(&format!("({})", x.id)));
        }
        if c.list.len() > 3 {
            println!("    {}", rep.d(&format!("+{} more commits", c.list.len() - 3)));
        }
        if c.uncommitted {
            println!("    {}", rep.d("not committed yet"));
        }
        let names = self.why(&r.chain);
        if r.node.is_none() {
            println!("    {}", rep.d(&format!("why: {} asks for it", names.join("  >  "))));
        } else if names.len() > 1 {
            println!("    {}", rep.d(&format!("why: {}", names.join("  >  "))));
        }
    }

    /// The names on a chain, without the top-level code between them.
    fn why(&self, chain: &[u32]) -> Vec<String> {
        let g = &self.rep.built.graph;
        let last = chain.len().saturating_sub(1);
        chain
            .iter()
            .enumerate()
            .filter(|(i, n)| *i == last || g.node_name[**n as usize] != INIT)
            .map(|(_, &n)| self.name(n))
            .collect()
    }

    pub fn text(&self, a: &Answer, all: bool) {
        let rep = self.rep;
        let n = a.rows.len();
        let base = self.diff.base;
        let head = match n {
            0 => format!("nothing it is built from changed since {base}"),
            1 => format!("1 change since {base}"),
            _ => format!("{n} changes since {base}"),
        };
        println!("{}  {head}", rep.b(&a.what));
        if let Some(note) = &a.note {
            println!("  {}", rep.d(note));
        }
        let list = |rows: &[&Row], most: usize| {
            let shown = &rows[..rows.len().min(if all { rows.len() } else { most })];
            for (r, c) in shown.iter().zip(self.commits(shown)) {
                self.row_text(r, &c);
            }
            if rows.len() > shown.len() {
                println!("  {}", rep.d(&format!("+{} more (--all lists them)", rows.len() - shown.len())));
            }
        };
        list(&a.rows.iter().collect::<Vec<_>>(), MOST);
        let (drawn, run): (Vec<&Row>, Vec<&Row>) = a.around.iter().partition(|r| r.runs != Runs::Behind);
        if !a.around.is_empty() {
            println!("\n{}", rep.b(&format!("Changed in the layouts around it: {}", a.around.len())));
            list(&drawn, MOST / 2);
            if all {
                list(&run, 0);
            } else if !run.is_empty() {
                println!("  {}", rep.d(&format!("{} only run behind them, through shared state or a side-effect import (--all lists them)", run.len())));
            }
        }
        let mut open = self.unchecked.text(rep, &a.reach, all);
        open.extend(self.open_texts());
        if a.texts_near > 0 {
            open.push(format!("{} changed texts on the screens that show it, asked for outside it", a.texts_near));
        }
        if !open.is_empty() {
            println!("\n{}", rep.b("Not checked"));
            for l in open {
                println!("  {l}");
            }
        }
    }

    /// What an answer about the whole app cannot vouch for.
    pub fn not_checked(&self, all: bool) -> Vec<String> {
        let mut out = self.unchecked.text(self.rep, &HashSet::new(), all);
        out.extend(self.open_texts());
        out
    }

    pub fn not_checked_json(&self) -> Value {
        let mut v = self.unchecked.json(self.rep, &HashSet::new());
        v["texts"] = json!(self.open_texts());
        v
    }

    /// Changed texts that no call is known to ask for, and dictionaries whose keys were not matched.
    fn open_texts(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut lost: HashSet<&str> = HashSet::new();
        for (f, d) in self.copy.configured(self.rep) {
            out.extend(d.reason.as_ref().map(|r| format!("{}: {r}", self.rep.short(f))));
            lost.extend(d.keys.iter().filter(|k| k.places.certain().chain(k.places.possible()).next().is_none()).map(|k| k.name.as_str()));
        }
        if !lost.is_empty() {
            let mut names: Vec<&str> = lost.into_iter().collect();
            names.sort_unstable();
            out.push(format!("changed texts that no call on a screen is known to ask for: {}", crate::report::first_urls(&names)));
        }
        out
    }

    fn rows_json(&self, rows: &[Row]) -> Value {
        let rows: Vec<&Row> = rows.iter().collect();
        rows.iter()
            .zip(self.commits(&rows))
            .map(|(r, c)| {
                json!({
                    "id": r.node.map(|n| self.rep.decl_id(n)),
                    "kind": if r.node.is_some() { "declaration" } else { "text" },
                    "name": r.name,
                    "file": r.file,
                    "line": r.line,
                    "tier": if r.runs == Runs::Behind { "data" } else { "draws" },
                    "timing": match r.runs { Runs::Later => "later", Runs::Maybe => "unknown", _ => "render" },
                    "platform": r.platform,
                    "certainty": if r.inferred { "inferred" } else { "confirmed" },
                    "chain": self.rep.hops_json(&r.chain),
                    "commits": c.list.iter().map(|x| json!({ "id": x.id, "subject": x.subject })).collect::<Vec<_>>(),
                    "uncommitted": c.uncommitted,
                })
            })
            .collect()
    }

    /// `entry` (a screen or a surface) with what changed behind it.
    pub fn json(&self, a: &Answer, mut entry: Value) -> Value {
        entry["changes"] = self.rows_json(&a.rows);
        entry["layout_changes"] = self.rows_json(&a.around);
        entry["not_checked"] = self.unchecked.json(self.rep, &a.reach);
        entry["not_checked"]["texts"] = json!(self.open_texts());
        entry["not_checked"]["texts_near"] = json!(a.texts_near);
        entry
    }
}

/// The report for one screen or one popup.
pub fn run(rep: &Report, diff: &Diff, screen: Option<&str>, popup: Option<&str>, json: bool, all: bool) -> Result<()> {
    let changes = Changes::new(rep, diff);
    let mut answers: Vec<(Answer, Value)> = Vec::new();
    if let Some(url) = screen {
        let screens = rep.screens_at(url);
        if screens.is_empty() {
            bail!("no screen {url}: see `waterline --doctor` for the screens found");
        }
        answers.extend(screens.into_iter().map(|si| (changes.of_screen(si), rep.screen_json(si))));
    } else if let Some(id) = popup {
        let found = surfaces::find(rep);
        let Some(s) = found.get(id) else {
            bail!("no surface {id}: `waterline --surfaces` lists them");
        };
        answers.push((changes.of_popup(s, &found.screens_of(rep, s)), json!({ "id": s.id, "kind": s.kind, "name": s.name })));
    }
    if json {
        let list: Vec<Value> = answers.into_iter().map(|(a, v)| changes.json(&a, v)).collect();
        let mut v = json!({ "schema": SCHEMA, "waterline": VERSION, "build": BUILD, "base": { "ref": diff.base, "commit": diff.since } });
        match screen {
            Some(_) => v["screens"] = list.into(),
            None => v["surface"] = list.into_iter().next().unwrap_or_default(),
        }
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        for (a, _) in &answers {
            changes.text(a, all);
        }
    }
    Ok(())
}
