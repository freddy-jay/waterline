//! What "nothing changed" cannot vouch for: a package with another version, and changed files the graph does not hold
//! or cannot place. Said with every answer, so a quiet screen is not taken for a proof.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashSet as HashSet;

use serde_json::{Value, json};

use crate::report::{Changed, Report, Skipped, first_urls};
use crate::{config, diff};

const LOCKFILES: [&str; 7] =
    ["package-lock.json", "yarn.lock", "pnpm-lock.yaml", "bun.lock", "bun.lockb", "npm-shrinkwrap.json", "deno.lock"];

struct Package {
    name: String,
    /// None: it was not there, or is gone.
    from: Option<String>,
    to: Option<String>,
}

#[derive(Default)]
pub struct Unchecked {
    packages: Vec<Package>,
    /// The lockfiles that changed.
    lockfiles: Vec<String>,
    /// Changed files the answer says nothing of.
    files: Vec<String>,
    /// Per file, those with changed lines outside every declaration: imports, types, removed code.
    quiet: BTreeSet<String>,
}

fn name(f: &str) -> &str {
    f.rsplit('/').next().unwrap_or(f)
}

fn versions(text: Option<&str>) -> BTreeMap<String, String> {
    let v: Value = text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
    let of = |k: &str| v.get(k).and_then(Value::as_object).into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect::<Vec<_>>();
    ["devDependencies", "peerDependencies", "optionalDependencies", "dependencies"].into_iter().flat_map(of).collect()
}

/// The files `git diff` shows with no text: (path, whether it is deleted). A pure rename is no change.
fn without_text(diff: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let (mut old, mut gone) = ("", false);
    for l in diff.lines() {
        if l.starts_with("diff --git ") {
            (old, gone) = ("", false);
        } else if l.starts_with("deleted file mode ") {
            gone = true;
        } else if let Some(f) = l.strip_prefix("--- a/") {
            old = f;
        } else if l == "+++ /dev/null" && !old.is_empty() {
            out.push((old.to_string(), true));
        } else if let Some(p) = l.strip_prefix("Binary files ").and_then(|l| l.strip_suffix(" differ"))
            && let Some((a, b)) = p.split_once(" and ")
        {
            let side = if gone { a.strip_prefix("a/") } else { b.strip_prefix("b/") };
            out.extend(side.map(|f| (f.to_string(), gone)));
        }
    }
    out
}

/// The changed images and other files with no text that the graph holds: `touched` has no lines for them.
pub fn binaries(rep: &Report, diff: &str) -> Vec<String> {
    without_text(diff).into_iter().filter(|(f, gone)| !gone && rep.built.file_index.contains_key(f)).map(|x| x.0).collect()
}

impl Unchecked {
    pub fn find(rep: &Report, since: &str, diff: &str, changed: &[Changed], skipped: &[Skipped]) -> Unchecked {
        let mut out = Unchecked::default();
        // Tests and Markdown are no part of the app.
        let app = |f: &str| !config::is_test_file(f) && !f.ends_with(".md");
        // One the app imports is in the graph, not in `skipped`.
        let mut manifests: Vec<&str> = changed.iter().map(|c| c.file.as_str()).filter(|f| name(f) == "package.json").collect();
        for s in skipped {
            match name(&s.file) {
                "package.json" => manifests.push(&s.file),
                n if LOCKFILES.contains(&n) => out.lockfiles.push(s.file.clone()),
                _ if app(&s.file) => out.files.push(s.file.clone()),
                _ => {}
            }
        }
        let olds = diff::blobs(&rep.cfg.root, since, &manifests).unwrap_or_default();
        for (f, old) in manifests.iter().zip(olds) {
            let now = std::fs::read_to_string(rep.cfg.root.join(f)).ok();
            let (was, now) = (versions(old.as_deref()), versions(now.as_deref()));
            let names: BTreeSet<&String> = was.keys().chain(now.keys()).collect();
            for n in names.into_iter().filter(|n| was.get(*n) != now.get(*n)) {
                if !out.packages.iter().any(|p| p.name == *n) {
                    out.packages.push(Package { name: n.clone(), from: was.get(n).cloned(), to: now.get(n).cloned() });
                }
            }
        }
        for (f, gone) in without_text(diff) {
            // Whoever imported a deleted file changed too, unless it stood in for another one or was read by its place.
            let silent = waterline_core::platform_of(&f).is_some() || f.ends_with(".sql");
            if (gone && silent && app(&f)) || (!gone && !rep.built.file_index.contains_key(&f) && !LOCKFILES.contains(&name(&f))) {
                out.files.push(f);
            }
        }
        for c in changed {
            let nodes = rep.built.file_index.get(&c.file).map(|&i| rep.engine.file_nodes[i as usize].len());
            if c.file.ends_with(".sql") && (c.names.as_ref().is_some_and(Vec::is_empty) || nodes.unwrap_or(0) == 0) {
                // A statement the SQL reader has no place for: any table may be behind it.
                out.files.push(c.file.clone());
            } else if rep.built.parse_errors.iter().any(|(f, _)| *f == c.file) {
                out.files.push(c.file.clone());
            } else if c.note.as_deref() == Some(crate::report::QUIET) {
                out.quiet.insert(c.file.clone());
            }
        }
        out.files.sort();
        out.files.dedup();
        out
    }

    /// The changed packages that code in `reach` imports.
    fn used(&self, rep: &Report, reach: &HashSet<u32>) -> HashSet<&str> {
        let specs: HashSet<&str> = reach.iter().filter_map(|n| rep.built.packages.get(n)).flatten().map(|(s, _)| s.as_str()).collect();
        let of = |p: &str| specs.iter().any(|s| s.strip_prefix(p).is_some_and(|r| r.is_empty() || r.starts_with('/')));
        self.packages.iter().map(|p| p.name.as_str()).filter(|p| of(p)).collect()
    }

    fn quiet<'s>(&'s self, rep: &Report, reach: &HashSet<u32>) -> Vec<&'s str> {
        let files: HashSet<u32> = reach.iter().map(|&n| rep.built.graph.node_file[n as usize]).collect();
        self.quiet.iter().filter(|f| rep.built.file_index.get(*f).is_some_and(|i| files.contains(i))).map(String::as_str).collect()
    }

    /// Lines under "Not checked". `reach`: what the screen or the popup is built from; empty for the whole app.
    pub fn text(&self, rep: &Report, reach: &HashSet<u32>, all: bool) -> Vec<String> {
        let mut out = Vec::new();
        let list = |v: Vec<&str>| if all { v.join(", ") } else { first_urls(&v) };
        let used = self.used(rep, reach);
        let version = |p: &&Package| match (&p.from, &p.to) {
            (Some(a), Some(b)) => format!("{} {a} to {b}", p.name),
            (None, Some(b)) => format!("{} {b} added", p.name),
            _ => format!("{} removed", p.name),
        };
        let (here, rest): (Vec<&Package>, Vec<&Package>) = self.packages.iter().partition(|p| used.contains(p.name.as_str()));
        for (what, of) in [("packages it imports", here), (if reach.is_empty() { "packages" } else { "other packages" }, rest)] {
            if !of.is_empty() {
                let of: Vec<String> = of.iter().map(version).collect();
                out.push(format!("{what}: {}", list(of.iter().map(String::as_str).collect())));
            }
        }
        if self.packages.is_empty() && !self.lockfiles.is_empty() {
            out.push(format!("package versions: {} changed", list(self.lockfiles.iter().map(String::as_str).collect())));
        }
        let quiet = self.quiet(rep, reach);
        if !quiet.is_empty() {
            out.push(format!("only imports, comments, types or removed code changed in {}", list(quiet.into_iter().map(|f| rep.short(f)).collect())));
        }
        if !self.files.is_empty() {
            let n = self.files.len();
            out.push(format!("{n} changed {} waterline does not follow: {}", if n == 1 { "file" } else { "files" }, list(self.files.iter().map(String::as_str).collect())));
        }
        out
    }

    pub fn json(&self, rep: &Report, reach: &HashSet<u32>) -> Value {
        let used = self.used(rep, reach);
        json!({
            "packages": self.packages.iter().map(|p| json!({ "name": p.name, "from": p.from, "to": p.to, "imported": used.contains(p.name.as_str()) })).collect::<Vec<_>>(),
            "lockfiles": self.lockfiles,
            "imports_or_types_only": self.quiet(rep, reach),
            "files": self.files,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_with_no_text() {
        let d = "diff --git a/i.png b/i.png\nindex 1..2 100644\nBinary files a/i.png and b/i.png differ\n\
                 diff --git a/x.web.tsx b/x.web.tsx\ndeleted file mode 100644\n--- a/x.web.tsx\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n\
                 diff --git a/o.png b/o.png\ndeleted file mode 100644\nBinary files a/o.png and /dev/null differ\n\
                 diff --git a/a.ts b/b.ts\nsimilarity index 100%\nrename from a.ts\nrename to b.ts\n";
        assert_eq!(without_text(d), [("i.png".into(), false), ("x.web.tsx".into(), true), ("o.png".into(), true)]);
    }
}
