//! `[features.entry]`: a feature's entry files are its public face. Finds the imports from other features that load
//! one of its other files instead.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};

use crate::report::Report;

/// One file of a feature that imports a file of another feature which is not one of its entries.
pub struct Bypass {
    pub from: usize,
    pub to: usize,
    /// The two files, which name the import across graphs.
    pub files: (String, String),
    /// Not in the base (with --diff).
    pub new: bool,
}

/// The entry files of each feature that names some, by feature. `strict`: an entry the feature does not own is an
/// error (not for a base, which can predate the file).
fn entries<'a>(rep: &'a Report, own: &[Option<usize>], strict: bool) -> Result<BTreeMap<usize, BTreeSet<&'a str>>> {
    let mut out: BTreeMap<usize, BTreeSet<&str>> = BTreeMap::new();
    let mut wrong = Vec::new();
    for (name, files) in &rep.cfg.entry {
        let Some(fi) = rep.cfg.features.iter().position(|(n, _)| n == name) else { continue };
        for f in files {
            if rep.built.file_index.get(f).is_none_or(|&i| own[i as usize] != Some(fi)) {
                wrong.push(format!("{name} ({f})"));
            }
            out.entry(fi).or_default().insert(f);
        }
    }
    if strict && !wrong.is_empty() {
        bail!("[features.entry]: not a source file of the feature: {}", wrong.join(", "));
    }
    Ok(out)
}

/// Every import between two features that goes around the entries of the one it enters. It reads the import statements,
/// not the graph's edges: a namespace import of a barrel with `export *` has edges to the files behind the barrel.
pub fn bypasses(rep: &Report, own: &[Option<usize>], strict: bool) -> Result<Vec<Bypass>> {
    let entries = entries(rep, own, strict)?;
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let owner = |f: &String| rep.built.file_index.get(f).and_then(|&i| own[i as usize]);
    let mut found: BTreeSet<(usize, usize, &String, &String)> = BTreeSet::new();
    for (file, targets) in &rep.built.imports {
        let Some(from) = owner(file) else { continue };
        // One import can load a file and its platform twins (`Sheet.tsx`, `Sheet.ios.tsx`): naming one is enough.
        let uses_entry = targets.iter().any(|t| owner(t).and_then(|o| entries.get(&o)).is_some_and(|e| e.contains(t.as_str())));
        if uses_entry {
            continue;
        }
        for t in targets {
            if let Some(to) = owner(t).filter(|to| *to != from && entries.contains_key(to)) {
                found.insert((from, to, file, t));
            }
        }
    }
    Ok(found
        .into_iter()
        .map(|(from, to, a, b)| Bypass { from, to, files: (a.clone(), b.clone()), new: false })
        .collect())
}
