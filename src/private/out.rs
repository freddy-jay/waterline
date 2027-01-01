//! The text and the JSON of private fields in `--data`.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::outs::{KINDS, Kind};
use super::{Clean, Found, Leaves, May, Trail};
use crate::report::Report;

const FIRST: usize = 8;

pub(super) fn names(rep: &Report, list: &[u32]) -> String {
    list.iter().map(|&n| rep.built.graph.node_name[n as usize].as_str()).collect::<Vec<_>>().join(", ")
}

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
    pub(super) fn place(&self) -> String {
        if self.out.kind != Kind::Database || self.under.is_empty() {
            return self.out.to.clone();
        }
        self.under.iter().map(|u| format!("{}.{u}", self.out.to)).collect::<Vec<_>>().join(", ")
    }

    /// What takes the field out in some cases, also where the code does not choose between two values: `if (gift) row = bare(row)`.
    fn in_some(&self) -> &[u32] {
        if self.step && self.partly.is_empty() { &self.by } else { &self.sometimes }
    }

    /// There is a way to it on which no check is asked.
    pub(super) fn unasked(&self) -> bool {
        self.unasked.as_ref().is_some_and(|l| !l.is_empty())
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
        let through = if self.through.is_empty() { String::new() } else { format!(" through {}", names(rep, &self.through)) };
        let maybe = if self.named { "" } else { "  may carry it" };
        let some = if self.in_some().is_empty() { String::new() } else if self.in_some() == [self.node] { "  taken out in some cases".into() } else { format!("  taken out in some cases by {}", names(rep, self.in_some())) };
        let part = match self.partly.as_slice() {
            [] => String::new(),
            [n] if *n == self.node => "  taken out of a part, the rest is not known".into(),
            l => format!("  taken out of a part by {}, the rest is not known", names(rep, l)),
        };
        let asked = match &self.unasked {
            None => String::new(),
            Some(l) if l.is_empty() => "  asks first".into(),
            Some(l) if *l == [self.node] => "  nothing asks first".into(),
            Some(l) => format!("  nothing asks first when it comes from {}", crate::test_plan::some(&l.iter().map(|&n| g.node_name[n as usize].as_str()).collect::<Vec<_>>(), 2)),
        };
        println!("      {}  {}{through}  {}{maybe}{some}{part}{asked}{may}", self.place(), rep.b(name), rep.d(&at));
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
            println!("  {}", nothing(f));
        }
        if !f.list.is_empty() {
            leaves(rep, f, all);
        }
        if !f.clean.is_empty() {
            println!("  Taken out first in {}", places(f.clean.len()));
            let first = if all { usize::MAX } else { FIRST };
            for c in f.clean.iter().take(first) {
                let by = if c.by == [c.node] { "by itself".to_string() } else { format!("by {}", names(rep, &c.by)) };
                let g = &rep.built.graph;
                let at = format!("{}:{}", rep.short(rep.file(g.node_file[c.node as usize])), c.line);
                println!("      {}  {} {by}  {}", c.out.to, rep.b(&g.node_name[c.node as usize]), rep.d(&at));
            }
            if f.clean.len() > first {
                println!("      {}", rep.d(&format!("+{} more (--all lists them)", f.clean.len() - first)));
            }
        }
        trails(rep, f, all);
    }
}

/// For a field that no place was found for. Code that names it may still send it in a way that is not followed.
fn nothing(f: &Found) -> String {
    match f.trails.len() {
        0 if f.clean.is_empty() && f.more.is_empty() => "No code outside types and tests names it".into(),
        0 if f.more.is_empty() => "Every send that was found takes it out first".into(),
        _ => "Not seen to leave the device, but not every way was followed to its end".into(),
    }
}

fn trails(rep: &Report, f: &Found, all: bool) {
    if !f.more.is_empty() {
        let g = &rep.built.graph;
        let names: BTreeSet<&str> = f.more.iter().map(|m| g.node_name[m.0 as usize].as_str()).collect();
        println!("  Not followed further: {} {} called from more places than were looked at", crate::test_plan::some(&names.iter().copied().collect::<Vec<_>>(), 3), if names.len() == 1 { "is" } else { "are" });
    }
    if f.trails.is_empty() {
        return;
    }
    println!("  {} in {}, not followed to a send", if f.list.is_empty() && f.clean.is_empty() { "Named" } else { "Also named" }, places(f.trails.len()));
    let first = if all { usize::MAX } else if f.list.is_empty() { FIRST } else { 3 };
    for t in f.trails.iter().take(first) {
        let g = &rep.built.graph;
        let name = |n: u32| match g.node_name[n as usize].as_str() {
            waterline_core::INIT => "top-level code",
            x => x,
        };
        let at = format!("{}:{}", rep.short(rep.file(g.node_file[t.node as usize])), t.line);
        let by = if t.by.is_empty() { String::new() } else { format!("  used by {}", crate::test_plan::some(&t.by.iter().map(|&n| name(n)).collect::<Vec<_>>(), if all { usize::MAX } else { 3 })) };
        println!("      {}  {}{by}", rep.b(name(t.node)), rep.d(&at));
    }
    if f.trails.len() > first {
        println!("      {}", rep.d(&format!("+{} more (--all lists them)", f.trails.len() - first)));
    }
}

fn leaves(rep: &Report, f: &Found, all: bool) {
    let never = f.list.iter().filter(|l| l.may == May::Never).count();
    let mut note = if never > 0 { format!(", {never} where it must not") } else { String::new() };
    let unasked = f.list.iter().filter(|l| l.unasked()).count();
    if unasked > 0 {
        note += &format!(", {unasked} where nothing asks first");
    }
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

fn ids(rep: &Report, list: &[u32]) -> Vec<String> {
    list.iter().map(|&n| rep.decl_id(n)).collect()
}

pub(super) fn leaf(rep: &Report, l: &Leaves) -> Value {
    let file = rep.file(rep.built.graph.node_file[l.node as usize]);
    json!({ "kind": l.out.kind.word(), "to": l.out.to, "under": l.under, "id": rep.decl_id(l.node), "file": file, "line": l.line, "through": ids(rep, &l.through), "named": l.named, "sometimes_taken_out_by": ids(rep, l.in_some()), "partly_taken_out_by": ids(rep, &l.partly), "may": l.may.word(), "asked": l.unasked.as_ref().map(Vec::is_empty), "unasked_from": ids(rep, l.unasked.as_deref().unwrap_or(&[])) })
}

pub(super) fn clean(rep: &Report, c: &Clean) -> Value {
    let file = rep.file(rep.built.graph.node_file[c.node as usize]);
    json!({ "kind": c.out.kind.word(), "to": c.out.to, "id": rep.decl_id(c.node), "file": file, "line": c.line, "through": ids(rep, &c.through), "taken_out_by": ids(rep, &c.by) })
}

fn trail(rep: &Report, t: &Trail) -> Value {
    json!({ "id": rep.decl_id(t.node), "file": rep.file(rep.built.graph.node_file[t.node as usize]), "line": t.line, "gives": t.gives, "used_by": ids(rep, &t.by) })
}

pub fn json(rep: &Report, list: &[Found]) -> Value {
    let one = |f: &Found| json!({ "field": f.field.name, "leaves": f.list.iter().map(|l| leaf(rep, l)).collect::<Vec<_>>(), "taken_out": f.clean.iter().map(|c| clean(rep, c)).collect::<Vec<_>>(), "not_followed": ids(rep, &f.more.iter().map(|m| m.0).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>()), "also_named": f.trails.iter().map(|t| trail(rep, t)).collect::<Vec<_>>() });
    list.iter().map(one).collect()
}

pub fn list_json(list: &[Found]) -> Value {
    list.iter().map(|f| json!({ "field": f.field.name, "leaves": f.list.len(), "never": f.list.iter().filter(|l| l.may == May::Never).count(), "also_named": f.trails.len() })).collect()
}

pub fn list_text(rep: &Report, list: &[Found]) {
    if list.is_empty() {
        return;
    }
    println!("{}  {}", rep.b("Private fields"), list.len());
    for f in list {
        let kinds: Vec<String> = KINDS.iter().filter_map(|k| Some((k, f.list.iter().filter(|l| l.out.kind == *k).count())).filter(|k| k.1 > 0)).map(|(k, n)| format!("{} {n}", k.many())).collect();
        let where_ = if kinds.is_empty() && f.trails.is_empty() { nothing(f).to_lowercase() } else if kinds.is_empty() { format!("not seen to leave, but named in {}", places(f.trails.len())) } else { format!("leaves through {}", kinds.join(", ")) };
        println!("  {}  {}", f.field.name, rep.d(&where_));
    }
}
