//! `[private]` in `waterline.toml`: fields that should not go just anywhere, such as a birthday or a note. `--data FIELD`
//! shows where each leaves the device: the logs, error reports, requests and saves in the database that get it. `--test-plan`
//! says where a change lets one go that other code takes out first (`skips`).
//!
//! Only names from the config are looked for. Which fields are private can't be told from the source.

mod asks;
mod flow;
mod has;
mod out;
mod outs;
mod read;
mod skips;
mod trail;

use std::collections::BTreeSet;

use anyhow::{Result, bail};
use rustc_hash::FxHashSet as HashSet;
use rayon::prelude::*;
use serde::Deserialize;
use waterline_core::INIT;

use crate::report::Report;
use flow::{Flow, Known, Verdict, World};
pub use out::{json, list_json, list_text, text};
pub use skips::Skips;
use trail::Trail;
use outs::{KINDS, Kind, Out};

/// One `[[private]]` table: fields, and where they may go.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The names of the fields, as the code writes them. `giftNote` stands for a column `gift_note` too. `Order.lines.note`:
    /// only that field of a type. `db:allergies`: everything that is read from a table.
    pub fields: Vec<String>,
    /// Places where they must not go, and where they may: a kind (`logs`, `events`), `db:orders`, `db:orders.state`, an address,
    /// or the call as the report prints it.
    #[serde(default)]
    pub never: Vec<String>,
    #[serde(default)]
    pub allowed: Vec<String>,
    /// Functions that take the fields out, where the source does not show it: a name, or `lib/orders.ts:withoutNote`.
    #[serde(default)]
    pub removed_by: Vec<String>,
    /// Functions that tell whether the person agreed: a send that asks none of them first is told. Written the same way.
    #[serde(default)]
    pub asked_by: Vec<String>,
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
    if groups.iter().map(|g| g.asked_by.len()).sum::<usize>() > asks::MANY {
        bail!("private.asked_by: more than {} functions", asks::MANY);
    }
    for f in groups.iter().flat_map(|g| &g.fields) {
        let name = |n: &str| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
        let named = match f.strip_prefix("db:") {
            Some(t) => name(t),
            None => f.split('.').all(name) && (!f.contains('.') || f.starts_with(|c: char| c.is_uppercase())),
        };
        if !named {
            bail!("private.fields: {f:?} is no field (write giftNote, Order.lines.note for one of a type, or db:TABLE)");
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
    /// `giftNote`, `gift_note`. Empty for a table.
    forms: Vec<String>,
    /// Of a field of one type: the types on the way to it, each with the keys from there.
    types: Vec<(String, Vec<String>)>,
    /// Everything in this table.
    table: Option<String>,
}

impl Field {
    fn new(name: &str) -> Field {
        let field = |forms, types, table| Field { name: name.to_string(), forms, types, table };
        if let Some(t) = name.strip_prefix("db:") {
            return field(Vec::new(), Vec::new(), Some(t.to_string()));
        }
        let mut path: Vec<String> = name.split('.').map(String::from).collect();
        let last = path.last().cloned().unwrap_or_default();
        let (mut camel, mut snake) = (String::new(), String::new());
        let mut up = false;
        for c in last.chars() {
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
        let forms = BTreeSet::from([last, camel, snake]).into_iter().collect();
        let of = path.remove(0);
        field(forms, if path.is_empty() { Vec::new() } else { vec![(of, path)] }, None)
    }

    /// Whether anything of this name is the field.
    pub fn is(&self, name: &str) -> bool {
        self.types.is_empty() && self.names(name)
    }

    /// The same, also for a field of one type.
    pub fn names(&self, name: &str) -> bool {
        self.forms.iter().any(|f| f == name)
    }

    /// The keys to it in a type of this name, when the config names the type.
    fn under(&self, of: &str) -> impl Iterator<Item = Vec<String>> {
        self.types.iter().filter(move |t| t.0 == of).map(|t| t.1.clone())
    }

    /// The words that name it in a source.
    fn words(&self) -> impl Iterator<Item = &str> {
        self.forms.iter().chain(&self.table).map(String::as_str)
    }

    fn in_text(&self, text: &str) -> bool {
        self.words().any(|f| text.contains(f))
    }
}

/// One place where a field leaves.
pub struct Leaves {
    /// The declaration that has it and sends it.
    pub node: u32,
    /// Of the call that sends it, or that leads there.
    pub line: u32,
    /// The functions it goes through, the last one sends it.
    pub through: Vec<u32>,
    pub out: Out,
    /// The source names it. Else its type says that it may be there.
    pub named: bool,
    /// What takes it out on another way through the same code.
    pub sometimes: Vec<u32>,
    /// What took it out of a part, while another part is not known: it may still be there.
    pub partly: Vec<u32>,
    /// The code takes out the field itself on the way, if not in every case. Else what took it out did so for an earlier send, or
    /// took out something else that had it.
    pub step: bool,
    /// Everything that took it out on the way.
    pub by: Vec<u32>,
    /// The keys it is sent under, such as the column of a table. Empty when it is sent as it is, or in a text.
    pub under: BTreeSet<String>,
    pub may: May,
    /// With `asked_by`, where no check is asked first: the code that the way begins with, as far as it is known. Empty when one
    /// is always asked.
    pub unasked: Option<Vec<u32>>,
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

/// A call that lets data out after the field was taken out of it.
pub struct Clean {
    pub node: u32,
    pub line: u32,
    pub through: Vec<u32>,
    pub out: Out,
    /// What took it out.
    pub by: Vec<u32>,
}

pub struct Found {
    pub field: Field,
    pub list: Vec<Leaves>,
    pub clean: Vec<Clean>,
    /// Other code that names it. Only looked for when the whole app is asked for.
    pub trails: Vec<Trail>,
    /// Sends with more ways in than were followed: the declaration and the line.
    pub more: BTreeSet<(u32, u32)>,
}

fn fields<'r>(rep: &'r Report) -> impl Iterator<Item = &'r String> {
    rep.cfg.private.iter().flat_map(|g| &g.fields)
}

/// The field of the config that a name stands for.
pub fn named<'r>(rep: &'r Report, name: &str) -> Option<&'r str> {
    fields(rep).find(|f| *f == name || Field::new(f).is(name)).map(String::as_str)
}

/// Where each of these fields leaves the device. `changed`: only the fields that one of these declarations may have to do with.
pub fn find(rep: &Report, names: &[&str], changed: Option<&HashSet<u32>>) -> Vec<Found> {
    let g = &rep.built.graph;
    let mut out: Vec<Found> = names.iter().map(|n| Found { field: Field::new(n), list: Vec::new(), clean: Vec::new(), trails: Vec::new(), more: BTreeSet::new() }).collect();
    if out.is_empty() {
        return out;
    }
    let w = World::new(rep);
    let wrappers: Vec<&str> = rep.cfg.wrappers.all().filter_map(|w| w.1.rsplit([':', '.']).next()).collect();
    for f in &mut out {
        inner_types(&w, &mut f.field);
    }
    let texts: Vec<(u32, String)> = (0..g.files.len() as u32).into_par_iter().filter(|&f| is_code(&g.files[f as usize])).filter_map(|f| Some((f, std::fs::read_to_string(rep.cfg.root.join(w.path(f))).ok()?))).collect();
    let sending: HashSet<u32> = texts.par_iter().filter(|t| outs::may_send(&t.1, &wrappers)).map(|t| t.0).collect();
    for f in &mut out {
        let Some(group) = rep.cfg.private.iter().find(|g| g.fields.contains(&f.field.name)) else { continue };
        let near = near(&w, &f.field, &texts);
        if changed.is_some_and(|c| c.is_disjoint(&near)) {
            continue;
        }
        let files: BTreeSet<u32> = near.iter().map(|&n| g.node_file[n as usize]).filter(|f| sending.contains(f)).collect();
        let (field, known) = (&f.field, Known::default());
        let of_file = |file: u32| {
            let Some(read) = w.read(file) else { return Vec::new() };
            let mut flow = Flow::new(&w, field, &group.removed_by, &near, &known);
            let sends = read.sites.iter().enumerate().filter(|s| s.1.out.is_some());
            sends.flat_map(|(i, s)| flow::told(flow.verdicts(file, i)).into_iter().filter_map(|v| Some((s.out.clone()?, v))).collect::<Vec<_>>()).collect::<Vec<_>>()
        };
        let all: Vec<(Out, Verdict)> = files.into_iter().collect::<Vec<_>>().into_par_iter().flat_map_iter(of_file).collect();
        for (to, mut v) in all {
            if v.more {
                f.more.insert((v.through.last().copied().unwrap_or(v.node), v.line));
            }
            v.has.ways.retain(|w, _| !w.first().is_some_and(|k| outs::says_which(to.kind, k)));
            v.has.open.at.retain(|w| !w.first().is_some_and(|k| outs::says_which(to.kind, k)));
            let (node, line, through, steps) = (v.node, v.line, v.through, v.has.steps.iter().chain(&v.has.rests).map(|s| s.1).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>());
            if v.has.ways.is_empty() {
                // It is gone only when all of it was read.
                if !steps.is_empty() && (v.has.open.any() || v.more) {
                    let by = steps.clone();
                    let (sometimes, partly) = if v.has.open.choice { (steps, Vec::new()) } else { (Vec::new(), steps) };
                    let (may, checks) = (May::of(group, &to, &BTreeSet::new()), w.checks(&group.asked_by));
                    let unasked = (checks != 0 && may != May::Allowed && sometimes.is_empty()).then(|| w.unasked(node, &v.at, checks));
                    f.list.push(Leaves { node, line, through, may, unasked, under: BTreeSet::new(), out: to, named: false, sometimes, partly, step: !v.has.steps.is_empty(), by });
                } else if !steps.is_empty() {
                    f.clean.push(Clean { node, line, through, out: to, by: steps });
                }
                continue;
            }
            // `{ data: { ... } }`, `{ body: ... }` and `{ create: { ... }, update: { ... } }` only hold what is sent.
            let under = v.has.ways.keys().filter_map(|w| w.iter().find(|k| !matches!(k.as_str(), "data" | "body" | "create" | "update"))).cloned().collect();
            let may = May::of(group, &to, &under);
            let handled = v.has.ways.values().all(|m| m.handled);
            let named = v.has.ways.values().any(|m| m.named);
            // `if (friend) row = withoutNote(row)`: the step is there, but not on every way to the same part.
            let step = handled && !v.has.steps.is_empty() || v.has.ways.keys().any(|w| v.has.steps.iter().any(|s| w.split_last().is_some_and(|l| l.1 == s.0)));
            let checks = w.checks(&group.asked_by);
            // What is taken out in some cases was thought of.
            let unasked = (checks != 0 && may != May::Allowed && !handled).then(|| w.unasked(node, &v.at, checks));
            f.list.push(Leaves { node, line, through, may, unasked, under, out: to, named, sometimes: if handled { steps.clone() } else { Vec::new() }, partly: Vec::new(), step, by: steps });
        }
        f.list.sort_by_cached_key(|l| (l.may, l.out.kind, rep.decl_id(l.node), l.line));
        f.clean.sort_by_cached_key(|l| (l.out.clone(), rep.decl_id(l.node), l.line));
        if changed.is_none() {
            f.trails = trail::find(&w, f, &group.removed_by, &near, &known, &texts);
        }
    }
    out
}

fn is_code(path: &str) -> bool {
    !crate::test_plan::in_tests(path) && !path.ends_with(".sql") && !path.ends_with(".json")
}

/// The declarations that name the field, what uses them up to three steps away, and what those use: a value with the field
/// can only be there.
fn near(w: &World, field: &Field, texts: &[(u32, String)]) -> HashSet<u32> {
    let rep = w.rep();
    let names = |(f, text): &(u32, String)| -> Vec<u32> {
        if !field.in_text(text) {
            return Vec::new();
        }
        let lines: Vec<&str> = text.lines().collect();
        let ranges = rep.built.ranges.get(w.path(*f)).map_or(&[][..], Vec::as_slice);
        let named = ranges.iter().filter(|(_, a, b)| lines.iter().take(*b as usize).skip(a.saturating_sub(1) as usize).any(|l| field.in_text(l))).filter_map(|r| w.node(*f, &r.0));
        // What runs when the file loads is in no declaration.
        named.chain(w.node(*f, INIT)).collect()
    };
    let mut out: HashSet<u32> = texts.par_iter().flat_map_iter(names).collect();
    let of_type: HashSet<&str> = field.types.iter().map(|t| t.0.as_str()).collect();
    if !of_type.is_empty() {
        let g = &rep.built.graph;
        out.extend((0..g.node_name.len() as u32).filter(|&n| of_type.contains(g.node_name[n as usize].as_str())));
    }
    let spread = |out: &mut HashSet<u32>, next: &dyn Fn(u32) -> Vec<u32>| {
        let mut last: Vec<u32> = out.iter().copied().collect();
        for _ in 0..3 {
            // A re-export is no step.
            let mut new = Vec::new();
            while let Some(n) = last.pop() {
                for u in next(n).into_iter().filter(|&u| out.insert(u)).collect::<Vec<_>>() {
                    if rep.built.reexports.contains(&u) { last.push(u) } else { new.push(u) }
                }
            }
            last = new;
        }
    };
    spread(&mut out, &|n| w.users[n as usize].clone());
    spread(&mut out, &|n| rep.engine.deps(n).map(|d| d.0).collect());
    out
}

/// For `Order.lines.note`, the type of a line has the field too, under `note`.
fn inner_types(w: &World, field: &mut Field) {
    let Some((of, path)) = field.types.first().cloned() else { return };
    let g = &w.rep().built.graph;
    for n in (0..g.node_name.len() as u32).filter(|&n| g.node_name[n as usize] == of && w.rep().built.types.contains(&n)) {
        let mut at = vec![of.clone()];
        for (i, key) in path.iter().enumerate().take(path.len() - 1) {
            at = at.iter().flat_map(|name| w.type_of_key(g.node_file[n as usize], name, key)).collect();
            field.types.extend(at.iter().map(|t| (t.clone(), path[i + 1..].to_vec())));
        }
    }
}

/// Every field of the config, for the list of everything.
pub fn all(rep: &Report, changed: Option<&HashSet<u32>>) -> Vec<Found> {
    find(rep, &fields(rep).map(String::as_str).collect::<Vec<_>>(), changed)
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
    let steps = rep.cfg.private.iter().flat_map(|g| g.removed_by.iter().map(|e| ("removed_by", e)).chain(g.asked_by.iter().map(|e| ("asked_by", e))));
    let steps: Vec<(&str, &String, &str, &str)> = steps.filter_map(|(list, e)| e.split_once(':').map(|(f, n)| (list, e, f, n.split('.').next().unwrap_or(n)))).collect();
    let known = |f: &str, n: &str| rep.built.file_index.get(f).is_some_and(|&f| rep.engine.file_nodes[f as usize].iter().any(|&x| rep.built.graph.node_name[x as usize] == n));
    out.extend(ids().filter(|(_, f, n)| !known(f, n)).map(|(e, ..)| format!("wrappers {e:?}: no such function")));
    out.extend(steps.into_iter().filter(|(.., f, n)| !known(f, n)).map(|(list, e, ..)| format!("private {list} {e:?}: no such function")));
    if fields.is_empty() {
        return out;
    }
    let texts = rep.built.graph.files.par_iter().filter_map(|f| std::fs::read_to_string(rep.cfg.root.join(f)).ok());
    let seen = texts.map(|t| fields.iter().map(|f| f.in_text(&t)).collect::<Vec<_>>()).reduce(|| vec![false; fields.len()], |a, b| a.iter().zip(&b).map(|(x, y)| x | y).collect());
    out.extend(fields.iter().zip(seen).filter(|f| !f.1).map(|(f, _)| format!("private.fields {:?}: no source names it", f.name)));
    out
}
