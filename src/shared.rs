//! Work two worktrees already share: a declaration both change, in a file that is byte-identical in both (a commit
//! cherry-picked into a QA branch, say). There is nothing left to coordinate on it. Whole files are compared as they
//! are on disk, uncommitted edits included, or in the commit of a pull request; when they differ, or cannot be read, nothing is guessed.

use std::collections::{BTreeMap, BTreeSet};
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
    /// A file of a commit, by the id of its content: the same id is the same content.
    Blob(String),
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

/// Every path of a commit with its mode and the id of its content, listed by one git call.
struct Tree(BTreeMap<String, (String, String)>);

impl Tree {
    fn read(root: &Path, head: &str) -> Option<Tree> {
        let text = crate::diff::git(root, &["ls-tree", "-r", "--full-tree", "-z", head]).ok()?;
        // `<mode> blob <id>\t<path>`
        let entry = |e: &str| {
            let (meta, path) = e.split_once('\t')?;
            let mut meta = meta.split(' ');
            let (mode, _, id) = (meta.next()?, meta.next()?, meta.next()?);
            Some((path.to_string(), (mode.to_string(), id.to_string())))
        };
        Some(Tree(text.split('\0').filter_map(entry).collect()))
    }

    fn held(&self, file: &str) -> Held {
        match self.0.get(file) {
            Some((mode, id)) if mode.starts_with("100") => Held::Blob(id.clone()),
            Some(_) => Held::Unknown,
            None => {
                let dir = format!("{file}/");
                let inside = self.0.range(dir.clone()..).next().is_some_and(|(p, _)| p.starts_with(&dir));
                if inside { Held::Unknown } else { Held::Gone }
            }
        }
    }
}

fn content(root: &Path, blob: &str) -> Held {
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
pub struct Files {
    held: HashMap<(usize, String), Held>,
    /// The commits listed so far; `None` for one that git could not list.
    trees: HashMap<String, Option<Tree>>,
}

impl Files {
    fn load(&mut self, s: &Side, file: &str) {
        let k = (s.set, file.to_string());
        if self.held.contains_key(&k) {
            return;
        }
        let held = match s.place {
            Place::Disk(root) => read(&root.join(file)),
            Place::Commit(root, head) => {
                let tree = self.trees.entry(head.to_string()).or_insert_with(|| Tree::read(root, head));
                tree.as_ref().map_or(Held::Unknown, |t| t.held(file))
            }
        };
        self.held.insert(k, held);
    }

    /// Whether `file` is the same in both: `Some(true)` with the same content, `None` when neither has it.
    fn same(&mut self, a: &Side, b: &Side, file: &str) -> Option<bool> {
        self.load(a, file);
        self.load(b, file);
        let key = |s: &Side| (s.set, file.to_string());
        // Only beside a file on disk is the content of a commit's file read.
        for (x, y) in [(a, b), (b, a)] {
            if let (Held::Blob(id), Held::File(_), Place::Commit(root, _)) = (&self.held[&key(x)], &self.held[&key(y)], &x.place) {
                let held = content(root, id);
                self.held.insert(key(x), held);
            }
        }
        match (&self.held[&key(a)], &self.held[&key(b)]) {
            (Held::Gone, Held::Gone) => None,
            (Held::File(x), Held::File(y)) => Some(x == y),
            (Held::Blob(x), Held::Blob(y)) => Some(x == y),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_of_commits_and_on_disk() {
        let dir = std::env::temp_dir().join(format!("waterline-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        let git = |args: &[&str]| crate::diff::git(&dir, &[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat()).unwrap();
        let commit = |files: &[(&str, &str)]| {
            for (f, text) in files {
                std::fs::write(dir.join(f), text).unwrap();
            }
            git(&["add", "-A"]);
            git(&["commit", "-qm", "x"]);
            git(&["rev-parse", "HEAD"]).trim().to_string()
        };
        git(&["init", "-q"]);
        let one = commit(&[("lib/same.ts", "1"), ("lib/other.ts", "1")]);
        let two = commit(&[("lib/other.ts", "2"), ("lib/new.ts", "2")]);
        std::fs::write(dir.join("lib/new.ts"), "3").unwrap();
        let none = BTreeSet::new();
        let side = |set, place| Side { set, place, touched: &none, kept: &none };
        let (a, b) = (side(0, Place::Commit(&dir, &one)), side(1, Place::Commit(&dir, &two)));
        let c = side(2, Place::Disk(&dir));
        let mut f = Files::default();
        // The same answers when a file of a commit was read beside one on disk before.
        for _ in 0..2 {
            assert_eq!(f.same(&a, &b, "lib/same.ts"), Some(true));
            assert_eq!(f.same(&a, &b, "lib/other.ts"), Some(false));
            assert_eq!(f.same(&a, &b, "lib/new.ts"), Some(false), "only one has it");
            assert_eq!(f.same(&a, &b, "lib/none.ts"), None);
            assert_eq!(f.same(&a, &b, "lib"), Some(false), "a directory is equal to nothing");
            assert_eq!(f.same(&a, &c, "lib/same.ts"), Some(true));
            assert_eq!(f.same(&b, &c, "lib/other.ts"), Some(true));
            assert_eq!(f.same(&c, &b, "lib/new.ts"), Some(false));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
