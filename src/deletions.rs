//! Which lines of the current file a pure deletion touches. Git places one between two lines, and either may belong to
//! a declaration that did not change: the base version says which declaration lost the lines.

use std::collections::BTreeMap;
use rustc_hash::FxHashMap as HashMap;
use std::path::Path;

use anyhow::Result;
use rayon::prelude::*;

use crate::diff::Touched;
use crate::parse::{Module, parse};

/// Declaration name, first line, last line, per file: `Built::ranges`.
pub type Ranges = HashMap<String, Vec<(String, u32, u32)>>;

/// A hunk that only removes lines.
#[derive(Debug, PartialEq)]
pub struct Deletion {
    /// The current line it follows.
    pub after: u32,
    /// The removed lines (first, last) in the base version.
    pub removed: (u32, u32),
}

/// A file's deletions, and its path in the base version (another one after a rename).
#[derive(Debug, Default, PartialEq)]
pub struct Deletions {
    pub old: String,
    pub hunks: Vec<Deletion>,
}

/// Adds the lines the deletions touch. A declaration on both sides of one lost lines; one on a single side did only if
/// its base version held them. The base versions are read only when a declaration is on a single side.
pub fn add(root: &Path, base: &str, ranges: &Ranges, deletions: &BTreeMap<String, Deletions>, out: &mut Touched) -> Result<()> {
    let mut open: Vec<(&String, &Deletions)> = Vec::new();
    for (f, d) in deletions {
        let Some(Some(lines)) = out.get_mut(f) else { continue };
        let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
        match ranges.get(f).filter(|_| crate::resolve::CODE_EXT.contains(&ext)) {
            Some(r) => {
                if touch(d, r, None, lines) {
                    open.push((f, d));
                }
            }
            // Not parsed as code (SQL): both neighbours count.
            None => lines.extend(d.hunks.iter().flat_map(|h| [h.after, h.after + 1])),
        }
    }
    let olds: Vec<&str> = open.iter().map(|(_, d)| d.old.as_str()).collect();
    let texts = crate::diff::blobs(root, base, &olds)?;
    let bases: Vec<Module> = olds.par_iter().zip(texts).map(|(f, t)| t.map(|t| parse(Path::new(f), &t, false)).unwrap_or_default()).collect();
    for ((f, d), was) in open.iter().zip(bases) {
        if let Some(Some(lines)) = out.get_mut(*f) {
            touch(d, &ranges[*f], Some(&was), lines);
        }
    }
    Ok(())
}

/// Without `was`: adds the lines of declarations on both sides, and says if any is on a single side. With it: adds the
/// lines of those that lost some.
fn touch(d: &Deletions, ranges: &[(String, u32, u32)], was: Option<&Module>, lines: &mut Vec<u32>) -> bool {
    let mut open = false;
    for h in &d.hunks {
        let (up, down) = (h.after, h.after + 1);
        for (name, a, b) in ranges {
            let has = |l: u32| (*a..=*b).contains(&l);
            match (has(up), has(down), was) {
                (false, false, _) => {}
                (true, true, None) => lines.push(up),
                (true, true, Some(_)) => {}
                (_, _, None) => open = true,
                (above, _, Some(m)) => {
                    if lost(m, name, h.removed) {
                        lines.push(if above { up } else { down });
                    }
                }
            }
        }
    }
    open
}

/// Whether `name` held any of the `removed` lines. A name the base version does not declare may come from an
/// `export *`; with none there either, it counts as changed.
fn lost(was: &Module, name: &str, removed: (u32, u32)) -> bool {
    let decls = was.decls.iter().filter(|d| d.name == name).map(|d| (d.start_line, d.end_line));
    let mut held: Vec<(u32, u32)> = decls.chain(was.reexports.iter().filter(|r| r.exported == name).map(|r| r.lines)).collect();
    if held.is_empty() {
        held.extend(was.export_all_lines.values());
    }
    held.is_empty() || held.iter().any(|&(a, b)| a <= removed.1 && removed.0 <= b)
}
