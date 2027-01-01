//! The text and the JSON of private fields in `--data`.

use serde_json::{Value, json};

use super::outs::{KINDS, Kind};
use super::{Found, Leaves, May};
use crate::report::Report;

const FIRST: usize = 8;

fn places(n: usize) -> String {
    format!("{n} place{}", if n == 1 { "" } else { "s" })
}

impl May {
    fn word(self) -> &'static str {
        match self {
            May::Never => "never",
            May::Unsaid => "unsaid",
            May::Allowed => "allowed",
        }
    }
}

impl Leaves {
    /// `console.log`, or `orders.state` for a column.
    fn place(&self) -> String {
        if self.out.kind != Kind::Database || self.under.is_empty() {
            return self.out.to.clone();
        }
        self.under.iter().map(|u| format!("{}.{u}", self.out.to)).collect::<Vec<_>>().join(", ")
    }

    fn text(&self, rep: &Report) {
        let g = &rep.built.graph;
        let name = match g.node_name[self.node as usize].as_str() {
            waterline_core::INIT => "top-level code",
            x => x,
        };
        let at = format!("{}:{}", rep.short(rep.file(g.node_file[self.node as usize])), self.line);
        let may = match self.may {
            May::Never => "  must not go there",
            May::Unsaid => "",
            May::Allowed => "  allowed",
        };
        println!("      {}  {}  {}{may}", self.place(), rep.b(name), rep.d(&at));
    }
}

/// `after`: something else is printed above it.
pub fn text(rep: &Report, list: &[Found], all: bool, after: bool) {
    for (i, f) in list.iter().enumerate() {
        if after || i > 0 {
            println!();
        }
        println!("{}", rep.b(&format!("private field {}", f.field.name)));
        if f.list.is_empty() {
            println!("  No log, report, request or save that names it was found");
            continue;
        }
        let never = f.list.iter().filter(|l| l.may == May::Never).count();
        let note = if never > 0 { format!(", {never} where it must not") } else { String::new() };
        println!("  Leaves the device in {}{note}", places(f.list.len()));
        for kind in KINDS {
            let of: Vec<&Leaves> = f.list.iter().filter(|l| l.out.kind == kind).collect();
            if of.is_empty() {
                continue;
            }
            println!("    {}", kind.many());
            let first = if all { usize::MAX } else { FIRST };
            of.iter().take(first).for_each(|l| l.text(rep));
            if of.len() > first {
                println!("      {}", rep.d(&format!("+{} more (--all lists them)", of.len() - first)));
            }
        }
    }
}

pub fn json(rep: &Report, list: &[Found]) -> Value {
    let g = &rep.built.graph;
    let one = |l: &Leaves| json!({ "kind": l.out.kind.word(), "to": l.out.to, "under": l.under, "id": rep.decl_id(l.node), "file": rep.file(g.node_file[l.node as usize]), "line": l.line, "may": l.may.word() });
    list.iter().map(|f| json!({ "field": f.field.name, "leaves": f.list.iter().map(one).collect::<Vec<_>>() })).collect()
}

pub fn list_json(list: &[Found]) -> Value {
    list.iter().map(|f| json!({ "field": f.field.name, "leaves": f.list.len(), "never": f.list.iter().filter(|l| l.may == May::Never).count() })).collect()
}

pub fn list_text(rep: &Report, list: &[Found]) {
    if list.is_empty() {
        return;
    }
    println!("{}  {}", rep.b("Private fields"), list.len());
    for f in list {
        let kinds: Vec<String> = KINDS.iter().filter_map(|k| Some((k, f.list.iter().filter(|l| l.out.kind == *k).count())).filter(|k| k.1 > 0)).map(|(k, n)| format!("{} {n}", k.many())).collect();
        let where_ = if kinds.is_empty() { "named in no log, report, request or save".to_string() } else { format!("leaves through {}", kinds.join(", ")) };
        println!("  {}  {}", f.field.name, rep.d(&where_));
    }
}
