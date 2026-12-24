//! `waterline watch -- COMMAND`: runs any command and lists the work it did for nothing, with the code behind it. The
//! rest of waterline reads the source; this sees what runs. A small script is loaded into every Node process the command
//! starts (`assets/watch`), so tests, a server and a one-off script are watched alike, and no file of the repo changes.

mod redraws;
mod requests;
mod run;
mod stack;

use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Deserialize;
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
}

/// One thing that ran by itself: the events of two of them are never compared.
struct Process {
    events: Vec<Event>,
}

pub fn watch(root: &Path, config: Option<&Path>, command: &[String], as_json: bool, all: bool) -> Result<ExitCode> {
    let reads = crate::config::watch(root, config)?.reads()?;
    let ran = run::run(command, as_json)?;
    let requests = requests::find(root, &ran.processes, &reads);
    let redraws = redraws::find(root, &ran.processes);
    if as_json {
        println!("{}", serde_json::to_string_pretty(&json!({
            "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
            "command": command, "exit": ran.code, "ms": ran.ms, "processes": ran.processes.len(),
            "requests": requests.json(), "redraws": redraws.json(),
        }))?);
    } else {
        println!("\nWatched for {:.1} s: {}, {}", ran.ms as f64 / 1000.0, count(requests.total, "request"), count(redraws.drew, "component redraw"));
        requests.text(all);
        redraws.text(all);
    }
    Ok(ExitCode::from(ran.code))
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
