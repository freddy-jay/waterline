//! Which code a change can have an effect on: what changed, and all that uses it.

use std::path::Path;

use anyhow::Result;
use rustc_hash::FxHashSet as HashSet;
use waterline_core::Engine;

use super::stack::Frame;
use crate::config::Config;
use crate::graph::{self, Built};
use crate::report::Report;
use crate::{diff, routes, unchanged};

pub struct Reach {
    built: Built,
    reached: HashSet<u32>,
}

impl Reach {
    /// Since this revision, with what is not committed yet. None when no code of the app changed: then two builds are
    /// compared whose difference is not here.
    pub fn since(root: &Path, config: Option<&Path>, rev: &str) -> Result<Option<Reach>> {
        let cfg = Config::load(root, config)?;
        let built = graph::build_app(&cfg, routes::adapter(&cfg)?.as_ref())?;
        let engine = Engine::new(&built.graph);
        let diffed = diff::read(root, rev, &cfg.sources, &built)?;
        let rep = Report { cfg: &cfg, built: &built, engine: &engine, top: &diffed.top, ms: 0, commit: String::new(), color: false };
        let starts = |same: &unchanged::Unchanged| crate::from_diff(&rep, &diffed.touched, same).0;
        let same = unchanged::find(&rep, &diffed.text, &diffed.touched, &starts(&Default::default()));
        let starts = starts(&same);
        let reached = engine.users(&starts);
        Ok(if starts.is_empty() { None } else { Some(Reach { built, reached }) })
    }

    /// None: the code is not one that waterline follows.
    pub fn has(&self, at: &Frame) -> Option<bool> {
        let g = &self.built.graph;
        let name = &self.built.ranges.get(&at.file)?.iter().filter(|(_, from, to)| (*from..=*to).contains(&at.line)).min_by_key(|(_, from, to)| to - from)?.0;
        let file = *self.built.file_index.get(&at.file)?;
        let node = (0..g.node_file.len()).find(|&n| g.node_file[n] == file && g.node_name[n] == *name)?;
        Some(self.reached.contains(&(node as u32)))
    }
}

/// The commit whose code this is, when nothing else is in it.
pub fn commit(root: &Path) -> Option<String> {
    let clean = diff::git(root, &["status", "--porcelain", "--untracked-files=no"]).ok()?.is_empty();
    diff::git(root, &["rev-parse", "HEAD"]).ok().filter(|_| clean)
}
