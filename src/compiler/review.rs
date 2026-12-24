//! For `--review`, with `review = true` in `[compiler]`: the components of the changed files that React Compiler skips and
//! did not skip before. It takes Node about a second, so it runs beside the rest and only where it is asked for.

use std::collections::BTreeMap;
use std::path::Path;
use std::thread::JoinHandle;

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};

use super::ask::{self, Answers, Asked};
use super::{Row, Users, packages};
use crate::compare::plural;
use crate::config::{Config, is_test_file};
use crate::diff;
use crate::report::Report;

/// `[compiler]` in waterline.toml.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompilerFile {
    /// Ask React Compiler about the changed files in `--review`.
    #[serde(default)]
    pub review: bool,
}

/// What to say in the review.
pub struct Dropped {
    /// With whether it is new: there was no such function before.
    rows: Vec<(Row, bool)>,
    /// The compiler could not be asked.
    error: Option<String>,
}

/// Starts to ask about the files changed since a commit.
pub fn start(cfg: &Config, since: &str) -> JoinHandle<Result<Answers>> {
    let (root, sources, from, since) = (cfg.root.clone(), cfg.sources.clone(), packages(cfg), since.to_string());
    std::thread::spawn(move || {
        let files = changed(&root, &since, &sources)?;
        if files.is_empty() { Ok(Answers::default()) } else { ask::ask(&root, &from, &files) }
    })
}

/// The changed code files with their text at `since`. A comment counts: one that turns a lint rule off makes the compiler skip.
fn changed(root: &Path, since: &str, sources: &[String]) -> Result<Vec<Asked>> {
    let mut args = vec!["diff", "--name-status", "-z", "-M", "--diff-filter=AMR", "--no-ext-diff", since, "--"];
    args.extend(sources.iter().map(String::as_str));
    let text = diff::git(root, &args)?;
    // The file now, and where it was.
    let mut files: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut words = text.split('\0').filter(|w| !w.is_empty());
    while let (Some(status), Some(file)) = (words.next(), words.next()) {
        match status.as_bytes()[0] {
            b'A' => files.insert(file.to_string(), None),
            b'R' => words.next().and_then(|now| files.insert(now.to_string(), Some(file.to_string()))),
            _ => files.insert(file.to_string(), Some(file.to_string())),
        };
    }
    files.extend(diff::untracked(root, sources)?.lines().map(|f| (f.to_string(), None)));
    files.retain(|f, _| [".tsx", ".ts", ".jsx", ".js"].iter().any(|e| f.ends_with(e)) && !f.ends_with(".d.ts") && !is_test_file(f) && root.join(f).is_file());
    let old: Vec<&str> = files.values().flatten().map(String::as_str).collect();
    let mut texts = diff::blobs(root, since, &old)?.into_iter();
    Ok(files.iter().map(|(file, was)| Asked { file: file.clone(), before: was.as_ref().and_then(|_| texts.next().flatten()) }).collect())
}

/// None when nothing dropped out.
pub fn finish(rep: &Report, asked: JoinHandle<Result<Answers>>) -> Option<Dropped> {
    let answers = match asked.join() {
        Ok(Ok(a)) => a,
        Ok(Err(e)) => return Some(Dropped { rows: vec![], error: Some(format!("{e:#}")) }),
        Err(_) => return None,
    };
    let left: Vec<_> = answers.files.into_iter().filter(|(_, a)| !a.skipped.is_empty()).collect();
    if left.is_empty() {
        return None;
    }
    let users = Users::new(rep.built, rep.engine);
    let mut rows = Vec::new();
    for (file, a) in left {
        let before = a.before.unwrap_or_default();
        for s in a.skipped {
            // Without a name it is not known whether it was skipped before.
            let Some(name) = &s.name else { continue };
            // Somebody chose to turn it off, or it is as it was.
            if s.told || before.skipped.contains(name) {
                continue;
            }
            let new = !before.compiled.contains(name);
            rows.push((users.row(&file, s), new));
        }
    }
    rows.sort_by(|(a, x), (b, y)| x.cmp(y).then(b.screens.cmp(&a.screens)).then_with(|| (&a.file, a.skipped.line).cmp(&(&b.file, b.skipped.line))));
    (!rows.is_empty()).then_some(Dropped { rows, error: None })
}

impl Dropped {
    pub fn json(&self) -> Value {
        let row = |(r, new): &(Row, bool)| {
            let mut v = r.json();
            v["new"] = json!(new);
            v
        };
        json!({ "skipped": self.rows.iter().map(row).collect::<Vec<_>>(), "error": self.error })
    }

    pub fn text(&self, all: bool) {
        if let Some(e) = &self.error {
            println!("\nReact Compiler was not asked: {e}");
            return;
        }
        let new = self.rows.iter().filter(|r| r.1).count();
        let dropped = self.rows.len() - new;
        let is = |n: usize| if n == 1 { "is" } else { "are" };
        let mut said = Vec::new();
        if dropped > 0 {
            said.push(format!("{} {} no longer compiled", plural(dropped, "function"), is(dropped)));
        }
        if new > 0 {
            said.push(format!("{} {} not compiled", plural(new, "new function"), is(new)));
        }
        println!("\nReact Compiler: {}", said.join(", "));
        let shown = if all { usize::MAX } else { 5 };
        self.rows.iter().take(shown).for_each(|(r, _)| r.text());
        if self.rows.len() > shown {
            println!("  {} more: --all", self.rows.len() - shown);
        }
    }
}
