//! `waterline --review` for Rust: it compiles, so what is still unproved, and which command proves it.

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::builds::{Skipped, Usual};
use super::callers::{krate, row};
use super::body::Sure;
use super::changes::{self, Changes};
use super::data::{self, Saved};
use super::entries::{self, Command, Endpoint};
use super::graph::{self, Graph, Reach};
use super::proof::{self, Proof};
use super::record::{self, Known};
use crate::config::Config;
use crate::report::{BUILD, SCHEMA, VERSION};

pub struct Review {
    g: Graph,
    changes: Changes,
    reach: Reach,
    skipped: Vec<Skipped>,
    commands: Vec<Command>,
    endpoints: Vec<Endpoint>,
    public: Vec<u32>,
    saved: Vec<Saved>,
    proof: Proof,
    /// What `waterline record` kept, when it was run.
    known: Option<Known>,
    /// The base as given and the commit compared with. None with targets.
    base: Option<(String, String)>,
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
        None => Changes { nodes: g.targets(targets)?, ..Changes::default() },
    };
    let reach = g.reach(&changes.nodes);
    let known = if changes.nodes.is_empty() { None } else { Known::read(&cfg.root, &g, &changes.nodes, base.as_ref().map(|(_, since)| since.as_str())) };
    let (skipped, proof) = if changes.nodes.is_empty() {
        Default::default()
    } else {
        let usual = Usual::new(&g, &changes.nodes);
        (usual.skipped(&g, &reach), proof::find(&g, &changes.nodes, &reach, &usual, known.as_ref()))
    };
    let (commands, endpoints, public, saved) = if changes.nodes.is_empty() {
        Default::default()
    } else {
        (entries::commands(&g, &changes.nodes, &reach), entries::endpoints(&g, &reach), entries::public(&g, &reach), data::saved(&g, &changes.nodes, &reach))
    };
    Ok(Some(Review { g, changes, reach, skipped, commands, endpoints, public, saved, proof, known, base }))
}

impl Review {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    fn usual(&self) -> String {
        let dir = Usual::new(&self.g, &self.changes.nodes).dir;
        if dir.is_empty() { "cargo test".into() } else { format!("cd {dir} && cargo test") }
    }

    fn head(&self) -> Value {
        json!({ "schema": SCHEMA, "waterline": VERSION, "build": BUILD, "base": self.base.as_ref().map(|b| &b.0), "merge_base": self.base.as_ref().map(|b| &b.1) })
    }

    /// The whole answer, for a repo that is Rust alone. `compact`: on one line, without chains.
    pub fn print_json(&self, compact: bool) -> Result<()> {
        let mut v = self.head();
        v["rust"] = self.json(compact);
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
        json!({
            "changed": c.nodes.iter().map(|&n| {
                let mut v = row(g, n);
                v["new"] = json!(c.added.contains(&n));
                v
            }).collect::<Vec<_>>(),
            "removed": c.removed.iter().map(|(f, p)| format!("{f}:{p}")).collect::<Vec<_>>(),
            "no_code_change": c.quiet,
            "other_files": c.other,
            "reaches": self.reaches(compact),
            "tests": self.tests(compact),
            "usual_check": self.usual(),
            "builds_skipped": self.skipped.iter().map(|s| json!({ "command": s.command, "package": s.package, "note": s.note, "holds": s.nodes.iter().map(used).collect::<Vec<_>>() })).collect::<Vec<_>>(),
            "parse_errors": g.errors.iter().map(|(f, e)| json!({ "file": f, "error": e })).collect::<Vec<_>>(),
            "ms": g.ms as u64,
        })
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
        let stored = |what: &str| self.saved.iter().filter(|s| s.what == what).map(|s| json!({ what: s.name, "sure": s.sure.word(), "saved_by": places(&s.by), "read_by": places(&s.read), "read_by_tests": places(&s.tests) })).collect::<Vec<_>>();
        json!({
            "commands": self.commands.iter().map(|c| with(at(c.node, c.sure), "command", &c.name)).collect::<Vec<_>>(),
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
        println!("Rust review · {n} {} changed{since}", if n == 1 { "declaration" } else { "declarations" });
        let limit = |n: usize| if all { usize::MAX } else { n };
        for &nd in c.nodes.iter().take(limit(12)) {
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
        if self.is_empty() {
            return;
        }
        if n > 0 {
            self.reaches_text(all);
            self.tests_text(all);
            self.builds_text(all);
        }
        if !g.errors.is_empty() {
            println!("\nDid not parse, so not seen: {}", g.errors.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", "));
        }
    }

    fn reaches_text(&self, all: bool) {
        let g = &self.g;
        if self.commands.is_empty() && self.endpoints.is_empty() && self.public.is_empty() && self.saved.is_empty() {
            println!("\nNo command, endpoint, public function or saved file uses the change.");
            return;
        }
        println!("\nWhat it reaches");
        let unsure = |s: Sure| if s == Sure::Inferred { " (inferred)" } else { "" };
        let list = |what: &str, v: Vec<String>, most: usize| {
            if v.is_empty() {
                return;
            }
            let most = if all { usize::MAX } else { most };
            let more = if v.len() > most { format!(", +{} more", v.len() - most) } else { String::new() };
            println!("  {what:<17} {}{more}", v[..v.len().min(most)].join(", "));
        };
        list("commands", self.commands.iter().map(|c| format!("{}{}", c.name, unsure(c.sure))).collect(), 8);
        list("endpoints", self.endpoints.iter().map(|e| format!("{}{}", e.route, unsure(e.sure))).collect(), 8);
        list("public functions", self.public.iter().map(|&n| format!("{}{}", g.full(n), unsure(self.reach.sure[&n]))).collect(), 4);
        for s in self.saved.iter().take(if all { usize::MAX } else { 8 }) {
            let place = |v: &[(u32, u32)]| {
                let more = if v.len() > 2 && !all { format!(" +{}", v.len() - 2) } else { String::new() };
                let shown = v.iter().take(if all { usize::MAX } else { 2 }).map(|&(n, l)| format!("{} ({}:{l})", g.names.decl(n).path, g.names.file(n))).collect::<Vec<_>>().join(", ");
                shown + &more
            };
            println!("  {:<17} {}{}  saved by {}", format!("saves {}", s.what), s.name, unsure(s.sure), place(&s.by));
            let read = match &s.read[..] {
                [] if !s.is_named() => "who reads it is not known: its name is only clear when it runs".to_string(),
                [] if !s.tests.is_empty() => format!("only tests read it: {}", place(&s.tests)),
                [] => "no code found that reads it".to_string(),
                v => format!("read by {}", place(v)),
            };
            println!("  {:<17} {read}", "");
        }
        if self.saved.len() > 8 && !all {
            println!("  +{} more saved (--all lists them)", self.saved.len() - 8);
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
