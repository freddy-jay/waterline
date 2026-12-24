//! Work two worktrees already share: a declaration both change, in a file that is byte-identical in both (a commit
//! cherry-picked into a QA branch, say). There is nothing left to coordinate on it. Whole files are compared as they
//! are on disk, uncommitted edits included, or in the commit of a pull request; when they differ, or cannot be read, nothing is guessed.

use std::collections::BTreeSet;
use rustc_hash::FxHashMap as HashMap;
use std::path::Path;

/// Where a set's files are read from.
pub enum Place<'a> {
    Disk(&'a Path),
    /// A repo and a commit in it that is not checked out.
    Commit(&'a Path, &'a str),
}

/// A path in one of them.
#[derive(PartialEq)]
enum Held {
    File(Vec<u8>),
    Gone,
    /// A symlink, a directory or a read error: never equal to anything.
    Unknown,
}

fn read(path: &Path) -> Held {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => std::fs::read(path).map_or(Held::Unknown, Held::File),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Held::Gone,
        _ => Held::Unknown,
    }
}

impl Place<'_> {
    fn read(&self, file: &str) -> Held {
        match self {
            Place::Disk(root) => read(&root.join(file)),
            Place::Commit(root, head) => read_commit(root, head, file),
        }
    }
}

fn read_commit(root: &Path, head: &str, file: &str) -> Held {
    let Ok(entry) = crate::diff::git(root, &["ls-tree", "--full-tree", "-z", head, "--", file]) else { return Held::Unknown };
    // `<mode> blob <id>\t<path>`; nothing when the commit has no such path.
    let Some((meta, _)) = entry.split_once('\t') else { return Held::Gone };
    let mut meta = meta.split(' ');
    let (Some(mode), _, Some(blob)) = (meta.next(), meta.next(), meta.next()) else { return Held::Unknown };
    if !mode.starts_with("100") {
        return Held::Unknown;
    }
    crate::cache::count(&crate::cache::GIT);
    match std::process::Command::new("git").args(["cat-file", "blob", blob]).current_dir(root).output() {
        Ok(o) if o.status.success() => Held::File(o.stdout),
        _ => Held::Unknown,
    }
}

/// One side of a pair: its number among the sets, where its files are, every id it touches, and those of them that are
/// declarations it still has (the others it deletes, renames or moves away).
pub struct Side<'a> {
    pub set: usize,
    pub place: Place<'a>,
    pub touched: &'a BTreeSet<&'a String>,
    pub kept: &'a BTreeSet<&'a String>,
}

/// The files read so far, by set: each is read once however many pairs ask for it.
#[derive(Default)]
pub struct Files(HashMap<(usize, String), Held>);

impl Files {
    fn load(&mut self, s: &Side, file: &str) {
        let k = (s.set, file.to_string());
        self.0.entry(k).or_insert_with(|| s.place.read(file));
    }

    /// Whether `file` is the same in both: `Some(true)` with the same content, `None` when neither has it.
    fn same(&mut self, a: &Side, b: &Side, file: &str) -> Option<bool> {
        self.load(a, file);
        self.load(b, file);
        match (&self.0[&(a.set, file.to_string())], &self.0[&(b.set, file.to_string())]) {
            (Held::Gone, Held::Gone) => None,
            (Held::File(x), Held::File(y)) => Some(x == y),
            _ => Some(false),
        }
    }

    /// Whether the file of `id` (`file:name`, or a file) is the same in both. A path can hold a `:` itself, so the
    /// longest prefix that either has is the file; `None` when there is none.
    fn same_file(&mut self, a: &Side, b: &Side, id: &str) -> Option<bool> {
        let mut file = id;
        loop {
            if let Some(same) = self.same(a, b, file) {
                return Some(same);
            }
            file = &file[..file.rfind(':')?];
        }
    }

    /// Splits `ids`, which both sides touch, into those still to coordinate and those already the same in both.
    pub fn split(&mut self, a: &Side, b: &Side, ids: Vec<String>) -> (Vec<String>, Vec<String>) {
        // Both can remove a declaration from a file and move it to different places, which the file alone does not
        // show. A removal is shared only when one side touches nothing that the other does not hold too.
        let mut covered: Option<bool> = None;
        ids.into_iter().partition(|id| {
            let same = self.same_file(a, b, id);
            if a.kept.contains(id) && b.kept.contains(id) {
                return same != Some(true);
            }
            same == Some(false)
                || !*covered.get_or_insert_with(|| {
                    [a, b].iter().any(|s| s.touched.iter().all(|id| self.same_file(a, b, id) != Some(false)))
                })
        })
    }
}
