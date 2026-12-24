//! Runs the project's own React Compiler over files, in a few Node processes at once, and reads its answers.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::json;

const SCRIPT: &str = include_str!("../../assets/compiler/ask.cjs");
/// Starting Node and loading Babel costs as much as compiling about this many files.
const WORTH_A_PROCESS: usize = 16;
/// Each holds the whole compiler in memory.
const PROCESSES: usize = 8;

/// Why the compiler left a function out.
#[derive(Deserialize, Debug, Clone)]
pub struct Why {
    pub line: Option<u32>,
    pub reason: String,
    /// The compiler's own name for the kind of reason.
    pub rule: Option<String>,
}

/// A component or hook that the compiler did not compile.
#[derive(Deserialize, Debug, Clone)]
pub struct Skipped {
    /// Where the function starts.
    pub line: u32,
    /// None for a function without one, such as a default export.
    pub name: Option<String>,
    /// `use no memo`: somebody chose it.
    pub told: bool,
    pub why: Vec<Why>,
}

/// The names in a file at an earlier commit.
#[derive(Deserialize, Default)]
pub struct Before {
    pub compiled: Vec<String>,
    pub skipped: Vec<String>,
}

/// A file below the root, with its text at an earlier commit when that is to be compared.
pub struct Asked {
    pub file: String,
    pub before: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct Answer {
    pub compiled: usize,
    pub skipped: Vec<Skipped>,
    /// Only when asked for, and when something is skipped now.
    pub before: Option<Before>,
    /// Babel could not read the file.
    pub error: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Line {
    Missing { missing: String },
    File { file: String, #[serde(flatten)] answer: Answer },
    Version { version: Option<String> },
}

#[derive(Default)]
pub struct Answers {
    pub version: Option<String>,
    /// By file. One that has no component and no hook is not here.
    pub files: BTreeMap<String, Answer>,
}

/// Asks about files below `root`. `from` is the directory whose packages count.
pub fn ask(root: &Path, from: &Path, files: &[Asked]) -> Result<Answers> {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let n = files.len().div_ceil(WORTH_A_PROCESS).clamp(1, cores.min(PROCESSES));
    // Every n-th file each: large ones are often neighbours.
    let parts: Vec<Vec<&Asked>> = (0..n).map(|i| files.iter().skip(i).step_by(n).collect()).collect();
    let mut all = Answers::default();
    for part in parts.par_iter().filter(|p| !p.is_empty()).map(|p| one(root, from, p)).collect::<Vec<_>>() {
        let part = part?;
        all.version = all.version.or(part.version);
        all.files.extend(part.files);
    }
    Ok(all)
}

fn one(root: &Path, from: &Path, files: &[&Asked]) -> Result<Answers> {
    let asked = json!({ "from": from, "files": files.iter().map(|f| json!({ "file": root.join(&f.file), "before": f.before })).collect::<Vec<_>>() });
    let mut child = Command::new("node")
        .args(["-e", SCRIPT])
        .current_dir(from)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot start node, which runs the project's React Compiler")?;
    // Dropped after this line, so the script sees the end. It reads all of it before it writes.
    child.stdin.take().unwrap().write_all(asked.to_string().as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("the project's React Compiler stopped: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut all = Answers::default();
    // A config of the project can print too.
    for line in String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.starts_with('{')) {
        match serde_json::from_str(line) {
            Ok(Line::Missing { missing }) => bail!("{missing} is not installed for {}: this runs the project's own React Compiler", from.display()),
            Ok(Line::Version { version }) => all.version = version,
            Ok(Line::File { file, answer }) => {
                let file = Path::new(&file).strip_prefix(root).map_or(file.clone(), |f| f.to_string_lossy().into_owned());
                all.files.insert(file, answer);
            }
            Err(_) => {}
        }
    }
    Ok(all)
}
