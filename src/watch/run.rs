//! Starts the command with the script loaded into its Node processes, and reads back what they wrote.

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde_json::json;

use super::{Event, Process};

const SCRIPTS: [(&str, &str); 7] = [
    ("node.cjs", include_str!("../../assets/watch/node.cjs")),
    ("requests.cjs", include_str!("../../assets/watch/requests.cjs")),
    ("http.cjs", include_str!("../../assets/watch/http.cjs")),
    ("pages.cjs", include_str!("../../assets/watch/pages.cjs")),
    ("redraws.cjs", include_str!("../../assets/watch/redraws.cjs")),
    ("taps.cjs", include_str!("../../assets/watch/taps.cjs")),
    ("xhr.cjs", include_str!("../../assets/watch/xhr.cjs")),
];

const SIGINT: i32 = 2;
const SIG_IGN: usize = 1;

unsafe extern "C" {
    fn signal(signal: i32, handler: usize) -> usize;
}

pub struct Ran {
    pub code: u8,
    pub ms: u128,
    pub processes: Vec<Process>,
}

/// The scripts and what they write, removed at the end.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `named`: the user said that `root` is the repo, so its files come before those where the command runs.
pub fn run(root: &Path, named: bool, command: &[String], quiet: bool) -> Result<Ran> {
    let [program, args @ ..] = command else { bail!("name a command to watch: waterline watch -- npm test") };
    let dir = Dir(std::env::temp_dir().canonicalize()?.join(format!("waterline-watch-{}", std::process::id())));
    std::fs::create_dir(&dir.0).with_context(|| format!("cannot make {}", dir.0.display()))?;
    for (name, text) in SCRIPTS {
        std::fs::write(dir.0.join(name), text)?;
    }
    std::fs::write(dir.0.join("places.json"), json!({ "root": root, "named": named, "packages": packages(root) }).to_string())?;
    // Node reads quotes and backslashes in this variable.
    let script = dir.0.join("node.cjs").to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    let options = std::env::var("NODE_OPTIONS").unwrap_or_default();
    let mut cmd = Command::new(program);
    cmd.args(args).env("NODE_OPTIONS", format!("{options} --require \"{script}\"").trim_start());
    if quiet {
        // stdout is for the JSON.
        cmd.stdout(Stdio::from(std::io::stderr()));
    }
    let t0 = Instant::now();
    let mut child = cmd.spawn().with_context(|| format!("cannot run {program}"))?;
    // Ctrl-C stops the command, as a server is stopped, and not the report. The command started before this, so it does
    // not ignore the key too.
    unsafe { signal(SIGINT, SIG_IGN) };
    let status = child.wait()?;
    let ms = t0.elapsed().as_millis();
    // As a shell says it: 128 and the signal.
    let code = status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8;
    let mut processes = Vec::new();
    for entry in std::fs::read_dir(&dir.0)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "jsonl") {
            // The last line of a process that was stopped can be cut.
            let events: Vec<Event> = std::fs::read_to_string(&path)?.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
            processes.push((path, Process { events }));
        }
    }
    processes.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(Ran { code, ms, processes: processes.into_iter().map(|p| p.1).collect() })
}

/// The directories with a package.json: a bundler names files from there.
fn packages(root: &Path) -> Vec<PathBuf> {
    let files = crate::diff::git(root, &["-c", "core.quotePath=false", "ls-files", "--", ":(glob)**/package.json"]).unwrap_or_default();
    files.lines().filter(|f| !f.contains("node_modules/")).filter_map(|f| Some(root.join(f).parent()?.to_path_buf())).collect()
}
