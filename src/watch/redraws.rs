//! Components that React drew again for nothing: the whole update changed nothing on screen, or a small change drew many
//! others with it. What counts is what they draw, not their props.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use super::compare::{Count, What};
use super::compiler::{Compiler, Seen};
use super::stack::{self, Frame};
use super::{Event, Process, count};

/// Fewer components than this, drawn for nothing by all updates together, cost too little to name.
pub const FEW: usize = 20;

/// One time React put something on screen that was there before.
#[derive(Deserialize)]
pub struct Commit {
    drew: usize,
    idle: usize,
    tops: Vec<Top>,
}

impl Commit {
    pub fn stacks(&self) -> Vec<&[String]> {
        self.tops.iter().flat_map(|t| [&t.inside[..], &t.outside].into_iter().chain(t.parts.iter().map(|p| &p.inside[..]))).collect()
    }
}

/// A component that drew by itself, with those it drew along.
#[derive(Deserialize)]
struct Top {
    name: String,
    /// The stack of an element it makes, and of the element it is.
    inside: Vec<String>,
    outside: Vec<String>,
    /// By React Compiler. None: not known.
    compiled: Option<bool>,
    why: Why,
    changed: bool,
    drew: usize,
    idle: usize,
    #[serde(default)]
    ms: Option<f64>,
    parts: Vec<Part>,
}

#[derive(Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord, Clone)]
struct Why {
    what: String,
    fields: Vec<String>,
    /// Another object that holds the same.
    equal: bool,
}

#[derive(Deserialize)]
struct Part {
    name: String,
    inside: Vec<String>,
    compiled: Option<bool>,
    times: usize,
    idle: usize,
    props: Vec<String>,
}

#[derive(Default)]
struct Drawn {
    times: usize,
    drew: usize,
    idle: usize,
    most: usize,
    ms: f64,
    compiled: Option<bool>,
    why: BTreeMap<Why, usize>,
    parts: BTreeMap<(String, Frame), Along>,
}

/// A component drawn along for nothing.
#[derive(Default)]
struct Along {
    times: usize,
    idle: usize,
    props: BTreeSet<String>,
}

type Key = (String, Option<Frame>);

pub struct Found {
    pub drew: usize,
    idle: usize,
    /// Updates that changed nothing, and those that drew much more than what changed.
    nothing: Vec<(Key, Drawn)>,
    much: Vec<(Key, Drawn)>,
    /// How many each component drew for nothing, also those with few.
    idle_of: BTreeMap<Key, usize>,
    /// Those whose place is where they are used, as they made no element that tells their own.
    guessed: BTreeSet<(String, Frame)>,
    compiler: Option<Compiler>,
}

pub fn find(root: &Path, processes: &[Process]) -> Found {
    let (mut drew, mut idle) = (0, 0);
    let mut guessed = BTreeSet::new();
    let mut seen = Seen::default();
    let mut by: [BTreeMap<Key, Drawn>; 2] = Default::default();
    let own = own_places(root, processes);
    for e in processes.iter().flat_map(|p| &p.events) {
        let Event::Commit(c) = e else { continue };
        drew += c.drew;
        idle += c.idle;
        for t in &c.tops {
            // Written in a test: a stand-in or a frame around what is tested.
            let Some(inside) = stack::app(root, &t.inside) else { continue };
            let place = match inside.into_iter().next() {
                Some(f) => Some(f),
                // Where it is used. Another time it made an element, which tells its own file.
                None => match (stack::app(root, &t.outside), own.get(t.name.as_str())) {
                    (None, _) => continue,
                    (Some(_), Some(Some(own))) => Some(own.clone()),
                    (Some(v), _) => {
                        let used = v.into_iter().next();
                        guessed.extend(used.clone().map(|f| (t.name.clone(), f)));
                        used
                    }
                },
            };
            // A bundle for release has no names worth telling: `t`, `Re`.
            if t.name.len() <= 2 && place.is_none() {
                continue;
            }
            if let Some(place) = &place {
                seen.add(&t.name, place, t.compiled);
            }
            let d = by[usize::from(t.changed)].entry((t.name.clone(), place)).or_default();
            d.times += 1;
            d.compiled = t.compiled;
            d.drew += t.drew;
            d.idle += t.idle;
            d.most = d.most.max(t.drew);
            d.ms += t.ms.unwrap_or(0.0);
            *d.why.entry(t.why.clone()).or_default() += 1;
            for p in &t.parts {
                // Only a component of the app can be changed: a `View` of a library cannot.
                let Some(place) = stack::app(root, &p.inside).and_then(|v| v.into_iter().next()) else { continue };
                seen.add(&p.name, &place, p.compiled);
                let a = d.parts.entry((p.name.clone(), place)).or_default();
                a.times += p.times;
                a.idle += p.idle;
                a.props.extend(p.props.iter().cloned());
            }
        }
    }
    let mut idle_of: BTreeMap<Key, usize> = BTreeMap::new();
    for (k, d) in by.iter().flatten().filter(|(_, d)| d.idle > 0) {
        *idle_of.entry(k.clone()).or_default() += d.idle;
    }
    let [nothing, much] = by.map(|m| {
        let mut v: Vec<(Key, Drawn)> = m.into_iter().filter(|(_, d)| d.idle >= FEW).collect();
        v.sort_by_key(|(_, d)| std::cmp::Reverse(d.idle));
        v
    });
    // Most of what it drew had to change: nothing to gain.
    let much = much.into_iter().filter(|(_, d)| d.idle * 2 > d.drew && d.idle >= FEW * d.times).collect();
    let compiler = (drew > 0).then(|| seen.judge(root));
    Found { drew, idle, nothing, much, idle_of, guessed, compiler }
}

/// The place of each component in its own file, by its name. None: components in several files have this name.
fn own_places<'a>(root: &Path, processes: &'a [Process]) -> BTreeMap<&'a str, Option<Frame>> {
    let mut out: BTreeMap<&str, Option<Frame>> = BTreeMap::new();
    let tops = processes.iter().flat_map(|p| &p.events).filter_map(|e| if let Event::Commit(c) = e { Some(&c.tops) } else { None }).flatten();
    for (name, inside) in tops.flat_map(|t| std::iter::once((&t.name, &t.inside)).chain(t.parts.iter().map(|p| (&p.name, &p.inside)))) {
        let Some(place) = stack::app(root, inside).and_then(|v| v.into_iter().next()) else { continue };
        let known = out.entry(name).or_insert_with(|| Some(place.clone()));
        if known.as_ref().is_some_and(|k| k.file != place.file) {
            *known = None;
        }
    }
    out
}

impl Why {
    fn text(&self) -> String {
        let what = &self.what;
        match (&self.fields[..], self.equal) {
            (_, true) => format!("its {what} became another object that holds the same"),
            ([], _) => format!("its {what} changed"),
            (f, _) => format!("its {what} changed: {}", f.join(", ")),
        }
    }
}

impl Drawn {
    /// The most common reason.
    fn why(&self) -> &Why {
        self.why.iter().max_by_key(|(_, n)| **n).unwrap().0
    }

    /// The part that costs most.
    fn part(&self) -> Option<(&(String, Frame), &Along)> {
        self.parts.iter().max_by_key(|(_, a)| a.idle)
    }

    fn json(&self, (name, place): &Key) -> Value {
        let mut v = json!({
            "name": name, "code": place.as_ref().map(Frame::json), "times": self.times, "drew": self.drew, "idle": self.idle,
            "most": self.most, "ms": self.ms.round(), "compiled": self.compiled, "why": { "what": self.why().what, "fields": self.why().fields, "equal": self.why().equal },
        });
        if let Some(((name, place), a)) = self.part() {
            v["along"] = json!({ "name": name, "code": place.json(), "times": a.times, "idle": a.idle, "new_props": a.props });
        }
        v
    }
}

impl Found {
    pub fn json(&self) -> Value {
        let list = |v: &[(Key, Drawn)]| v.iter().map(|(k, d)| d.json(k)).collect::<Vec<_>>();
        json!({ "drew": self.drew, "idle": self.idle, "nothing_changed": list(&self.nothing), "much_for_little": list(&self.much), "compiler": self.compiler.as_ref().map(Compiler::json) })
    }

    pub fn counts(&self) -> Vec<Count> {
        let one = |((name, code), n): (&Key, &usize)| Count { what: What::Idle, name: name.clone(), code: code.clone(), used_at: code.as_ref().is_some_and(|f| self.guessed.contains(&(name.clone(), f.clone()))), n: *n as f64 };
        let total = Count { what: What::TotalIdle, name: String::new(), code: None, used_at: false, n: self.idle as f64 };
        self.idle_of.iter().map(one).chain([total]).collect()
    }

    /// React Compiler builds the app, and not what ran here.
    pub fn not_the_app(&self) -> bool {
        self.compiler.as_ref().is_some_and(Compiler::left_out)
    }

    pub fn text(&self, all: bool) {
        let shown = if all { usize::MAX } else { 10 };
        let more = |n: usize| {
            if n > shown {
                println!("  {} more: --all", n - shown);
            }
        };
        let title = |(name, place): &Key| {
            let name = if name.is_empty() { "(unnamed)" } else { name };
            println!("  {name}{}", place.as_ref().map(|f| format!("  {}:{}", f.file, f.line)).unwrap_or_default());
        };
        let skipped = |(_, place): &Key, d: &Drawn| {
            if place.is_some() && d.compiled == Some(false) && self.compiler.as_ref().is_some_and(Compiler::ran) {
                println!("    not compiled, although other components are: the compiler skipped it, or was told to");
            }
        };
        if let Some(c) = &self.compiler {
            println!("\n{}", c.text());
        }
        if !self.nothing.is_empty() {
            println!("\nDrawn again although nothing on screen changed");
            for (k, d) in self.nothing.iter().take(shown) {
                title(k);
                println!("    {}, up to {}, {:.0} ms", count(d.times, "time"), count(d.most, "component"), d.ms);
                println!("    {}", d.why().text());
                skipped(k, d);
            }
            more(self.nothing.len());
        }
        if !self.much.is_empty() {
            println!("\nDrew much more than what changed");
            for (k, d) in self.much.iter().take(shown) {
                title(k);
                println!("    {}, {} components each, {} of them for nothing, {:.0} ms", count(d.times, "time"), d.drew / d.times, d.idle / d.times, d.ms);
                if let Some(((name, place), a)) = d.part() {
                    let name = if name.is_empty() { "(unnamed)" } else { name };
                    let props = a.props.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
                    let how = if props.is_empty() { "with the same props: `memo` skips it".to_string() } else { format!("with a new {props} that draws the same") };
                    println!("    most of it: {name}  {}:{}\n      {} a time, {how}", place.file, place.line, a.times.div_ceil(d.times));
                }
                skipped(k, d);
            }
            more(self.much.len());
        }
        if self.drew > 0 {
            println!("\n{} of {} drew what was there already.", self.idle, count(self.drew, "component redraw"));
        }
    }
}
