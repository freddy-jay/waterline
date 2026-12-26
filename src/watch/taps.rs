//! How long the pages took from a tap to its visible result, by what was tapped.

use std::collections::BTreeMap;
use std::path::Path;

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use serde::Deserialize;
use serde_json::{Value, json};

use super::compare::{Count, What, middle};
use super::stack::{self, Frame};
use super::{Event, Process, count};

/// A result that comes sooner seems to come at once.
const AT_ONCE: f64 = 100.0;
/// Used at this many places: a component that others are made of.
const SHARED: usize = 2;

/// The page writes it again each time more of the result shows: the last one counts.
#[derive(Deserialize)]
pub struct Tap {
    id: String,
    /// The element, and the nearest `data-testid`.
    tag: String,
    mark: Option<String>,
    /// Where the element is written.
    at: Vec<String>,
    /// The components around it, the nearest first.
    owners: Vec<Owner>,
    first: f64,
    done: f64,
    /// Requests sent until then, those without an answer yet, and how long any was open.
    sent: usize,
    open: usize,
    waited: f64,
}

#[derive(Deserialize)]
struct Owner {
    name: String,
    inside: Vec<String>,
    /// Where it is used.
    outside: Vec<String>,
}

impl Tap {
    pub fn stacks(&self) -> impl Iterator<Item = &[String]> {
        self.owners.iter().flat_map(|o| [&o.inside[..], &o.outside]).chain([&self.at[..]])
    }
}

/// What was tapped.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Target {
    mark: Option<String>,
    tag: String,
    /// The components of the app around it, the nearest first.
    code: Vec<Frame>,
}

pub struct Found(Vec<(Target, Vec<Time>)>);

struct Time {
    first: f64,
    done: f64,
    waited: f64,
    sent: usize,
    open: bool,
}

pub fn find(root: &Path, processes: &[Process]) -> Found {
    let mut last: BTreeMap<&str, &Tap> = BTreeMap::new();
    for e in processes.iter().flat_map(|p| &p.events) {
        if let Event::Tap(t) = e {
            last.insert(&t.id, t);
        }
    }
    let taps: Vec<(&Tap, Vec<Around>)> = last.into_values().map(|t| (t, around(root, t))).collect();
    // A button or a text that several places use says little about what was tapped: the place does.
    let mut used: HashMap<&Frame, HashSet<&Frame>> = HashMap::default();
    for a in taps.iter().flat_map(|(_, all)| all) {
        used.entry(&a.own).or_default().extend(&a.used_at);
    }
    let mut by: BTreeMap<Target, Vec<Time>> = BTreeMap::new();
    for (t, all) in &taps {
        let is_shared = |a: &Around| used[&a.own].len() >= SHARED;
        // What a shared component is itself made of is shared with it.
        let part_of_shared = |i: usize| all.get(i + 1).is_some_and(|up| is_shared(up) && all[i].used_at.as_ref().is_some_and(|u| u.file == up.own.file));
        let first = (0..all.len()).find(|&i| !is_shared(&all[i]) && !part_of_shared(i));
        // The last shared one before it, at its place in the code that uses it.
        let shared = match first {
            Some(i) => i.checked_sub(1),
            None => all.len().checked_sub(1),
        };
        let shared = shared.map(|i| &all[i]).map(|a| Frame { name: a.own.name.clone(), ..a.used_at.clone().unwrap_or_else(|| a.own.clone()) });
        // A plain button of the component itself: its line, since the component can have others.
        let line = place(root, &t.at).filter(|at| first == Some(0) && at.file == all[0].own.file).map(|at| at.line);
        let code: Vec<Frame> = shared.into_iter().chain(all[first.unwrap_or(all.len())..].iter().map(|a| a.own.clone())).take(3).collect();
        let code = code.into_iter().enumerate().map(|(i, f)| Frame { line: line.filter(|_| i == 0).unwrap_or(f.line), ..f }).collect();
        let target = Target { mark: t.mark.clone(), tag: t.tag.clone(), code };
        by.entry(target).or_default().push(Time { first: t.first, done: t.done, waited: t.waited.min(t.done), sent: t.sent, open: t.open > 0 });
    }
    let mut all: Vec<(Target, Vec<Time>)> = by.into_iter().collect();
    all.sort_by(|a, b| of(&b.1, |t| t.done).total_cmp(&of(&a.1, |t| t.done)));
    Found(all)
}

/// A component around what was tapped: its own code, and where it is used.
struct Around {
    own: Frame,
    used_at: Option<Frame>,
}

/// The components of the app around it, the nearest first.
fn around(root: &Path, t: &Tap) -> Vec<Around> {
    // The component's own name, at a line of its code.
    let one = |o: &Owner| Some(Around { own: Frame { name: o.name.clone(), ..place(root, &o.inside)? }, used_at: place(root, &o.outside) });
    t.owners.iter().filter_map(one).collect()
}

fn place(root: &Path, stack: &[String]) -> Option<Frame> {
    stack::app(root, stack)?.into_iter().next()
}

/// The middle one of these.
fn of(times: &[Time], what: impl Fn(&Time) -> f64) -> f64 {
    middle(&times.iter().map(what).collect::<Vec<_>>())
}

impl Target {
    fn name(&self) -> String {
        let element = self.mark.as_ref().map_or_else(|| format!("<{}>", self.tag), |m| format!("<{} {m}>", self.tag));
        self.code.first().map_or(element.clone(), |f| format!("{} {element}", f.name))
    }
}

impl Found {
    pub fn total(&self) -> usize {
        self.0.iter().map(|(_, t)| t.len()).sum()
    }

    pub fn counts(&self) -> Vec<Count> {
        // The line moves from one version to the next, so buttons alike in one file are compared as one.
        let mut by: BTreeMap<(String, Option<&str>), (Option<&Frame>, Vec<f64>)> = BTreeMap::new();
        for (k, t) in &self.0 {
            let code = k.code.first();
            by.entry((k.name(), code.map(|f| f.file.as_str()))).or_insert((code, vec![])).1.extend(t.iter().map(|t| t.done));
        }
        by.into_iter().map(|((name, _), (code, ms))| Count { what: What::Tap, name, code: code.cloned(), used_at: false, n: middle(&ms) }).collect()
    }

    pub fn json(&self) -> Value {
        let one = |(k, t): &(Target, Vec<Time>)| json!({
            "element": k.tag, "test_id": k.mark, "code": k.code.iter().map(Frame::json).collect::<Vec<_>>(), "times": t.len(),
            "ms": of(t, |t| t.done).round(), "most": t.iter().map(|t| t.done).fold(0.0, f64::max).round(), "first": of(t, |t| t.first).round(),
            "waited": of(t, |t| t.waited).round(), "requests": of(t, |t| t.sent as f64).round(), "unfinished": t.iter().filter(|t| t.open).count(),
        });
        self.0.iter().map(one).collect()
    }

    pub fn text(&self, all: bool) {
        let slow = self.0.iter().filter(|(_, t)| of(t, |t| t.done) >= AT_ONCE).count();
        let shown = if all { self.0.len() } else { slow.min(10) };
        if shown > 0 {
            println!("\nFrom a tap to its result");
        }
        for (k, t) in &self.0[..shown] {
            let ms = |what: fn(&Time) -> f64| of(t, what);
            println!("  {}{}", k.name(), k.code.first().map(|f| format!("  {}:{}", f.file, f.line)).unwrap_or_default());
            for f in k.code.iter().skip(1) {
                println!("      in {}", f.text());
            }
            let most = if t.len() > 1 { format!(", up to {:.0} ms", t.iter().map(|t| t.done).fold(0.0, f64::max)) } else { String::new() };
            println!("    {:.0} ms{most}, {}, the first change after {:.0} ms", ms(|t| t.done), count(t.len(), "time"), ms(|t| t.first));
            let sent = ms(|t| t.sent as f64).round() as usize;
            if sent > 0 {
                println!("    {:.0} ms of it waiting for {}", ms(|t| t.waited), count(sent, "request"));
            }
            let open = t.iter().filter(|t| t.open).count();
            if open > 0 {
                println!("    {}: the page was left before the last answer, so it can take longer", count(open, "time"));
            }
        }
        if self.0.len() > shown {
            let quick = if slow > shown { "" } else { " with a result within 100 ms" };
            println!("\n{} tapped{quick}: --all", count(self.0.len() - shown, if shown > 0 { "more thing" } else { "thing" }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tap(id: &str, done: f64, open: usize) -> Event {
        Event::Tap(Tap { id: id.into(), tag: "button".into(), mark: Some("save".into()), at: vec![], owners: vec![], first: 10.0, done, sent: 1, open, waited: done * 2.0 })
    }

    #[test]
    fn a_shared_button_is_named_by_its_place() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let at = |line: u32| vec![format!("at x ({}/src/main.rs:{line}:1)", root.display())];
        let owner = |name: &str, own, used| Owner { name: name.into(), inside: at(own), outside: at(used) };
        // `Text` in `Button`, which `Cart` uses at two places and `Row` at one, ten times.
        let tapped = |id: usize, used, page: &str, own| {
            let owners = vec![owner("Text", 1, 12), owner("Button", 11, used), Owner { outside: vec![], ..owner(page, own, 0) }];
            Event::Tap(Tap { id: id.to_string(), tag: "button".into(), mark: None, at: vec![], owners, first: 1.0, done: used as f64, sent: 0, open: 0, waited: 0.0 })
        };
        let events = [tapped(0, 21, "Cart", 20), tapped(1, 25, "Cart", 20)].into_iter().chain((2..12).map(|i| tapped(i, 31, "Row", 30))).collect();
        let found = find(root, &[Process { events }]);
        let names: Vec<_> = found.0.iter().map(|(k, t)| (k.code.iter().map(|f| format!("{}:{}", f.name, f.line)).collect::<Vec<_>>().join(" in "), t.len())).collect();
        assert_eq!(names, [("Button:31 in Row:30".to_string(), 10), ("Button:25 in Cart:20".to_string(), 1), ("Button:21 in Cart:20".to_string(), 1)]);
        // Used at one place alone, its own name says it.
        let found = find(root, &[Process { events: vec![tapped(0, 21, "Cart", 20)] }]);
        assert_eq!(found.0[0].0.code[0].name, "Text");
    }

    #[test]
    fn the_last_line_of_a_tap_counts() {
        let events = vec![tap("a", 10.0, 1), tap("a", 400.0, 0), tap("b", 200.0, 0), tap("c", 20.0, 1)];
        let v = find(Path::new("/"), &[Process { events }]).json();
        assert_eq!(v, json!([{
            "element": "button", "test_id": "save", "code": [], "times": 3, "ms": 200.0, "most": 400.0, "first": 10.0,
            "waited": 200.0, "requests": 1.0, "unfinished": 1,
        }]));
    }
}
