//! `--texts`: the words a screen or a popup shows, each under the popup that shows it, the screen's own first.
//!
//! The files a screen's code reaches are read again (`scan`), only for this question. A text belongs to the popup it is
//! written inside (`<Modal title="Done?">`, the arguments of `Alert.alert`, the props given to `<FinishSheet>`), else to
//! the popup whose component leads to its declaration, else to the screen. A component that both draw is under both.

pub mod scan;

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use rayon::prelude::*;
use serde_json::{Value, json};
use waterline_core::TYPE_ONLY;

use super::{Surface, Surfaces, id_of, kind_static, owner_name, shown_title};
use crate::report::Report;
use crate::translations::{Asked, Texts, nodes_at};
use scan::{File, Found, Frame, Words};

/// Who shows a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    Screen,
    /// By its place in the list of surfaces.
    Popup(usize),
    /// Code around the popup that was asked for: only what it writes in a popup counts.
    Around,
}

/// A text, ready to print.
pub struct Text {
    key: Option<String>,
    /// The text in the first dictionary that has the key, or as written.
    text: Option<String>,
    /// By dictionary.
    values: Vec<(String, String)>,
    /// The key is made at run time.
    unread: bool,
    why: Option<&'static str>,
    call: Option<String>,
    element: Option<String>,
    control: bool,
    node: u32,
    line: u32,
}

pub struct Shown {
    pub id: String,
    pub texts: Vec<Text>,
}

pub struct Reader<'r> {
    rep: &'r Report<'r>,
    surfaces: &'r Surfaces,
    pub words: Texts,
    /// Popup component to its surface.
    popup_of: HashMap<u32, usize>,
    by_id: HashMap<&'r str, usize>,
    files: HashSet<u32>,
    /// By declaration: what it writes.
    texts: HashMap<u32, Vec<Found>>,
    /// By declaration and component drawn: the popups it is only drawn inside.
    inside: HashMap<(u32, String), BTreeSet<usize>>,
}

impl<'r> Reader<'r> {
    pub fn new(rep: &'r Report<'r>, surfaces: &'r Surfaces) -> Reader<'r> {
        let mut popup_of = HashMap::new();
        for (i, s) in surfaces.list.iter().enumerate() {
            for &n in s.nodes.iter().filter(|_| s.is_named()).chain(&s.inside) {
                popup_of.entry(n).or_insert(i);
            }
        }
        let by_id = surfaces.list.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
        Reader { rep, surfaces, words: Texts::load(rep), popup_of, by_id, files: HashSet::new(), texts: HashMap::new(), inside: HashMap::new() }
    }

    fn deps(&self, n: u32) -> impl Iterator<Item = u32> + '_ {
        self.rep.engine.deps(n).filter(|(_, f)| f & TYPE_ONLY == 0).map(|(t, _)| t)
    }

    /// Everything that runs from `starts`.
    fn closure(&self, starts: impl IntoIterator<Item = u32>) -> HashSet<u32> {
        let mut seen: HashSet<u32> = starts.into_iter().collect();
        let mut stack: Vec<u32> = seen.iter().copied().collect();
        while let Some(n) = stack.pop() {
            stack.extend(self.deps(n).filter(|&t| seen.insert(t)));
        }
        seen
    }

    /// Scan the files of these declarations that were not scanned yet.
    fn read(&mut self, nodes: &HashSet<u32>) {
        let rep = self.rep;
        let is_code = |f: &str| rep.built.ranges.contains_key(f) && crate::resolve::CODE_EXT.iter().any(|e| f.ends_with(&format!(".{e}")));
        let mut new: Vec<u32> = nodes.iter().map(|&n| rep.built.graph.node_file[n as usize]).filter(|f| !self.files.contains(f)).collect();
        new.sort_unstable();
        new.dedup();
        self.files.extend(&new);
        let functions = &self.words.functions;
        let scanned: Vec<(u32, File)> = new
            .into_par_iter()
            .filter(|&f| is_code(rep.file(f)))
            .filter_map(|f| Some((f, scan::scan(rep.file(f), &std::fs::read_to_string(rep.cfg.root.join(rep.file(f))).ok()?, functions, &rep.cfg.surfaces))))
            .collect();
        for (f, file) in scanned {
            let mut outside: HashSet<(u32, String)> = HashSet::new();
            for d in file.drawn {
                for n in nodes_at(rep, rep.file(f), d.line) {
                    let key = (n, d.name.clone());
                    match self.popup(n, &d.frames) {
                        Some(p) => _ = self.inside.entry(key).or_default().insert(p),
                        None => _ = outside.insert(key),
                    }
                }
            }
            for key in outside {
                self.inside.remove(&key);
            }
            for t in file.texts {
                for n in nodes_at(rep, rep.file(f), t.line) {
                    self.texts.entry(n).or_default().push(t.clone());
                }
            }
        }
    }

    /// The innermost popup of `frames`, written in declaration `n`.
    fn popup(&self, n: u32, frames: &[Frame]) -> Option<usize> {
        let g = &self.rep.built.graph;
        let rules = &self.rep.cfg.surfaces;
        let titled = |kind: &str, title: &Option<String>| {
            let title = title.as_ref().map(|t| shown_title(self.surfaces.locale.as_ref(), t));
            self.by_id.get(id_of(kind_static(kind), owner_name(self.rep, n), title.as_deref()).as_str()).copied()
        };
        frames.iter().rev().find_map(|f| match f {
            Frame::Call(callee, title) => titled(rules.call_kind(callee)?, title),
            Frame::Element(name, title) => {
                let own = self.rep.engine.file_nodes[g.node_file[n as usize] as usize].iter().copied();
                let named = self
                    .deps(n)
                    .chain(own)
                    .filter(|&t| g.node_name[t as usize] == *name)
                    .flat_map(|t| self.rep.through(t))
                    .find_map(|t| self.popup_of.get(&t).copied());
                // A popup's own primitive is the popup itself.
                named.or_else(|| self.popup_of.get(&n).copied()).or_else(|| titled(rules.primitive_kind(name)?, title))
            }
        })
    }

    /// Walk from `starts`, giving each declaration to whoever shows it, and collect the texts by group.
    fn walk(&self, starts: Vec<(Group, u32)>) -> HashMap<Group, Vec<Text>> {
        let g = &self.rep.built.graph;
        let mut seen: HashSet<(Group, u32)> = starts.iter().copied().collect();
        let mut queue: VecDeque<(Group, u32)> = starts.into();
        let mut out: HashMap<Group, Vec<Text>> = HashMap::new();
        // The same words at one place count once per group.
        let mut told: HashSet<(Group, u32, u32, Words, Option<String>)> = HashSet::new();
        while let Some((group, n)) = queue.pop_front() {
            for f in self.texts.get(&n).into_iter().flatten() {
                let to = self.popup(n, &f.frames).map_or(group, Group::Popup);
                if to != Group::Around
                    && told.insert((to, g.node_file[n as usize], f.line, f.words.clone(), f.element.clone()))
                    && let Some(t) = self.text(n, f)
                {
                    out.entry(to).or_default().push(t);
                }
            }
            for t in self.deps(n) {
                let routed = self.inside.get(&(n, g.node_name[t as usize].clone()));
                let from: Vec<Group> = match routed {
                    Some(ps) => ps.iter().map(|&p| Group::Popup(p)).collect(),
                    None if group == Group::Around => continue,
                    None => vec![group],
                };
                for to in from {
                    let to = self.popup_of.get(&t).map_or(to, |&p| Group::Popup(p));
                    if seen.insert((to, t)) {
                        queue.push_back((to, t));
                    }
                }
            }
        }
        out
    }

    /// The function that translates, or the hook that gives it: its own `t(key)` is no text of a screen.
    fn is_translator(&self, n: u32) -> bool {
        let name = &self.rep.built.graph.node_name[n as usize];
        self.words.functions.iter().any(|f| {
            let last = f.rsplit('.').next().unwrap_or(f);
            name == last || name.strip_prefix("use").is_some_and(|r| r.eq_ignore_ascii_case(last) || r.starts_with("Translat"))
        })
    }

    fn text(&self, node: u32, f: &Found) -> Option<Text> {
        let mut t = Text {
            key: None,
            text: None,
            values: Vec::new(),
            unread: false,
            why: None,
            call: None,
            element: f.element.clone(),
            control: f.control,
            node,
            line: f.line,
        };
        let named = |s: &String| self.words.has(s).then(|| Asked::literal(s));
        let asked = match &f.words {
            Words::Ask(a, call) => {
                if a.built && !a.text.contains(char::is_alphanumeric) && self.is_translator(node) {
                    return None;
                }
                t.call = Some(call.clone());
                a.clone()
            }
            Words::Key(s) => {
                t.why = Some(ELSEWHERE);
                named(s)?
            }
            // `{ label: 'cart.title' }`, which a `t(item.label)` reads.
            Words::Plain(s) => match named(s).filter(|_| s.contains('.')) {
                Some(a) => {
                    t.why = Some(ELSEWHERE);
                    a
                }
                None => {
                    t.text = Some(s.clone());
                    return Some(t);
                }
            },
        };
        t.key = Some(asked.text.clone());
        if asked.built {
            t.unread = true;
            t.why = Some("the key is made at run time");
            return Some(t);
        }
        let (values, why) = self.words.of(&asked);
        t.values = values.into_iter().map(|(f, v)| (f.to_string(), v)).collect();
        t.text = t.values.first().map(|(_, v)| v.clone());
        t.why = t.why.or(why).or((t.values.is_empty() && !self.words.is_empty()).then_some("no dictionary has this key"));
        Some(t)
    }

    /// The texts of a screen, then of each popup it can show.
    pub fn screen(&mut self, si: u32) -> Vec<Shown> {
        let nodes = &self.rep.built.graph.screens[si as usize].nodes;
        let reach = self.closure(nodes.iter().copied());
        self.read(&reach);
        let mut found = self.walk(nodes.iter().map(|&n| (Group::Screen, n)).collect());
        let mut out = vec![Shown {
            id: format!("screen:{}", self.rep.built.graph.screens[si as usize].url),
            texts: found.remove(&Group::Screen).unwrap_or_default(),
        }];
        for (i, s) in self.surfaces.list.iter().enumerate() {
            let texts = found.remove(&Group::Popup(i));
            if texts.is_some() || s.nodes.iter().any(|n| reach.contains(n)) {
                out.push(Shown { id: s.id.clone(), texts: texts.unwrap_or_default() });
            }
        }
        out
    }

    /// The texts of one popup, with what the code that shows it writes in it.
    pub fn popup_texts(&mut self, s: &Surface) -> Shown {
        let rep = self.rep;
        let g = &rep.built.graph;
        let i = self.by_id[s.id.as_str()];
        let own: Vec<u32> = s.nodes.iter().filter(|_| s.is_named()).chain(&s.inside).copied().collect();
        let names: HashSet<&str> = own.iter().map(|&n| g.node_name[n as usize].as_str()).collect();
        let mut around: BTreeSet<u32> =
            rep.built.elements.iter().filter(|(_, es)| es.iter().any(|(e, ..)| names.contains(e.as_str()))).map(|(&n, _)| n).collect();
        around.extend(s.nodes.iter().filter(|n| !own.contains(n)));
        self.read(&around.iter().copied().collect());
        let mut starts = own.clone();
        for &n in &around {
            starts.extend(self.deps(n).filter(|&t| self.inside.get(&(n, g.node_name[t as usize].clone())).is_some_and(|ps| ps.contains(&i))));
        }
        let reach = self.closure(starts);
        self.read(&reach);
        let starts = own.into_iter().map(|n| (Group::Popup(i), n)).chain(around.into_iter().map(|n| (Group::Around, n)));
        let mut found = self.walk(starts.collect());
        Shown { id: s.id.clone(), texts: found.remove(&Group::Popup(i)).unwrap_or_default() }
    }
}

/// A key found as a value, not in a call.
const ELSEWHERE: &str = "the key is written here and read elsewhere";
/// A text longer than this is cut on a line.
const WIDE: usize = 60;
/// Columns are not padded past this.
const PAD: usize = 32;

pub fn text(rep: &Report, reader: &Reader, shown: &[Shown]) {
    let mut no_value = false;
    for s in shown {
        let unread = s.texts.iter().filter(|t| t.unread).count();
        let n = s.texts.len();
        let more = if unread > 0 { format!(", {unread} not read") } else { String::new() };
        println!("{}  {n} text{}{more}", rep.b(s.id.strip_prefix("screen:").unwrap_or(&s.id)), if n == 1 { "" } else { "s" });
        let rows: Vec<[String; 3]> = s
            .texts
            .iter()
            .map(|t| {
                let words = t.text.as_ref().map(|v| v.split_whitespace().collect::<Vec<_>>().join(" "));
                let value = match &words {
                    Some(v) if v.chars().count() > WIDE => format!("\"{}…\"", v.chars().take(WIDE - 1).collect::<String>()),
                    Some(v) => format!("\"{v}\""),
                    None if t.unread => format!("not read: {}", t.call.as_deref().unwrap_or_default()),
                    None => "no text".to_string(),
                };
                no_value |= t.text.is_none() && !t.unread;
                [t.key.clone().filter(|_| !t.unread).unwrap_or_else(|| "-".into()), value, t.element.clone().unwrap_or_else(|| "-".into())]
            })
            .collect();
        let width = |c: usize| rows.iter().map(|r| r[c].chars().count()).filter(|w| *w <= PAD).max().unwrap_or(0);
        let w = [width(0), width(1), width(2)];
        for (r, t) in rows.iter().zip(&s.texts) {
            let file = rep.built.graph.node_file[t.node as usize];
            let on = rep.engine.file_label(file).map_or(String::new(), |p| format!(" [{p}]"));
            let why = t.why.filter(|w| !t.unread && *w != ELSEWHERE).map_or(String::new(), |w| format!("  ({w})"));
            let at = rep.d(&format!("{}:{}{on}{why}", rep.short(rep.file(file)), t.line));
            println!("  {:a$}  {:b$}  {:c$}  {at}", r[0], r[1], r[2], a = w[0], b = w[1], c = w[2]);
        }
    }
    if no_value && reader.words.is_empty() {
        println!("{}", rep.d("Name the dictionaries in [translations] of waterline.toml to see the text of each key."));
    }
}

impl Shown {
    pub fn json(&self, rep: &Report) -> Value {
        let g = &rep.built.graph;
        let texts: Vec<Value> = self
            .texts
            .iter()
            .map(|t| {
                let file = g.node_file[t.node as usize];
                json!({
                    "key": t.key,
                    "text": t.text,
                    "values": t.values.iter().map(|(f, v)| (f.clone(), json!(v))).collect::<serde_json::Map<_, _>>(),
                    "read": !t.unread,
                    "why": t.why,
                    "call": t.call,
                    "element": t.element,
                    "control": t.control,
                    "declaration": rep.decl_id(t.node),
                    "file": rep.file(file),
                    "line": t.line,
                    "platform": rep.engine.file_label(file),
                })
            })
            .collect();
        json!({ "id": self.id, "count": texts.len(), "texts": texts })
    }
}

/// `{ "screens": [...] }` or `{ "surface": ... }` with the rest every answer has.
pub fn json(key: &str, value: Value) -> Value {
    json!({ "schema": crate::report::SCHEMA, "waterline": crate::report::VERSION, key: value })
}
