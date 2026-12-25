//! `waterline compiler`: the components and hooks that React Compiler leaves out, why, and how many screens use each. The
//! compiler is the project's own, with its version and its rules: it is JavaScript, so Node runs it (`ask`).

mod ask;
pub mod config;
pub mod review;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::compare::plural;
use crate::config::Config;
use crate::report::{BUILD, SCHEMA, VERSION};
use crate::graph::Built;
use crate::{graph, routes};
use ask::{Asked, Skipped, Why};
use rustc_hash::FxHashSet as HashSet;
use waterline_core::{Engine, Graph};

/// Without --all.
const SHOWN: usize = 20;

struct Row {
    file: String,
    name: Option<String>,
    skipped: Skipped,
    screens: u32,
}

/// `screen`: only what this screen is built from, by its URL.
pub fn run(root: &Path, explicit: Option<&Path>, screen: Option<&str>, as_json: bool, all: bool) -> Result<()> {
    let t0 = Instant::now();
    let cfg = Config::load(root, explicit)?;
    let files: Vec<Asked> = graph::source_files(&cfg)?.into_iter().map(|file| Asked { file, before: None }).collect();
    let from = packages(&cfg);
    let adapter = routes::adapter(&cfg)?;
    // The compiler takes most of the time: for one screen it is asked about the files of that screen, once these are known.
    let (answers, built) = match screen {
        None => rayon::join(|| ask::ask(root, &from, &files).map(Some), || graph::build_app(&cfg, adapter.as_ref())),
        Some(_) => (Ok(None), graph::build_app(&cfg, adapter.as_ref())),
    };
    let (answers, built) = (answers?, built?);
    let g = &built.graph;
    let engine = Engine::new(g);
    let within = screen.map(|url| part_of(g, &engine, url)).transpose()?;
    let answers = match (answers, &within) {
        (Some(a), _) => a,
        (None, within) => {
            let used: HashSet<&str> = within.iter().flatten().map(|&n| g.files[g.node_file[n as usize] as usize].as_str()).collect();
            ask::ask(root, &from, &files.into_iter().filter(|f| used.contains(f.file.as_str())).collect::<Vec<_>>())?
        }
    };
    let users = Users::new(&built, &engine);

    let (mut rows, mut unread, mut compiled) = (Vec::new(), Vec::new(), 0);
    for (file, a) in answers.files {
        compiled += a.compiled;
        if let Some(e) = a.error {
            unread.push((file.clone(), e));
        }
        for skipped in a.skipped {
            let row = users.row(&file, skipped);
            // One the graph does not know is kept: its file is one of the screen's.
            if within.as_ref().zip(users.node(&row)).is_none_or(|(w, n)| w.contains(&(n as u32))) {
                rows.push(row);
            }
        }
    }
    // Of one screen, its own parts say more than those that every screen has.
    let by_use = |a: &Row, b: &Row| if within.is_some() { a.screens.cmp(&b.screens) } else { b.screens.cmp(&a.screens) };
    rows.sort_by(|a, b| a.skipped.told.cmp(&b.skipped.told).then_with(|| by_use(a, b)).then_with(|| (&a.file, a.skipped.line).cmp(&(&b.file, b.skipped.line))));
    let used_in = config::used_in(root);
    let ms = t0.elapsed().as_millis();
    if as_json {
        println!("{}", serde_json::to_string_pretty(&json!({
            "schema": SCHEMA, "waterline": VERSION, "build": BUILD, "ms": ms,
            "compiler": answers.version, "used_in": used_in, "screens": g.screens.len(), "compiled": compiled,
            "skipped": rows.iter().map(Row::json).collect::<Vec<_>>(),
            "unread": unread.iter().map(|(f, e)| json!({ "file": f, "error": e })).collect::<Vec<_>>(),
        }))?);
        return Ok(());
    }
    let told = rows.iter().filter(|r| r.skipped.told).count();
    let version = answers.version.map(|v| format!(" {v}")).unwrap_or_default();
    println!("React Compiler{version} · {} compiled · {} skipped · {told} turned off in the code · {:.1} s", plural(compiled, "function"), rows.len() - told, ms as f64 / 1000.0);
    if used_in.is_none() {
        println!("\nNo config file of this project names React Compiler, so the shipped app may not be compiled at all.");
    }
    if !rows.is_empty() {
        println!("\nNot compiled, with how many of the {} use it", plural(g.screens.len(), "screen"));
    }
    let shown = if all { usize::MAX } else { SHOWN };
    rows.iter().take(shown).for_each(Row::text);
    if rows.len() > shown {
        let one = if within.is_none() { ", or --screen URL for those of one screen" } else { "" };
        println!("\n  {} more: --all{one}", rows.len() - shown);
    }
    for (f, e) in unread.iter().take(shown) {
        println!("\nNot read: {f}: {e}");
    }
    Ok(())
}

/// The declarations the screens at this URL are built from.
fn part_of(g: &Graph, engine: &Engine, url: &str) -> Result<HashSet<u32>> {
    let at: Vec<usize> = (0..g.screens.len()).filter(|&i| g.screens[i].url == url || g.screens[i].id == url).collect();
    if at.is_empty() {
        bail!("no screen {url}: see `waterline --doctor` for the screens found");
    }
    Ok(at.into_iter().flat_map(|i| engine.built_nodes(i as u32)).collect())
}

/// How many screens use each declaration.
struct Users<'a> {
    built: &'a Built,
    counts: Vec<u32>,
    nodes: rustc_hash::FxHashMap<(&'a str, &'a str), usize>,
}

impl<'a> Users<'a> {
    fn new(built: &'a Built, engine: &Engine) -> Self {
        let g = &built.graph;
        let nodes = g.node_file.iter().zip(&g.node_name).enumerate().map(|(i, (f, name))| ((g.files[*f as usize].as_str(), name.as_str()), i)).collect();
        Users { built, counts: engine.node_counts(), nodes }
    }

    fn row(&self, file: &str, skipped: Skipped) -> Row {
        // The declaration around it: that of the graph, which also names a default export.
        let around = self.built.ranges.get(file).and_then(|r| r.iter().filter(|(_, from, to)| (*from..=*to).contains(&skipped.line)).min_by_key(|(_, from, to)| to - from));
        let name = around.map(|r| r.0.clone()).or_else(|| skipped.name.clone());
        let mut row = Row { file: file.to_string(), name, skipped, screens: 0 };
        row.screens = self.node(&row).map_or(0, |i| self.counts[i]);
        row
    }

    fn node(&self, row: &Row) -> Option<usize> {
        self.nodes.get(&(row.file.as_str(), row.name.as_deref()?)).copied()
    }
}

/// The directory of the app's package.json: the nearest above its first source directory.
fn packages(cfg: &Config) -> PathBuf {
    let first = cfg.root.join(cfg.sources.first().map_or(".", String::as_str));
    let first = first.canonicalize().unwrap_or(first);
    first.ancestors().take_while(|d| d.starts_with(&cfg.root)).find(|d| d.join("package.json").is_file()).unwrap_or(&cfg.root).to_path_buf()
}

impl Row {
    fn json(&self) -> Value {
        let s = &self.skipped;
        json!({
            "name": self.name, "file": self.file, "line": s.line, "screens": self.screens, "turned_off": s.told,
            "why": s.why.iter().map(|w| json!({ "line": w.line, "reason": w.reason, "rule": w.rule })).collect::<Vec<_>>(),
        })
    }

    fn text(&self) {
        let screens = match self.screens {
            0 => "no screen".to_string(),
            n => plural(n as usize, "screen"),
        };
        println!("  {}  {}:{}  {screens}", self.name.as_deref().unwrap_or("(unnamed)"), self.file, self.skipped.line);
        for w in &self.skipped.why {
            println!("      {}{}", w.line.map(|l| format!("line {l}: ")).unwrap_or_default(), plain(w));
        }
    }
}

/// `(BuildHIR::lowerExpression) Handle Import expressions` without the compiler's own function, nor the link after it.
fn plain(w: &Why) -> String {
    let text = w.reason.strip_prefix('(').and_then(|r| r.split_once(") ")).filter(|(at, _)| at.contains("::")).map_or(w.reason.as_str(), |(_, r)| r);
    let text = text.split(" See https://").next().unwrap_or(text);
    if w.rule.as_deref() == Some("Todo") { format!("not supported yet: {text}") } else { text.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_are_plain() {
        let why = |reason: &str, rule: &str| plain(&Why { line: None, reason: reason.into(), rule: Some(rule.into()) });
        assert_eq!(why("(BuildHIR::lowerExpression) Handle Import expressions", "Todo"), "not supported yet: Handle Import expressions");
        assert_eq!(why("Hooks must be called. See https://react.dev/x", "Hooks"), "Hooks must be called.");
        assert_eq!(why("(or) keep this", "Hooks"), "(or) keep this");
    }
}
