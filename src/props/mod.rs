//! For `--review` and `--scenarios` on a diff: which screens can show an edit that only some callers of a component
//! exercise. An edit inside `{warning && ...}` shows only where a caller passes `warning`, so a screen whose call leaves
//! it out reaches the component and still shows nothing new.
//!
//! `edit` reads what a caller must pass for each edit to show; `calls` reads what each caller passes. Here the two meet:
//! every edit gets the screens that draw a caller, with how sure it is that the call shows the edit. Only a literal in
//! the call is sure. A spread, a wrapper that hands on its own prop and a use that is not a plain element are unknown,
//! never a yes. This only orders the screens to open: what a change reaches stays the same.

mod calls;
mod edit;

pub use edit::{Hunk, declared, parse as hunks, undo};

use std::collections::BTreeMap;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use rayon::prelude::*;

use waterline_core::{Timing, label_has};

use crate::report::Report;

/// A literal in the source.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Lit {
    Str(String),
    Num(f64),
    Bool(bool),
}

/// What an expression gives, as far as the source tells.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Val {
    /// The call does not name the prop.
    Absent,
    Undefined,
    Null,
    Lit(Lit),
    /// An object, a function or an element: never empty.
    Solid,
    /// Supplied, with a value known only when it runs.
    Dynamic,
    /// Not known whether it is supplied at all.
    Unsure,
}

/// What must be true of a prop.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Test {
    /// Neither undefined nor null (or, when false, one of them).
    Set(bool),
    Truthy(bool),
    Is(Lit, bool),
    /// Left out, so its default is used.
    Defaulted,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Want {
    pub prop: String,
    pub test: Test,
    /// The value the component gives the prop when the call leaves it out.
    pub default: Option<Val>,
    /// The type says every call passes it, so whether one does is no question.
    pub required: bool,
}

/// How sure it is that a call shows an edit, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sure {
    No,
    Unknown,
    /// The prop is passed, and its value is known only when it runs.
    Value,
    Yes,
}

impl Sure {
    pub fn name(self) -> &'static str {
        match self {
            Sure::No => "no",
            Sure::Unknown => "unknown",
            Sure::Value => "value_unknown",
            Sure::Yes => "yes",
        }
    }
}

impl Want {
    fn on(&self, given: &Val) -> Sure {
        let yes = |b: bool| if b { Sure::Yes } else { Sure::No };
        if self.test == Test::Defaulted {
            return match given {
                Val::Absent | Val::Undefined => Sure::Yes,
                Val::Dynamic | Val::Unsure => Sure::Unknown,
                _ => Sure::No,
            };
        }
        let v = match (given, &self.default) {
            // What a default that is not a literal gives is not known.
            (Val::Absent | Val::Undefined, Some(Val::Dynamic)) => &Val::Unsure,
            (Val::Absent | Val::Undefined, Some(d)) => d,
            _ => given,
        };
        match (&self.test, v) {
            (_, Val::Unsure) => Sure::Unknown,
            (Test::Set(true) | Test::Truthy(true), Val::Dynamic) => Sure::Value,
            (_, Val::Dynamic) => Sure::Unknown,
            (Test::Set(s) | Test::Truthy(s) | Test::Is(_, s), Val::Absent | Val::Undefined | Val::Null) => yes(!s),
            (Test::Set(s), _) => yes(*s),
            (Test::Truthy(s), Val::Lit(l)) => yes(l.truthy() == *s),
            (Test::Truthy(s), Val::Solid) => yes(*s),
            (Test::Is(want, s), Val::Lit(l)) => yes((want == l) == *s),
            (Test::Is(_, s), Val::Solid) => yes(!s),
            (Test::Defaulted, _) => Sure::Unknown,
        }
    }

    /// The callers differ in it, or none is known to pass a prop that can be left out. When every caller passes it, or
    /// must, there is no better screen to choose.
    fn is_asked(&self, calls: &[calls::Call]) -> bool {
        let mut sure = calls.iter().map(|c| self.on(&c.gives(&self.prop)));
        let Some(first) = sure.next() else { return false };
        sure.any(|s| s != first) || (first < Sure::Value && !self.required)
    }

    /// `warning`, `no warning`, `variant="danger"`: after "with".
    fn text(&self) -> String {
        let p = &self.prop;
        match &self.test {
            Test::Set(true) | Test::Truthy(true) => p.clone(),
            Test::Set(false) | Test::Truthy(false) | Test::Defaulted => format!("no {p}"),
            Test::Is(l, true) => format!("{p}={}", l.text()),
            Test::Is(l, false) => format!("{p} other than {}", l.text()),
        }
    }
}

impl Lit {
    fn truthy(&self) -> bool {
        match self {
            Lit::Str(s) => !s.is_empty(),
            Lit::Num(n) => *n != 0.0 && !n.is_nan(),
            Lit::Bool(b) => *b,
        }
    }

    fn text(&self) -> String {
        match self {
            Lit::Str(s) => format!("{s:?}"),
            Lit::Num(n) => format!("{{{n}}}"),
            Lit::Bool(b) => format!("{{{b}}}"),
        }
    }
}

/// What one edit asks of a call.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Edit {
    /// All needed for the edit to show. Empty: any caller shows it, as far as the source tells.
    pub must: Vec<Want>,
    /// Props the edit also reads: a caller that passes more of them shows more of it.
    pub more: Vec<Want>,
}

/// A screen that draws a caller, and that caller's best call.
struct Shown {
    screen: u32,
    platform: Option<String>,
    sure: Sure,
    file: String,
    line: u32,
}

/// One edit that only some calls show.
pub struct Part {
    component: String,
    props: Vec<String>,
    shown: Vec<Shown>,
}

/// What a pick says of one edit: how sure it is that the screen shows it, and the call that says so.
pub struct Note<'p> {
    pub component: &'p str,
    pub props: &'p [String],
    pub sure: Sure,
    pub at: Option<(&'p str, u32)>,
}

impl Part {
    /// The best this screen does on a platform.
    pub fn on(&self, screen: u32, platform: &str) -> Note<'_> {
        let best = self
            .shown
            .iter()
            .filter(|s| s.screen == screen && label_has(s.platform.as_deref(), platform))
            .max_by_key(|s| (s.sure, std::cmp::Reverse((&s.file, s.line))));
        Note {
            component: &self.component,
            props: &self.props,
            sure: best.map_or(Sure::No, |s| s.sure),
            at: best.map(|s| (s.file.as_str(), s.line)),
        }
    }

    /// The best any screen does on a platform.
    pub fn best(&self, platform: &str) -> Sure {
        self.shown.iter().filter(|s| label_has(s.platform.as_deref(), platform)).map(|s| s.sure).max().unwrap_or(Sure::No)
    }
}

/// The edits of one changed component.
#[derive(Default)]
pub struct Parts {
    /// Edits only some calls show.
    pub parts: Vec<Part>,
    /// Props that other edits read: they break ties between screens.
    pub more: Vec<Part>,
    /// Every edit is one of `parts`: a screen that shows none of them does not show the change.
    pub only: bool,
}

/// Per changed declaration, its edits.
#[derive(Default)]
pub struct Props(HashMap<u32, Parts>);

impl Props {
    pub fn of(&self, node: u32) -> Option<&Parts> {
        self.0.get(&node)
    }
}

/// Read the edits since `base` (a commit) to the components among `starts`, and what their callers pass.
pub fn find(rep: &Report, starts: &[u32], base: &str) -> Props {
    let g = &rep.built.graph;
    let component = |n: u32| {
        let name = &g.node_name[n as usize];
        name == "default" || name.starts_with(|c: char| c.is_ascii_uppercase())
    };
    let mut files: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
    for &n in starts.iter().filter(|&&n| component(n) && !rep.built.types.contains(&n) && !rep.built.reexports.contains(&n)) {
        files.entry(rep.file(g.node_file[n as usize])).or_default().push(n);
    }
    // An element needs one of these files.
    files.retain(|f, _| [".tsx", ".jsx", ".js"].iter().any(|e| f.ends_with(e)));
    if files.is_empty() {
        return Props::default();
    }
    let Ok(hunks) = edit::hunks(&rep.cfg.root, base, files.keys().copied()) else { return Props::default() };
    let read = |(file, nodes): (&&str, &Vec<u32>)| -> Vec<(u32, Vec<Edit>)> {
        let (Some(hunks), Ok(text)) = (hunks.get(*file), std::fs::read_to_string(rep.cfg.root.join(file))) else { return Vec::new() };
        let names: Vec<&str> = nodes.iter().map(|&n| g.node_name[n as usize].as_str()).collect();
        nodes.iter().copied().zip(edit::read(file, &text, hunks, &names)).collect()
    };
    let mut edits: Vec<(u32, Vec<Edit>)> = files.par_iter().flat_map_iter(read).collect();
    edits.retain(|(_, e)| e.iter().any(|e| !e.must.is_empty() || !e.more.is_empty()));
    if edits.is_empty() {
        return Props::default();
    }
    let nodes: Vec<u32> = edits.iter().map(|e| e.0).collect();
    let mut calls = calls::find(rep, &nodes);
    let mut out = HashMap::default();
    for (node, edits) in edits {
        let calls = calls.remove(&node).unwrap_or_default();
        let part = |wants: &[Want]| -> Option<Part> {
            let sure = |c: &calls::Call| wants.iter().map(|w| w.on(&c.gives(&w.prop))).min().unwrap_or(Sure::Yes);
            let asked: Vec<&Want> = wants.iter().filter(|w| w.is_asked(&calls)).collect();
            if asked.is_empty() {
                return None;
            }
            let mut best: HashMap<u32, (Sure, &calls::Call)> = HashMap::default();
            for c in &calls {
                let s = sure(c);
                let b = best.entry(c.node).or_insert((s, c));
                if s > b.0 {
                    *b = (s, c);
                }
            }
            let mut shown = Vec::new();
            for level in [Sure::Yes, Sure::Value, Sure::Unknown] {
                let mut from: Vec<u32> = best.iter().filter(|(_, b)| b.0 == level).map(|(&n, _)| n).collect();
                from.sort_unstable();
                if from.is_empty() {
                    continue;
                }
                for h in rep.engine.impact(&from).draws.into_iter().filter(|h| h.timing != Timing::Later) {
                    let Some((_, c)) = h.chain.last().and_then(|n| best.get(n)) else { continue };
                    shown.push(Shown { screen: h.screen, platform: h.platform, sure: level, file: c.file.clone(), line: c.line });
                }
            }
            Some(Part { component: g.node_name[node as usize].clone(), props: asked.iter().map(|w| w.text()).collect(), shown })
        };
        let mut p = Parts::default();
        let mut seen: Vec<&[Want]> = Vec::new();
        let mut anywhere = false;
        for e in &edits {
            if e.must.is_empty() {
                anywhere = true;
            } else if !seen.contains(&e.must.as_slice()) {
                seen.push(&e.must);
                match part(&e.must) {
                    Some(x) => p.parts.push(x),
                    None => anywhere = true,
                }
            }
        }
        let mut read: HashSet<&str> = HashSet::default();
        for w in edits.iter().flat_map(|e| &e.more).filter(|w| read.insert(&w.prop)) {
            p.more.extend(part(std::slice::from_ref(w)));
        }
        p.only = !anywhere && !p.parts.is_empty();
        out.insert(node, p);
    }
    Props(out)
}
