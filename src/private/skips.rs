//! For `--test-plan`: where a change has to do with a private field that leaves where it must not, or that one send lets go
//! while others to the same place take it out first.

use std::collections::{BTreeMap, BTreeSet};

use rustc_hash::FxHashSet as HashSet;
use serde_json::{Value, json};

use super::outs::Kind;
use super::{Clean, Found, Leaves, May};
use crate::report::Report;

const FIRST: usize = 3;

/// One place that some code sends to with the field, and some without.
struct Skip<'f> {
    field: &'f str,
    /// They take it out first.
    clean: Vec<&'f Clean>,
    /// They take it out in some cases, or of a part.
    some: Vec<&'f Leaves>,
    leaves: Vec<&'f Leaves>,
}

#[derive(Default)]
pub struct Skips {
    found: Vec<Found>,
    /// Declarations that changed.
    changed: HashSet<u32>,
}

fn touches(changed: &HashSet<u32>, node: u32, through: &[u32], by: &[u32]) -> bool {
    std::iter::once(&node).chain(through).chain(by).any(|n| changed.contains(n))
}

impl Skips {
    /// Nothing is read when the config names no field.
    pub fn find(rep: &Report, changed: impl Iterator<Item = u32>) -> Skips {
        let changed: HashSet<u32> = changed.collect();
        if changed.is_empty() || rep.cfg.private.is_empty() { Skips::default() } else { Skips { found: super::all(rep, Some(&changed)), changed } }
    }

    fn skips(&self) -> Vec<Skip<'_>> {
        let mut out = Vec::new();
        for f in &self.found {
            let mut by: BTreeMap<(Kind, &str), Skip> = BTreeMap::new();
            let new = || Skip { field: &f.field.name, clean: Vec::new(), some: Vec::new(), leaves: Vec::new() };
            for c in &f.clean {
                by.entry((c.out.kind, &c.out.to)).or_insert_with(new).clean.push(c);
            }
            for l in f.list.iter().filter(|l| l.may != May::Allowed) {
                let s = by.entry((l.out.kind, &l.out.to)).or_insert_with(new);
                if l.step { &mut s.some } else { &mut s.leaves }.push(l);
            }
            let leaks = |l: &Leaves| touches(&self.changed, l.node, &l.through, &[]);
            let own = |s: &Skip| s.clean.iter().any(|c| touches(&self.changed, c.node, &c.through, &c.by)) || s.some.iter().any(|l| touches(&self.changed, l.node, &l.through, &l.by));
            for mut s in by.into_values() {
                let with = s.clean.len() + s.some.len();
                let changed = s.leaves.iter().any(|l| leaks(l));
                // Where many send it with the field, the ones that take it out are the exception. A changed one is told all the same.
                if with > 0 && !s.leaves.is_empty() && (changed || s.leaves.len() <= with.max(FIRST) && own(&s)) {
                    s.leaves.sort_by_key(|l| !leaks(l));
                    out.push(s);
                }
            }
        }
        out
    }

    /// Where a changed declaration lets a field go that the config says must not, and that is not told as a skip.
    fn never(&self) -> Vec<(&str, &Leaves)> {
        let told: BTreeSet<*const Leaves> = self.skips().iter().flat_map(|s| &s.leaves).map(|l| *l as *const Leaves).collect();
        self.found
            .iter()
            .flat_map(|f| f.list.iter().map(move |l| (f.field.name.as_str(), l)))
            .filter(|(_, l)| l.may == May::Never && l.sometimes.is_empty() && touches(&self.changed, l.node, &l.through, &[]) && !told.contains(&(*l as *const Leaves)))
            .collect()
    }

    /// Where a changed declaration lets one go on a way that asks no check first.
    fn unasked(&self) -> Vec<(&str, &Leaves)> {
        let of = self.found.iter().flat_map(|f| f.list.iter().map(move |l| (f.field.name.as_str(), l)));
        of.filter(|(_, l)| l.unasked() && touches(&self.changed, l.node, &l.through, l.unasked.as_deref().unwrap_or(&[]))).collect()
    }

    pub fn text(&self, rep: &Report, all: bool) {
        let g = &rep.built.graph;
        let name = |n: u32| g.node_name[n as usize].as_str();
        let at = |n: u32, line: Option<u32>| format!("{}{}", rep.short(rep.file(g.node_file[n as usize])), line.map_or(String::new(), |l| format!(":{l}")));
        let first = if all { usize::MAX } else { FIRST };
        let more = |n: usize| if n > first { println!("    {}", rep.d(&format!("+{} more (--all lists them)", n - first))) };
        let some = |l: BTreeSet<&str>| crate::test_plan::some(&l.into_iter().collect::<Vec<_>>(), first);
        let (skips, never, unasked) = (self.skips(), self.never(), self.unasked());
        for s in skips.iter().take(first) {
            let with: BTreeSet<u32> = s.clean.iter().map(|c| c.node).chain(s.some.iter().map(|l| l.node)).collect();
            // One with two sends is named for the one without the step, when others are there to show it.
            let only: BTreeSet<u32> = with.iter().copied().filter(|n| !s.leaves.iter().any(|l| l.node == *n)).collect();
            let of: BTreeSet<&str> = if only.is_empty() { with } else { only }.into_iter().map(name).collect();
            let strong = of.len() > 1 && s.leaves.len() < of.len();
            println!("\n{}", rep.b(if strong { "One send leaves out a step the others take" } else { "Not every send takes out a private field" }));
            let by: BTreeSet<u32> = s.clean.iter().flat_map(|c| &c.by).chain(s.some.iter().flat_map(|l| &l.by)).copied().collect();
            let own = s.clean.iter().all(|c| c.by == [c.node]) && s.some.iter().all(|l| l.by == [l.node]);
            let to = &s.leaves[0].out.to;
            let one = of.len() == 1;
            let verb = match (own, one) {
                (true, true) => "takes out".to_string(),
                (true, false) => "take out".to_string(),
                _ => {
                    let by: Vec<String> = by.iter().map(|&n| format!("{} ({})", name(n), at(n, rep.line_of(n)))).collect();
                    format!("{} {} through {}, which takes out", if one { "sends" } else { "send" }, to, by.join(", "))
                }
            };
            // None of them always does.
            let cases = if s.clean.is_empty() { ", in some cases or of a part" } else { "" };
            println!("  {} {verb} {}{cases}", some(of), s.field);
            for l in s.leaves.iter().take(first) {
                println!("  {} {} {} with it  {}", rep.b(name(l.node)), if l.partly.is_empty() { "sends" } else { "may send" }, l.place(), rep.d(&at(l.node, Some(l.line))));
            }
            more(s.leaves.len());
            let senders: BTreeSet<&str> = s.leaves.iter().map(|l| name(l.node)).collect();
            println!("    {}", rep.d(&format!("test: give it a {}, run {}, and check what is sent", s.field, some(senders))));
        }
        more(skips.len());
        if !never.is_empty() {
            println!("\n{}", rep.b("A private field goes where it must not"));
            for (field, l) in never.iter().take(first) {
                let may = if l.named { "sends" } else { "may send" };
                let through = if l.through.is_empty() { String::new() } else { format!(" through {}", super::out::names(rep, &l.through)) };
                println!("  {} {may} {field} to {}{through}  {}", rep.b(name(l.node)), l.place(), rep.d(&at(l.node, Some(l.line))));
            }
            more(never.len());
        }
        if !unasked.is_empty() {
            println!("\n{}", rep.b("A private field leaves, and nothing asks first"));
            for (field, l) in unasked.iter().take(first) {
                let from = l.unasked.as_ref().filter(|u| **u != [l.node]).map_or(String::new(), |u| format!(" when it comes from {}", crate::test_plan::some(&u.iter().map(|&n| name(n)).collect::<Vec<_>>(), if all { usize::MAX } else { 2 })));
                let may = if l.named { "sends" } else { "may send" };
                println!("  {} {may} {field} to {}{from}  {}", rep.b(name(l.node)), l.place(), rep.d(&at(l.node, Some(l.line))));
                let checks: Vec<&str> = rep.cfg.private.iter().filter(|g| g.fields.iter().any(|f| f == field)).flat_map(|g| &g.asked_by).map(|c| c.rsplit(':').next().unwrap_or(c)).collect();
                println!("    {}", rep.d(&format!("not asked: {}. Right if the person was asked in another way", crate::test_plan::some(&checks, first))));
            }
            more(unasked.len());
        }
    }

    pub fn json(&self, rep: &Report) -> Value {
        let skips = self.skips().into_iter().map(|s| json!({
            "field": s.field,
            "kind": s.leaves[0].out.kind.word(),
            "to": s.leaves[0].out.to,
            "taken_out": s.clean.iter().map(|c| super::out::clean(rep, c)).collect::<Vec<_>>(),
            "sometimes_taken_out": s.some.iter().map(|l| super::out::leaf(rep, l)).collect::<Vec<_>>(),
            "leaves": s.leaves.iter().map(|l| super::out::leaf(rep, l)).collect::<Vec<_>>(),
        }));
        let with_field = |(field, l): (&str, &Leaves)| {
            let mut v = super::out::leaf(rep, l);
            v["field"] = json!(field);
            v
        };
        let never: Vec<Value> = self.never().into_iter().map(with_field).collect();
        let unasked: Vec<Value> = self.unasked().into_iter().map(with_field).collect();
        json!({ "skips": skips.collect::<Vec<_>>(), "never": never, "unasked": unasked })
    }
}
