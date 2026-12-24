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
use std::path::Path;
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
}

/// What to know about the run before reading the lists.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Note {
    /// React ran in its build for release.
    Release,
    /// A page's script has no source map.
    NoMap,
    /// React ran in its development build with Strict Mode on.
    StrictMode,
}

impl Note {
    fn text(self) -> &'static str {
        match self {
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

pub fn watch(root: &Path, config: Option<&Path>, command: &[String], as_json: bool, all: bool) -> Result<ExitCode> {
    let reads = crate::config::watch(root, config)?.reads()?;
    let ran = run::run(command, as_json)?;
    let database = if requests::asks_database(&ran.processes) { database::Database::read(root, config) } else { None };
    let requests = requests::find(root, &ran.processes, &reads, database);
    let events = ran.processes.iter().flat_map(|p| &p.events);
    let notes: BTreeSet<Note> = events.filter_map(|e| if let Event::Note { note } = e { Some(*note) } else { None }).collect();
    let redraws = redraws::find(root, &ran.processes);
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

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
