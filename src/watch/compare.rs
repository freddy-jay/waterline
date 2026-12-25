//! Two versions of the app, watched the same way: what got worse, beyond what differs from run to run. The same build
//! watched twice does not give the same counts, so each side can have several runs and their ranges must not overlap.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::stack::Frame;
use crate::report::{SCHEMA, VERSION};

/// With this many runs on both sides their ranges tell how much differs by chance, and a small margin is enough.
const ENOUGH: usize = 3;
const MARGIN: f64 = 0.1;
const MARGIN_OF_TIMES: f64 = 0.2;
const MARGIN_OF_FEW: f64 = 0.3;

/// What is compared. The number of what was done for nothing, except the totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    TotalRequests,
    TotalIdle,
    Idle,
    Again,
    Loop,
    /// Milliseconds, the middle one of a run.
    Tap,
}

impl What {
    fn text(self) -> &'static str {
        match self {
            What::TotalRequests => "requests",
            What::TotalIdle => "component redraws that drew what was there already",
            What::Idle => "components drawn for nothing",
            What::Again => "reads that were not needed",
            What::Loop => "requests sent one for each item",
            What::Tap => "ms from the tap to its result",
        }
    }

    /// A difference below this is not worth a line.
    fn least(self) -> f64 {
        match self {
            What::TotalRequests | What::Again | What::Loop => 1.0,
            What::Tap => 50.0,
            What::TotalIdle | What::Idle => super::redraws::FEW as f64,
        }
    }

    /// A time differs more by chance than a count.
    fn margin(self, runs: usize) -> f64 {
        match self {
            _ if runs < ENOUGH => MARGIN_OF_FEW,
            What::Tap => MARGIN_OF_TIMES,
            _ => MARGIN,
        }
    }

    fn is_total(self) -> bool {
        matches!(self, What::TotalRequests | What::TotalIdle)
    }
}

/// One number of one run.
#[derive(Clone, Serialize, Deserialize)]
pub struct Count {
    pub what: What,
    /// The component or the request.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<Frame>,
    pub n: f64,
}

pub type Run = Vec<Count>;

/// What `--save` writes.
#[derive(Serialize, Deserialize)]
pub struct Saved {
    schema: u32,
    waterline: String,
    command: Vec<String>,
    runs: Vec<Run>,
}

impl Saved {
    pub fn new(command: &[String], runs: Vec<Run>) -> Self {
        Saved { schema: SCHEMA, waterline: VERSION.to_string(), command: command.to_vec(), runs }
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        std::fs::write(path, serde_json::to_string(self)? + "\n").with_context(|| format!("cannot write {}", path.display()))
    }

    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        let saved: Saved = serde_json::from_str(&text).with_context(|| format!("{} is not written by `waterline watch --save`", path.display()))?;
        if saved.runs.is_empty() {
            bail!("{} holds no run", path.display());
        }
        Ok(saved)
    }
}

/// The line is left out: it moves with every edit above it.
type Key = (What, String, String);

struct Pair {
    what: What,
    name: String,
    code: Option<Frame>,
    before: Vec<f64>,
    after: Vec<f64>,
}

pub struct Compared {
    runs: (usize, usize),
    same_command: bool,
    totals: Vec<Pair>,
    worse: Vec<Pair>,
    better: Vec<Pair>,
}

pub fn compare(before: &Saved, after: &Saved) -> Compared {
    let mut all: BTreeMap<Key, Pair> = BTreeMap::new();
    let (b, a) = (before.runs.len(), after.runs.len());
    for (is_after, runs) in [(false, &before.runs), (true, &after.runs)] {
        for (i, run) in runs.iter().enumerate() {
            for c in run {
                let key = (c.what, c.name.clone(), c.code.as_ref().map(|f| f.file.clone()).unwrap_or_default());
                let p = all.entry(key).or_insert_with(|| Pair { what: c.what, name: c.name.clone(), code: None, before: vec![0.0; b], after: vec![0.0; a] });
                // The line as it is now.
                p.code = c.code.clone().or(p.code.take());
                (if is_after { &mut p.after } else { &mut p.before })[i] += c.n;
            }
        }
    }
    let (totals, parts): (Vec<Pair>, Vec<Pair>) = all.into_values().partition(|p| p.what.is_total());
    let (mut worse, mut better) = (Vec::new(), Vec::new());
    for mut p in parts {
        if p.what == What::Tap {
            // A run where it was not tapped has no time. New ones have nothing to be compared with.
            p.before.retain(|n| *n > 0.0);
            p.after.retain(|n| *n > 0.0);
            if p.before.is_empty() || p.after.is_empty() {
                continue;
            }
        }
        let margin = p.what.margin(p.before.len().min(p.after.len()));
        if rose(&p.before, &p.after, p.what.least(), margin) {
            worse.push(p);
        } else if rose(&p.after, &p.before, p.what.least(), margin) {
            better.push(p);
        }
    }
    for v in [&mut worse, &mut better] {
        v.sort_by(|a, b| a.what.cmp(&b.what).then(b.change().abs().total_cmp(&a.change().abs())));
    }
    Compared { runs: (b, a), same_command: before.command == after.command, totals, worse, better }
}

/// Whether every run of `b` is above every run of `a`, and by enough.
fn rose(a: &[f64], b: &[f64], least: f64, margin: f64) -> bool {
    let by = middle(b) - middle(a);
    range(b).0 > range(a).1 && by >= least && by > margin * middle(a)
}

fn range(v: &[f64]) -> (f64, f64) {
    v.iter().fold((f64::MAX, f64::MIN), |(lo, hi), n| (lo.min(*n), hi.max(*n)))
}

pub fn middle(v: &[f64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    let half = v.len() / 2;
    if v.len() % 2 == 1 { v[half] } else { (v[half - 1] + v[half]) / 2.0 }
}

impl Pair {
    fn change(&self) -> f64 {
        middle(&self.after) - middle(&self.before)
    }

    fn json(&self) -> Value {
        json!({ "what": self.what, "name": self.name, "code": self.code.as_ref().map(Frame::json), "before": self.before, "after": self.after })
    }

    /// `120 before, 340 now (118 to 125, 330 to 352)`.
    fn numbers(&self) -> String {
        let (b, a) = (range(&self.before), range(&self.after));
        let ranges = if b.0 == b.1 && a.0 == a.1 { String::new() } else { format!(" ({:.0} to {:.0}, {:.0} to {:.0})", b.0, b.1, a.0, a.1) };
        format!("{:.0} before, {:.0} now{ranges}", middle(&self.before), middle(&self.after))
    }
}

impl Compared {
    pub fn json(&self) -> Value {
        let list = |v: &[Pair]| v.iter().map(Pair::json).collect::<Vec<_>>();
        json!({
            "runs_before": self.runs.0, "runs_after": self.runs.1, "same_command": self.same_command,
            "totals": list(&self.totals), "worse": list(&self.worse), "better": list(&self.better),
        })
    }

    pub fn text(&self, before: &Path, all: bool) {
        let shown = if all { usize::MAX } else { 10 };
        println!("\nCompared with {}: {} before, {} now", before.display(), super::count(self.runs.0, "run"), super::count(self.runs.1, "run"));
        if !self.same_command {
            println!("Careful: the runs before were of another command.");
        }
        for (title, list) in [("Got worse", &self.worse), ("Got better", &self.better)] {
            // What got better is told in full on request.
            if list.is_empty() || (title == "Got better" && !all) {
                continue;
            }
            println!("\n{title}");
            for p in list.iter().take(shown) {
                let place = p.code.as_ref().map(|f| format!("  {}:{}", f.file, f.line)).unwrap_or_default();
                println!("  {}{place}\n    {}: {}", if p.name.is_empty() { "(unnamed)" } else { &p.name }, p.what.text(), p.numbers());
            }
            if list.len() > shown {
                println!("  {} more: --all", list.len() - shown);
            }
        }
        if self.worse.is_empty() {
            println!("\nNothing got worse by more than runs differ by themselves.");
        }
        if !self.better.is_empty() && !all {
            println!("\n{} got better: --all", self.better.len());
        }
        println!("\nIn total");
        for p in &self.totals {
            println!("  {}: {}", p.what.text(), p.numbers());
        }
        if self.runs.0.min(self.runs.1) < ENOUGH {
            println!("\nWith fewer than {ENOUGH} runs on each side a difference can be chance: --times {ENOUGH}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(runs: &[&[(&str, f64)]]) -> Saved {
        let count = |&(name, n): &(&str, f64)| Count { what: What::Idle, name: name.into(), code: None, n };
        Saved::new(&[], runs.iter().map(|r| r.iter().map(count).collect()).collect())
    }

    fn worse(before: &[&[(&str, f64)]], after: &[&[(&str, f64)]]) -> Vec<String> {
        compare(&saved(before), &saved(after)).worse.into_iter().map(|p| p.name).collect()
    }

    #[test]
    fn only_what_is_beyond_chance_got_worse() {
        // `A` differs by chance, `B` rose, `C` is new, `D` rose by too little.
        let before: &[&[_]] = &[&[("A", 100.0), ("B", 100.0), ("D", 1000.0)], &[("A", 125.0), ("B", 105.0), ("D", 1001.0)], &[("A", 110.0), ("B", 95.0), ("D", 1002.0)]];
        let after: &[&[_]] = &[&[("A", 124.0), ("B", 140.0), ("C", 30.0), ("D", 1040.0)], &[("A", 130.0), ("B", 150.0), ("C", 31.0), ("D", 1041.0)], &[("A", 126.0), ("B", 145.0), ("C", 29.0), ("D", 1042.0)]];
        assert_eq!(worse(before, after), ["B", "C"]);
        assert_eq!(worse(after, before), Vec::<String>::new());
    }

    #[test]
    fn one_run_needs_more() {
        assert_eq!(worse(&[&[("A", 100.0)]], &[&[("A", 125.0)]]), Vec::<String>::new());
        assert_eq!(worse(&[&[("A", 100.0)]], &[&[("A", 140.0)]]), ["A"]);
    }

    #[test]
    fn a_tap_is_compared_only_when_both_have_it() {
        let runs = |v: &[&[(&str, f64)]]| {
            let mut s = saved(v);
            s.runs.iter_mut().flatten().for_each(|c| c.what = What::Tap);
            s
        };
        let before: &[&[_]] = &[&[("A", 400.0), ("B", 400.0)], &[("A", 410.0), ("B", 420.0)], &[("A", 405.0)]];
        let after: &[&[_]] = &[&[("A", 600.0), ("B", 440.0), ("C", 900.0)], &[("A", 620.0), ("B", 450.0)], &[("A", 610.0), ("B", 445.0)]];
        let c = compare(&runs(before), &runs(after));
        assert_eq!(c.worse.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["A"]);
    }

    #[test]
    fn a_component_that_moved_is_the_same() {
        let at = |line, n| Saved::new(&[], vec![vec![Count { what: What::Idle, name: "A".into(), code: Some(Frame { name: "A".into(), file: "a.tsx".into(), line }), n }]]);
        let c = compare(&at(3, 100.0), &at(40, 200.0));
        assert_eq!((c.worse.len(), c.worse[0].code.as_ref().unwrap().line), (1, 40));
    }
}
