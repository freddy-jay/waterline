//! The text and the JSON of `--data`.

use serde_json::{Value, json};

use super::control::label;
use super::{Cause, Data, Reader, Row, Saver, Screens, Start, View};
use crate::persisted::Kept;
use crate::report::{BUILD, Report, SCHEMA, VERSION};

const FIRST: usize = 8;
const FIRST_URLS: usize = 5;

pub(super) fn urls(rep: &Report, list: &[u32]) -> Vec<String> {
    let mut out: Vec<String> = list.iter().map(|&s| rep.built.graph.screens[s as usize].url.clone()).collect();
    out.sort();
    out.dedup();
    out
}

pub(super) fn some(list: Vec<String>, first: usize) -> String {
    let more = list.len().saturating_sub(first);
    let shown = list.into_iter().take(first).collect::<Vec<_>>().join(", ");
    if more > 0 { format!("{shown} +{more} more") } else { shown }
}

pub(super) fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// `file:line` of a declaration.
pub(super) fn place(rep: &Report, n: u32, line: Option<u32>) -> String {
    let file = rep.short(rep.file(rep.built.graph.node_file[n as usize]));
    line.map_or_else(|| file.to_string(), |l| format!("{file}:{l}"))
}

pub(super) fn name<'a>(rep: &'a Report, n: u32) -> &'a str {
    match rep.built.graph.node_name[n as usize].as_str() {
        waterline_core::INIT | waterline_core::WHOLE => "top-level code",
        x => x,
    }
}

fn entry(rep: &Report, i: usize) -> String {
    rep.built.system.as_ref().map_or_else(String::new, |s| format!("{} {}", s.entries[i].kind, s.entries[i].name))
}

pub(super) fn on(rep: &Report, s: &Screens, first: usize) -> String {
    let now: Vec<u32> = s.list.iter().copied().filter(|x| !s.later.contains(x)).collect();
    let mut out = Vec::new();
    if !now.is_empty() {
        out.push(format!("on {}", some(urls(rep, &now), first)));
    }
    if !s.later.is_empty() {
        out.push(format!("on {} (on an event)", some(urls(rep, &s.later), first)));
    }
    if s.layouts > 0 {
        out.push(format!("in {}", plural(s.layouts, "shared layout")));
    }
    out.join(", ")
}

impl Data {
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Data::Table(_) => "table",
            Data::Store(_) => "store",
            Data::Query(_) => "query",
            Data::Context(_) => "context",
            Data::Device(..) => "device",
        }
    }

    fn node(&self) -> Option<u32> {
        match self {
            &Data::Table(n) | &Data::Store(n) | &Data::Context(n) => Some(n),
            Data::Query(_) | Data::Device(..) => None,
        }
    }

    pub(super) fn name(&self, rep: &Report) -> String {
        match self {
            Data::Table(n) => rep.built.system.as_ref().map_or_else(String::new, |s| s.info[n].key.clone()),
            Data::Store(n) | Data::Context(n) => name(rep, *n).to_string(),
            Data::Query(k) => k.clone(),
            Data::Device(s, k) => format!("{} {k}", s.name()),
        }
    }
}

impl Start {
    fn text(&self, rep: &Report, locale: Option<&Value>, first: usize) -> String {
        let at = place(rep, self.node, self.line);
        let of = name(rep, self.node);
        let what = match &self.cause {
            Cause::Control(t, prop) => {
                let of = match t.label.as_ref().map(|l| label(l, locale)) {
                    Some((Some(l), _)) => format!("{} {l:?}", t.element),
                    Some((None, Some(k))) => format!("{} t({k})", t.element),
                    _ => t.element.clone(),
                };
                // A press says nothing new; `onClose` does.
                if matches!(prop.as_str(), "onPress" | "onClick") { of } else { format!("{of} {prop}") }
            }
            Cause::Effect => format!("when {of} opens"),
            Cause::Entry(i) => entry(rep, *i),
            Cause::Load => "when the file loads".into(),
            Cause::Code => format!("{of}, no control found"),
        };
        let on = on(rep, &self.screens, first);
        format!("{what}  {}{}", rep.d(&at), if on.is_empty() { String::new() } else { format!("  {on}") })
    }

    fn json(&self, rep: &Report, locale: Option<&Value>) -> Value {
        let (kind, trigger) = match &self.cause {
            Cause::Control(t, p) => ("control", Some((t, p))),
            Cause::Effect => ("effect", None),
            Cause::Entry(_) => ("entry", None),
            Cause::Load => ("load", None),
            Cause::Code => ("unknown", None),
        };
        let (text, key) = trigger.and_then(|t| t.0.label.as_ref()).map_or((None, None), |l| label(l, locale));
        json!({
            "kind": kind,
            "id": rep.decl_id(self.node),
            "line": self.line,
            "element": trigger.map(|t| &t.0.element),
            "prop": trigger.map(|t| t.1),
            "label": text,
            "key": key,
            "entry": if let Cause::Entry(i) = self.cause { Some(entry(rep, i)) } else { None },
            "screens": urls(rep, &self.screens.list),
            "layouts": self.screens.layouts,
        })
    }
}

impl Saver {
    fn text(&self, rep: &Report, locale: Option<&Value>, all: bool) {
        let first = |n: usize| if all { usize::MAX } else { n };
        let words = |does: &[&str]| does.iter().map(|d| if *d == "empty" { "empties".into() } else { format!("{d}{}", if d.ends_with("sh") { "es" } else { "s" }) }).collect::<Vec<String>>().join(", ");
        let named = |keys: Vec<String>| if keys.is_empty() { String::new() } else { format!(" {}", some(keys, first(FIRST_URLS))) };
        // `adds items; adds, removes steps`: the lists with the same words together.
        let mut same: Vec<(&[&str], Vec<String>)> = Vec::new();
        for (list, does) in &self.lists {
            match same.iter_mut().find(|s| s.0 == does.as_slice()) {
                Some(s) => s.1.push(list.clone()),
                None => same.push((does, vec![list.clone()])),
            }
        }
        let does = if same.is_empty() { format!("{}{}", words(&self.does), named(self.keys.iter().cloned().collect())) } else { same.into_iter().map(|(does, lists)| format!("{}{}", words(does), named(lists))).collect::<Vec<_>>().join("; ") };
        println!("    {}  {does}  {}", rep.b(name(rep, self.node)), rep.d(&place(rep, self.node, rep.line_of(self.node))));
        for s in self.starts.iter().take(first(FIRST)) {
            println!("      started by  {}", s.text(rep, locale, first(FIRST_URLS)));
        }
        if self.starts.len() > first(FIRST) {
            println!("      {}", rep.d(&format!("+{} more (--all lists them)", self.starts.len() - FIRST)));
        }
        if self.starts.is_empty() && self.does != ["give"] {
            println!("      {}", rep.d("nothing found that starts it"));
        }
    }
}

impl Reader {
    fn text(&self, rep: &Report, all: bool) {
        let first = if all { usize::MAX } else { FIRST_URLS };
        let mut on = vec![on(rep, &self.screens, first)];
        on.extend((!self.entries.is_empty()).then(|| format!("behind {}", some(self.entries.iter().map(|&i| entry(rep, i)).collect(), first))));
        on.retain(|s| !s.is_empty());
        let sql = rep.file(rep.built.graph.node_file[self.node as usize]).ends_with(".sql");
        let on = if on.is_empty() { rep.d(if sql { "in the database" } else { "on no screen found" }) } else { on.join(", ") };
        let keys = if self.keys.is_empty() { String::new() } else { format!("  {}", some(self.keys.iter().cloned().collect(), first)) };
        // Only for a store, where most reads draw again.
        let once = if self.live || self.keys.is_empty() { "" } else { " (once, when it runs)" };
        println!("    {}{keys}{once}  {}  {on}", rep.b(name(rep, self.node)), rep.d(&place(rep, self.node, rep.line_of(self.node))));
    }
}

impl View {
    pub fn text(&self, rep: &Report, locale: Option<&Value>, all: bool) {
        let first = if all { usize::MAX } else { FIRST };
        let at = self.data.node().map_or_else(String::new, |n| format!("  {}", rep.d(&place(rep, n, rep.line_of(n)))));
        println!("{}{at}", rep.b(&format!("{} {}", self.data.kind(), self.data.name(rep))));
        if let Some(k) = &self.kept {
            println!("  Kept on the device{}", k.place());
        }
        let more = |n: usize| {
            if n > first {
                println!("    {}", rep.d(&format!("+{} more (--all lists them)", n - first)));
            }
        };
        let saved = match self.data {
            Data::Query(_) => "Refreshed by",
            Data::Context(_) => "Given by",
            _ => "Saved by",
        };
        println!("  {saved}{}", if self.savers.is_empty() { " nothing that waterline can see".into() } else { format!(" {}", plural(self.savers.len(), "declaration")) });
        self.savers.iter().take(first).for_each(|s| s.text(rep, locale, all));
        more(self.savers.len());
        println!("  Read by{}", if self.readers.is_empty() { " nothing that waterline can see".into() } else { format!(" {}", plural(self.readers.len(), "declaration")) });
        self.readers.iter().take(first).for_each(|r| r.text(rep, all));
        more(self.readers.len());
        if !self.unread.is_empty() {
            println!("  {}", rep.d(&format!("{} with a key that could not be read may read it too", plural(self.unread.len(), "query").replace("querys", "queries"))));
        }
    }

    pub fn json(&self, rep: &Report, locale: Option<&Value>) -> Value {
        let id = self.data.node().map(|n| rep.decl_id(n));
        json!({
            "kind": self.data.kind(),
            "name": self.data.name(rep),
            "id": id,
            "line": self.data.node().and_then(|n| rep.line_of(n)),
            "saved_by": self.savers.iter().map(|s| json!({
                "id": rep.decl_id(s.node),
                "line": rep.line_of(s.node),
                "does": s.does,
                "lists": s.lists.iter().map(|(name, does)| json!({ "name": name, "does": does })).collect::<Vec<_>>(),
                "keys": s.keys,
                "started_by": s.starts.iter().map(|x| x.json(rep, locale)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "read_by": self.readers.iter().map(|r| json!({
                "id": rep.decl_id(r.node),
                "line": rep.line_of(r.node),
                "keys": r.keys,
                "live": r.live,
                "screens": urls(rep, &r.screens.list),
                "later": urls(rep, &r.screens.later),
                "layouts": r.screens.layouts,
                "entries": r.entries.iter().map(|&i| entry(rep, i)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "on_device": self.kept.as_ref().map(Kept::json),
            "unread": self.unread.iter().map(|&n| rep.decl_id(n)).collect::<Vec<_>>(),
        })
    }
}

pub fn views_json(rep: &Report, views: &[View], locale: Option<&Value>) -> Value {
    json!({ "schema": SCHEMA, "waterline": VERSION, "build": BUILD, "commit": rep.commit, "data": views.iter().map(|v| v.json(rep, locale)).collect::<Vec<_>>() })
}

pub fn list_json(rep: &Report, rows: &[Row]) -> Value {
    let row = |r: &Row| json!({ "kind": r.kind, "name": r.name, "id": r.node.map(|n| rep.decl_id(n)), "saved_by": r.savers, "read_by": r.readers, "inside_database": r.inside, "on_device": r.kept.as_ref().map(Kept::json) });
    json!({ "schema": SCHEMA, "waterline": VERSION, "build": BUILD, "commit": rep.commit, "list": rows.iter().map(row).collect::<Vec<_>>() })
}

pub fn list_text(rep: &Report, rows: &[Row]) {
    for (kind, title) in [("table", "Tables"), ("view", "Views"), ("store", "Stores"), ("context", "Contexts"), ("query", "Query cache"), ("device", "On the device")] {
        let rows: Vec<&Row> = rows.iter().filter(|r| r.kind == kind).collect();
        if rows.is_empty() {
            continue;
        }
        println!("{}  {}", rep.b(title), rows.len());
        let wide = rows.iter().map(|r| r.name.len()).max().unwrap_or(0).min(48);
        for r in rows {
            let saved = match kind {
                "query" => "refreshed",
                "context" => "given",
                _ => "saved",
            };
            // Only what looks wrong: data that is kept but never shown.
            let note = match r.readers {
                0 if r.savers > 0 => "  nothing found that reads it",
                _ if r.inside => "  only inside the database",
                _ => "",
            };
            let kept = r.kept.as_ref().map_or_else(String::new, |k| format!(", kept on the device{}", k.place()));
            println!("  {:wide$}  {}", r.name, rep.d(&format!("{saved} by {}, read by {}{note}{kept}", r.savers, r.readers)));
        }
    }
    if rows.is_empty() {
        println!("No table, store or query key found");
    } else {
        println!("{}", rep.d("waterline --data NAME shows who saves one, what starts it and which screens show it"));
    }
}
