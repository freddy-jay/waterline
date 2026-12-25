//! Which Rust declarations a branch changed: the two versions of each file are read and their code compared, so a
//! comment, the layout, or code moved word for word is no change.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Result;

use super::graph::Graph;
use super::inputs::is_build;
use super::read::{self, Source};
use crate::diff::{blobs, git};

#[derive(Debug, Default)]
pub struct Changes {
    /// Declarations here whose code is not what it was, new ones included.
    pub nodes: Vec<u32>,
    /// Those of `nodes` the base does not have.
    pub added: BTreeSet<u32>,
    /// The code that the others of `nodes` had.
    pub was: BTreeMap<u32, String>,
    /// Declarations only the base has: (file, path).
    pub removed: Vec<(String, String)>,
    /// Code moved word for word to another file: its id there and here.
    pub moved: Vec<(String, String)>,
    /// Every changed Rust file.
    pub files: BTreeSet<String>,
    /// Rust files that changed in no declaration: comments, imports or layout, or moved code.
    pub quiet: Vec<String>,
    /// Changed files that are not Rust code, or did not parse.
    pub other: Vec<String>,
    /// Changed files that are not Rust code, those kept for tests included: `inputs` finds who reads them.
    pub data: Vec<String>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.removed.is_empty()
    }
}

/// What changed since the commit `since`, the worktree and untracked files included.
pub fn since(root: &Path, g: &Graph, since: &str) -> Result<Changes> {
    let names = |t: String| t.lines().filter(|l| !l.is_empty()).map(String::from).collect::<Vec<_>>();
    let mut files: BTreeSet<String> = names(git(root, &["-c", "core.quotePath=false", "diff", "--name-only", "--no-renames", "--no-ext-diff", since])?).into_iter().collect();
    files.extend(names(git(root, &["-c", "core.quotePath=false", "ls-files", "--others", "--exclude-standard"])?));
    let data = files.iter().filter(|f| !f.ends_with(".rs") && !is_app(f)).cloned().collect();
    files.retain(|f| !f.split('/').any(|d| matches!(d, "fixtures" | "testdata")));
    let (rust, other): (Vec<String>, Vec<String>) = files.into_iter().partition(|f| f.ends_with(".rs"));
    let old = blobs(root, since, &rust.iter().map(String::as_str).collect::<Vec<_>>())?;
    let new: Vec<String> = rust.iter().map(|f| std::fs::read(root.join(f)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()).collect();
    let mut out = Changes { other, data, ..Changes::default() };
    let (mut gone, mut came) = (Vec::new(), Vec::new());
    for ((f, old), new) in rust.iter().zip(&old).zip(&new) {
        let (Ok((was, _)), Ok((is, _))) = (read::read(old.as_deref().unwrap_or_default(), true), read::read(new, true)) else {
            out.other.push(f.clone());
            continue;
        };
        compare(g, f, &was, &is, &mut out, &mut gone, &mut came);
    }
    // The same code under the same name in another file has moved.
    for (nd, code) in came {
        let name = &g.names.decl(nd).name;
        match gone.iter().position(|(_, n, _, c)| n == name && *c == code) {
            Some(i) => {
                let (file, _, path, _) = gone.remove(i);
                out.moved.push((format!("{file}:{path}"), g.names.id(nd)));
            }
            None => {
                out.nodes.push(nd);
                out.added.insert(nd);
            }
        }
    }
    out.removed = gone.into_iter().map(|(f, _, path, _)| (f, path)).collect();
    out.nodes.sort_unstable();
    let told: BTreeSet<&str> = out.nodes.iter().map(|&n| g.names.file(n)).chain(out.removed.iter().map(|(f, _)| f.as_str())).chain(out.other.iter().map(String::as_str)).collect();
    out.quiet = rust.iter().filter(|f| !told.contains(f.as_str())).cloned().collect();
    out.files = rust.into_iter().collect();
    Ok(out)
}

type Gone = (String, String, String, String);

fn compare(g: &Graph, file: &str, was: &Source, is: &Source, out: &mut Changes, gone: &mut Vec<Gone>, came: &mut Vec<(u32, String)>) {
    let Some(f) = g.names.files.iter().position(|x| x == file) else {
        gone.extend(was.decls.iter().map(|d| (file.to_string(), d.name.clone(), d.path.clone(), format!("{:?}{}", d.cfg, d.code))));
        return;
    };
    // Several of one name: two that `cfg` picks from, or calls of one macro, which are named by their line.
    let key = |d: &read::Decl| d.path.split('@').next().unwrap_or_default().to_string();
    let mut old: BTreeMap<String, Vec<(String, &read::Decl)>> = BTreeMap::new();
    for d in &was.decls {
        old.entry(key(d)).or_default().push((format!("{:?}{}", d.cfg, d.code), d));
    }
    let mut left = Vec::new();
    for (i, d) in is.decls.iter().enumerate() {
        let code = format!("{:?}{}", d.cfg, d.code);
        let of = old.entry(key(d)).or_default();
        match of.iter().position(|(c, _)| *c == code) {
            Some(at) => {
                of.remove(at);
            }
            None => left.push((g.names.start[f] + i as u32, code, key(d))),
        }
    }
    for (nd, code, key) in left {
        match old.get_mut(&key).and_then(Vec::pop) {
            Some((code, _)) => {
                out.nodes.push(nd);
                out.was.insert(nd, code);
            }
            None => came.push((nd, code)),
        }
    }
    gone.extend(old.into_values().flatten().map(|(code, d)| (file.to_string(), d.name.clone(), d.path.clone(), code)));
}

/// Whether a file is an app's code, which the app's own review reads.
pub fn is_app(file: &str) -> bool {
    file.rsplit_once('.').is_some_and(|(_, ext)| matches!(ext, "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts"))
}

/// Whether a Rust file changed since a commit, untracked ones included, or a file whose name a Rust file holds.
pub fn is_touched(root: &Path, since: &str) -> Result<bool> {
    // An app without Rust pays only for this: the diff below looks at every file of the checkout.
    if git(root, &["ls-files", "--cached", "--others", "--exclude-standard", "--", "*.rs"])?.is_empty() && git(root, &["diff", "--name-only", "--no-ext-diff", since, "--", "*.rs"])?.is_empty() {
        return Ok(false);
    }
    let changed = git(root, &["diff", "--name-only", "--no-ext-diff", since])?;
    if changed.lines().any(|f| f.ends_with(".rs")) || !git(root, &["ls-files", "--others", "--exclude-standard", "--", "*.rs"])?.is_empty() {
        return Ok(true);
    }
    let names: BTreeSet<&str> = changed.lines().filter(|f| !is_app(f) && !is_build(f)).filter_map(|f| f.rsplit('/').next()).collect();
    if names.is_empty() {
        return Ok(false);
    }
    let args: Vec<&str> = ["grep", "-lF"].into_iter().chain(names.into_iter().flat_map(|n| ["-e", n])).chain(["--", "*.rs"]).collect();
    // Git ends with an error when no file has any of them.
    Ok(git(root, &args).is_ok_and(|t| !t.is_empty()))
}
