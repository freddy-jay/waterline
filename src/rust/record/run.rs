//! Builds a marked copy of the last commit, runs each of its tests alone and keeps what each one ran.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashMap as HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::guard::Alive;
use super::mark::{self, LOST, Marked, TEST};
use super::{FORMAT, Record, key, short};
use crate::diff::git;
use crate::report::{BUILD, SCHEMA, VERSION};

pub struct Asked<'a> {
    pub jobs: Option<usize>,
    /// Seconds before a test is stopped.
    pub limit: u64,
    /// More arguments for `cargo test`.
    pub cargo: &'a [String],
    pub json: bool,
}

/// What became of a test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum End {
    Passed,
    Failed,
    Slow,
    Ignored,
}

#[derive(Serialize, Deserialize)]
struct Ran {
    name: String,
    end: End,
    /// The file its functions wrote to.
    hits: String,
}

/// The copy, removed at the end.
struct Copy(PathBuf);

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn run(root: &Path, asked: &Asked) -> Result<()> {
    let t0 = Instant::now();
    let commit = git(root, &["rev-parse", "--verify", "HEAD"]).context("waterline record needs a commit to run")?;
    let (top, within) = (git(root, &["rev-parse", "--show-toplevel"])?, git(root, &["rev-parse", "--show-prefix"])?);
    let (keep, name) = super::place(root)?;
    if !git(root, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        eprintln!("waterline: recording the last commit ({}), without the changes that are not committed.", short(&commit));
    }
    // Always the same place, so that cargo builds again only what changed.
    let base = std::env::temp_dir().canonicalize()?.join(format!("waterline-record-{:016x}", fixed(&top)));
    let lock = std::fs::File::create(base.with_extension("lock"))?;
    if lock.try_lock().is_err() {
        bail!("another `waterline record` is running for this repo");
    }
    let copy = Copy(base);
    if copy.0.exists() {
        std::fs::remove_dir_all(&copy.0)?;
    }
    let (code, hits, done) = (copy.0.join("code"), copy.0.join("hits"), copy.0.join("done"));
    std::fs::create_dir_all(&hits)?;
    std::fs::create_dir_all(&done)?;
    // A clone, not a worktree: a test that runs git changes nothing in the repo. No hook of the user runs.
    let to = code.to_string_lossy();
    git(Path::new(&top), &["-c", "core.hooksPath=/dev/null", "clone", "--quiet", "--shared", "--no-checkout", ".", &to])?;
    git(&code, &["-c", "core.hooksPath=/dev/null", "-c", "advice.detachedHead=false", "checkout", "--quiet", "--detach", &commit])?;
    let code = code.join(&within);
    let mut marked = mark::mark(&code, &hits)?;
    let places: BTreeSet<String> = marked.ws.packages.iter().map(|p| p.workspace.clone()).collect();
    let (mut tests, mut failed) = (Vec::new(), Vec::new());
    for at in &places {
        match workspace(root, &code, at, &mut marked, asked, &done) {
            Ok(v) => tests.extend(v),
            Err(e) if places.len() > 1 => {
                eprintln!("waterline: {} is not in the record. {e:#}", if at.is_empty() { "the root workspace" } else { at });
                failed.push(e);
            }
            Err(e) => return Err(e),
        }
    }
    let ran = |f: &str| std::fs::read(hits.join(f)).map(|b| b.as_chunks().0.iter().map(|c| u32::from_le_bytes(*c)).filter(|&n| (n as usize) < marked.functions.len()).collect::<BTreeSet<_>>()).unwrap_or_default();
    let mut rec = Record { format: FORMAT, commit, cargo: asked.cargo.to_vec(), functions: marked.functions.clone(), lost: ran(LOST).into_iter().collect(), tests: BTreeMap::new() };
    let mut ends: BTreeMap<&str, Vec<&str>> = ["failed", "slow", "ignored", "unseen"].map(|k| (k, Vec::new())).into();
    for (key, t) in &tests {
        let v = ran(&t.hits);
        let left = match t.end {
            // A test always runs its own function: with no mark at all, the marks did not work for it.
            End::Passed if v.is_empty() => "unseen",
            End::Passed => {
                rec.tests.insert(key.clone(), v.into_iter().collect());
                continue;
            }
            End::Failed => "failed",
            End::Slow => "slow",
            End::Ignored => "ignored",
        };
        ends.get_mut(left).unwrap().push(key);
    }
    if rec.tests.is_empty() {
        bail!("no test was recorded: {} ran", tests.len());
    }
    // A function that does not build with its mark has none.
    let unmarked: Vec<String> = marked.without.iter().map(|&i| std::mem::take(&mut rec.functions[i])).collect();
    std::fs::create_dir_all(&keep)?;
    crate::cache::put(&keep, &name, &rec)?;
    let functions = rec.functions.iter().filter(|f| !f.is_empty()).count();
    if asked.json {
        println!("{}", serde_json::to_string_pretty(&json!({
            "schema": SCHEMA, "waterline": VERSION, "build": BUILD, "commit": rec.commit,
            "total": tests.len(), "recorded": rec.tests.len(), "failed": ends["failed"], "slow": ends["slow"], "ignored": ends["ignored"], "unseen": ends["unseen"],
            "functions": functions, "unmarked": unmarked, "file": keep.join(&name), "ms": t0.elapsed().as_millis() as u64,
        }))?);
        return Ok(());
    }
    println!("Recorded {} of {} tests and {functions} functions at {} in {} s.", rec.tests.len(), tests.len(), short(&rec.commit), t0.elapsed().as_secs());
    let shown = |k: &str| ends[k].iter().take(5).map(|t| t.rsplit('|').next().unwrap_or_default()).collect::<Vec<_>>().join(", ") + if ends[k].len() > 5 { ", ..." } else { "" };
    for (k, what) in [("failed", "did not pass in the copy"), ("slow", "took too long (--limit)"), ("ignored", "marked #[ignore]"), ("unseen", "ran no marked function")] {
        if !ends[k].is_empty() {
            println!("  {} {what}: {}", ends[k].len(), shown(k));
        }
    }
    if !ends["slow"].is_empty() && !asked.cargo.iter().any(|a| a == "-r" || a.starts_with("--release") || a.starts_with("--profile")) {
        println!("  Tests are built without optimisation. If that is what makes them slow, run `waterline record {}`.", [&["--".to_string(), "--release".to_string()], asked.cargo].concat().join(" "));
    }
    if !unmarked.is_empty() {
        println!("  {} functions do not build with a mark: {}", unmarked.len(), unmarked.iter().take(5).cloned().collect::<Vec<_>>().join(", ") + if unmarked.len() > 5 { ", ..." } else { "" });
    }
    if tests.len() > rec.tests.len() || !unmarked.is_empty() {
        println!("  For these, --review goes on reading the source.");
    }
    println!("`waterline --review` now lists the tests that ran the change. Run `waterline record` again now and then: it goes by the source for what has changed since.");
    Ok(())
}

/// The same for a path in every version of waterline.
fn fixed(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// Builds and runs the tests of one workspace.
fn workspace(root: &Path, code: &Path, at: &str, marked: &mut Marked, asked: &Asked, done: &Path) -> Result<Vec<(String, Ran)>> {
    let dir = code.join(at);
    let meta = Command::new("cargo").args(["metadata", "--no-deps", "--format-version", "1"]).current_dir(root.join(at)).stderr(Stdio::inherit()).output().context("running cargo")?;
    let meta: Value = serde_json::from_slice(&meta.stdout).context("cargo metadata gave no answer")?;
    let target = Path::new(meta["target_directory"].as_str().unwrap_or("target")).join("waterline");
    let alive = Alive::new()?;
    let cargo = || -> Result<Command> {
        let mut c = alive.cargo()?;
        c.arg("test").current_dir(&dir).env("CARGO_TARGET_DIR", &target);
        // Nobody debugs these programs, and what debuggers read is most of their size.
        c.envs([("CARGO_PROFILE_DEV_DEBUG", "false"), ("CARGO_PROFILE_TEST_DEBUG", "false")]);
        // `--tests` leaves out the tests in doc comments, which are programs of their own.
        c.arg("--tests").args(asked.cargo);
        if !asked.cargo.iter().any(|a| a.starts_with("-p") || a.starts_with("--package")) {
            c.arg("--workspace");
        }
        Ok(c)
    };
    eprintln!("waterline: building a marked copy of the tests in {}", target.display());
    let programs = loop {
        let out = cargo()?.args(["--no-run", "--no-fail-fast", "--quiet", "--message-format=json"]).stderr(Stdio::piped()).output().context("running cargo")?;
        let messages: Vec<Value> = out.stdout.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice(l).ok()).collect();
        if out.status.success() {
            break programs(code, &messages);
        }
        // A macro that reads the function it is given may not take one more statement: try without.
        let errors: Vec<&Value> = messages.iter().map(|m| &m["message"]).filter(|m| m["level"] == "error").collect();
        let mut fewer = false;
        for (f, line) in errors.iter().flat_map(|m| m["spans"].as_array().into_iter().flatten()).filter_map(|s| Some((s["file_name"].as_str()?, s["line_start"].as_u64()?))) {
            let file = dir.join(f);
            if let Ok(f) = file.strip_prefix(code) {
                fewer |= marked.unmark(&f.to_string_lossy().replace('\\', "/"), line as usize)?;
            }
        }
        if !fewer {
            let said: String = errors.iter().filter_map(|m| m["rendered"].as_str()).take(3).collect();
            bail!("The tests do not build:\n{said}{}", if said.is_empty() { String::from_utf8_lossy(&out.stderr).into_owned() } else { String::new() });
        }
    };
    eprintln!("waterline: running each test alone, in {} test programs", programs.len());
    let host = Command::new("rustc").arg("-vV").current_dir(&dir).output().context("running rustc")?;
    let host = String::from_utf8_lossy(&host.stdout).lines().find_map(|l| l.strip_prefix("host: ").map(String::from)).ok_or_else(|| anyhow!("rustc does not say its host"))?;
    // Cargo starts each test program through this one, with the directory and the variables a test counts on.
    let me = std::env::current_exe()?;
    let jobs = asked.jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let runner = [me.to_string_lossy().into_owned(), "record-one".into(), done.to_string_lossy().into_owned(), jobs.to_string(), asked.limit.to_string()];
    let status = cargo()?.args(["--quiet", "--no-fail-fast", "--config", &format!("target.{host}.runner={}", serde_json::to_string(&runner)?)]).stdout(Stdio::null()).status()?;
    if !status.success() {
        bail!("cargo test stopped early");
    }
    let mut out = Vec::new();
    for (exe, (package, target)) in programs {
        let Ok(text) = std::fs::read(done.join(&exe)) else { continue };
        out.extend(serde_json::from_slice::<Vec<Ran>>(&text)?.into_iter().map(|t| (key(&package, &target, &t.name), t)));
    }
    Ok(out)
}

/// By file name of each test program: the directory of its package and the part of the command that picks it.
fn programs(code: &Path, messages: &[Value]) -> HashMap<String, (String, String)> {
    messages.iter().filter(|m| m["reason"] == "compiler-artifact" && m["profile"]["test"] == true).filter_map(|m| {
        let exe = Path::new(m["executable"].as_str()?).file_name()?.to_string_lossy().into_owned();
        let package = Path::new(m["manifest_path"].as_str()?).parent()?.strip_prefix(code).ok()?.to_string_lossy().replace('\\', "/");
        let name = m["target"]["name"].as_str()?;
        let target = match m["target"]["kind"][0].as_str()? {
            k @ ("bin" | "test" | "example" | "bench") => format!("--{k} {name}"),
            _ => "--lib".to_string(),
        };
        Some((exe, (package, target)))
    }).collect()
}

/// Runs every test of one program, each in a process of its own. Cargo calls it for `run`.
pub fn one_binary(done: &Path, jobs: usize, limit: u64, exe: &Path) -> Result<()> {
    let list = |more: &[&str]| -> Result<Vec<String>> {
        let out = Command::new(exe).args(["--list", "--format", "terse"]).args(more).stdin(Stdio::null()).stderr(Stdio::null()).output()?;
        Ok(String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.strip_suffix(": test").map(String::from)).collect())
    };
    let names = list(&[])?;
    let ignored: BTreeSet<String> = if names.is_empty() { BTreeSet::new() } else { list(&["--ignored"])?.into_iter().collect() };
    let file = exe.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let hits = done.with_file_name("hits");
    let start = |i: usize| {
        let to = format!("{file}-{i}");
        let _ = std::fs::remove_file(hits.join(&to));
        let end = alone(exe, &names[i], &to, limit);
        Ran { name: names[i].clone(), end, hits: to }
    };
    let next = AtomicUsize::new(0);
    let all: Mutex<Vec<(usize, Ran)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..jobs.clamp(1, names.len().max(1)) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(name) = names.get(i) else { break };
                    let r = if ignored.contains(name) { Ran { name: name.clone(), end: End::Ignored, hits: String::new() } } else { start(i) };
                    all.lock().unwrap().push((i, r));
                }
            });
        }
    });
    let mut all = all.into_inner().unwrap();
    all.sort_by_key(|(i, _)| *i);
    // Tests that wait for each other inside one process can meet here: once more, one at a time.
    for (i, r) in all.iter_mut().filter(|(_, r)| r.end == End::Failed) {
        *r = start(*i);
    }
    let all: Vec<Ran> = all.into_iter().map(|(_, r)| r).collect();
    std::fs::write(done.join(&file), serde_json::to_vec(&all)?)?;
    Ok(())
}

fn alone(exe: &Path, name: &str, hits: &str, limit: u64) -> End {
    let child = Command::new(exe).args(["--exact", name]).env(TEST, hits).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return End::Failed };
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return if s.success() { End::Passed } else { End::Failed },
            Ok(None) if t0.elapsed() < Duration::from_secs(limit) => std::thread::sleep(Duration::from_millis(3)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return End::Slow;
            }
            Err(_) => return End::Failed,
        }
    }
}
