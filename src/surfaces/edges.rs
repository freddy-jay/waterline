//! Edges with triggers: each move a declaration makes (`push`, `replace`, `link`, `opens`) resolved to a screen or a
//! surface, with the control that makes it. A move belongs to the screens that draw its declaration, and to the
//! surface its declaration is part of (a sheet's button moves from the sheet). A navigation in an imported function also
//! belongs to each declaration whose handler calls it.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use serde_json::{Value, json};

use super::triggers::{Label, Target, Trigger};
use super::{Surfaces, id_of, kind_static, lookup, owner_name, shown_title};
use crate::report::Report;

/// Where a move goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    Screen(u32),
    Surface(usize),
}

#[derive(Debug, Clone)]
pub struct Edge<'b> {
    /// The declaration that makes the move.
    pub owner: u32,
    pub line: u32,
    pub via: &'static str,
    pub to: To,
    pub trigger: Option<&'b Trigger>,
}

pub struct Edges<'b> {
    pub list: Vec<Edge<'b>>,
    /// Translation keys to text, from the configured locale file.
    locale: Option<Value>,
}

pub fn resolve<'b>(rep: &'b Report, surfaces: &Surfaces) -> Edges<'b> {
    let g = &rep.built.graph;
    let rules = &rep.cfg.surfaces;
    let locale = surfaces.locale.clone();
    let shown = |t: &Option<String>| t.as_ref().map(|t| shown_title(locale.as_ref(), t));
    let by_id: HashMap<&str, usize> = surfaces.list.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
    // A named popup's own declarations, and components that are only a popup (not the callers of an alert or the
    // object of a notice). A component that draws one popup or another (`if (wide) return <Dialog />; return <Sheet />`)
    // is all of them.
    let mut of_node: HashMap<u32, Vec<usize>> = HashMap::default();
    for (i, s) in surfaces.list.iter().enumerate().filter(|(_, s)| s.is_named()) {
        for &n in &s.nodes {
            of_node.entry(n).or_default().push(i);
        }
    }
    for (i, s) in surfaces.list.iter().enumerate().filter(|(_, s)| s.kind != "notice") {
        for &n in &s.inside {
            of_node.entry(n).or_default().push(i);
        }
    }
    // The declarations of that name that `n` uses, or that are in its own file.
    let called = |n: u32, name: &str| -> Vec<u32> {
        let own = rep.engine.file_nodes[g.node_file[n as usize] as usize].iter().copied();
        rep.engine.deps(n).map(|(t, _)| t).chain(own).filter(|&t| g.node_name[t as usize] == name).collect()
    };
    // The popups that an element is, in the code of a declaration: the popup of that name the declaration uses, or one in its own file; else the primitive it draws
    // itself (`Workout` showing `<Modal title="Finish?">`). A primitive shown by a named popup's own state
    // (`FilterMenu` showing its `ActionSheet`) opens that popup. Last, the popup a transparent wrapper
    // always draws (`PriceEditor` returning only `<PriceSheet />`), through any number of them.
    let popups = |n: u32, name: &str, title: &Option<String>| -> Vec<usize> {
        let cands = called(n, name);
        let named = cands.iter().find_map(|t| of_node.get(t)).cloned();
        let drawn = || {
            let k = rules.primitive_kind(name)?;
            by_id.get(id_of(kind_static(k), owner_name(rep, n), shown(title).as_deref()).as_str()).map(|&i| vec![i])
        };
        let own = || rules.primitive_kind(name).and(of_node.get(&n)).cloned();
        let wrapped = || {
            let mut seen: HashSet<u32> = cands.iter().copied().collect();
            let mut next = cands.clone();
            while let Some(w) = next.pop() {
                if let Some(of) = of_node.get(&w) {
                    return Some(of.clone());
                }
                if let Some(inner) = rep.built.wraps.get(&w) {
                    next.extend(called(w, inner).into_iter().filter(|&t| seen.insert(t)));
                }
            }
            None
        };
        named.or_else(drawn).or_else(own).or_else(wrapped).unwrap_or_default()
    };
    let mut list = Vec::new();
    let mut owners: Vec<&u32> = rep.built.moves.keys().collect();
    owners.sort_unstable();
    for &n in owners {
        for e in &rep.built.moves[&n] {
            let tos: Vec<To> = match &e.mv.to {
                Target::Link(_) | Target::Returned(_) | Target::Made(..) | Target::Field(..) | Target::Set(..) => e.screens.iter().map(|&s| To::Screen(s)).collect(),
                Target::Call(callee, title) => {
                    let Some(k) = rules.call_kind(callee) else { continue };
                    let id = id_of(kind_static(k), owner_name(rep, n), shown(title).as_deref());
                    by_id.get(id.as_str()).map(|&i| To::Surface(i)).into_iter().collect()
                }
                Target::Component(name, title) => {
                    // A control inside a popup does not open it: it is open already, and shows another page.
                    let open: HashSet<usize> = e.mv.inside.iter().flat_map(|(name, title)| popups(n, name, title)).collect();
                    popups(e.shown_in.unwrap_or(n), name, title).into_iter().filter(|i| !open.contains(i)).map(To::Surface).collect()
                }
            };
            for to in tos {
                // Found both in the file and through a hook of it.
                let same = |x: &Edge| x.owner == n && x.line == e.line && x.to == to && x.trigger == e.mv.trigger.as_ref();
                if e.shown_in.is_some() && list.iter().rev().take_while(|x: &&Edge| x.owner == n).any(same) {
                    continue;
                }
                list.push(Edge { owner: n, line: e.line, via: e.mv.via, to, trigger: e.mv.trigger.as_ref() });
            }
        }
    }
    // A notice is shown by the declaration that holds its card.
    for (i, s) in surfaces.list.iter().enumerate().filter(|(_, s)| s.kind == "notice") {
        let n = s.nodes[0];
        list.push(Edge { owner: n, line: rep.line_of(n).unwrap_or(1), via: "shows", to: To::Surface(i), trigger: None });
    }
    Edges { list, locale }
}

impl<'b> Edges<'b> {
    /// The label as a reader sees it: text, a resolved key, or `t(key)`.
    fn label(&self, l: &Label) -> String {
        match l {
            Label::Text(s) => format!("{s:?}"),
            Label::Key(k) => match self.locale.as_ref().and_then(|v| lookup(v, k)) {
                Some(s) => format!("{s:?}"),
                None => format!("t({k})"),
            },
        }
    }

    pub fn trigger_text(&self, t: Option<&Trigger>) -> String {
        match t {
            None => "(no control)".to_string(),
            Some(t) => match &t.label {
                Some(l) => format!("{} {}", t.element, self.label(l)),
                None => t.element.clone(),
            },
        }
    }

    fn trigger_json(&self, t: Option<&Trigger>) -> Value {
        let Some(t) = t else { return Value::Null };
        let (label, key) = match &t.label {
            None => (None, None),
            Some(Label::Text(s)) => (Some(s.clone()), None),
            Some(Label::Key(k)) => (self.locale.as_ref().and_then(|v| lookup(v, k)), Some(k.clone())),
        };
        json!({ "element": t.element, "label": label, "key": key })
    }

    pub fn to_id(rep: &Report, s: &Surfaces, to: To) -> String {
        match to {
            To::Screen(si) => format!("screen:{}", rep.built.graph.screens[si as usize].url),
            To::Surface(i) => s.list[i].id.clone(),
        }
    }

    /// The nodes a move comes from: `screen:<url>` for each screen that draws its declaration, the surface the
    /// declaration is part of, and the notices whose card draws it.
    pub fn from_ids(rep: &Report, s: &Surfaces, owner: u32, cache: &mut HashMap<u32, Vec<String>>) -> Vec<String> {
        cache
            .entry(owner)
            .or_insert_with(|| {
                let mut seen = HashSet::default();
                let mut out: Vec<String> = rep
                    .engine
                    .impact(&[owner])
                    .draws
                    .iter()
                    .filter(|h| seen.insert(h.screen))
                    .map(|h| format!("screen:{}", rep.built.graph.screens[h.screen as usize].url))
                    .collect();
                out.sort();
                out.dedup();
                out.extend(s.list.iter().filter(|x| x.is_named() && x.nodes.contains(&owner)).map(|x| x.id.clone()));
                out.extend(s.list.iter().filter(|x| x.inside.contains(&owner)).map(|x| x.id.clone()));
                out
            })
            .clone()
    }

    pub fn at(rep: &Report, e: &Edge) -> String {
        format!("{}:{}", rep.short(rep.file(rep.built.graph.node_file[e.owner as usize])), e.line)
    }

    pub fn json(&self, rep: &Report, s: &Surfaces, e: &Edge, cache: &mut HashMap<u32, Vec<String>>) -> Value {
        let to = Self::to_id(rep, s, e.to);
        json!({
            "from": Self::from_ids(rep, s, e.owner, cache).into_iter().filter(|f| *f != to).collect::<Vec<_>>(),
            "to": to,
            "via": e.via,
            "trigger": self.trigger_json(e.trigger),
            "declaration": rep.decl_id(e.owner),
            "file": rep.short(rep.file(rep.built.graph.node_file[e.owner as usize])),
            "line": e.line,
        })
    }

    pub fn all_json(&self, rep: &Report, s: &Surfaces) -> Value {
        let mut cache = HashMap::default();
        self.list.iter().map(|e| self.json(rep, s, e, &mut cache)).collect()
    }

    /// The moves a screen makes: from declarations it reaches, and so from the popups it shows too.
    pub fn made_on(&self, rep: &Report, si: u32) -> Vec<&Edge<'b>> {
        let reach = super::reach(rep, si);
        self.list.iter().filter(|e| reach.contains(&e.owner) && e.to != To::Screen(si)).collect()
    }

    pub fn reaching(&self, to: To) -> Vec<&Edge<'b>> {
        self.list.iter().filter(|e| e.to == to).collect()
    }
}
