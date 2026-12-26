//! Two versions of the app, watched the same way: what got worse, beyond what differs from run to run. The same build
//! watched twice does not give the same counts, so each side has several runs and their ranges must not overlap. With three
//! runs a side that happens by chance for one entry in twenty, with five for one in 250.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::stack::Frame;
use crate::report::{SCHEMA, VERSION};

/// The gap between the ranges of two sides must be wider than the ranges are, and with fewer runs than `SOME` nothing is sure.
/// With `ENOUGH`, what was in no run before is taken for new, not for something that comes and goes.
pub const ENOUGH: usize = 5;
const SOME: usize = 3;
const MARGIN: f64 = 0.1;
const MARGIN_OF_TIMES: f64 = 0.2;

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
    fn margin(self) -> f64 {
        match self {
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
    /// `code` is where the component is used: its own file was not seen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub used_at: bool,
    pub n: f64,
}

pub type Run = Vec<Count>;

/// What `--save` writes.
#[derive(Serialize, Deserialize)]
pub struct Saved {
    schema: u32,
    waterline: String,
    command: Vec<String>,
    /// The commit that ran, when it was that alone.
    #[serde(default)]
    commit: Option<String>,
    runs: Vec<Run>,
}

impl Saved {
    pub fn new(command: &[String], commit: Option<String>, runs: Vec<Run>) -> Self {
        Saved { schema: SCHEMA, waterline: VERSION.to_string(), command: command.to_vec(), commit, runs }
    }

    pub fn commit(&self) -> Option<&str> {
        self.commit.as_deref()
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
    /// Whether the change has an effect on this code. None: not known.
    reached: Option<bool>,
}

pub struct Compared {
    runs: (usize, usize),
    same_command: bool,
    totals: Vec<Pair>,
    worse: Vec<Pair>,
    better: Vec<Pair>,
    /// Got worse, and by few runs or a small gap: can be chance.
    unsure: Vec<Pair>,
}

pub fn compare(before: &Saved, after: &Saved) -> Compared {
    let mut all: BTreeMap<Key, Pair> = BTreeMap::new();
    let (b, a) = (before.runs.len(), after.runs.len());
    let own = own_files(before.runs.iter().chain(&after.runs).flatten());
    for (is_after, runs) in [(false, &before.runs), (true, &after.runs)] {
        for (i, run) in runs.iter().enumerate() {
            for c in run {
                let file = c.code.as_ref().map(|f| f.file.as_str()).unwrap_or_default();
                // Seen only where it is used, which can be another place in another run.
                let file = if c.used_at { own.get(&(c.what, c.name.as_str())).copied().flatten().unwrap_or_default() } else { file };
                let p = all.entry((c.what, c.name.clone(), file.to_string())).or_insert_with(|| Pair { what: c.what, name: c.name.clone(), code: None, before: vec![0.0; b], after: vec![0.0; a], reached: None });
                // The line as it is now.
                if p.code.is_none() || !c.used_at {
                    p.code = c.code.clone().or(p.code.take());
                }
                (if is_after { &mut p.after } else { &mut p.before })[i] += c.n;
            }
        }
    }
    let (totals, parts): (Vec<Pair>, Vec<Pair>) = all.into_values().partition(|p| p.what.is_total());
    let (mut worse, mut better, mut unsure) = (Vec::new(), Vec::new(), Vec::new());
    for mut p in parts {
        if p.what == What::Tap {
            // A run where it was not tapped has no time. New ones have nothing to be compared with.
            p.before.retain(|n| *n > 0.0);
            p.after.retain(|n| *n > 0.0);
            if p.before.is_empty() || p.after.is_empty() {
                continue;
            }
        }
        match (rose(&p.before, &p.after, p.what), rose(&p.after, &p.before, p.what)) {
            (Rose::Sure, _) => worse.push(p),
            (Rose::Unsure, _) => unsure.push(p),
            (_, Rose::Sure) => better.push(p),
            _ => {}
        }
    }
    for v in [&mut worse, &mut better, &mut unsure] {
        v.sort_by(|a, b| a.what.cmp(&b.what).then(b.change().abs().total_cmp(&a.change().abs())));
    }
    Compared { runs: (b, a), same_command: same_command(&before.command, &after.command), totals, worse, better, unsure }
}

/// The file of each component that was seen in its own. None: several have this name.
fn own_files<'a>(counts: impl Iterator<Item = &'a Count>) -> BTreeMap<(What, &'a str), Option<&'a str>> {
    let mut out = BTreeMap::new();
    for c in counts.filter(|c| !c.used_at) {
        let Some(file) = c.code.as_ref().map(|f| f.file.as_str()) else { continue };
        let known = out.entry((c.what, c.name.as_str())).or_insert(Some(file));
        if *known != Some(file) {
            *known = None;
        }
    }
    out
}

/// Two builds of an app are in two directories, so the command can name another one.
fn same_command(a: &[String], b: &[String]) -> bool {
    let words = |c: &[String]| c.iter().flat_map(|w| w.split([' ', '='])).map(str::to_string).collect::<Vec<_>>();
    let (a, b) = (words(a), words(b));
    let is_dir = |w: &str| Path::new(w.trim_matches(['"', '\''])).is_dir();
    a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| a == b || is_dir(a) || is_dir(b))
}

#[derive(PartialEq)]
enum Rose {
    Sure,
    Unsure,
    No,
}

/// Whether every run of `b` is above every run of `a`, and by enough.
fn rose(a: &[f64], b: &[f64], what: What) -> Rose {
    let by = middle(b) - middle(a);
    let ((low, high), (from, to)) = (range(a), range(b));
    if from <= high || by < what.least() || by <= what.margin() * middle(a) {
        return Rose::No;
    }
    let wide = from - high > (high - low).max(to - from);
    match a.len().min(b.len()) {
        ENOUGH.. if wide => Rose::Sure,
        // What was never there can be there in some runs only.
        SOME.. if wide && high > 0.0 => Rose::Sure,
        _ => Rose::Unsure,
    }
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
        json!({ "what": self.what, "name": self.name, "code": self.code.as_ref().map(Frame::json), "before": self.before, "after": self.after, "reached": self.reached })
    }

    /// Drawn or sent in some runs only: which data came first can decide that.
    fn missing(&self) -> String {
        let not_in = |v: &[f64]| v.iter().filter(|n| **n == 0.0).count();
        let (b, a) = (not_in(&self.before), not_in(&self.after));
        let of = |n: usize, all: usize| format!("{} of {all}", all - n);
        match (b == 0, a == 0) {
            (true, true) => String::new(),
            _ if self.what.is_total() => String::new(),
            _ if b == self.before.len() && a == 0 => ", in no run before".to_string(),
            _ => format!(", not in every run: in {} before, {} now", of(b, self.before.len()), of(a, self.after.len())),
        }
    }

    /// `120 before, 340 now (118 to 125, 330 to 352)`.
    fn numbers(&self) -> String {
        let (b, a) = (range(&self.before), range(&self.after));
        let ranges = if b.0 == b.1 && a.0 == a.1 { String::new() } else { format!(" ({:.0} to {:.0}, {:.0} to {:.0})", b.0, b.1, a.0, a.1) };
        format!("{:.0} before, {:.0} now{ranges}{}", middle(&self.before), middle(&self.after), self.missing())
    }
}

impl Compared {
    /// Says for each entry whether the change has an effect on its code. Those it does not come last.
    pub fn mark(&mut self, has: impl Fn(&Frame) -> Option<bool>) {
        for v in [&mut self.worse, &mut self.unsure] {
            v.iter_mut().for_each(|p| p.reached = p.code.as_ref().and_then(&has));
            v.sort_by_key(|p| p.reached == Some(false));
        }
    }

    pub fn got_worse(&self) -> bool {
        !self.worse.is_empty() || !self.unsure.is_empty()
    }

    pub fn json(&self) -> Value {
        let list = |v: &[Pair]| v.iter().map(Pair::json).collect::<Vec<_>>();
        json!({
            "runs_before": self.runs.0, "runs_after": self.runs.1, "same_command": self.same_command,
            "totals": list(&self.totals), "worse": list(&self.worse), "better": list(&self.better), "unsure": list(&self.unsure),
        })
    }

    pub fn text(&self, before: &Path, all: bool) {
        let shown = if all { usize::MAX } else { 10 };
        println!("\nCompared with {}: {} before, {} now", before.display(), super::count(self.runs.0, "run"), super::count(self.runs.1, "run"));
        if !self.same_command {
            println!("Careful: the runs before were of another command.");
        }
        for (title, list) in [("Got worse", &self.worse), ("Higher now, but that can be chance", &self.unsure), ("Got better", &self.better)] {
            // What got better is told in full on request.
            if list.is_empty() || (title == "Got better" && !all) {
                continue;
            }
            println!("\n{title}");
            for p in list.iter().take(shown) {
                let place = p.code.as_ref().map(|f| format!("  {}:{}", f.file, f.line)).unwrap_or_default();
                println!("  {}{place}\n    {}: {}", if p.name.is_empty() { "(unnamed)" } else { &p.name }, p.what.text(), p.numbers());
                if p.reached == Some(false) {
                    println!("    neither its code nor what it uses changed: chance, or other data");
                }
            }
            if list.len() > shown {
                println!("  {} more: --all", list.len() - shown);
            }
        }
        if !self.got_worse() {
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
            println!("\nWith fewer than {ENOUGH} runs on each side, more of what is listed is chance: --times {ENOUGH}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(runs: &[&[(&str, f64)]]) -> Saved {
        let count = |&(name, n): &(&str, f64)| Count { what: What::Idle, name: name.into(), code: None, used_at: false, n };
        Saved::new(&[], None, runs.iter().map(|r| r.iter().map(count).collect()).collect())
    }

    /// The names in the lists `worse` and `unsure`.
    fn listed(before: &[&[(&str, f64)]], after: &[&[(&str, f64)]]) -> [Vec<String>; 2] {
        let c = compare(&saved(before), &saved(after));
        [c.worse, c.unsure].map(|v| v.into_iter().map(|p| p.name).collect())
    }

    #[test]
    fn only_what_is_beyond_chance_got_worse() {
        // `A` differs by chance, `B` rose far, `C` is new, `D` rose by too little, `E` rose by less than it differs.
        let before: &[&[_]] = &[&[("A", 100.0), ("B", 100.0), ("D", 1000.0), ("E", 100.0)], &[("A", 125.0), ("B", 105.0), ("D", 1001.0), ("E", 140.0)], &[("A", 110.0), ("B", 95.0), ("D", 1002.0), ("E", 120.0)]];
        let after: &[&[_]] = &[&[("A", 124.0), ("B", 140.0), ("C", 30.0), ("D", 1040.0), ("E", 150.0)], &[("A", 130.0), ("B", 150.0), ("C", 31.0), ("D", 1041.0), ("E", 190.0)], &[("A", 126.0), ("B", 145.0), ("C", 29.0), ("D", 1042.0), ("E", 170.0)]];
        assert_eq!(listed(before, after), [vec!["B"], vec!["E", "C"]]);
        assert_eq!(listed(after, before), [vec![""; 0], vec![]]);
        // With five runs on each side something new is sure, and a small gap still is not.
        let five = |v: &[&'static [(&'static str, f64)]]| [v[0], v[1], v[2], v[0], v[1]];
        let before: &[&[_]] = &[&[("E", 100.0)], &[("E", 140.0)], &[("E", 120.0)]];
        let after: &[&[_]] = &[&[("C", 30.0), ("E", 150.0)], &[("C", 31.0), ("E", 190.0)], &[("C", 29.0), ("E", 170.0)]];
        assert_eq!(listed(&five(before), &five(after)), [vec!["C"], vec!["E"]]);
        // One run says little.
        assert_eq!(listed(&[&[("A", 100.0)]], &[&[("A", 240.0)]]), [vec![], vec!["A"]]);
    }

    #[test]
    fn a_component_seen_at_its_user_is_the_same() {
        let at = |file: &str, used_at, n| Count { what: What::Idle, name: "Card".into(), code: Some(Frame { name: String::new(), file: file.into(), line: 1 }), used_at, n };
        let side = |v: Vec<Count>| Saved::new(&[], None, v.into_iter().map(|c| vec![c]).collect());
        let own = |n| at("card.tsx", false, n);
        let c = compare(&side(vec![own(100.0), own(100.0), own(100.0)]), &side(vec![at("home.tsx", true, 100.0), own(100.0), at("list.tsx", true, 100.0)]));
        assert!(!c.got_worse() && c.better.is_empty());
        // Its own file is never seen.
        let used = |f| at(f, true, 100.0);
        let c = compare(&side(vec![used("a.tsx"); 3]), &side(vec![used("b.tsx"); 3]));
        assert!(!c.got_worse() && c.better.is_empty());
    }

    #[test]
    fn an_entry_says_when_it_is_not_in_every_run() {
        let pair = |before: &[f64], after: &[f64]| Pair { what: What::Idle, name: String::new(), code: None, before: before.to_vec(), after: after.to_vec(), reached: None }.numbers();
        assert_eq!(pair(&[0.0, 0.0], &[40.0, 40.0]), "0 before, 40 now, in no run before");
        assert_eq!(pair(&[0.0, 40.0, 0.0], &[60.0, 60.0, 60.0]), "0 before, 60 now (0 to 40, 60 to 60), not in every run: in 1 of 3 before, 3 of 3 now");
    }

    #[test]
    fn another_build_folder_is_the_same_command() {
        let c = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
        assert!(same_command(&c("node serve.js src"), &c("node serve.js tests")));
        assert!(same_command(&["DIR=src npm test".into()], &["DIR=gone npm test".into()]));
        assert!(!same_command(&c("npm test"), &c("npm start")));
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
        let at = |line, n| Saved::new(&[], None, vec![vec![Count { what: What::Idle, name: "A".into(), used_at: false, code: Some(Frame { name: "A".into(), file: "a.tsx".into(), line }), n }]; 3]);
        let c = compare(&at(3, 100.0), &at(40, 200.0));
        assert_eq!((c.worse.len(), c.worse[0].code.as_ref().unwrap().line), (1, 40));
    }
}
