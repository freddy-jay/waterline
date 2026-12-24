//! The git calls that a report on a change makes, made while the app is parsed. Each takes 5 to 20 ms, and most need the
//! answer of the one before, so one after the other they cost as much as parsing. `diff::git` keeps their answers
//! (`diff::keep`), and the report asks for them as before.

use std::path::PathBuf;
use std::thread;

use crate::base::{self, Source};
use crate::default_branch::Ask;
use crate::{diff, rust, stacked};

/// What a report will ask git.
pub struct Ahead {
    pub root: PathBuf,
    pub config: Option<PathBuf>,
    /// The base given, empty for the worktree's own; none when the report is about no change.
    pub base: Option<String>,
    pub ask: Ask,
    /// Where new files count.
    pub dirs: Vec<String>,
    /// It also says whether Rust changed, and what the branch is built on.
    pub review: bool,
}

impl Ahead {
    /// Join it before the report asks for its base: finding that may ask the remote, which is not to happen twice.
    pub fn start(self) -> thread::JoinHandle<()> {
        diff::keep();
        thread::spawn(move || self.run())
    }

    /// An error is not kept from the report: git gives it the same answer again.
    fn run(&self) {
        let root = self.root.as_path();
        thread::scope(|s| {
            s.spawn(|| diff::head(root));
            let Some(given) = &self.base else { return };
            s.spawn(|| diff::untracked(root, &self.dirs));
            let (base, from) = if given.is_empty() {
                let Ok(found) = base::resolve(root, self.config.as_deref(), self.ask) else { return };
                (found.0, Some(found.1))
            } else {
                (given.clone(), None)
            };
            if self.review && from.is_some_and(|f| f != Source::Worktree) {
                let base = base.clone();
                s.spawn(move || stacked::find(root, &base));
            }
            let since = diff::merge_base(root, &base);
            if self.review {
                let since = since.clone();
                s.spawn(move || rust::is_touched(root, &since));
            }
            drop(diff::text(root, &since));
        });
    }
}
