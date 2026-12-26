//! From file to file: a command that writes a file again changes what the code that reads it does, and so the files that
//! this code writes, although no call links them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::body::Sure;
use super::data::{self, Full, Saved};
use super::graph::Graph;
use super::inputs::{self, Input};
use super::writers::{Again, Runs, Writer, pick};

#[derive(Default)]
pub struct Spread {
    /// The commands that write the files of the repo again.
    pub again: Vec<Again>,
    /// The code that reads those files, to go on from as if it had changed.
    pub readers: Vec<(u32, Sure)>,
}

/// The files that some code writes, with the commands that do.
type Files = BTreeMap<String, (BTreeSet<Writer>, Sure)>;

/// Where a file's new text can come from: None for the changed code, or a file that other code reads.
type From = Option<String>;

/// `nodes`: the changed code. `inputs`: the changed files. `saved`: what both reach.
pub fn find(g: &Graph, root: &Path, runs: &Runs, all: &[Full], saved: &[Saved], nodes: &[u32], inputs: &[Input]) -> Spread {
    let mut disk = Disk { g, root, runs, tracked: None, fit: BTreeMap::new() };
    let first = disk.files(saved);
    if first.is_empty() {
        return Spread::default();
    }
    let changed: BTreeMap<String, Vec<(u32, Sure)>> = inputs.iter().filter(|i| !i.read.is_empty()).map(|i| (i.file.clone(), i.read.iter().map(|r| (r.0, r.2)).collect())).collect();
    let mut gives: BTreeMap<From, Files> = BTreeMap::new();
    let mut readers = changed.clone();
    // Many files have the same readers.
    let mut known: BTreeMap<Vec<(u32, Sure)>, Files> = BTreeMap::new();
    let mut of = |disk: &mut Disk, by: &Vec<(u32, Sure)>| known.entry(by.clone()).or_insert_with(|| {
        let sure = |s: Sure| by.iter().filter(move |r| r.1 == s).map(|r| r.0).collect::<Vec<_>>();
        let reach = g.reach_too(&sure(Sure::Confirmed), &sure(Sure::Inferred));
        disk.files(&data::written(g, all, &by.iter().map(|r| r.0).collect::<Vec<_>>(), &reach))
    }).clone();
    let code = if changed.is_empty() { first } else { of(&mut disk, &nodes.iter().map(|&n| (n, Sure::Confirmed)).collect()) };
    gives.insert(None, code);
    for (f, by) in &changed {
        gives.insert(Some(f.clone()), of(&mut disk, by));
    }
    loop {
        let mut new: BTreeMap<String, Sure> = BTreeMap::new();
        for (f, (_, sure)) in gives.values().flatten().filter(|(f, _)| !readers.contains_key(*f)) {
            let s = new.entry(f.clone()).or_insert(*sure);
            *s = (*s).min(*sure);
        }
        if new.is_empty() {
            break;
        }
        for i in inputs::find(g, &new.keys().cloned().collect::<Vec<_>>()) {
            let mut by: Vec<(u32, Sure)> = i.read.iter().map(|r| (r.0, r.2.max(new[&i.file]))).collect();
            by.sort_unstable();
            by.dedup_by_key(|r| r.0);
            let files = if by.is_empty() { Files::new() } else { of(&mut disk, &by) };
            gives.insert(Some(i.file.clone()), files);
            readers.insert(i.file, by);
        }
        // A file that builds the code has no readers here.
        for f in new.into_keys() {
            readers.entry(f).or_default();
        }
    }
    let starts: Vec<From> = std::iter::once(None).chain(changed.keys().cloned().map(Some)).collect();
    // A command that writes a changed file only because that file changed, such as one that adds to it, would write over
    // the change. So it is not run at all, not even for the other files it writes.
    let over: BTreeSet<String> = changed.keys().filter(|f| writers(&gives, &starts, f).is_empty()).flat_map(|f| gives.values().filter_map(move |v| v.get(f))).flat_map(|(w, _)| w).map(|w| w.run.clone()).collect();
    if !over.is_empty() {
        for files in gives.values_mut() {
            files.retain(|_, (w, _)| {
                w.retain(|w| !over.contains(&w.run));
                !w.is_empty()
            });
        }
    }
    // Not by a command that is only here because the file itself is new: it reads what another writes first.
    let by: BTreeMap<&str, BTreeSet<&Writer>> = reached(&gives, &starts, None).into_iter().map(|f| (f, writers(&gives, &starts, f))).filter(|(_, w)| !w.is_empty()).collect();
    let mut out: BTreeMap<u32, Sure> = BTreeMap::new();
    for &(n, sure) in by.keys().filter(|f| !changed.contains_key(**f)).flat_map(|f| &readers[*f]) {
        let s = out.entry(n).or_insert(sure);
        *s = (*s).min(sure);
    }
    Spread { again: pick(g, &by), readers: out.into_iter().collect() }
}

/// The files written because of `starts`, without going on from `but`.
fn reached<'a>(gives: &'a BTreeMap<From, Files>, starts: &[From], but: Option<&str>) -> BTreeSet<&'a str> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut todo: Vec<From> = starts.to_vec();
    while let Some(from) = todo.pop() {
        if from.is_some() && from.as_deref() == but {
            continue;
        }
        for f in gives.get(&from).into_iter().flat_map(|v| v.keys()) {
            if seen.insert(f) {
                todo.push(Some(f.clone()));
            }
        }
    }
    seen
}

/// The commands that write `file` for another reason than its own new text.
fn writers<'a>(gives: &'a BTreeMap<From, Files>, starts: &[From], file: &str) -> BTreeSet<&'a Writer> {
    let live = reached(gives, starts, Some(file));
    let from = gives.iter().filter(|(from, _)| from.as_deref() != Some(file) && (starts.contains(from) || from.as_deref().is_some_and(|f| live.contains(f))));
    from.filter_map(|(_, v)| v.get(file)).flat_map(|(w, _)| w).collect()
}

/// Which files of the repo the paths in the code are.
struct Disk<'a> {
    g: &'a Graph,
    root: &'a Path,
    runs: &'a Runs<'a>,
    tracked: Option<String>,
    fit: BTreeMap<(String, String), Vec<String>>,
}

impl Disk<'_> {
    /// Only those that git tracks and that a command writes: a test cannot have another in every copy of the repo.
    fn files(&mut self, saved: &[Saved]) -> Files {
        let mut out = Files::new();
        for s in saved.iter().filter(|s| s.what == "file") {
            for way in s.ways.iter().filter(|w| inputs::is_anchored(&w.path)) {
                let writers = self.runs.of(way);
                if writers.is_empty() {
                    continue;
                }
                let dir = self.g.package(way.top).map_or("", |p| self.g.ws.packages[p].dir.as_str());
                let root = self.root;
                let tracked = self.tracked.get_or_insert_with(|| crate::diff::git(root, &["-c", "core.quotePath=false", "ls-files"]).unwrap_or_default());
                let fit = self.fit.entry((way.path.clone(), dir.to_string())).or_insert_with(|| tracked.lines().filter(|f| inputs::is_file(&way.path, dir, f)).map(String::from).collect());
                for f in fit.iter() {
                    let e = out.entry(f.clone()).or_insert_with(|| (BTreeSet::new(), s.sure));
                    e.0.extend(writers.iter().cloned());
                    e.1 = e.1.min(s.sure);
                }
            }
        }
        out
    }
}
