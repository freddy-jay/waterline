//! How long the pages took from a tap to its visible result, by what was tapped.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use super::compare::{Count, What, middle};
use super::stack::{self, Frame};
use super::{Event, Process, count};

/// A result that comes sooner seems to come at once.
const AT_ONCE: f64 = 100.0;

/// The page writes it again each time more of the result shows: the last one counts.
#[derive(Deserialize)]
pub struct Tap {
    id: String,
    /// The element, and the nearest `data-testid`.
    tag: String,
    mark: Option<String>,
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
}

impl Tap {
    pub fn stacks(&self) -> impl Iterator<Item = &[String]> {
        self.owners.iter().map(|o| &o.inside[..])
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
    let mut by: BTreeMap<Target, Vec<Time>> = BTreeMap::new();
    for t in last.into_values() {
        // The component's own name, at a line of its code.
        let mut code: Vec<Frame> = t.owners.iter().filter_map(|o| Some(Frame { name: o.name.clone(), ..stack::app(root, &o.inside)?.into_iter().next()? })).collect();
        code.truncate(3);
        let target = Target { mark: t.mark.clone(), tag: t.tag.clone(), code };
        by.entry(target).or_default().push(Time { first: t.first, done: t.done, waited: t.waited.min(t.done), sent: t.sent, open: t.open > 0 });
    }
    let mut all: Vec<(Target, Vec<Time>)> = by.into_iter().collect();
    all.sort_by(|a, b| of(&b.1, |t| t.done).total_cmp(&of(&a.1, |t| t.done)));
    Found(all)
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
        self.0.iter().map(|(k, t)| Count { what: What::Tap, name: k.name(), code: k.code.first().cloned(), used_at: false, n: of(t, |t| t.done) }).collect()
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
        Event::Tap(Tap { id: id.into(), tag: "button".into(), mark: Some("save".into()), owners: vec![], first: 10.0, done, sent: 1, open, waited: done * 2.0 })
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
