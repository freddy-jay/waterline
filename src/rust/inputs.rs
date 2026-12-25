//! Changed files that are not Rust: the code that reads each, from where the review goes on as if that code had changed.

use std::collections::BTreeMap;

use super::body::Sure;
use super::data::{Full, every_read, top, whole};
use super::graph::Graph;

/// A changed file, and the declarations that name it, each with its line.
#[derive(Debug)]
pub struct Input {
    pub file: String,
    pub read: Vec<(u32, u32, Sure)>,
    /// Code that reads a file of this name in a folder only known when it runs.
    pub maybe: Vec<(u32, u32)>,
}

impl Input {
    pub fn is_read(&self) -> bool {
        !self.read.is_empty() || !self.maybe.is_empty()
    }
}

/// What a path in the code says about a file of the repo.
#[derive(Debug, PartialEq, Eq)]
enum Is {
    /// Reads it: `Inferred` when a part is only known when it runs, as in `data/{name}.csv`.
    Read(Sure),
    /// The same name, in an unknown folder.
    Named,
}

/// The files that decide how the code is built. Cargo reads them for every build.
pub fn is_build(file: &str) -> bool {
    matches!(file.rsplit('/').next().unwrap_or(file), "Cargo.toml" | "Cargo.lock" | "rust-toolchain" | "rust-toolchain.toml") || file.ends_with(".cargo/config.toml")
}

/// Who reads each of `files`, by the repo's paths. The files that build the code are left out.
pub fn find(g: &Graph, files: &[String]) -> Vec<Input> {
    let files: Vec<&String> = files.iter().filter(|f| !is_build(f)).collect();
    if files.is_empty() {
        return Vec::new();
    }
    let reads: Vec<(Full, String)> = every_read(g).into_iter().filter_map(|f| {
        let path = whole(g, f.file()?, 0).show();
        Some((f, path))
    }).collect();
    files.into_iter().map(|file| {
        let mut read: BTreeMap<(u32, u32), Sure> = BTreeMap::new();
        let mut maybe = Vec::new();
        for (f, path) in &reads {
            let dir = g.package(f.from()).map_or("", |p| g.ws.packages[p].dir.as_str());
            match same(path, dir, file) {
                Some(Is::Read(sure)) => {
                    let s = read.entry(top(g, f)).or_insert(sure);
                    *s = sure.min(*s);
                }
                Some(Is::Named) => maybe.push(top(g, f)),
                None => {}
            }
        }
        maybe.sort_unstable();
        maybe.dedup();
        maybe.retain(|at| !read.contains_key(at));
        Input { file: file.clone(), read: read.into_iter().map(|((n, line), sure)| (n, line, sure)).collect(), maybe }
    }).collect()
}

/// Compares a path as the code has it, `{name}` for what only a run knows, with a file of the repo. `dir`: that of the
/// package the code is in.
fn same(path: &str, dir: &str, file: &str) -> Option<Is> {
    let path = path.replace("//", "/");
    let sure = |p: &str| if p.contains('{') { Sure::Inferred } else { Sure::Confirmed };
    let read = |p: &str| Some(Is::Read(sure(p)));
    if let Some(p) = path.strip_prefix("{repo}/") {
        return if fits(p, file) { read(p) } else { None };
    }
    if let Some(p) = path.strip_prefix("{CARGO_MANIFEST_DIR}/") {
        return if is_told(p) && fits(&under(dir, p), file) { read(p) } else { None };
    }
    let unknown = path.starts_with('/') || path.split('/').next().is_some_and(|d| d.starts_with('{') && path.contains('/'));
    if !unknown {
        // A program runs in the repo's folder, a test in its package's.
        return if is_told(&path) && (fits(&under("", &path), file) || fits(&under(dir, &path), file)) { read(&path) } else { None };
    }
    // Only the end of the path is known.
    let known: Vec<&str> = path.split('/').skip_while(|d| d.is_empty() || d.starts_with('{') && d.ends_with('}') || matches!(*d, "." | "..")).collect();
    let parts: Vec<&str> = file.split('/').collect();
    let end = parts.len().checked_sub(known.len())?;
    if known.is_empty() || !is_told(&known.join("/")) || !fits(&known.join("/"), &parts[end..].join("/")) {
        return None;
    }
    Some(if known.len() == 1 { Is::Named } else { Is::Read(Sure::Inferred) })
}

/// Whether a path in the code surely starts in this repo, not in a folder only known when it runs.
pub fn is_anchored(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or(path);
    !first.is_empty() && (!first.starts_with('{') || matches!(first, "{repo}" | "{CARGO_MANIFEST_DIR}"))
}

/// Whether such a path can be `file`.
pub fn is_file(path: &str, dir: &str, file: &str) -> bool {
    matches!(same(path, dir, file), Some(Is::Read(_)))
}

/// Whether a path says anything about the file: `data/{name}` does, `{name}` does not.
fn is_told(path: &str) -> bool {
    path.split('/').any(|d| !matches!(d, "" | "." | "..") && !literals(d).concat().is_empty())
}

/// `path` as seen from the repo, when the code has it relative to `dir`.
pub fn under(dir: &str, path: &str) -> String {
    let mut out: Vec<&str> = dir.split('/').filter(|d| !d.is_empty()).collect();
    for d in path.split('/') {
        match d {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            d => out.push(d),
        }
    }
    out.join("/")
}

/// The parts of a name around each `{...}`.
fn literals(name: &str) -> Vec<&str> {
    let (mut out, mut rest) = (Vec::new(), name);
    while let Some((a, b)) = rest.split_once('{') {
        out.push(a);
        rest = b.split_once('}').map_or("", |(_, r)| r);
    }
    out.push(rest);
    out
}

/// Whether `file` can be `path`, folder by folder, with any text for each `{...}`.
fn fits(path: &str, file: &str) -> bool {
    path.split('/').count() == file.split('/').count() && path.split('/').zip(file.split('/')).all(|(p, f)| {
        let parts = literals(p);
        let [first, middle @ .., last] = &parts[..] else { return p == f };
        let Some(mut rest) = f.strip_prefix(first) else { return false };
        for m in middle {
            let Some(at) = rest.find(m) else { return false };
            rest = &rest[at + m.len()..];
        }
        rest.ends_with(last)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SURE: Option<Is> = Some(Is::Read(Sure::Confirmed));
    const LIKELY: Option<Is> = Some(Is::Read(Sure::Inferred));

    #[test]
    fn a_path_is_read_from_the_repo_or_from_the_package() {
        for path in ["{repo}/shop/data/prices.csv", "{CARGO_MANIFEST_DIR}/data/prices.csv", "{CARGO_MANIFEST_DIR}/../shop/data/prices.csv", "./data/prices.csv", "shop/data/prices.csv"] {
            assert_eq!(same(path, "shop", "shop/data/prices.csv"), SURE, "{path}");
        }
        for path in ["{repo}/data/prices.csv", "prices.csv", "data/prices", "old/data/prices.csv"] {
            assert_eq!(same(path, "shop", "shop/data/prices.csv"), None, "{path}");
        }
    }

    #[test]
    fn a_part_only_known_when_it_runs_makes_it_less_sure() {
        for path in ["data/{name}.csv", "data/{name}", "{CARGO_MANIFEST_DIR}/data/pri{x}.csv", "{root}/data/prices.csv", "/srv/data/prices.csv"] {
            assert_eq!(same(path, "", "data/prices.csv"), LIKELY.filter(|_| !path.starts_with("/srv")), "{path}");
        }
        assert_eq!(same("{dir}/prices.csv", "", "data/prices.csv"), Some(Is::Named));
        for path in ["{path}", "{dir}/{name}", "{CARGO_MANIFEST_DIR}/{name}", "data/{name}.json", "{dir}/costs.csv"] {
            assert_eq!(same(path, "", "data/prices.csv"), None, "{path}");
        }
    }
}
