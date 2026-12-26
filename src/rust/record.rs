//! `waterline record`: which functions each Rust test ran, kept beside the repo's git data. `--review` then lists the
//! tests that run a change from what they did, not from what the source allows. Nothing here runs without a record.

mod guard;
mod mark;
mod run;

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashMap as HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::changes;
use super::graph::Graph;
use super::read::What;
use super::workspace::Kind;
use crate::diff;

pub use guard::guard;
pub use run::{Asked, one_binary, run};

const FORMAT: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Record {
    format: u32,
    /// The commit whose tests ran.
    commit: String,
    /// What cargo was given besides. An older record does not say.
    #[serde(default)]
    cargo: Vec<String>,
    /// The functions that were marked, as ids.
    functions: Vec<String>,
    /// Those that a program ran without saying for which test: an index in `functions`.
    lost: Vec<u32>,
    /// By test, as `key` names it: what it ran, as indexes. A test that did not pass, or was not run, is not here.
    tests: BTreeMap<String, Vec<u32>>,
}

/// The package directory, the part of the cargo command that picks the target, and the test's name.
fn key(dir: &str, target: &str, test: &str) -> String {
    format!("{dir}|{target}|{test}")
}

/// Where the record is: a directory and a file name. A directory inside the repo that is analysed on its own has its own,
/// as its ids start there.
fn place(root: &Path) -> Result<(PathBuf, String)> {
    let within = root.ancestors().find(|d| d.join(".git").exists()).and_then(|top| root.strip_prefix(top).ok()).map(|p| p.to_string_lossy().replace(['/', '\\'], "%")).unwrap_or_default();
    let name = if within.is_empty() { "rust-tests.json".to_string() } else { format!("rust-tests-{within}.json") };
    Ok((diff::common_dir(root)?.join("waterline"), name))
}

/// What a record says about one review.
pub struct Known {
    pub commit: String,
    /// The profile it was built with: ` --release`. Empty: cargo's own.
    pub profile: String,
    /// How many commits HEAD has since. None: the record is of another branch.
    pub behind: Option<usize>,
    /// By test in the record: whether it ran a changed declaration.
    ran: HashMap<u32, bool>,
    /// Tests that ran code which has changed since the record: what they run now is not known.
    unsure: BTreeSet<u32>,
    /// Changed declarations, here or since the record, that it cannot speak about.
    pub open: Vec<u32>,
    /// Changed functions that it can speak about and that no test ran.
    pub idle: BTreeSet<u32>,
}

impl Known {
    /// The record of this repo, read for the change under review. None when there is none, or none that can be used.
    pub fn read(root: &Path, g: &Graph, changed: &[u32], base: Option<&str>) -> Option<Known> {
        let (dir, name) = place(root).ok()?;
        let text = std::fs::read(dir.join(name)).ok()?;
        let rec: Record = serde_json::from_slice(&text).ok().filter(|r: &Record| r.format == FORMAT)?;
        // Git runs beside the reading: it is most of the time this takes.
        let (since, behind) = std::thread::scope(|s| {
            let count = s.spawn(|| diff::git(root, &["rev-list", "--count", "--left-right", &format!("{}...HEAD", rec.commit)]));
            let since = if base == Some(&rec.commit) { Ok(changed.to_vec()) } else { changes::since(root, g, &rec.commit).map(|c| c.nodes) };
            let behind = count.join().ok().and_then(Result::ok).and_then(|t| t.split_once('\t').filter(|(there, _)| *there == "0")?.1.parse().ok());
            (since, behind)
        });
        let Ok(since) = since else {
            eprintln!("waterline: the record of what each test runs is of a commit that is gone ({}). `waterline record` makes a new one.", short(&rec.commit));
            return None;
        };
        Some(Known::of(g, changed, &since, rec, behind))
    }

    fn of(g: &Graph, changed: &[u32], since: &[u32], rec: Record, behind: Option<usize>) -> Known {
        let mut index: HashMap<&str, Vec<u32>> = HashMap::default();
        for (i, f) in rec.functions.iter().enumerate() {
            index.entry(f).or_default().push(i as u32);
        }
        let lost: BTreeSet<u32> = rec.lost.iter().copied().collect();
        let marks = Marks { g, index, lost };
        let mut open = Vec::new();
        let mut size = vec![(false, false); rec.functions.len()];
        for &n in since {
            match marks.of(n) {
                Some(v) => v.into_iter().for_each(|i| size[i as usize].1 = true),
                None => open.push(n),
            }
        }
        let mut told = Vec::new();
        for &n in changed {
            match marks.of(n) {
                Some(v) => {
                    v.iter().for_each(|&i| size[i as usize].0 = true);
                    told.push((n, v));
                }
                None => open.push(n),
            }
        }
        open.sort_unstable();
        open.dedup();
        // `cases::case_1`, which a macro makes, is a test of `cases`.
        let mut tests: HashMap<&str, Vec<&Vec<u32>>> = HashMap::default();
        let mut any = vec![false; rec.functions.len()];
        for (k, v) in &rec.tests {
            tests.entry(k).or_default().push(v);
            if let Some((parent, _)) = k.rsplit_once("::") {
                tests.entry(parent).or_default().push(v);
            }
            v.iter().for_each(|&i| any[i as usize] = true);
        }
        let (mut ran, mut unsure) = (HashMap::default(), BTreeSet::new());
        for n in (0..g.names.node_file.len() as u32).filter(|&n| super::proof::is_test(g, n)) {
            let Some(v) = test_key(g, n).and_then(|k| tests.get(k.as_str())) else { continue };
            let all = || v.iter().flat_map(|v| v.iter()).map(|&i| size[i as usize]);
            ran.insert(n, all().any(|(now, _)| now));
            if all().any(|(_, since)| since) {
                unsure.insert(n);
            }
        }
        let idle = told.into_iter().filter(|(n, v)| g.names.decl(*n).what == Some(What::Fn) && !v.iter().any(|&i| any[i as usize])).map(|(n, _)| n).collect();
        Known { profile: profile(&rec.cargo), commit: rec.commit, behind, ran, unsure, open, idle }
    }

    /// The test ran a changed declaration.
    pub fn ran(&self, test: u32) -> bool {
        self.ran.get(&test) == Some(&true)
    }

    /// The test ran none of the change, and nothing it ran has changed since. `open`: whether the source says that it
    /// can run something the record does not know.
    pub fn is_out(&self, test: u32, open: impl Fn(u32) -> bool) -> bool {
        self.ran.get(&test) == Some(&false) && !self.unsure.contains(&test) && !open(test)
    }

    /// What it runs now can differ from what the record says, or the record does not have it.
    pub fn is_unsure(&self, test: u32) -> bool {
        self.unsure.contains(&test) || !self.ran.contains_key(&test)
    }
}

/// The profile among arguments for cargo, with a space before it.
fn profile(cargo: &[String]) -> String {
    let mut args = cargo.iter().take_while(|a| *a != "--");
    while let Some(a) = args.next() {
        match a.as_str() {
            "-r" | "--release" => return " --release".into(),
            "--profile" => return args.next().map(|p| format!(" --profile {p}")).unwrap_or_default(),
            _ if a.starts_with("--profile=") => return format!(" {}", a.replacen('=', " ", 1)),
            _ => {}
        }
    }
    String::new()
}

pub fn short(commit: &str) -> &str {
    &commit[..commit.len().min(7)]
}

struct Marks<'a> {
    g: &'a Graph,
    index: HashMap<&'a str, Vec<u32>>,
    lost: BTreeSet<u32>,
}

impl Marks<'_> {
    /// The marked functions that stand for a declaration: itself, or those that use it when it has no mark, as a
    /// constant, a type or a `const fn` has none. None when they could miss a test.
    fn of(&self, n: u32) -> Option<Vec<u32>> {
        let (mut out, mut seen, mut todo) = (BTreeSet::new(), BTreeSet::from([n]), vec![n]);
        while let Some(n) = todo.pop() {
            if let Some(v) = self.index.get(self.g.names.id(n).as_str()) {
                if v.iter().any(|i| self.lost.contains(i)) {
                    return None;
                }
                out.extend(v);
                continue;
            }
            // A test newer than the record is listed as one it does not have.
            if super::proof::is_test(self.g, n) {
                continue;
            }
            let d = self.g.names.decl(n);
            let of_trait = d.in_trait.is_some() || self.g.names.trait_with(n).is_some() || d.path.contains(" as ");
            if of_trait || matches!(d.what, Some(What::Macro | What::Made) | None) {
                return None;
            }
            let before = todo.len();
            todo.extend(self.g.users(n).map(|u| u.from).filter(|&u| seen.insert(u)));
            // A function that nothing is known to use can still be run in a way the source does not show.
            if todo.len() == before && d.what == Some(What::Fn) && self.g.users(n).next().is_none() {
                return None;
            }
        }
        (!out.is_empty()).then(|| out.into_iter().collect())
    }
}

fn test_key(g: &Graph, n: u32) -> Option<String> {
    let names = &g.names;
    let k = &names.crates[names.modules[*names.of_file[names.node_file[n as usize] as usize].first()?].krate];
    let p = &g.ws.packages[k.package];
    let t = &p.targets[k.target];
    let target = match t.kind {
        Kind::Lib => "--lib".to_string(),
        Kind::Bin => format!("--bin {}", t.name),
        Kind::Test => format!("--test {}", t.name),
        Kind::Example => format!("--example {}", t.name),
        Kind::Bench | Kind::Build => return None,
    };
    Some(key(&p.dir, &target, &super::proof::name(g, n)?))
}

#[cfg(test)]
mod tests {
    use super::profile;

    #[test]
    fn the_profile_among_the_arguments_for_cargo() {
        let of = |args: &str| profile(&args.split_whitespace().map(String::from).collect::<Vec<_>>());
        assert_eq!(of("--features export"), "");
        assert_eq!(of("--features export -r"), " --release");
        assert_eq!(of("--release -p shop"), " --release");
        assert_eq!([of("--profile fast"), of("--profile=fast")], [" --profile fast", " --profile fast"]);
        assert_eq!(of("-- --release"), "");
    }
}
