//! A new "no": `useAgreed` gave `true`, `false` or `undefined`, and now also `null` for a read that failed. A caller
//! written before that checks `undefined` and then `!agreed`, so it takes `null` for `false` and deletes. TypeScript
//! accepts it. Or it only waits while the answer is `undefined`, and `null` gets past that. Said only with a caller that
//! deletes, clears, signs out, saves, sends or asks for the new value as it does for one that the function gave before.

use std::collections::BTreeSet;

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use serde_json::{Value, json};

use super::acts::Act;
use super::answers::{self, No};
use super::past::Past;
use super::{FIRST, Finder, Of, THROUGH, asked, join, lines_of};
use crate::diff::Touched;
use crate::props;
use crate::report::Report;
use crate::test_plan::{Form, Item, ask, in_tests};

/// A caller that takes the new value for an older one.
pub struct Caller {
    node: u32,
    /// The older ones for which it does the same. Empty for one that it only kept out before.
    like: Vec<No>,
    past: Option<Past>,
    acts: Vec<Act>,
    /// The change touches it too, and it does not ask for the new value.
    changed: bool,
    through: Vec<u32>,
}

pub struct Gained {
    node: u32,
    no: No,
    line: u32,
    callers: Vec<Caller>,
}

impl Caller {
    fn is_strong(&self) -> bool {
        self.acts[0].is_strong()
    }
}

/// A function whose callers are looked at next: the place in the list, the older values that reach it as they are, and
/// the functions before it.
struct Next {
    at: usize,
    node: u32,
    olds: Vec<No>,
    way: Vec<u32>,
}

/// `diff`: its text, with no lines around the changes.
pub fn find(rep: &Report, items: &[Item], users: &[Vec<u32>], touched: Option<&Touched>, diff: Option<&str>) -> Vec<Gained> {
    let (Some(touched), Some(diff)) = (touched, diff) else { return Vec::new() };
    let g = &rep.built.graph;
    let file = |n: u32| rep.file(g.node_file[n as usize]);
    // A new file, and a new function, have no callers that knew it before.
    let lines = |n: u32| touched.get(file(n)).and_then(|l| l.as_deref());
    let code = items.iter().filter(|it| matches!(it.form, Some(Form::Code | Form::Hook))).map(|it| it.node);
    let nodes: BTreeSet<u32> = code.filter(|&n| asked(rep, n) && lines(n).is_some() && !in_tests(file(n))).collect();
    if nodes.is_empty() {
        return Vec::new();
    }
    let mut fd = Finder::new(rep, users);
    fd.load(nodes.iter().map(|&n| g.node_file[n as usize]));
    // Only a line that says one of these can add one, and most changes have none.
    let may = |n: &u32| {
        let of: Vec<(u32, u32)> = lines(*n).unwrap_or_default().iter().filter(|&&l| ask(rep, *n).ranges.iter().any(|&(a, b)| a <= l && l <= b)).map(|&l| (l, l)).collect();
        let text = lines_of(&fd.texts[&g.node_file[*n as usize]], &of);
        ["null", "undefined", "false", "boolean", "return;", "return\n", "useState", "?."].iter().any(|w| text.contains(w))
    };
    let nodes: Vec<u32> = nodes.iter().copied().filter(may).collect();
    if nodes.is_empty() {
        return Vec::new();
    }
    let hunks = props::hunks(diff);
    let mut out: Vec<Gained> = Vec::new();
    let mut next: Vec<Next> = Vec::new();
    for of in nodes.chunk_by(|a, b| g.node_file[*a as usize] == g.node_file[*b as usize]) {
        let path = file(of[0]);
        let now = &fd.texts[&g.node_file[of[0] as usize]];
        let Some(was) = hunks.get(path).and_then(|h| props::undo(now, h)) else { continue };
        let names: Vec<&str> = of.iter().map(|&n| g.node_name[n as usize].as_str()).collect();
        let (was, now) = (answers::kinds(path, &was, &names), answers::kinds(path, now, &names));
        for ((&node, was), now) in of.iter().zip(was).zip(now) {
            // Without a "no" before, its callers did not ask, and TypeScript says so.
            let (Some(was), Some(now)) = (was.filter(|w| !w.is_empty()), now) else { continue };
            for (&no, &line) in now.iter().filter(|(no, _)| !was.contains_key(no)) {
                next.push(Next { at: out.len(), node, olds: was.keys().copied().collect(), way: Vec::new() });
                out.push(Gained { node, no, line, callers: Vec::new() });
            }
        }
    }
    let mut seen: HashSet<(usize, u32)> = HashSet::default();
    let mut known = HashMap::default();
    for _ in 0..=THROUGH {
        next.retain(|n| seen.insert((n.at, n.node)));
        if next.is_empty() {
            break;
        }
        fd.name_exports(&next.iter().map(|n| n.node).collect::<Vec<_>>());
        // The new value first, then each older one.
        let one = |node, no, olds| Of { node, no, only: None, olds };
        let of: Vec<Of> = next.iter().flat_map(|n| std::iter::once(one(n.node, out[n.at].no, n.olds.clone())).chain(n.olds.iter().map(move |&no| one(n.node, no, Vec::new())))).collect();
        let mut found = fd.uses(&of).into_iter();
        let mut after = Vec::new();
        for n in next {
            let new = found.next().unwrap_or_default();
            let old: Vec<(No, Vec<(u32, super::Use)>)> = n.olds.iter().map(|&o| (o, found.next().unwrap_or_default())).collect();
            for (by, u) in new.into_iter().filter(|(by, _)| *by != n.node) {
                let changed = touched.get(file(by)).is_some_and(|l| l.as_ref().is_none_or(|l| l.iter().any(|l| (u.lines.0..=u.lines.1).contains(l))));
                if changed && (u.knows || !asked_before(&fd, &hunks, by, n.node)) {
                    continue;
                }
                let same = |o: No| old.iter().filter(move |x| x.0 == o).flat_map(|x| &x.1).filter(|(b, v)| *b == by && v.at == u.at);
                if u.hands_on == Some(out[n.at].no) && asked(rep, by) {
                    let olds: Vec<No> = n.olds.iter().copied().filter(|&o| same(o).any(|(_, v)| v.hands_on == Some(o))).collect();
                    after.push(Next { at: n.at, node: by, olds, way: n.way.iter().copied().chain([by]).collect() });
                }
                let like = |a: &Act| n.olds.iter().copied().filter(|&o| same(o).any(|(_, v)| v.acts.iter().any(|b| b.line == a.line && b.what == a.what))).collect::<Vec<No>>();
                let mut acts: Vec<(Vec<No>, Act)> = u.acts.into_iter().map(|a| (like(&a), a)).filter(|(l, _)| !l.is_empty()).collect();
                // Who compares with `true` or `false` by name thought of other values.
                acts.retain(|(_, a)| !a.named && a.check.as_ref().is_none_or(|name| fd.saves(by, name, &mut known)));
                acts.sort_by_key(|(_, a)| (!a.is_strong(), a.does, a.line));
                let past = u.past.into_iter().next().filter(|_| !acts.first().is_some_and(|a| a.1.is_strong()));
                if let Some(p) = past {
                    out[n.at].callers.push(Caller { node: by, like: Vec::new(), acts: p.acts.clone(), past: Some(p), changed, through: n.way.clone() });
                    continue;
                }
                let Some(like) = acts.first().map(|a| a.0.clone()) else { continue };
                let acts: Vec<Act> = acts.into_iter().map(|a| a.1).collect();
                out[n.at].callers.push(Caller { node: by, like, acts, past: None, changed, through: n.way.clone() });
            }
        }
        next = after;
    }
    out.retain(|s| !s.callers.is_empty());
    out.iter_mut().for_each(|s| s.callers.sort_by_key(|c| (!c.is_strong(), c.changed, c.through.len(), rep.decl_id(c.node))));
    out.sort_by_key(|s| (!s.callers[0].is_strong(), s.callers[0].changed, rep.decl_id(s.node), s.no));
    out
}

/// Whether the old file of `by` named the function. Who writes a new call has its new type in view.
fn asked_before(fd: &Finder, hunks: &HashMap<String, Vec<props::Hunk>>, by: u32, node: u32) -> bool {
    let f = fd.file(by);
    let was = hunks.get(fd.rep.file(f)).zip(fd.texts.get(&f)).and_then(|(h, now)| props::undo(now, h));
    was.is_some_and(|t| t.contains(fd.name(node)))
}

fn words(list: &[No]) -> String {
    join(&list.iter().map(|n| n.word().to_string()).collect::<Vec<_>>(), "and")
}

pub fn text(rep: &Report, list: &[Gained], all: bool) {
    if list.is_empty() {
        return;
    }
    let few = if all { usize::MAX } else { FIRST };
    let name = |n: u32| rep.built.graph.node_name[n as usize].as_str();
    let file = |n: u32| rep.file(rep.built.graph.node_file[n as usize]);
    println!("\n{}", rep.b("New answer"));
    for s in list.iter().take(few) {
        let no = s.no.word();
        println!("  {} can now also answer {no}  {}", name(s.node), rep.d(&format!("{}:{}", file(s.node), s.line)));
        for c in s.callers.iter().take(few) {
            let through = if c.through.is_empty() { String::new() } else { format!(" through {}", c.through.iter().map(|&t| name(t)).collect::<Vec<_>>().join(", ")) };
            let acts: Vec<&Act> = c.acts.iter().filter(|a| a.is_strong() == c.is_strong()).collect();
            let what: Vec<String> = acts.iter().take(few).map(|a| a.said()).collect();
            let more = if acts.len() > few { format!(", +{} more", acts.len() - few) } else { String::new() };
            let how = match &c.past {
                Some(p) => {
                    let why = if p.stops.contains(&No::Undefined) { "waits for an answer".into() } else { format!("keeps {} out", words(&p.stops)) };
                    format!(": {no} gets past {} (:{}), which {why}, and then", p.check.0, p.check.1)
                }
                None => format!(" takes {no} for {} ({}, :{})", words(&c.like), acts[0].test.0, acts[0].test.1),
            };
            let along = if c.changed { format!(" (changed too, and doesn't ask for {no})") } else { String::new() };
            println!("    {}{along}{through}{how}: {}{more}  {}", name(c.node), what.join(", "), rep.d(&format!("{}:{}", file(c.node), acts[0].line)));
        }
        if s.callers.len() > few {
            println!("    {}", rep.d(&format!("+{} more callers (--all lists them)", s.callers.len() - few)));
        }
        if s.callers[0].is_strong() {
            println!("    test: let it answer {no}, then check that nothing is deleted, cleared or signed out");
        } else {
            println!("    is that right for {no}?");
        }
    }
    if list.len() > few {
        println!("  {}", rep.d(&format!("+{} more (--all lists them)", list.len() - few)));
    }
}

pub fn json(rep: &Report, list: &[Gained]) -> Value {
    let caller = |c: &Caller| {
        json!({
            "id": rep.decl_id(c.node),
            "file": rep.file(rep.built.graph.node_file[c.node as usize]),
            "takes_it_for": c.like.iter().map(|n| n.word()).collect::<Vec<_>>(),
            "gets_past": c.past.as_ref().map(|p| json!({ "condition": p.check.0, "line": p.check.1, "keeps_out": p.stops.iter().map(|n| n.word()).collect::<Vec<_>>() })),
            "through": c.through.iter().map(|&t| rep.decl_id(t)).collect::<Vec<_>>(),
            "changed": c.changed,
            "loses": c.is_strong(),
            "acts": c.acts.iter().map(|a| json!({ "does": a.does.word(), "what": a.what, "line": a.line, "offered": a.offered, "condition": c.past.is_none().then_some(&a.test.0), "condition_line": c.past.is_none().then_some(a.test.1) })).collect::<Vec<_>>(),
        })
    };
    list.iter()
        .map(|s| {
            json!({
                "id": rep.decl_id(s.node),
                "file": rep.file(rep.built.graph.node_file[s.node as usize]),
                "line": s.line,
                "answer": s.no.word(),
                "callers": s.callers.iter().map(caller).collect::<Vec<_>>(),
            })
        })
        .collect()
}
