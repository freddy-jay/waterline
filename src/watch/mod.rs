//! `waterline watch -- COMMAND`: runs any command and lists the work it did for nothing, with the code behind it. The
//! rest of waterline reads the source; this sees what runs. A small script is loaded into every Node process the command
//! starts (`assets/watch`), so tests, a server and a one-off script are watched alike, and no file of the repo changes.

mod compiler;
mod database;
mod redraws;
mod requests;
mod run;
mod stack;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::report::{BUILD, SCHEMA, VERSION};

/// `[watch]` in waterline.toml.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchFile {
    /// Paths that only read, although they are sent as POST: `/rpc/get_*`.
    #[serde(default)]
    reads: Vec<String>,
}

impl WatchFile {
    fn reads(&self) -> Result<GlobSet> {
        let mut set = GlobSetBuilder::new();
        for r in &self.reads {
            set.add(Glob::new(r).with_context(|| format!("watch.reads: {r}"))?);
        }
        Ok(set.build()?)
    }
}

/// One line a watched process wrote.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Event {
    Request(requests::Request),
    Commit(redraws::Commit),
    Note { note: Note },
    /// The first line of each process: where it ran.
    Start { cwd: PathBuf },
}

/// What to know about the run before reading the lists.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Note {
    /// React ran in its build for release.
    Release,
    /// A page's script has no source map.
    NoMap,
    /// It names one that is not there.
    LostMap,
    /// React ran in its development build with Strict Mode on.
    StrictMode,
    /// React Compiler builds the app, but did not build what ran.
    NotCompiled,
    /// No file of the repo was in any stack.
    NoCode,
}

impl Note {
    fn text(self) -> &'static str {
        match self {
            Note::LostMap => "A page's script names a source map that can't be read, so the code behind it is not known: its address is that of a server that does not run, and none is beside the script. Write the map too (`--source-maps` in Expo).",
            Note::NotCompiled => "These redraws are not those of the shipped app: React Compiler builds it, and did not build what ran here.",
            Note::NoCode => "No file of the repository was in what ran, so nothing here has a file and a line. Name the app's repository: waterline watch --repo DIR -- COMMAND",
            Note::Release => "React ran in its build for release: only its development build has the names and files of components.",
            Note::NoMap => "A page's script has no source map, so the code behind its requests is not known. Build it with source maps.",
            Note::StrictMode => "React's Strict Mode was on. In development it runs the effects of each new component twice, which the shipped app does not: a read sent twice can come from that alone.",
        }
    }
}

/// One thing that ran by itself: the events of two of them are never compared.
struct Process {
    events: Vec<Event>,
}

/// `named`: the user said which repo it is.
pub fn watch(root: &Path, named: bool, config: Option<&Path>, command: &[String], as_json: bool, all: bool) -> Result<ExitCode> {
    let mut reads = crate::config::watch(root, config)?.reads()?;
    let ran = run::run(root, command, as_json)?;
    let mut has_code = names_code(root, &ran.processes);
    // Started outside the app's repo, perhaps in a directory above it: then the repo is the one its processes ran in.
    let other = if named || (has_code && root.join(".git").exists()) { None } else { ran_in(&ran.processes) };
    if let Some(other) = &other {
        has_code = true;
        reads = crate::config::watch(other, config)?.reads()?;
    }
    let root = other.as_deref().unwrap_or(root);
    let database = if requests::asks_database(&ran.processes) { database::Database::read(root, config) } else { None };
    let requests = requests::find(root, &ran.processes, &reads, database);
    let events = ran.processes.iter().flat_map(|p| &p.events);
    let mut notes: BTreeSet<Note> = events.filter_map(|e| if let Event::Note { note } = e { Some(*note) } else { None }).collect();
    let redraws = redraws::find(root, &ran.processes);
    if redraws.not_the_app() {
        notes.insert(Note::NotCompiled);
    }
    // Without a map or in a release build, that is why.
    let told = [Note::Release, Note::NoMap, Note::LostMap].iter().any(|n| notes.contains(n));
    if !has_code && !told && requests.total + redraws.drew > 0 {
        notes.insert(Note::NoCode);
    }
    if as_json {
        println!("{}", serde_json::to_string_pretty(&json!({
            "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
            "command": command, "exit": ran.code, "ms": ran.ms, "processes": ran.processes.len(),
            "requests": requests.json(), "redraws": redraws.json(), "notes": notes,
        }))?);
    } else {
        println!("\nWatched for {:.1} s: {}, {}", ran.ms as f64 / 1000.0, count(requests.total, "request"), count(redraws.drew, "component redraw"));
        requests.text(all);
        redraws.text(all);
        for n in &notes {
            println!("\n{}", n.text());
        }
    }
    Ok(ExitCode::from(ran.code))
}

impl Process {
    fn stacks(&self) -> impl Iterator<Item = &[String]> {
        self.events.iter().flat_map(|e| match e {
            Event::Request(r) => vec![r.stack()],
            Event::Commit(c) => c.stacks(),
            Event::Note { .. } | Event::Start { .. } => vec![],
        })
    }
}

/// Whether a file of this repo is in any stack.
fn names_code(root: &Path, processes: &[Process]) -> bool {
    processes.iter().flat_map(Process::stacks).any(|s| stack::is_in(root, s))
}

/// The repo that a process ran in and whose code is in the stacks.
fn ran_in(processes: &[Process]) -> Option<PathBuf> {
    let starts = processes.iter().flat_map(|p| &p.events).filter_map(|e| if let Event::Start { cwd } = e { Some(cwd) } else { None });
    let cwds: BTreeSet<&PathBuf> = starts.collect();
    let repos: BTreeSet<PathBuf> = cwds.into_iter().filter_map(|d| PathBuf::from(crate::diff::git(d, &["rev-parse", "--show-toplevel"]).ok()?).canonicalize().ok()).collect();
    repos.into_iter().find(|r| names_code(r, processes))
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
