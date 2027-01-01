//! `[private]` in `waterline.toml`: fields that should not go just anywhere, such as a birthday or a note. `--data FIELD`
//! shows where each leaves the device: the logs, error reports, requests and saves in the database that name it.
//!
//! Only names from the config are looked for. Which fields are private can't be told from the source.

mod flow;
mod out;
mod outs;
mod read;

use std::collections::BTreeSet;

use anyhow::{Result, bail};
use rayon::prelude::*;
use serde::Deserialize;
use waterline_core::INIT;

use crate::report::Report;
use crate::resolve::Resolver;
use flow::Flow;
pub use out::{json, list_json, list_text, text};
use outs::{KINDS, Kind, Out};

/// One `[[private]]` table: fields, and where they may go.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The names of the fields, as the code writes them. `giftNote` stands for a column `gift_note` too.
    pub fields: Vec<String>,
    /// Places where they must not go, and where they may: a kind (`logs`, `events`), `db:orders`, `db:orders.state`, an address,
    /// or the call as the report prints it.
    #[serde(default)]
    pub never: Vec<String>,
    #[serde(default)]
    pub allowed: Vec<String>,
}

/// `[wrappers]`: the app's own functions that send out what they are given, where the source does not say so. Each as `track`,
/// `lib/events.ts:track`, or with what is called on it: `bridge.post`.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wrappers {
    #[serde(default)]
    pub requests: Vec<String>,
    #[serde(default)]
    pub error_reports: Vec<String>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub logs: Vec<String>,
}

impl Wrappers {
    fn all(&self) -> impl Iterator<Item = (Kind, &str)> {
        let lists = [(Kind::Request, &self.requests), (Kind::ErrorReport, &self.error_reports), (Kind::Event, &self.events), (Kind::Log, &self.logs)];
        lists.into_iter().flat_map(|(kind, l)| l.iter().map(move |n| (kind, n.as_str())))
    }
}

pub fn check(groups: Vec<Group>) -> Result<Vec<Group>> {
    let mut seen = BTreeSet::new();
    for f in groups.iter().flat_map(|g| &g.fields) {
        if f.is_empty() || !f.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') {
            bail!("private.fields: {f:?} is no name of a field");
        }
        if !seen.insert(f) {
            bail!("private.fields: {f} is there twice");
        }
    }
    Ok(groups)
}

/// A private field, by every way to write its name.
pub struct Field {
    pub name: String,
    forms: [String; 3],
}

impl Field {
    fn new(name: &str) -> Field {
        let (mut camel, mut snake) = (String::new(), String::new());
        let mut up = false;
        for c in name.chars() {
            if c == '_' && !camel.is_empty() {
                up = true;
            } else {
                camel.push(if std::mem::take(&mut up) { c.to_ascii_uppercase() } else { c });
            }
            if c.is_ascii_uppercase() && !snake.is_empty() && !snake.ends_with('_') {
                snake.push('_');
            }
            snake.push(c.to_ascii_lowercase());
        }
        Field { name: name.to_string(), forms: [name.to_string(), camel, snake] }
    }

    pub fn is(&self, name: &str) -> bool {
        self.forms.iter().any(|f| f == name)
    }

    fn in_text(&self, text: &str) -> bool {
        self.forms.iter().any(|f| text.contains(f.as_str()))
    }
}

/// One place where a field leaves.
pub struct Leaves {
    /// The declaration with the call.
    pub node: u32,
    pub line: u32,
    pub out: Out,
    /// The keys it is sent under, such as the column of a table. Empty when it is sent as it is, or in a text.
    pub under: BTreeSet<String>,
    pub may: May,
}

/// What the config says of a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum May {
    Never,
    /// Nothing.
    Unsaid,
    Allowed,
}

impl May {
    /// One column that it must not go to is enough; to be allowed, every one has to be.
    fn of(group: &Group, out: &Out, under: &BTreeSet<String>) -> May {
        let place = |column| Place { out, column };
        let one: Vec<Place> = if under.is_empty() { vec![place(None)] } else { under.iter().map(|u| place(Some(u.as_str()))).collect() };
        if one.iter().any(|p| group.never.iter().any(|e| p.is(e))) {
            May::Never
        } else if one.iter().all(|p| group.allowed.iter().any(|e| p.is(e))) {
            May::Allowed
        } else {
            May::Unsaid
        }
    }
}

struct Place<'p> {
    out: &'p Out,
    column: Option<&'p str>,
}

impl Place<'_> {
    /// Whether an entry of `never` or `allowed` names it.
    fn is(&self, entry: &str) -> bool {
        let Out { kind, to, .. } = self.out;
        if let Some(table) = entry.strip_prefix("db:") {
            return *kind == Kind::Database && (table == to || self.column.is_some_and(|c| table.strip_prefix(to.as_str()).and_then(|t| t.strip_prefix('.')) == Some(c)));
        }
        entry == kind.many() || entry == to
    }
}

pub struct Found {
    pub field: Field,
    pub list: Vec<Leaves>,
}

fn fields<'r>(rep: &'r Report) -> impl Iterator<Item = &'r String> {
    rep.cfg.private.iter().flat_map(|g| &g.fields)
}

/// The field of the config that a name stands for.
pub fn named<'r>(rep: &'r Report, name: &str) -> Option<&'r str> {
    fields(rep).find(|f| Field::new(f).is(name)).map(String::as_str)
}

/// Where each of these fields leaves the device.
pub fn find(rep: &Report, names: &[&str]) -> Vec<Found> {
    let g = &rep.built.graph;
    let mut out: Vec<Found> = names.iter().map(|n| Found { field: Field::new(n), list: Vec::new() }).collect();
    if out.is_empty() {
        return out;
    }
    let asked: Vec<(&Field, &Group)> = out.iter().filter_map(|f| Some((&f.field, rep.cfg.private.iter().find(|g| g.fields.contains(&f.field.name))?))).collect();
    let wrappers: Vec<(Kind, &str)> = rep.cfg.wrappers.all().collect();
    let last: Vec<&str> = wrappers.iter().filter_map(|w| w.1.rsplit([':', '.']).next()).collect();
    let files = g.files.iter().cloned().collect();
    let resolver = Resolver::new(rep.cfg, &files);
    let of_file = |f: usize| -> Vec<(usize, Leaves)> {
        let path = &g.files[f];
        if crate::test_plan::in_tests(path) || path.ends_with(".sql") {
            return Vec::new();
        }
        let Ok(text) = std::fs::read_to_string(rep.cfg.root.join(path)) else { return Vec::new() };
        if !asked.iter().any(|a| a.0.in_text(&text)) || !outs::may_send(&text, &last) {
            return Vec::new();
        }
        let wrapper = |from: Option<&str>, name: &str, whole: &str| {
            let is = |entry: &str| match entry.split_once(':') {
                // `lib/bridge.ts:bridge.post`: what is called on a name is the same wherever it is from.
                Some((file, e)) => {
                    let called = whole.split_once('.').map_or(name.to_string(), |w| format!("{name}.{}", w.1));
                    (e == called || e == name) && from.map_or(file == path, |from| resolver.resolve(path, from).iter().any(|r| r == file))
                }
                None => entry == whole || entry == name,
            };
            wrappers.iter().find(|w| is(w.1)).map(|w| w.0)
        };
        let Some(read) = read::read(path, &text, &wrapper) else { return Vec::new() };
        let node = |name: &str| rep.engine.file_nodes[f].iter().copied().find(|&n| g.node_name[n as usize] == name);
        let mut out = Vec::new();
        for (i, (field, group)) in asked.iter().enumerate().filter(|a| a.1.0.in_text(&text)) {
            for c in &read.calls {
                let ways = Flow::new(&read, field).has(&c.given).ways;
                let ways: Vec<_> = ways.into_iter().filter(|w| !w.first().is_some_and(|k| outs::says_which(c.out.kind, k))).collect();
                if ways.is_empty() {
                    continue;
                }
                let Some(node) = node(&c.decl).or_else(|| node(INIT)) else { continue };
                // `{ data: { ... } }`, `{ body: ... }` and `{ create: { ... }, update: { ... } }` only hold what is sent.
                let under = ways.iter().filter_map(|w| w.iter().find(|k| !matches!(k.as_str(), "data" | "body" | "create" | "update"))).cloned().collect();
                out.push((i, Leaves { node, line: c.line, may: May::of(group, &c.out, &under), under, out: c.out.clone() }));
            }
        }
        out
    };
    let all: Vec<(usize, Leaves)> = (0..g.files.len()).into_par_iter().flat_map_iter(of_file).collect();
    for (i, l) in all {
        out[i].list.push(l);
    }
    for f in &mut out {
        f.list.sort_by_cached_key(|l| (l.may, l.out.kind, rep.decl_id(l.node), l.line));
    }
    out
}

/// Every field of the config, for the list of everything.
pub fn all(rep: &Report) -> Vec<Found> {
    find(rep, &fields(rep).map(String::as_str).collect::<Vec<_>>())
}

/// What the config names and no source has, for `--doctor`.
pub fn problems(rep: &Report) -> Vec<String> {
    let fields: Vec<Field> = fields(rep).map(|f| Field::new(f)).collect();
    let mut out: Vec<String> = Vec::new();
    for e in rep.cfg.private.iter().flat_map(|g| g.never.iter().chain(&g.allowed)) {
        // A word alone that is no kind is a slip: a table is written `db:orders`.
        if !e.contains([':', '/', '.']) && !KINDS.iter().any(|k| k.many() == e) {
            out.push(format!("private {e:?}: no such place (write {}, db:TABLE, an address or a call such as Sentry.setUser)", KINDS.map(Kind::many).join(", ")));
        }
    }
    let ids = || rep.cfg.wrappers.all().filter_map(|w| w.1.split_once(':').map(|(f, n)| (w.1, f, n.split('.').next().unwrap_or(n))));
    let known = |f: &str, n: &str| rep.built.file_index.get(f).is_some_and(|&f| rep.engine.file_nodes[f as usize].iter().any(|&x| rep.built.graph.node_name[x as usize] == n));
    out.extend(ids().filter(|(_, f, n)| !known(f, n)).map(|(e, ..)| format!("wrappers {e:?}: no such function")));
    if fields.is_empty() {
        return out;
    }
    let texts = rep.built.graph.files.par_iter().filter_map(|f| std::fs::read_to_string(rep.cfg.root.join(f)).ok());
    let seen = texts.map(|t| fields.iter().map(|f| f.in_text(&t)).collect::<Vec<_>>()).reduce(|| vec![false; fields.len()], |a, b| a.iter().zip(&b).map(|(x, y)| x | y).collect());
    out.extend(fields.iter().zip(seen).filter(|f| !f.1).map(|(f, _)| format!("private.fields {:?}: no source names it", f.name)));
    out
}
