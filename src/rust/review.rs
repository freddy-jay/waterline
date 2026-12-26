//! `waterline --review` for Rust: it compiles, so what is still unproved, and which command proves it.

use anyhow::{Result, bail};
use std::collections::BTreeSet;
use serde_json::{Value, json};

use super::builds::{Skipped, Usual};
use super::callers::{krate, row};
use super::body::Sure;
use super::changes::{self, Changes};
use super::data::{self, Saved};
use super::entries::{self, Command, Endpoint};
use super::graph::{self, Graph, Reach};
use super::inputs::{self, Input};
use super::proof::{self, Proof};
use super::record::{self, Known};
use super::spread::{self, Spread};
use super::writers::{self, Runs, Writer, Writers};
use crate::config::Config;
use crate::recent::{self, Recent};
use crate::stacked::Stacked;
use crate::report::{BUILD, SCHEMA, VERSION};

pub struct Review {
    g: Graph,
    changes: Changes,
    /// The changed files that are not Rust code, with who reads each.
    inputs: Vec<Input>,
    /// The changed declarations, and those that read a changed file.
    /// Not here: those that read a file that a command writes again. `reach` starts from them too.
    starts: Vec<u32>,
    /// No app is beside the Rust code, whose files are for its own review.
    alone: bool,
    reach: Reach,
    skipped: Vec<Skipped>,
    commands: Vec<Command>,
    endpoints: Vec<Endpoint>,
    public: Vec<u32>,
    saved: Vec<Saved>,
    writers: Writers,
    proof: Proof,
    /// What `waterline record` kept, when it was run.
    known: Option<Known>,
    /// The base as given and the commit compared with. None with targets.
    base: Option<(String, String)>,
    /// The branch below this one, whose changes are counted too.
    stacked: Option<Stacked>,
    /// The newest part of a long change, and which of the changed declarations are in it.
    recent: Option<(Recent, Vec<u32>)>,
}

fn unsure(s: Sure) -> &'static str {
    if s == Sure::Inferred { " (inferred)" } else { "" }
}

/// How many declarations a list shows without `--all`.
const SHOWN: usize = 3;

/// Reviews `targets`, or with none what changed since `base`. None when the repo has no Cargo package.
pub fn find(cfg: &Config, targets: &[String], base: Option<(String, String)>) -> Result<Option<Review>> {
    let Some(g) = graph::build(cfg)? else {
        if targets.is_empty() {
            return Ok(None);
        }
        bail!("no Cargo package found under {}", cfg.root.display());
    };
    let changes = match &base {
        Some((_, since)) => changes::since(&cfg.root, &g, since)?,
        None => {
            let (data, code): (Vec<String>, Vec<String>) = targets.iter().cloned().partition(|t| super::is_data_target(cfg, t));
            if let Some(t) = data.iter().find(|t| !cfg.root.join(t).is_file()) {
                bail!("{t}: no such file");
            }
            let data = data.iter().map(|t| inputs::under("", t)).collect();
            Changes { nodes: g.targets(&code)?, data, ..Changes::default() }
        }
    };
    let inputs = inputs::find(&g, &changes.data);
    // Code that reads a changed file does something else, as if it had changed.
    let readers = |sure: Sure| inputs.iter().flat_map(|i| &i.read).filter(move |r| r.2 == sure).map(|r| r.0);
    let mut starts: Vec<u32> = changes.nodes.iter().copied().chain(readers(Sure::Confirmed)).collect();
    let mut reach = g.reach_too(&starts, &readers(Sure::Inferred).collect::<Vec<_>>());
    starts.extend(readers(Sure::Inferred));
    starts.sort_unstable();
    starts.dedup();
    let known = |starts: &[u32]| if starts.is_empty() { None } else { Known::read(&cfg.root, &g, starts, base.as_ref().map(|(_, since)| since.as_str())) };
    let mut kept = known(&starts);
    let mut usual = Usual::new(&g, &starts);
    usual.profile = kept.as_ref().map(|k| k.profile.clone()).unwrap_or_default();
    let all = |starts: &[u32], reach: &Reach, known: Option<&Known>, spread: Option<Spread>| {
        rayon::join(|| (usual.skipped(&g, reach), proof::find(&g, starts, reach, &usual, known)), || {
            let every = data::every(&g);
            let saved = data::saved(&g, &every, starts, reach);
            let runs = Runs::new(&g, &usual, &saved);
            let spread = spread.unwrap_or_else(|| spread::find(&g, &cfg.root, &runs, &every, &saved, &changes.nodes, &inputs));
            let writers = writers::find(&runs, &saved, &spread.again);
            ((runs.programs.commands(starts, reach), entries::endpoints(&g, reach), entries::public(&g, reach), saved, writers), spread)
        })
    };
    let parts = || if starts.is_empty() { Default::default() } else { all(&starts, &reach, kept.as_ref(), None) };
    let new = || base.as_ref().and_then(|(_, since)| newest(cfg, &g, &changes, since));
    let ((mut proof, (mut out, spread)), recent) = rayon::join(parts, new);
    // The code that reads a file written again does something else too, so once more with it.
    if spread.readers.iter().any(|(n, _)| !starts.contains(n)) {
        let of = |sure: Sure| spread.readers.iter().filter(move |r| r.1 == sure).map(|r| r.0);
        let sure: Vec<u32> = starts.iter().copied().filter(|n| reach.sure[n] == Sure::Confirmed).chain(of(Sure::Confirmed)).collect();
        let maybe: Vec<u32> = starts.iter().copied().filter(|n| reach.sure[n] == Sure::Inferred).chain(of(Sure::Inferred)).collect();
        reach = g.reach_too(&sure, &maybe);
        let more: Vec<u32> = sure.into_iter().chain(maybe).collect::<BTreeSet<_>>().into_iter().collect();
        kept = known(&more);
        (proof, (out, _)) = all(&more, &reach, kept.as_ref(), Some(spread));
        // These did not change: no test for them is no news.
        proof.1.untested.retain(|n| starts.contains(n));
    }
    let ((skipped, proof), (commands, endpoints, public, saved, writers)) = (proof, out);
    let known = kept;
    Ok(Some(Review { alone: super::is_all(cfg), g, changes, inputs, starts, reach, skipped, commands, endpoints, public, saved, writers, proof, known, base, stacked: None, recent }))
}

/// What of a long change is new since the last commit, or in it. None when that is none or all of it.
fn newest(cfg: &Config, g: &Graph, changes: &Changes, since: &str) -> Option<(Recent, Vec<u32>)> {
    if changes.nodes.len() <= recent::MANY {
        return None;
    }
    let r = recent::find(&cfg.root, since, &[])?;
    let own = changes::since(&cfg.root, g, r.rev).ok()?.nodes;
    let new: Vec<u32> = changes.nodes.iter().copied().filter(|n| own.contains(n)).collect();
    (!new.is_empty() && new.len() < changes.nodes.len()).then_some((r, new))
}

impl Review {
    /// The caller knows whether someone chose the base, so whether the branch below is worth a line.
    pub fn stacked_on(self, stacked: Option<Stacked>) -> Review {
        Review { stacked, ..self }
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && !self.inputs.iter().any(Input::is_read)
    }

    fn usual(&self) -> String {
        let dir = Usual::new(&self.g, &self.starts).dir;
        if dir.is_empty() { "cargo test".into() } else { format!("cd {dir} && cargo test") }
    }

    fn head(&self) -> Value {
        json!({ "schema": SCHEMA, "waterline": VERSION, "build": BUILD, "base": self.base.as_ref().map(|b| &b.0), "merge_base": self.base.as_ref().map(|b| &b.1) })
    }

    /// The whole answer, for a repo that is Rust alone. `compact`: on one line, without chains.
    pub fn print_json(&self, compact: bool) -> Result<()> {
        let mut v = self.head();
        v["rust"] = self.json(compact);
        if let Some(s) = &self.stacked {
            v["stacked"] = s.json();
        }
        println!("{}", if compact { serde_json::to_string(&v)? } else { serde_json::to_string_pretty(&v)? });
        Ok(())
    }

    /// `compact`: no chains.
    pub fn json(&self, compact: bool) -> Value {
        let (g, c) = (&self.g, &self.changes);
        let used = |&nd: &u32| {
            let mut v = json!({ "id": g.names.id(nd), "line": self.line(nd) });
            if !compact {
                v["chain"] = json!(self.chain(nd));
            }
            v
        };
        let mut v = json!({
            "changed": c.nodes.iter().map(|&n| {
                let mut v = row(g, n);
                v["new"] = json!(c.added.contains(&n));
                v
            }).collect::<Vec<_>>(),
            "removed": c.removed.iter().map(|(f, p)| format!("{f}:{p}")).collect::<Vec<_>>(),
            "no_code_change": c.quiet,
            "other_files": c.other,
            "data_files": self.inputs.iter().filter(|i| i.is_read()).map(|i| json!({
                "file": i.file,
                "read_by": i.read.iter().map(|&(n, line, sure)| json!({ "id": g.names.id(n), "line": line, "sure": sure.word() })).collect::<Vec<_>>(),
                "may_be_read_by": i.maybe.iter().map(|&(n, line)| json!({ "id": g.names.id(n), "line": line })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "reaches": self.reaches(compact),
            "write_again": self.writers.again.iter().map(|a| json!({ "command": a.run, "files": a.files })).collect::<Vec<_>>(),
            "tests": self.tests(compact),
            "usual_check": self.usual(),
            "builds_skipped": self.skipped.iter().map(|s| json!({ "command": s.command, "package": s.package, "note": s.note, "holds": s.nodes.iter().map(used).collect::<Vec<_>>() })).collect::<Vec<_>>(),
            "parse_errors": g.errors.iter().map(|(f, e)| json!({ "file": f, "error": e })).collect::<Vec<_>>(),
            "ms": g.ms as u64,
        });
        if let Some((r, new)) = &self.recent {
            v["recent"] = r.json(&new.iter().map(|&n| g.names.id(n)).collect::<Vec<_>>());
        }
        v
    }

    fn reaches(&self, compact: bool) -> Value {
        let g = &self.g;
        let at = |nd: u32, sure: Sure| {
            let mut v = json!({ "id": g.names.id(nd), "line": self.line(nd), "sure": sure.word() });
            if !compact {
                v["chain"] = json!(self.chain(nd));
            }
            v
        };
        let with = |mut v: Value, key: &str, name: &str| {
            v[key] = json!(name);
            v
        };
        let places = |v: &[(u32, u32)]| v.iter().map(|&(n, line)| json!({ "id": g.names.id(n), "line": line })).collect::<Vec<_>>();
        let written = |v: &[Writer]| v.iter().map(|w| json!({ "command": w.name, "run": w.run })).collect::<Value>();
        let stored = |what: &str| self.saved.iter().zip(&self.writers.of).filter(|(s, _)| s.what == what).map(|(s, w)| {
            let mut v = json!({ what: s.name, "sure": s.sure.word(), "saved_by": places(&s.by), "read_by": places(&s.read), "read_by_tests": places(&s.tests) });
            if what == "file" {
                v["written_by"] = written(w);
            }
            v
        }).collect::<Vec<_>>();
        json!({
            "commands": self.commands.iter().map(|c| with(at(c.node, c.sure), "command", &c.name(g))).collect::<Vec<_>>(),
            "endpoints": self.endpoints.iter().map(|e| with(at(e.node, e.sure), "endpoint", &e.route)).collect::<Vec<_>>(),
            "public": self.public.iter().map(|&n| with(at(n, self.reach.sure[&n]), "name", &g.full(n))).collect::<Vec<_>>(),
            "files": stored("file"),
            "tables": stored("table"),
        })
    }

    fn tests(&self, compact: bool) -> Value {
        let (g, p) = (&self.g, &self.proof);
        let test = |t: &proof::Test| {
            let mut v = json!({ "id": g.names.id(t.node), "name": t.name, "how": if t.program { "program" } else { "calls" }, "sure": t.sure.word(), "ignored": t.ignored, "ran": self.known.is_some().then_some(t.ran) });
            if !compact {
                v["chain"] = if t.program || !self.reach.steps.contains_key(&t.node) { Value::Null } else { json!(self.chain(t.node)) };
            }
            v
        };
        json!({
            "total": p.total,
            "recorded": self.known.as_ref().map(|k| json!({ "commit": k.commit, "behind": k.behind })),
            "start_with": p.first.as_ref().map(|r| json!({ "command": r.command, "tests": r.tests.iter().map(|t| g.names.id(t.node)).collect::<Vec<_>>() })),
            "run": p.runs.iter().map(|r| json!({ "command": r.command, "tests": r.tests.iter().map(test).collect::<Vec<_>>() })).collect::<Vec<_>>(),
            "untested": p.untested.iter().map(|&n| g.names.id(n)).collect::<Vec<_>>(),
        })
    }

    /// Where a declaration uses the next one on the way to the change, or starts when it is the change.
    fn line(&self, nd: u32) -> u32 {
        self.reach.steps[&nd].map_or(self.g.names.decl(nd).first, |s| self.g.uses[s.by as usize].line)
    }

    fn chain(&self, nd: u32) -> Vec<Value> {
        super::callers::chain(&self.g, &self.reach, nd)
    }

    pub fn text(&self, all: bool) {
        let (g, c) = (&self.g, &self.changes);
        let since = self.base.as_ref().map(|(b, m)| format!(" since {b} ({})", &m[..m.len().min(7)])).unwrap_or_default();
        let n = c.nodes.len();
        let read = self.inputs.iter().filter(|i| i.is_read()).count();
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let changed = match (n, read) {
            (_, 0) => count(n, "declaration"),
            (0, _) => count(read, "data file"),
            _ => format!("{} and {}", count(n, "declaration"), count(read, "data file")),
        };
        println!("Rust review · {changed} changed{since}");
        if let Some(s) = &self.stacked {
            println!("{}", s.text());
        }
        // The newest first: they are what the reader just wrote.
        let mut nodes = c.nodes.clone();
        if let Some((r, new)) = &self.recent {
            println!("{}", r.text(new.len()));
            nodes.sort_by_key(|n| !new.contains(n));
        }
        let limit = |n: usize| if all { usize::MAX } else { n };
        for nd in nodes.into_iter().take(limit(12)) {
            println!("  {}{}  {}:{}", if c.added.contains(&nd) { "new " } else { "" }, g.full(nd), g.names.file(nd), g.names.decl(nd).first);
        }
        if n > limit(12) {
            println!("  +{} more (--all lists them)", n - 12);
        }
        for (f, p) in c.removed.iter().take(limit(5)) {
            println!("  removed {p}  {f}");
        }
        if c.removed.len() > limit(5) {
            println!("  +{} more removed", c.removed.len() - 5);
        }
        if !c.quiet.is_empty() {
            println!("  no change in what runs: {}", c.quiet.join(", "));
        }
        self.inputs_text(all);
        if !self.starts.is_empty() {
            self.reaches_text(all);
            self.again_text(all);
            self.tests_text(all);
            self.builds_text(all);
        }
        if !g.errors.is_empty() {
            println!("\nDid not parse, so not seen: {}", g.errors.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", "));
        }
    }

    /// The changed files that are not Rust code: who reads them, and those the review says nothing about.
    fn inputs_text(&self, all: bool) {
        let g = &self.g;
        let most = if all { usize::MAX } else { SHOWN };
        let more = |n: usize| if n > most { format!(" +{} more", n - most) } else { String::new() };
        let place = |n: u32, line: u32| format!("{} ({}:{line})", g.names.decl(n).path, g.names.file(n));
        let read: Vec<&Input> = self.inputs.iter().filter(|i| i.is_read()).collect();
        let files = if all { usize::MAX } else { 8 };
        for i in read.iter().take(files) {
            if !i.read.is_empty() {
                let by: Vec<String> = i.read.iter().take(most).map(|&(n, line, sure)| place(n, line) + unsure(sure)).collect();
                println!("  {}  read by {}{}", i.file, by.join(", "), more(i.read.len()));
            }
            if !i.maybe.is_empty() {
                let by: Vec<String> = i.maybe.iter().take(most).map(|&(n, line)| place(n, line)).collect();
                println!("  {}  may be read by {}{}: its folder is only known when it runs, so not followed", i.file, by.join(", "), more(i.maybe.len()));
            }
        }
        if read.len() > files {
            println!("  +{} more data files (--all lists them)", read.len() - files);
        }
        if !self.alone {
            return;
        }
        let list = |v: &[&str]| v[..v.len().min(most)].join(", ") + &more(v.len());
        let (build, rest): (Vec<&str>, Vec<&str>) = self.unread().into_iter().partition(|f| inputs::is_build(f));
        if !build.is_empty() {
            println!("  not reviewed: {}, which can change how all of it is built", list(&build));
        }
        if !rest.is_empty() {
            println!("  not reviewed: {}: no Rust code found that reads {}", list(&rest), if rest.len() == 1 { "it" } else { "them" });
        }
    }

    /// Changed files that are not Rust code, or named as targets, and that no code was found to read.
    fn unread(&self) -> Vec<&str> {
        let read: Vec<&str> = self.inputs.iter().filter(|i| i.is_read()).map(|i| i.file.as_str()).collect();
        let of = if self.base.is_some() { &self.changes.other } else { &self.changes.data };
        of.iter().map(String::as_str).filter(|f| !f.ends_with(".rs") && !read.contains(f)).collect()
    }

    fn reaches_text(&self, all: bool) {
        let g = &self.g;
        if self.commands.is_empty() && self.endpoints.is_empty() && self.public.is_empty() && self.saved.is_empty() {
            println!("\nNo command, endpoint, public function or saved file uses the change.");
            return;
        }
        println!("\nWhat it reaches");
        let list = |what: &str, v: Vec<String>, most: usize| {
            if v.is_empty() {
                return;
            }
            let most = if all { usize::MAX } else { most };
            let more = if v.len() > most { format!(", +{} more", v.len() - most) } else { String::new() };
            println!("  {what:<17} {}{more}", v[..v.len().min(most)].join(", "));
        };
        list("commands", self.commands.iter().map(|c| format!("{}{}", c.name(g), unsure(c.sure))).collect(), 8);
        list("endpoints", self.endpoints.iter().map(|e| format!("{}{}", e.route, unsure(e.sure))).collect(), 8);
        list("public functions", self.public.iter().map(|&n| format!("{}{}", g.full(n), unsure(self.reach.sure[&n]))).collect(), 4);
        for (s, w) in self.saved.iter().zip(&self.writers.of).take(if all { usize::MAX } else { 8 }) {
            let place = |v: &[(u32, u32)]| {
                let more = if v.len() > 2 && !all { format!(" +{}", v.len() - 2) } else { String::new() };
                let shown = v.iter().take(if all { usize::MAX } else { 2 }).map(|&(n, l)| format!("{} ({}:{l})", g.names.decl(n).path, g.names.file(n))).collect::<Vec<_>>().join(", ");
                shown + &more
            };
            let by = match &w[..] {
                [] => format!("saved by {}", place(&s.by)),
                v => {
                    let most = if all { usize::MAX } else { 2 };
                    let more = if v.len() > most { format!(" +{}", v.len() - most) } else { String::new() };
                    format!("written by {}{more}, in {}", v.iter().take(most).map(|w| w.name.as_str()).collect::<Vec<_>>().join(", "), place(&s.by))
                }
            };
            println!("  {:<17} {}{}  {by}", format!("saves {}", s.what), s.name, unsure(s.sure));
            let read = match &s.read[..] {
                [] if !s.is_named() => "who reads it is not known: its name is only clear when it runs".to_string(),
                [] if !s.tests.is_empty() => format!("in Rust only tests read it: {}", place(&s.tests)),
                [] => "no Rust code found that reads it".to_string(),
                v => format!("read by {}", place(v)),
            };
            println!("  {:<17} {read}", "");
        }
        if self.saved.len() > 8 && !all {
            println!("  +{} more saved (--all lists them)", self.saved.len() - 8);
        }
        if self.saved.iter().any(|s| s.what == "file") {
            println!("  Only Rust code was searched for who reads these files.");
        }
    }

    /// The commands that write the files of the repo again, in the order to run them.
    fn again_text(&self, all: bool) {
        let again = &self.writers.again;
        if again.is_empty() {
            return;
        }
        println!("\nBefore the tests, write again the saved files that can change");
        // Never cut short: a command left out leaves a file as the old code wrote it.
        for a in again {
            let shown = if all { usize::MAX } else { SHOWN };
            let more = if a.files.len() > shown { format!(", +{} more", a.files.len() - shown) } else { String::new() };
            println!("  {}\n    {}{more}", a.run, a.files.iter().take(shown).map(String::as_str).collect::<Vec<_>>().join(", "));
        }
    }

    fn tests_text(&self, all: bool) {
        let (g, p) = (&self.g, &self.proof);
        let n: usize = p.runs.iter().map(|r| r.tests.len()).sum();
        if n == 0 {
            if self.is_idle() {
                println!("\nNo recorded test ran it, of {}{}.", p.total, self.recorded());
            } else {
                println!("\nNo test found in the source that runs it, among {}{}. One may in a way the source does not show{}.", p.total, self.recorded(), if self.known.is_none() { ": `waterline record` runs them to find out" } else { "" });
            }
            return;
        }
        match &self.known {
            None => println!("\nTests that can run it: {n} of {}", p.total),
            Some(_) => println!("\nTests that ran it: {} of {}{}", p.runs.iter().flat_map(|r| &r.tests).filter(|t| t.ran).count(), p.total, self.recorded()),
        }
        if let Some(r) = &p.first {
            println!("  {}\n    start here: {} whose names are closest to the change", r.command, r.tests.len());
        }
        let most = if all { usize::MAX } else { 8 };
        let mut more = p.runs.iter().filter(|r| !r.tests[0].ran).map(|r| r.tests.len()).sum::<usize>();
        if self.known.is_none() {
            more = 0;
        }
        for r in p.runs.iter().take(most) {
            if more > 0 && !r.tests[0].ran {
                println!("  {more} more can run it: the record does not have them, or code they ran has changed since");
                more = 0;
            }
            let calls = r.tests.iter().filter(|t| !t.program).count();
            let how = [(calls, "call it"), (r.tests.len() - calls, "start the program")].iter().filter(|(n, _)| *n > 0).map(|(n, w)| format!("{n} {}", if *n == 1 { w.replacen("call", "calls", 1).replacen("start", "starts", 1) } else { w.to_string() })).collect::<Vec<_>>().join(", ");
            let maybe = r.tests.iter().filter(|t| !t.program && t.sure == Sure::Inferred && !t.ran).count();
            println!("  {}\n    {how}{}", r.command, if maybe > 0 { format!(" ({maybe} only through a trait or a name, so maybe not)") } else { String::new() });
            let ignored = r.tests.iter().filter(|t| t.ignored).count();
            if ignored > 0 {
                println!("    {ignored} marked #[ignore]: add --include-ignored after --");
            }
        }
        if p.runs.len() > most {
            println!("  +{} more commands (--all lists them)", p.runs.len() - most);
        }
        if !p.untested.is_empty() {
            let shown = if all { usize::MAX } else { 5 };
            let more = if p.untested.len() > shown { format!(", +{} more", p.untested.len() - shown) } else { String::new() };
            println!("  {}: {}{more}", if self.is_idle() { "no recorded test ran" } else { "no test found in the source for" }, p.untested.iter().take(shown).map(|&n| g.full(n)).collect::<Vec<_>>().join(", "));
        }
    }

    /// Whether a record says of each untested function that no test ran it. Without one, only the source was read.
    fn is_idle(&self) -> bool {
        self.known.as_ref().is_some_and(|k| !self.proof.untested.is_empty() && self.proof.untested.iter().all(|n| k.idle.contains(n) && !k.open.contains(n)))
    }

    /// How old the record is.
    fn recorded(&self) -> String {
        let Some(k) = &self.known else { return String::new() };
        let at = record::short(&k.commit);
        match k.behind {
            Some(0) => format!(" (recorded at {at})"),
            Some(n) => format!(" (recorded at {at}, {n} {} ago)", if n == 1 { "commit" } else { "commits" }),
            None => format!(" (recorded at {at}, on another branch)"),
        }
    }

    fn builds_text(&self, all: bool) {
        let g = &self.g;
        let usual = self.usual();
        if self.skipped.is_empty() {
            println!("\n`{usual}` builds everything that uses the change.");
            return;
        }
        println!("\n`{usual}` does not build all the code that uses the change. Run too:");
        for s in &self.skipped {
            println!("  {}{}", s.command, s.note.as_ref().map(|n| format!("   ({n})")).unwrap_or_default());
            let limit = if all { usize::MAX } else { SHOWN };
            for &nd in s.nodes.iter().take(limit) {
                let uses = self.reach.steps[&nd].map_or("changed".to_string(), |st| format!("uses {}", g.full(st.from)));
                println!("    {}  {}:{}  {uses}", g.full(nd), g.names.file(nd), self.line(nd));
            }
            if s.nodes.len() > limit {
                println!("    +{} more in {}", s.nodes.len() - limit, krate(g, s.nodes[0]));
            }
        }
    }
}
