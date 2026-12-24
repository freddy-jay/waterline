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
    let skipped = if changes.nodes.is_empty() { Vec::new() } else { Usual::new(&g, &changes.nodes).skipped(&g, &reach) };
    let (commands, endpoints, public, saved) = if changes.nodes.is_empty() {
        Default::default()
    } else {
        (entries::commands(&g, &changes.nodes, &reach), entries::endpoints(&g, &reach), entries::public(&g, &reach), data::saved(&g, &changes.nodes, &reach))
    };
    Ok(Some(Review { g, changes, reach, skipped, commands, endpoints, public, saved, base }))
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
        let stored = |what: &str| self.saved.iter().filter(|s| s.what == what).map(|s| json!({ what: s.name, "sure": s.sure.word(), "saved_by": places(&s.by), "read_by": places(&s.read) })).collect::<Vec<_>>();
        json!({
            "commands": self.commands.iter().map(|c| with(at(c.node, c.sure), "command", &c.name)).collect::<Vec<_>>(),
            "endpoints": self.endpoints.iter().map(|e| with(at(e.node, e.sure), "endpoint", &e.route)).collect::<Vec<_>>(),
            "public": self.public.iter().map(|&n| with(at(n, self.reach.sure[&n]), "name", &g.full(n))).collect::<Vec<_>>(),
            "files": stored("file"),
            "tables": stored("table"),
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
                [] => "no code found that reads it".to_string(),
                v => format!("read by {}", place(v)),
            };
            println!("  {:<17} {read}", "");
        }
        if self.saved.len() > 8 && !all {
            println!("  +{} more saved (--all lists them)", self.saved.len() - 8);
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
