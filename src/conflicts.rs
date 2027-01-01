//! `--conflicts`: where one change set (one agent's work) reaches another's. A set is a git worktree's diff or a
//! declared list of files and declarations, or an open pull request (`--prs`). Each set is walked in its own graph; sets meet on declaration ids
//! (`file:name`), which hold no line number, so they match across branches.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use waterline_core::{Engine, INIT, LATER, MAYBE_LATER, SIDE_EFFECT, TYPE_ONLY, WHOLE};
use serde_json::{Value, json};

use crate::config::Config;
use crate::default_branch::{self, Ask};
use crate::graph::{self, Built};
use crate::shared::{Files, Place, Side};
use crate::unchanged::Unchanged;
use crate::{diff, report, routes, rust};

mod focus;
mod merge;
mod progress;
mod prs;
mod relies;
mod snapshot;
mod sql;

/// The levels a `--fail-on` can name, weakest last.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Same,
    BuildsOn,
}

pub struct Set {
    name: String,
    /// `worktree`, `pr`, `branch` or `declared`.
    source: &'static str,
    branch: Option<String>,
    path: Option<String>,
    /// The commit a worktree or pull request is on.
    head: Option<String>,
    pr: Option<PrInfo>,
    /// How many files it changes, when none is in the graph.
    outside: Option<usize>,
    /// With `--prs`: the files git cannot merge into the base.
    base_clash: Vec<String>,
    /// Migrations that it holds in an earlier form than the base.
    old_sql: Vec<String>,
    /// How many SQL files it changes.
    sql: usize,
    /// Ids of the declarations it changes.
    changed: BTreeSet<String>,
    /// Those of `changed` that pick a command or a route.
    picks: BTreeSet<String>,
    /// Ids of declarations it deletes, renames or moves away: gone from its branch, still used elsewhere.
    removed: BTreeSet<String>,
    /// Ids that are no change of their own (`unchanged`): code it moved word for word, where it was and where it is, and
    /// re-exports of the same code. Another set that changes one of them still meets this one.
    same: BTreeSet<String>,
    /// The changed files.
    files: BTreeSet<String>,
    /// The start line of each declaration id in this set's graph.
    lines: HashMap<String, u32>,
    /// files, declarations, unresolved imports, parse errors, build ms.
    graph: [usize; 5],
    /// Ids the changed code uses (forward, transitively), each with the chain from a changed declaration to it.
    uses: HashMap<String, Use>,
    /// Ids of the screens that draw the change, each with the platforms it runs it on (a `waterline_core` mask).
    screens: BTreeMap<String, u8>,
    /// Layouts that draw the change: file, platform, ids of the screens it wraps.
    layouts: Vec<(String, Option<String>, BTreeSet<String>)>,
    /// For a fork shared with another worktree past the base: what this set changes after it (ids, removed ids too).
    since: HashMap<String, Since>,
    /// The untracked files of a worktree with something uncommitted; `None` for a clean one.
    new: Option<Vec<String>>,
    /// Its summary came from the cache: no graph was built for it in this run.
    cached: bool,
}

#[derive(Clone)]
struct PrInfo {
    number: u64,
    url: Option<String>,
    draft: Option<bool>,
}

/// What a set changes after a fork point, what that code uses, and the screens and layouts that draw it.
struct Since {
    ids: BTreeSet<String>,
    same: BTreeSet<String>,
    uses: HashMap<String, Use>,
    screens: BTreeMap<String, u8>,
    layouts: Vec<(String, Option<String>, BTreeSet<String>)>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Use {
    /// Changed declaration first, the used declaration last.
    chain: Vec<String>,
    /// Why the use is weak, when it is: through a hub, only in a handler or effect, only types, a side-effect import.
    #[serde(with = "note")]
    note: Note,
}

/// A use's note. An alias, so serde does not take the `&'static str` for a borrow of its input.
type Note = Option<&'static str>;

/// Why the same declaration in two sets sets no order.
const PICKS: &str = "a choice of command or route";

/// The note of SQL that calls a function which another set changes. The database ends up the same whichever lands first,
/// so the two coordinate.
const ANY_ORDER: &str = "in any order";

/// The longest list that is shown whole, and how much is shown of a longer one.
const WHOLE_LIST: usize = 20;
const FIRST: usize = 10;

/// How many of a list to show, and the line that counts the rest.
fn first(n: usize, all: bool) -> (usize, Option<String>) {
    if all || n <= WHOLE_LIST { (n, None) } else { (FIRST, Some(format!("  +{} more (--all lists them)", n - FIRST))) }
}

/// The notes a use can carry, kept in the cache by their text.
const NOTES: [&str; 8] = ["via a hub", "types only", "later", "side-effect import", "timing unknown", rust::INFERRED, rust::STORED, rust::CHOICE];

mod note {
    pub fn serialize<S: serde::Serializer>(n: &Option<&'static str>, s: S) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(n, s)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<&'static str>, D::Error> {
        let n: Option<String> = serde::Deserialize::deserialize(d)?;
        n.map(|n| super::NOTES.iter().copied().find(|k| *k == n).ok_or_else(|| serde::de::Error::custom(format!("unknown note {n}"))))
            .transpose()
    }
}

enum Conflict {
    /// `picks`: the ids are lists of commands or routes alone, where each can have added its own.
    Same { a: usize, b: usize, ids: Vec<String>, picks: bool },
    /// Both change these too, in files that are byte-identical in both worktrees: nothing to coordinate.
    Shared { a: usize, b: usize, ids: Vec<String> },
    /// `set` changes code that uses what `on` changes.
    BuildsOn { set: usize, on: usize, id: String, chain: Vec<String>, note: Option<&'static str>, more: usize },
    /// Both draw on these screens. With `layout`: set `.0` draws layout `.1` (on platform `.2`), which wraps them;
    /// `.0` is `None` when both draw the layout, and `screens` is then empty (any screen under it shows both).
    Screen { a: usize, b: usize, screens: Vec<String>, layout: Option<(Option<usize>, String, Option<String>)> },
    /// Git cannot merge these files of the two: written by hand, and generated.
    Merge { a: usize, b: usize, files: Vec<String>, generated: Vec<String> },
    /// Two migrations define the same database object, of two sets or of a set and the base.
    Sql(Box<sql::Found>),
    /// One set relies on what the other changes, in any merge order.
    Relies(Box<relies::Found>),
    /// `upper`'s branch holds every commit of `lower`'s: it is stacked on it. Nothing else is compared for the pair.
    Stacked { upper: usize, lower: usize },
}

/// A declaration's id, as `--review` prints it: `file:name`, or the file for its top-level code.
fn id(built: &Built, nd: u32) -> String {
    let g = &built.graph;
    let f = &g.files[g.node_file[nd as usize] as usize];
    match g.node_name[nd as usize].as_str() {
        INIT | WHOLE => f.clone(),
        n => format!("{f}:{n}"),
    }
}

/// Everything the changed code uses, forward. First over strong edges (values, not through a hub), then over the
/// rest, so a node gets its strongest chain. Parent pointers give the chain.
fn uses(built: &Built, engine: &Engine, starts: &[u32]) -> HashMap<String, Use> {
    const WEAK: u32 = TYPE_ONLY | SIDE_EFFECT | LATER;
    let n = built.graph.node_name.len();
    let mut parent: Vec<Option<(u32, u32)>> = vec![None; n]; // (from, flags of the edge in)
    let mut seen = vec![false; n];
    let mut weak = vec![false; n];
    let mut q: VecDeque<u32> = VecDeque::new();
    for &s in starts {
        if !seen[s as usize] {
            seen[s as usize] = true;
            q.push_back(s);
        }
    }
    let is_start: HashSet<u32> = starts.iter().copied().collect();
    // Edges whose timing is unknown (a callback passed on as a prop or returned from a hook) are weak too.
    let maybe: HashSet<(u32, u32)> = built.graph.maybe.iter().copied().collect();
    // Pass 1: strong. A hub is reached but not walked through (unless it is itself changed).
    let mut order: Vec<u32> = Vec::new();
    while let Some(nd) = q.pop_front() {
        order.push(nd);
        if engine.is_hub(nd) && !is_start.contains(&nd) {
            continue;
        }
        for (to, fl) in engine.deps(nd) {
            if fl & WEAK == 0 && !maybe.contains(&(nd, to)) && !seen[to as usize] {
                seen[to as usize] = true;
                parent[to as usize] = Some((nd, fl));
                q.push_back(to);
            }
        }
    }
    // Pass 2: everything else, from every node reached so far.
    q.extend(order.iter().copied());
    while let Some(nd) = q.pop_front() {
        for (to, fl) in engine.deps(nd) {
            if !seen[to as usize] {
                seen[to as usize] = true;
                weak[to as usize] = true;
                parent[to as usize] = Some((nd, if maybe.contains(&(nd, to)) { fl | MAYBE_LATER } else { fl }));
                q.push_back(to);
            }
        }
    }
    let mut out: HashMap<String, Use> = HashMap::default();
    for nd in 0..n as u32 {
        if !seen[nd as usize] || is_start.contains(&nd) {
            continue;
        }
        let mut path = vec![nd];
        let mut flags = 0;
        let mut through_hub = false;
        let mut cur = nd;
        while let Some((p, fl)) = parent[cur as usize] {
            flags |= fl;
            if p != nd && !is_start.contains(&p) && engine.is_hub(p) {
                through_hub = true;
            }
            path.push(p);
            cur = p;
        }
        path.reverse();
        let note = if !weak[nd as usize] {
            None
        } else if through_hub {
            Some("via a hub")
        } else if flags & TYPE_ONLY != 0 {
            Some("types only")
        } else if flags & LATER != 0 {
            Some("later")
        } else if flags & SIDE_EFFECT != 0 {
            Some("side-effect import")
        } else if flags & MAYBE_LATER != 0 {
            Some("timing unknown")
        } else {
            Some("via a hub")
        };
        let key = id(built, nd);
        let chain: Vec<String> = path.iter().map(|&p| id(built, p)).collect();
        // Several nodes can share an id (top-level code and `*`): keep the strongest, then the shortest chain.
        let better = match out.get(&key) {
            None => true,
            Some(u) => (note.is_none(), std::cmp::Reverse(chain.len())) > (u.note.is_none(), std::cmp::Reverse(u.chain.len())),
        };
        if better {
            out.insert(key, Use { chain, note });
        }
    }
    out
}

/// Where a set comes from: its name, `worktree`, `pr` or `declared`, branch, path and commit.
struct Origin {
    name: String,
    source: &'static str,
    branch: Option<String>,
    path: Option<String>,
    head: Option<String>,
    pr: Option<PrInfo>,
}

/// What a change since one commit (`from`) reaches in one worktree's graph: the unit the cache keeps, the same for
/// `--conflicts` and the hook. It depends only on the commit, the uncommitted files, `from` and the config, never on
/// which worktree holds them, so worktrees and agents on the same state share it.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Part {
    /// Set when no graph was needed because nothing changed in it: the changed files git sees (0: none at all).
    outside: Option<usize>,
    changed: BTreeSet<String>,
    /// Those of `changed` that pick a command or a route.
    picks: BTreeSet<String>,
    removed: BTreeSet<String>,
    same: BTreeSet<String>,
    files: BTreeSet<String>,
    /// The start line of each id a finding can show: the changed ids and every hop of a chain.
    lines: HashMap<String, u32>,
    /// files, declarations, unresolved imports, parse errors, build ms.
    graph: [usize; 5],
    uses: HashMap<String, Use>,
    screens: BTreeMap<String, u8>,
    layouts: Vec<(String, Option<String>, BTreeSet<String>)>,
    /// For the hook: what the changed code uses directly, and the files that use it directly (see `direct`).
    direct: Vec<String>,
    dependents: Vec<String>,
}

fn summarize(rep: &report::Report, starts: &[u32], removed: BTreeSet<String>, same: BTreeSet<String>, files: BTreeSet<String>) -> Part {
    let (built, engine, ms) = (rep.built, rep.engine, rep.ms);
    let g = &built.graph;
    let impact = engine.impact(starts);
    let changed: BTreeSet<String> = starts.iter().map(|&s| id(built, s)).collect();
    let uses = uses(built, engine, starts);
    let wanted: HashSet<&str> =
        changed.iter().chain(&same).map(String::as_str).chain(uses.values().flat_map(|u| u.chain.iter().map(String::as_str))).collect();
    let mut lines = HashMap::default();
    for nd in 0..g.node_name.len() as u32 {
        let key = id(built, nd);
        if !wanted.contains(key.as_str()) || lines.contains_key(&key) {
            continue;
        }
        if let Some(l) = rep.line_of(nd) {
            lines.insert(key, l);
        }
    }
    let (direct, dependents) = direct(built, engine, starts);
    Part {
        outside: None,
        changed,
        picks: BTreeSet::new(),
        removed,
        same,
        files,
        lines,
        graph: [g.files.len(), g.node_name.len(), built.unresolved.len(), built.parse_errors.len(), ms as usize],
        uses,
        screens: impact
            .draws
            .iter()
            .map(|h| (g.screens[h.screen as usize].id.clone(), waterline_core::label_platforms(h.platform.as_deref())))
            .collect(),
        layouts: impact
            .layouts
            .iter()
            .filter(|h| matches!(h.tier, waterline_core::Tier::Draws))
            .map(|h| {
                let l = &g.layouts[h.layout as usize];
                let wraps = l.wraps.iter().map(|&s| g.screens[s as usize].id.clone()).collect();
                (g.files[l.file as usize].clone(), h.platform.clone(), wraps)
            })
            .collect(),
        direct,
        dependents,
    }
}

impl Part {
    /// Adds what the same change does in Rust code. No screen draws it.
    fn with_rust(mut self, w: rust::Work, size: [usize; 4]) -> Part {
        self.outside = None;
        self.changed.extend(w.changed);
        self.picks.extend(w.picks);
        self.removed.extend(w.removed);
        self.same.extend(w.same);
        self.files.extend(w.files);
        self.lines.extend(w.lines);
        self.uses.extend(w.uses.into_iter().map(|(id, chain, note)| (id, Use { chain, note })));
        self.direct.extend(w.direct);
        self.dependents.extend(w.dependents);
        for (to, n) in [0, 1, 3, 4].into_iter().zip(size) {
            self.graph[to] += n;
        }
        self
    }
}

fn to_set(o: Origin, p: Part, since: HashMap<String, Since>, new: Option<Vec<String>>, cached: bool) -> Set {
    Set {
        name: o.name,
        source: o.source,
        branch: o.branch,
        path: o.path,
        head: o.head,
        pr: o.pr,
        outside: p.outside,
        base_clash: Vec::new(),
        old_sql: Vec::new(),
        sql: 0,
        changed: p.changed,
        picks: p.picks,
        removed: p.removed,
        same: p.same,
        files: p.files,
        lines: p.lines,
        graph: p.graph,
        uses: p.uses,
        screens: p.screens,
        layouts: p.layouts,
        since,
        new,
        cached,
    }
}

/// What reading the worktrees of one repo shares: the cache, the base and the config.
struct Repo<'a> {
    root: PathBuf,
    cache: PathBuf,
    base: String,
    /// The base's commit; `None` when it names none (then nothing about it is kept).
    base_sha: Option<String>,
    config: Option<&'a Path>,
    config_text: Vec<u8>,
}

impl<'a> Repo<'a> {
    fn new(root: &Path, config: Option<&'a Path>, base: String) -> Result<Repo<'a>> {
        // A cache that cannot be made costs speed, not the result: every read misses and every write fails.
        let common = diff::common_dir(root)?;
        let cache = crate::cache::dir(&common).unwrap_or_else(|_| common.join("waterline").join("cache"));
        crate::cache::prune(&cache);
        let base_sha = diff::git(root, &["rev-parse", "--verify", "--quiet", &format!("{base}^{{commit}}")]).ok();
        let config_text = config.map(std::fs::read).transpose()?.unwrap_or_default();
        Ok(Repo { root: root.to_path_buf(), cache, base, base_sha, config, config_text })
    }

    /// `make`'s answer for (`what`, the base, `head`), kept when it is `Some`: only for answers that two commits fix.
    fn memo<T: serde::Serialize + serde::de::DeserializeOwned>(&self, what: &str, head: &str, make: impl FnOnce() -> Option<T>) -> Option<T> {
        let Some(b) = &self.base_sha else { return make() };
        let k = crate::cache::key(&[what.as_bytes(), b.as_bytes(), head.as_bytes()]);
        if let Some(v) = crate::cache::get(&self.cache, &k) {
            return Some(v);
        }
        let v = make()?;
        let _ = crate::cache::put(&self.cache, &k, &v);
        Some(v)
    }

    fn base_rev(&self) -> &str {
        self.base_sha.as_deref().unwrap_or(&self.base)
    }

    /// The commit `head` forked from the base at; `None` when they share no history.
    fn merge_base(&self, head: &str) -> Option<String> {
        self.memo("merge-base", head, || diff::git(&self.root, &["merge-base", self.base_rev(), head]).ok())
    }

    /// `head`'s commits past the base, newest first.
    fn past(&self, head: &str) -> Vec<String> {
        self.memo("rev-list", head, || {
            let range = format!("{}..{head}", self.base_rev());
            diff::git(&self.root, &["rev-list", "--topo-order", &range]).ok().map(|l| l.lines().map(String::from).collect())
        })
        .unwrap_or_default()
    }

    /// The parts of the worktree at `disk` (on `head`), or of `head` itself when it is `None`, since each of `froms`, each with whether it came from the
    /// cache, and the worktree's untracked files, `None` when it is clean. When the first part has no change in the graph, the rest are not
    /// made. A part another process is making is waited for, not made twice.
    fn parts(&self, disk: Option<&Path>, head: &str, froms: &[String]) -> Result<(Vec<(Part, bool)>, Option<Vec<String>>)> {
        use crate::cache;
        // A commit has no uncommitted state: it shares its parts with a clean worktree on it.
        let (dirty, clean, untracked) = match disk {
            Some(d) => state(d)?,
            None => (cache::Digest::new().hex(), true, Vec::new()),
        };
        let keys: Vec<String> = froms
            .iter()
            .map(|f| cache::key(&[b"part", &self.config_text, head.as_bytes(), dirty.as_bytes(), f.as_bytes()]))
            .collect();
        let load = || keys.iter().map(|k| cache::get::<Part>(&self.cache, k)).collect::<Vec<_>>();
        let done = |got: &[Option<Part>]| got[0].as_ref().is_some_and(|p| p.outside.is_some()) || got.iter().all(Option::is_some);
        let mut got = load();
        let mut lock = None;
        while !done(&got) && lock.is_none() {
            lock = cache::lock(&self.cache, &keys[0]);
            if lock.is_none() {
                cache::wait(&self.cache, &keys[0]);
                got = load();
            }
        }
        // Parts this process did not make, whether they were there at the start or another process made them.
        let hits: Vec<bool> = got.iter().map(Option::is_some).collect();
        if !done(&got) {
            use rayon::prelude::*;
            // A commit is checked out only here, when its parts are not kept, and removed after.
            let tree = match disk {
                Some(_) => None,
                None => Some(prs::Tree::checkout(&diff::common_dir(&self.root)?, head)?),
            };
            let made = tree.as_ref().map(prs::Tree::files);
            let wroot = disk.or(made.as_deref()).expect("a directory to read");
            let cfg = Config::load(wroot, self.config)?;
            // A cache that cannot be written costs speed, not the result.
            let put = |got: &mut Vec<Option<Part>>, i: usize, part: Part| -> Result<()> {
                cache::count(&cache::MISSES);
                let _ = cache::put(&self.cache, &keys[i], &part);
                got[i] = Some(part);
                Ok(())
            };
            // First without a graph: the parts whose changed files cannot be in it.
            let missing: Vec<usize> = (0..froms.len()).filter(|&i| got[i].is_none()).collect();
            let pre: Vec<Touched> = missing.par_iter().map(|&i| touched(wroot, &froms[i], &cfg, &untracked)).collect::<Result<_>>()?;
            let (mut need, mut app, mut crates) = (Vec::new(), false, false);
            for (i, t) in missing.into_iter().zip(pre) {
                match t {
                    Touched::Outside(n) => put(&mut got, i, Part { outside: Some(n), ..Part::default() })?,
                    Touched::Code { app: a, crates: c } => {
                        need.push(i);
                        app |= a;
                        crates |= c;
                    }
                }
            }
            // When the first part has nothing in the graph, the rest are not needed.
            if !need.is_empty() && got[0].as_ref().is_none_or(|p| p.outside.is_none()) {
                let _slot = BuildSlot::take();
                // Each language's graph only when code in it changed.
                let crates = if crates { rust::Reader::new(&cfg)? } else { None };
                let app = if app && !rust::is_all(&cfg) { Some(build(&cfg)?) } else { None };
                let engine = app.as_ref().map(|(built, _)| Engine::new(&built.graph));
                let made: Vec<Part> = need
                    .par_iter()
                    .map(|&i| -> Result<Part> {
                        let part = match (&app, &engine) {
                            (Some((built, ms)), Some(engine)) => app_part(wroot, &froms[i], &cfg, built, *ms, engine)?,
                            _ => Part { outside: Some(changed_files(wroot, &froms[i])), ..Part::default() },
                        };
                        Ok(match crates.as_ref().map(|c| Ok::<_, anyhow::Error>((c.since(&froms[i])?, c.size()))).transpose()? {
                            Some((Some(w), size)) => part.with_rust(w, size),
                            _ => part,
                        })
                    })
                    .collect::<Result<_>>()?;
                for (i, part) in need.into_iter().zip(made) {
                    put(&mut got, i, part)?;
                }
            }
        }
        drop(lock);
        let mut out = Vec::new();
        for (p, hit) in got.into_iter().zip(hits) {
            let Some(p) = p else { break };
            if hit {
                cache::count(&cache::HITS);
            }
            out.push((p, hit));
        }
        Ok((out, (!clean).then_some(untracked)))
    }
}

/// What the app's own code does in this change.
fn app_part(wroot: &Path, from: &str, cfg: &Config, built: &Built, ms: u128, engine: &Engine) -> Result<Part> {
    // Every `from` is a commit HEAD holds (its merge base with the base, or a fork point): what
    // changed is read against it as it is.
    let (diffed, gone) = rayon::join(|| diff::read(wroot, from, &cfg.sources, built), || removed(wroot, from, cfg, built));
    let (diffed, mut gone) = (diffed?, gone?);
    let rep = report::Report { cfg, built, engine, top: &diffed.top, ms, commit: String::new(), color: false };
    let starts = |u: &Unchanged| crate::from_diff(&rep, &diffed.touched, u).0;
    let found = crate::unchanged::find(&rep, &diffed.text, &diffed.touched, &starts(&Default::default()));
    let (starts, same) = (starts(&found), found.ids(built));
    // A file that lost all its top-level code has no node for it.
    gone.extend(diffed.top.iter().filter(|(f, t)| !t.gone.is_empty() && !built.top.contains_key(*f)).map(|(f, _)| f.clone()));
    Ok(if starts.is_empty() && gone.is_empty() && same.is_empty() {
        Part { outside: Some(changed_files(wroot, from)), ..Part::default() }
    } else {
        summarize(&rep, &starts, gone, same, diffed.touched.keys().cloned().collect())
    })
}

/// Files larger than this are known by their size and time, not read.
const BIG: u64 = 4 << 20;

/// A worktree's uncommitted state: a hash of what `git status` lists and of the current content of each file it names
/// (a second edit to a file already changed is a new state), whether it lists nothing, and the untracked files.
fn state(wroot: &Path) -> Result<(String, bool, Vec<String>)> {
    let text = diff::git(wroot, &["--no-optional-locks", "status", "--porcelain=v1", "-z", "-uall"])?;
    let mut d = crate::cache::Digest::new();
    let mut untracked = Vec::new();
    let mut clean = true;
    let mut it = text.split('\0').filter(|e| !e.is_empty());
    while let Some(e) = it.next() {
        clean = false;
        d.update(e.as_bytes());
        let (xy, path) = (e.get(..2).unwrap_or(""), e.get(3..).unwrap_or(""));
        // A rename or copy names its old path next.
        if (xy.contains('R') || xy.contains('C'))
            && let Some(old) = it.next()
        {
            d.update(old.as_bytes());
        }
        if xy == "??" {
            untracked.push(path.to_string());
        }
        // Content for changed tracked files and untracked code; size and time for the rest (untracked screenshots,
        // notes and reports can be thousands, and the graph reads none of them).
        let f = wroot.join(path);
        let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("");
        let read = xy != "??" || ext == "rs" || crate::resolve::CODE_EXT.contains(&ext);
        match std::fs::metadata(&f) {
            Ok(m) if read && m.is_file() && m.len() <= BIG => d.update(&std::fs::read(&f).unwrap_or_default()),
            Ok(m) => d.update(format!("{} {:?}", m.len(), m.modified().ok()).as_bytes()),
            Err(_) => d.update(b"gone"),
        }
    }
    Ok((d.hex(), clean, untracked))
}

/// The files the graph reads: code under the sources, not matched by `ignore` (tests, stories, mocks).
fn in_sources(cfg: &Config) -> Result<impl Fn(&str) -> bool + '_> {
    let mut ob = ignore::overrides::OverrideBuilder::new(&cfg.root);
    for g in &cfg.ignore {
        ob.add(&format!("!{g}"))?;
    }
    let ignored = ob.build()?;
    Ok(move |f: &str| {
        let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
        crate::resolve::CODE_EXT.contains(&ext)
            && !f.ends_with(".d.ts")
            && !ignored.matched(cfg.root.join(f), false).is_ignore()
            && cfg.sources.iter().any(|s| s.is_empty() || s == "." || f.starts_with(&format!("{}/", s.trim_end_matches('/'))))
    })
}

/// What the changed files can be in, before any graph is built.
enum Touched {
    /// In no graph: the number of changed files git sees (0: none).
    Outside(usize),
    /// In the app's graph (code it reads, or any asset an import may load), in the one of Rust code, or in both: the
    /// graph decides.
    Code { app: bool, crates: bool },
}

fn touched(wroot: &Path, from: &str, cfg: &Config, untracked: &[String]) -> Result<Touched> {
    // Without rename detection, a renamed file shows its old path too.
    let names = diff::git(wroot, &["--no-optional-locks", "diff", "--no-renames", "--name-only", from])?;
    let code = in_sources(cfg)?;
    let could = |f: &str| {
        let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
        code(f) || crate::resolve::ASSET_EXT.contains(&ext)
    };
    let mut files = names.lines().chain(untracked.iter().map(String::as_str));
    let (app, crates) = (files.clone().any(could), files.any(rust::is_target));
    Ok(if app || crates {
        Touched::Code { app, crates }
    } else {
        Touched::Outside(if names.is_empty() { 0 } else { changed_files(wroot, from) })
    })
}

/// Changes git sees that the graph does not hold (design files, docs, other packages), counted as `git diff
/// --name-only` lists them.
fn changed_files(wroot: &Path, from: &str) -> usize {
    diff::git(wroot, &["--no-optional-locks", "diff", "--name-only", from]).map(|o| o.lines().count()).unwrap_or(0)
}

/// How many worktrees are read at once. Reading a kept summary costs one `git status`; building one is bounded by
/// `BuildSlot`.
const READS: usize = 8;

/// How many graphs are built at once: `WATERLINE_JOBS`, else 4. Each holds a whole graph in memory while it builds.
fn builds() -> usize {
    std::env::var("WATERLINE_JOBS").ok().and_then(|j| j.parse().ok()).filter(|&j| j > 0).unwrap_or(4)
}

static BUILDING: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static FREED: std::sync::Condvar = std::sync::Condvar::new();

/// One of the `builds()` graphs that may be built at once, held while it is.
struct BuildSlot;

impl BuildSlot {
    fn take() -> BuildSlot {
        let mut n = BUILDING.lock().unwrap();
        while *n >= builds() {
            n = FREED.wait(n).unwrap();
        }
        *n += 1;
        BuildSlot
    }
}

impl Drop for BuildSlot {
    fn drop(&mut self) {
        *BUILDING.lock().unwrap() -= 1;
        FREED.notify_one();
    }
}

/// `f` on each item, at most `READS` at once; the results in item order. `each` sees the results so far after each
/// one finishes.
fn pool<T: Sync, R: Send>(items: &[T], f: impl Fn(usize, &T) -> R + Sync, each: impl Fn(&[Option<R>]) + Sync) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out: std::sync::Mutex<Vec<Option<R>>> = std::sync::Mutex::new(items.iter().map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..READS.min(items.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let r = f(i, item);
                    let mut o = out.lock().unwrap();
                    o[i] = Some(r);
                    each(&o);
                }
            });
        }
    });
    out.into_inner().unwrap().into_iter().map(|r| r.expect("every item ran")).collect()
}

struct Worktree {
    /// Empty for a pull request or a commit named with `--branch`: they are not checked out.
    path: PathBuf,
    branch: Option<String>,
    head: Option<String>,
    pr: Option<PrInfo>,
}

impl Worktree {
    /// What `--branch` names: a branch, one of the remote `origin`, or any commit.
    fn of_branch(root: &Path, name: &str) -> Result<Worktree> {
        let at = |n: &str| diff::git(root, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{n}^{{commit}}")]).ok();
        let Some(head) = at(name).or_else(|| at(&format!("origin/{name}"))) else {
            bail!("--branch {name}: no branch or commit has that name here (a branch on the remote: git fetch origin {name})");
        };
        Ok(Worktree { path: PathBuf::new(), branch: Some(name.to_string()), head: Some(head), pr: None })
    }

    /// Read from its commit, not from a directory.
    fn is_commit(&self) -> bool {
        self.path.as_os_str().is_empty()
    }

    fn of_pr(p: prs::Pr) -> Worktree {
        let pr = PrInfo { number: p.number, url: p.url, draft: p.draft };
        Worktree { path: PathBuf::new(), branch: p.branch, head: Some(p.head), pr: Some(pr) }
    }

    /// How a message names it: its path, or a pull request's number.
    fn shown(&self) -> String {
        if self.is_commit() { self.name() } else { self.path.display().to_string() }
    }

    /// Seconds since git last wrote this worktree's `HEAD` or `index`: a commit, checkout, add or status. Read from
    /// the files git keeps for it, so hundreds of worktrees cost no git command. Edits not yet seen by git do not
    /// count.
    fn idle(&self) -> Option<u64> {
        let dot = self.path.join(".git");
        let admin = if dot.is_dir() {
            dot
        } else {
            let text = std::fs::read_to_string(&dot).ok()?;
            let dir = PathBuf::from(text.trim().strip_prefix("gitdir: ")?);
            if dir.is_absolute() { dir } else { self.path.join(dir) }
        };
        let newest = ["HEAD", "index"]
            .iter()
            .filter_map(|f| std::fs::metadata(admin.join(f)).and_then(|m| m.modified()).ok())
            .max()?;
        std::time::SystemTime::now().duration_since(newest).ok().map(|d| d.as_secs())
    }

    fn name(&self) -> String {
        if let Some(p) = &self.pr {
            return format!("#{}", p.number);
        }
        self.branch.clone().unwrap_or_else(|| {
            self.path.file_name().map_or_else(|| self.path.display().to_string(), |n| n.to_string_lossy().into_owned())
        })
    }
}

/// The worktrees git knows, as `git worktree list` lists them: read from git's files when it can (with hundreds of
/// worktrees, `git worktree list` takes most of a second), else from git.
fn worktrees(root: &Path) -> Result<Vec<Worktree>> {
    if let Some(w) = diff::common_dir(root).ok().and_then(|c| read_worktrees(&c)) {
        return Ok(w);
    }
    let text = diff::git(root, &["worktree", "list", "--porcelain"])?;
    let mut out = Vec::new();
    for block in text.split("\n\n") {
        let mut path = None;
        let mut branch = None;
        let mut head = None;
        let mut skip = false;
        for ln in block.lines() {
            if let Some(p) = ln.strip_prefix("worktree ") {
                path = Some(PathBuf::from(p));
            } else if let Some(h) = ln.strip_prefix("HEAD ") {
                head = Some(h.to_string());
            } else if let Some(b) = ln.strip_prefix("branch ") {
                branch = Some(b.trim_start_matches("refs/heads/").to_string());
            } else if ln == "bare" || ln.starts_with("prunable") {
                skip = true;
            }
        }
        if let (Some(path), false) = (path, skip) {
            out.push(Worktree { path, branch, head, pr: None });
        }
    }
    Ok(out)
}

/// The worktrees under the common directory `common`, read from git's files in `git worktree list`'s order (the main
/// one first, the rest by path), leaving out those it calls prunable (their directory is gone). `None` for a layout
/// this does not read (a bare repo, the reftable ref store).
fn read_worktrees(common: &Path) -> Option<Vec<Worktree>> {
    if common.file_name()? != ".git" || common.join("reftable").exists() {
        return None;
    }
    let packed = std::fs::read_to_string(common.join("packed-refs")).unwrap_or_default();
    // A HEAD file: its branch (when it names one) and commit (none for a branch with no commit yet).
    let head_of = |file: &Path| -> Option<(Option<String>, Option<String>)> {
        let text = std::fs::read_to_string(file).ok()?;
        let text = text.trim();
        let Some(r) = text.strip_prefix("ref: ") else { return Some((None, Some(text.to_string()))) };
        let sha = std::fs::read_to_string(common.join(r))
            .ok()
            .map(|s| s.trim().to_string())
            .or_else(|| packed.lines().find_map(|l| l.strip_suffix(r)?.strip_suffix(' ').map(String::from)));
        Some((Some(r.trim_start_matches("refs/heads/").to_string()), sha))
    };
    let (branch, head) = head_of(&common.join("HEAD"))?;
    let mut out = vec![Worktree { path: common.parent()?.to_path_buf(), branch, head, pr: None }];
    let mut linked = Vec::new();
    for e in std::fs::read_dir(common.join("worktrees")).into_iter().flatten().flatten() {
        let admin = e.path();
        let Ok(gd) = std::fs::read_to_string(admin.join("gitdir")) else { continue };
        let raw = PathBuf::from(gd.trim());
        if !admin.join(&raw).exists() {
            continue;
        }
        let Some((branch, head)) = head_of(&admin.join("HEAD")) else { continue };
        // Written relative to the admin directory with `worktree.useRelativePaths`.
        let gd = if raw.is_absolute() { raw } else { admin.join(raw).canonicalize().ok()? };
        let path = gd.parent()?.to_path_buf();
        linked.push(Worktree { path, branch, head, pr: None });
    }
    // By the bytes of the path, as git sorts them (not by component).
    linked.sort_by(|a, b| a.path.as_os_str().as_encoded_bytes().cmp(b.path.as_os_str().as_encoded_bytes()));
    out.extend(linked);
    Some(out)
}

/// The graph of one checkout.
fn build(cfg: &Config) -> Result<(Built, u128)> {
    crate::cache::count(&crate::cache::BUILDS);
    let adapter = routes::adapter(cfg)?;
    let t0 = std::time::Instant::now();
    let built = graph::build(cfg, adapter.as_ref())?;
    Ok((built, t0.elapsed().as_millis()))
}

/// Declarations the worktree's changes remove: in a changed, deleted or renamed file's base version and not in its
/// current graph. Read with git's rename detection, from the base version of each such file.
fn removed(root: &Path, merge_base: &str, cfg: &Config, built: &Built) -> Result<BTreeSet<String>> {
    let status = diff::git(root, &["diff", "--name-status", "-M", "--no-color", merge_base])?;
    let in_sources = in_sources(cfg)?;
    let mut olds: Vec<&str> = Vec::new();
    for ln in status.lines() {
        let parts: Vec<&str> = ln.split('\t').collect();
        // M, D: the path itself; R: the old path, whose ids are all gone.
        let old = match parts.as_slice() {
            [k, p] if k.starts_with('M') || k.starts_with('D') => *p,
            [k, p, _] if k.starts_with('R') => *p,
            _ => continue,
        };
        // A modified file the graph does not hold is not app code; a deleted or renamed one is judged by its path.
        if !in_sources(old) || (parts.len() == 2 && parts[0].starts_with('M') && !built.ranges.contains_key(old)) {
            continue;
        }
        olds.push(old);
    }
    let mut out = BTreeSet::new();
    for (old, text) in olds.iter().zip(diff::blobs(root, merge_base, &olds)?) {
        let Some(text) = text else { continue };
        let m = crate::parse::parse(Path::new(old), &text, false);
        let now: HashSet<&str> = built.ranges.get(*old).map(|r| r.iter().map(|(n, _, _)| n.as_str()).collect()).unwrap_or_default();
        let names = m.decls.iter().map(|d| d.name.as_str()).chain(m.reexports.iter().map(|r| r.exported.as_str()));
        for n in names {
            if n != INIT && n != WHOLE && !now.contains(n) {
                out.insert(format!("{old}:{n}"));
            }
        }
    }
    Ok(out)
}

/// What reading one worktree gives: a set, or changes that are all outside the graph.
enum Left {
    Set(Box<Set>),
    Outside(usize),
}

pub struct Run {
    base: String,
    sets: Vec<Set>,
    /// Worktrees left out, and why.
    skipped: Vec<(String, String)>,
    /// Worktrees with nothing changed.
    clean: usize,
    /// Worktrees whose changes are all outside the graph: name, path, changed files.
    outside: Vec<(String, String, usize)>,
    conflicts: Vec<Conflict>,
    order: Vec<Vec<usize>>,
    coordinate: Vec<usize>,
    /// Sets that build on a set that coordinates: they land after those.
    after: Vec<Vec<usize>>,
    /// With `--prs`: what was listed.
    prs: Option<PrList>,
    /// With `--mine`: this worktree's set, when it has one. Only pairs with it are compared.
    mine: Option<Option<usize>>,
    /// With `--focus`: the planned set. Only pairs with it are compared.
    focus: Option<usize>,
    /// With `--focus`: this worktree's name, when its own changes were left out.
    own: Option<String>,
    /// The names of the `--set`s, for the hint of an empty `--mine`.
    planned: Vec<String>,
}

/// The pull requests `--prs` found: the repo, how many are compared, how many `--since` left out, and those that a
/// compared worktree (or, with `--focus`, this one) already holds.
struct PrList {
    repo: String,
    count: usize,
    older: usize,
    held: Vec<(String, String)>,
}

/// What to compare: worktrees picked by path or branch (or all of them), and planned sets as `NAME=FILE[:SYMBOL]`,
/// one target each; the same name again adds a target.
pub struct Select<'a> {
    pub worktrees: &'a [String],
    pub all: bool,
    /// Branches or commits that need no checkout.
    pub branches: &'a [String],
    /// With `all`: only worktrees with git activity in this many seconds.
    pub since: Option<u64>,
    pub sets: &'a [String],
    /// Compare only the pairs with the worktree waterline runs in.
    pub mine: bool,
    /// Compare only the pairs with this planned set (a name in `sets`).
    pub focus: Option<&'a str>,
    /// Compare these pull requests, or every open one when it is empty. Uses the network.
    pub prs: Option<&'a [u64]>,
    /// With `prs`: only those updated in this many seconds.
    pub prs_since: Option<u64>,
}

impl Select<'_> {
    pub fn is_empty(&self) -> bool {
        self.worktrees.is_empty() && self.branches.is_empty() && !self.all && self.sets.is_empty() && !self.mine && self.focus.is_none() && self.prs.is_none()
    }
}

pub const DAY: u64 = 24 * 3600;

/// The worktrees git knows, most recently active first, without building anything.
pub struct Discovery {
    total: usize,
    since: u64,
    active: Vec<(Worktree, u64)>,
}

pub fn discover(root: &Path, since: u64) -> Result<Discovery> {
    let all = worktrees(root)?;
    let total = all.len();
    let mut active: Vec<(Worktree, u64)> =
        all.into_iter().filter_map(|w| w.idle().filter(|&i| i <= since).map(|i| (w, i))).collect();
    active.sort_by_key(|(w, i)| (*i, w.path.clone()));
    Ok(Discovery { total, since, active })
}

fn ago(secs: u64) -> String {
    match secs {
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 172_800 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86_400),
    }
}

impl Discovery {
    pub fn text(&self) {
        println!(
            "{} worktrees; {} with git activity in the last {}:",
            self.total,
            self.active.len(),
            ago_span(self.since)
        );
        let w = self.active.iter().map(|(t, _)| t.name().len()).max().unwrap_or(0);
        for (t, i) in &self.active {
            println!("  {:w$}  {}  {}", t.name(), t.path.display(), ago(*i));
        }
        println!("Nothing is compared until you pick: --worktree PATH (repeat), --set NAME=FILE[:SYMBOL] (repeat), or --all-worktrees.");
    }

    pub fn json(&self) {
        let list: Vec<Value> = self
            .active
            .iter()
            .map(|(t, i)| json!({ "name": t.name(), "path": t.path.display().to_string(), "branch": t.branch, "head": t.head, "idle_seconds": i }))
            .collect();
        let v = json!({
            "schema": report::SCHEMA, "waterline": report::VERSION, "build": report::BUILD,
            "worktrees": self.total, "since_seconds": self.since, "active": list,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    }
}

fn ago_span(secs: u64) -> String {
    if secs >= 172_800 && secs % 86_400 == 0 { format!("{} days", secs / 86_400) } else { format!("{} h", secs.div_ceil(3600)) }
}

/// `24h`, `7d` or a number of hours, as seconds.
pub fn parse_since(s: &str) -> Result<u64, String> {
    let (n, unit) = match s.strip_suffix('d') {
        Some(n) => (n, 86_400),
        None => (s.strip_suffix('h').unwrap_or(s), 3600),
    };
    n.parse::<u64>().ok().and_then(|n| n.checked_mul(unit)).ok_or_else(|| format!("{s}: write hours (24h) or days (7d)"))
}

/// Builds the selected sets and compares them.
pub fn run(root: &Path, config: Option<&Path>, base: Option<&str>, pick: &Select) -> Result<Run> {
    let planned = crate::plan::planned(pick.sets)?;
    if let Some(f) = pick.focus
        && !planned.iter().any(|(n, _)| n == f)
    {
        let names: Vec<&str> = planned.iter().map(|(n, _)| n.as_str()).collect();
        let have = if names.is_empty() { String::new() } else { format!(" (planned: {})", names.join(", ")) };
        bail!("--focus {f}: name what it changes with --set {f}=FILE[:SYMBOL]{have}");
    }
    let progress = progress::Progress::start("listing the worktrees and branches");
    let fetched = match pick.prs {
        Some(named) => {
            progress.now("listing and fetching the pull requests".into());
            prs::prune(&diff::common_dir(root)?);
            // `base` in waterline.toml wins over the remote's default branch, as in every other command.
            let set = if base.is_some_and(|b| !b.is_empty()) { None } else { crate::config::base(root, config)? };
            Some(prs::fetch(root, named, pick.prs_since, set.as_deref())?)
        }
        None => None,
    };
    let base = match (base, &fetched) {
        (Some(b), _) if !b.is_empty() => b.to_string(),
        (_, Some(f)) => f.base.clone(),
        _ => default_branch::find(root, config, Ask::Always)?.0,
    };
    let repo = Repo::new(root, config, base.clone())?;
    let mut sets: Vec<Set> = Vec::new();
    let mut skipped = Vec::new();
    let mut clean = 0;
    let mut outside = Vec::new();
    let known = worktrees(root)?;
    let me = root.canonicalize()?;
    let is_me = |w: &Worktree| w.path.file_name() == me.file_name() && w.path.canonicalize().is_ok_and(|p| p == me);
    let mut chosen: Vec<&Worktree> = if pick.all {
        let active = |w: &Worktree| pick.since.is_none_or(|s| w.idle().is_some_and(|i| i <= s));
        // With `--mine`, this worktree is read even when it has been quiet.
        // With `--focus`, it is left out: the plan starts from it, so its own changes are no conflict.
        known.iter().filter(|w| if is_me(w) { pick.mine || (pick.focus.is_none() && active(w)) } else { active(w) }).collect()
    } else {
        let mut out = Vec::new();
        for want in pick.worktrees {
            let canon = Path::new(want).canonicalize().ok();
            let hit = known.iter().find(|w| {
                w.branch.as_deref() == Some(want.as_str()) || canon.as_ref().is_some_and(|c| w.path.canonicalize().ok().as_ref() == Some(c))
            });
            // Else the name the list shows (a detached worktree's directory), if only one has it.
            let by_name: Vec<&Worktree> = known.iter().filter(|w| w.name() == *want).collect();
            match (hit, by_name.as_slice()) {
                (Some(w), _) => out.push(w),
                (None, [w]) => out.push(*w),
                (None, []) => bail!("--worktree {want}: no worktree with that path, branch or name (see waterline --conflicts)"),
                (None, _) => bail!("--worktree {want}: several worktrees have that name; give its path"),
            }
        }
        out
    };
    let named = pick.branches.iter().map(|b| Worktree::of_branch(root, b)).collect::<Result<Vec<_>>>()?;
    chosen.extend(&named);
    let mut pr_list = None;
    let mut open: Vec<Worktree> = Vec::new();
    if let Some(f) = fetched {
        let mut list = PrList { repo: f.repo, count: 0, older: f.older, held: Vec::new() };
        // Work compared as a worktree is not compared again as its own pull request. A plan starts from this worktree.
        let here: Vec<&Worktree> =
            chosen.iter().copied().chain(known.iter().filter(|w| pick.focus.is_some() && is_me(w))).collect();
        for w in f.list.into_iter().map(Worktree::of_pr) {
            let holds = |t: &&&Worktree| {
                t.head == w.head
                    || (t.branch.is_some()
                        && t.branch == w.branch
                        && matches!((&t.head, &w.head), (Some(t), Some(p)) if repo.past(t).contains(p)))
            };
            match here.iter().find(holds) {
                Some(t) => list.held.push((w.name(), t.name())),
                None => open.push(w),
            }
        }
        list.count = open.len();
        pr_list = Some(list);
        chosen.extend(&open);
    }
    let mine_wt = if pick.mine { chosen.iter().position(|w| is_me(w)) } else { None };
    let own = if pick.focus.is_some() && pick.all { known.iter().find(|w| is_me(w)).map(Worktree::name) } else { None };
    // The commit a focused plan starts from.
    let start = match pick.focus {
        Some(_) => diff::git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok(),
        None => None,
    };
    // Two worktrees whose branches share commits past the base: each is also read against their fork point, so
    // changes both inherited do not count as a conflict.
    // One `git rev-list` per head lists its commits past the base, newest first (kept in the cache: two commits fix
    // it); two heads that share one have a fork past the base, and the first shared commit in that order is the fork
    // point. No git call per pair, so hundreds of worktrees stay cheap.
    let mut heads: Vec<&String> = chosen.iter().filter_map(|w| w.head.as_ref()).chain(&start).collect();
    heads.sort();
    heads.dedup();
    let lists = pool(&heads, |_, h| repo.past(h), |_| {});
    let past: HashMap<String, Vec<String>> = heads.iter().map(|h| (*h).clone()).zip(lists).collect();
    let mut holders: HashMap<&str, Vec<usize>> = HashMap::default();
    for (i, w) in chosen.iter().enumerate() {
        for c in w.head.as_ref().and_then(|h| past.get(h)).into_iter().flatten() {
            holders.entry(c.as_str()).or_default().push(i);
        }
    }
    let mut forks: Vec<BTreeSet<String>> = vec![BTreeSet::new(); chosen.len()];
    let mut fork_of: HashMap<(String, String), String> = HashMap::default();
    if let Some(hs) = &start {
        // A worktree that shares commits with the plan's start: what the plan already has is no conflict.
        let held: HashSet<&String> = past.get(hs).into_iter().flatten().collect();
        for (i, w) in chosen.iter().enumerate() {
            let Some(hi) = &w.head else { continue };
            if let Some(c) = past.get(hi).into_iter().flatten().find(|c| held.contains(c)) {
                forks[i].insert(c.clone());
                fork_of.insert((hi.clone(), hs.clone()), c.clone());
            }
        }
    }
    for (i, w) in chosen.iter().enumerate() {
        // With `--focus`, no two worktrees are compared.
        if pick.focus.is_some() {
            break;
        }
        let Some(hi) = &w.head else { continue };
        let mut met = HashSet::default();
        for c in past.get(hi).into_iter().flatten() {
            for &j in &holders[c.as_str()] {
                // Two worktrees can share a head, so pairs are counted by worktree, not by head. With `--mine`, only
                // pairs with this worktree are compared.
                if j == i || !met.insert(j) || mine_wt.is_some_and(|m| i != m && j != m) {
                    continue;
                }
                forks[i].insert(c.clone());
                if let Some(hj) = &chosen[j].head {
                    fork_of.entry((hi.clone(), hj.clone())).or_insert_with(|| c.clone());
                }
            }
        }
    }
    let read = |wi: usize, wt: &&Worktree| -> Result<Option<Left>> {
        let wroot = if wt.is_commit() { None } else { Some(wt.path.canonicalize()?) };
        // A worktree with no history in common with the base (another project checked out here) would show every
        // file as changed.
        let Some((head, from)) = wt.head.as_ref().and_then(|h| Some((h, repo.merge_base(h)?))) else {
            bail!("no history in common with {base}");
        };
        let froms: Vec<String> = std::iter::once(from).chain(forks[wi].iter().cloned()).collect();
        let (parts, new) = repo.parts(wroot.as_deref(), head, &froms)?;
        let mut parts = parts.into_iter();
        let (first, mut cached) = parts.next().expect("the first part");
        match first.outside {
            Some(0) => return Ok(None),
            // Its files can still conflict in a merge.
            Some(_) if pick.prs.is_some() || pick.focus.is_none() => {}
            Some(files) => return Ok(Some(Left::Outside(files))),
            None => {}
        }
        let mut lines = HashMap::default();
        let mut since = HashMap::default();
        for (mb, (p, hit)) in froms[1..].iter().zip(parts) {
            cached &= hit;
            lines.extend(p.lines);
            let ids = p.changed.into_iter().chain(p.removed).chain(p.same.iter().cloned()).collect();
            since.insert(mb.clone(), Since { ids, same: p.same, uses: p.uses, screens: p.screens, layouts: p.layouts });
        }
        let (source, path) = if wt.pr.is_some() {
            ("pr", None)
        } else if wt.is_commit() {
            ("branch", None)
        } else { ("worktree", Some(wt.path.display().to_string())) };
        let o = Origin { name: wt.name(), source, branch: wt.branch.clone(), path, head: wt.head.clone(), pr: wt.pr.clone() };
        let mut set = to_set(o, first, since, new, cached);
        set.lines.extend(lines);
        Ok(Some(Left::Set(Box::new(set))))
    };
    let mut mine = None;
    let mut focus = None;
    let reading = |done: usize| {
        let what = if chosen.iter().all(|w| w.pr.is_some()) { "pull requests" } else { "change sets" };
        progress.now(format!("reading {what}, {done} of {} done", chosen.len()));
    };
    reading(0);
    let got = pool(&chosen, read, |so_far| reading(so_far.iter().flatten().count()));
    progress.now(format!("comparing {} change sets", chosen.len() + planned.len()));
    for (wi, (wt, got)) in chosen.iter().zip(got).enumerate() {
        let shown = wt.shown();
        match got {
            Ok(Some(Left::Set(s))) => {
                if mine_wt == Some(wi) {
                    mine = Some(sets.len());
                }
                sets.push(*s)
            }
            Ok(Some(Left::Outside(files))) => outside.push((wt.name(), shown, files)),
            Ok(None) => clean += 1,
            Err(e) => skipped.push((shown, format!("{e:#}"))),
        }
    }
    if !planned.is_empty() {
        let cfg = Config::load(root, config)?;
        let is_app = |t: &&String| !rust::is_target(t);
        let app = if planned.iter().any(|(_, t)| t.iter().any(|t| is_app(&t))) { Some(build(&cfg)?) } else { None };
        let engine = app.as_ref().map(|(built, _)| Engine::new(&built.graph));
        let crates = if planned.iter().any(|(_, t)| t.iter().any(|t| !is_app(&t))) { rust::Reader::new(&cfg)? } else { None };
        for (name, targets) in &planned {
            let (code, rust): (Vec<String>, Vec<String>) = targets.iter().cloned().partition(|t| is_app(&t));
            let mut part = Part::default();
            if let (Some((built, ms)), Some(engine), false) = (&app, &engine, code.is_empty()) {
                let (starts, _) = crate::from_targets(root, &code, built, engine)?;
                let rep = report::Report { cfg: &cfg, built, engine, top: &crate::top_level::NONE, ms: *ms, commit: String::new(), color: false };
                part = summarize(&rep, &starts, BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
            }
            if !rust.is_empty() {
                let Some(c) = &crates else { bail!("--set {name}={}: no Cargo package found under {}", rust[0], root.display()) };
                part = part.with_rust(c.plan(&rust)?, c.size());
            }
            let focused = pick.focus == Some(name.as_str());
            if focused {
                focus = Some(sets.len());
            }
            let head = start.clone().filter(|_| focused);
            let o = Origin { name: name.clone(), source: "declared", branch: None, path: None, head, pr: None };
            sets.push(to_set(o, part, HashMap::default(), Some(Vec::new()), false));
        }
    }
    // Names must tell the sets apart. The focused set keeps the name it was asked by.
    let mut used: HashSet<String> = focus.iter().map(|&f: &usize| sets[f].name.clone()).collect();
    for (i, s) in sets.iter_mut().enumerate() {
        if focus == Some(i) {
            continue;
        }
        let mut name = s.name.clone();
        let mut c = 1;
        while !used.insert(name.clone()) {
            c += 1;
            name = format!("{}#{c}", s.name);
        }
        s.name = name;
    }
    // With `--mine` and no change of its own in the graph, there is nothing to compare.
    let mut conflicts = if pick.mine && mine.is_none() { Vec::new() } else { compare(root, &sets, &fork_of, &past, mine.or(focus)) };
    // A plan has no text yet, and a stacked pair has one side's commits in the other.
    if focus.is_none() && !(pick.mine && mine.is_none()) {
        let stacked: HashSet<(usize, usize)> = conflicts
            .iter()
            .filter_map(|c| if let Conflict::Stacked { upper, lower } = c { Some((*upper.min(lower), *upper.max(lower))) } else { None })
            .collect();
        let heads: HashSet<&String> = sets.iter().filter(|s| s.source != "declared").filter_map(|s| s.head.as_ref()).collect();
        let below = |head: &String| past.get(head).into_iter().flatten().filter(|c| *c != head && heads.contains(c)).map(String::as_str).collect();
        let sides: Vec<merge::Side> = sets
            .iter()
            .enumerate()
            .filter(|(_, s)| s.source != "declared")
            .filter_map(|(i, s)| {
                let disk = s.path.as_deref().map(Path::new).zip(s.new.as_deref());
                s.head.as_ref().map(|head| merge::Side { set: i, head, lands: s.pr.is_some() || s.source == "branch", below: below(head), disk })
            })
            .collect();
        let skip = |a: usize, b: usize| stacked.contains(&(a, b)) || mine.is_some_and(|m| a != m && b != m);
        let mut sql_files: Vec<(usize, usize)> = Vec::new();
        let mut in_sql = sql::All::default();
        let found = merge::read(&repo, &sides).and_then(|read| {
            sql_files = sides.iter().map(|s| s.set).zip(sql::counts(&read.files)).collect();
            in_sql = sql::find(&repo, &sides, &read, skip, |s| mine.is_none_or(|m| s == m))?;
            in_sql.conflicts.extend(relies::find(&repo, &sides, &read, skip)?);
            merge::find(&repo, &sides, &read, skip)
        });
        for (i, n) in sql_files {
            sets[i].sql = n;
        }
        conflicts.extend(in_sql.conflicts);
        for (i, files) in in_sql.behind {
            sets[i].old_sql = files;
        }
        for (i, id, line) in in_sql.lines {
            sets[i].lines.entry(id).or_insert(line);
        }
        match found {
            Ok(found) => {
                conflicts.extend(found.pairs);
                for (i, files) in found.base {
                    sets[i].base_clash = files;
                }
            }
            // The rest of the comparison still says something.
            Err(e) if pr_list.is_none() => eprintln!("waterline: files that git cannot merge, and migrations that replace each other, were not looked for. {e:#}"),
            Err(e) => return Err(e),
        }
    }
    if pr_list.is_none() {
        let left = leave_out(&mut sets, &mut conflicts, &mut mine);
        outside.extend(left);
    }
    let (order, coordinate, after) = order(sets.len(), &conflicts);
    let planned = planned.into_iter().map(|(n, _)| n).collect();
    let mine = pick.mine.then_some(mine);
    let mut run = Run { base, sets, skipped, clean, outside, conflicts, order, coordinate, after, prs: pr_list, mine, focus, own, planned };
    if let Some(f) = focus {
        run.focus_layers(f);
    }
    Ok(run)
}

/// Takes out the worktrees that change nothing in the graph, no SQL, and that git merges with all others: name, path, files.
fn leave_out(sets: &mut Vec<Set>, conflicts: &mut Vec<Conflict>, mine: &mut Option<usize>) -> Vec<(String, String, usize)> {
    let met = |c: &Conflict| match c {
        Conflict::Merge { a, b, .. } => Some([*a, *b]),
        Conflict::Relies(f) => Some([f.set, f.on]),
        _ => None,
    };
    let met: HashSet<usize> = conflicts.iter().filter_map(met).flatten().collect();
    let (mut place, mut out, mut kept) = (Vec::new(), Vec::new(), Vec::new());
    for (i, s) in std::mem::take(sets).into_iter().enumerate() {
        match s.outside {
            Some(files) if s.sql == 0 && !met.contains(&i) => {
                out.push((s.name, s.path.unwrap_or_default(), files));
                place.push(None);
            }
            _ => {
                place.push(Some(kept.len()));
                kept.push(s);
            }
        }
    }
    *sets = kept;
    *mine = mine.and_then(|m| place[m]);
    conflicts.retain_mut(|c| {
        let of: Vec<&mut usize> = match c {
            Conflict::Sql(f) => f.sets.iter_mut().flatten().collect(),
            Conflict::Relies(f) => vec![&mut f.set, &mut f.on],
            Conflict::Same { a, b, .. } | Conflict::Shared { a, b, .. } | Conflict::Merge { a, b, .. } => vec![a, b],
            Conflict::BuildsOn { set: a, on: b, .. } | Conflict::Stacked { upper: a, lower: b } => vec![a, b],
            Conflict::Screen { a, b, layout, .. } => [a, b].into_iter().chain(layout.as_mut().and_then(|l| l.0.as_mut())).collect(),
        };
        of.into_iter().all(|i| place[*i].map(|p| *i = p).is_some())
    });
    out
}

/// Compares every pair of sets, or with `only` the pairs with that set. `past` holds each head's commits past the
/// base: one branch holds another's head when its list does.
fn compare(
    root: &Path,
    sets: &[Set],
    fork_of: &HashMap<(String, String), String>,
    past: &HashMap<String, Vec<String>>,
    only: Option<usize>,
) -> Vec<Conflict> {
    let mut out = Vec::new();
    let mut screens = Vec::new();
    let mut files = Files::default();
    // A commit past the base is in `y`'s history when `y`'s list holds it; one that is not past the base is asked of git.
    let holds = |x: &String, y: &String| {
        x != y
            && match past.get(x).is_some_and(|l| l.contains(x)) {
                true => past.get(y).is_some_and(|l| l.contains(x)),
                false => diff::git(root, &["merge-base", "--is-ancestor", x, y]).is_ok(),
            }
    };
    // A lower worktree with uncommitted work holds more than its commits: compare it as any other set.
    let clean = |s: &Set| s.source != "declared" && s.new.is_none();
    for a in 0..sets.len() {
        for b in a + 1..sets.len() {
            if only.is_some_and(|m| a != m && b != m) {
                continue;
            }
            if let (Some(ha), Some(hb)) = (&sets[a].head, &sets[b].head) {
                let stacked = if clean(&sets[a]) && holds(ha, hb) {
                    Some((b, a))
                } else if clean(&sets[b]) && holds(hb, ha) {
                    Some((a, b))
                } else {
                    None
                };
                if let Some((upper, lower)) = stacked {
                    out.push(Conflict::Stacked { upper, lower });
                    continue;
                }
            }
            // Past a shared fork, only what each changed after it counts.
            let mb = match (&sets[a].head, &sets[b].head) {
                (Some(ha), Some(hb)) => fork_of.get(&(ha.clone(), hb.clone())),
                _ => None,
            };
            let since = |x: usize| mb.and_then(|m| sets[x].since.get(m));
            let touched = |x: usize| -> BTreeSet<&String> {
                match since(x) {
                    Some(s) => s.ids.iter().collect(),
                    None => sets[x].changed.iter().chain(&sets[x].removed).chain(&sets[x].same).collect(),
                }
            };
            let (ta, tb) = (touched(a), touched(b));
            let ids: Vec<String> = ta.intersection(&tb).map(|s| (*s).clone()).collect();
            // A planned set has no content of its own to compare.
            let place = |x: usize| match (sets[x].source, &sets[x].path, &sets[x].head) {
                ("pr" | "branch", _, Some(head)) => Some(Place::Commit(root, head)),
                (_, Some(path), _) => Some(Place::Disk(Path::new(path))),
                _ => None,
            };
            // Moved code still has a declaration where it is now.
            let kept = |x: usize| -> BTreeSet<&String> { sets[x].changed.iter().chain(sets[x].same.difference(&sets[x].removed)).collect() };
            let (ids, shared) = match (place(a), place(b)) {
                (Some(pa), Some(pb)) if !ids.is_empty() => {
                    let sa = Side { set: a, place: pa, touched: &ta, kept: &kept(a) };
                    let sb = Side { set: b, place: pb, touched: &tb, kept: &kept(b) };
                    files.split(&sa, &sb, ids)
                }
                _ => (ids, Vec::new()),
            };
            // When all that one set changes is shared, the screens it draws on say nothing more.
            let mut linked = !ids.is_empty() || (!shared.is_empty() && shared.len() == ta.len().min(tb.len()));
            if !ids.is_empty() {
                let picks = ids.iter().all(|i| sets[a].picks.contains(i) && sets[b].picks.contains(i));
                out.push(Conflict::Same { a, b, ids, picks });
            }
            if !shared.is_empty() {
                out.push(Conflict::Shared { a, b, ids: shared });
            }
            for (set, on) in [(a, b), (b, a)] {
                let mine = touched(set);
                let mut hits: Vec<(&String, &Use)> = touched(on)
                    .into_iter()
                    .filter(|k| !mine.contains(*k))
                    // Past a shared fork, only chains from changes made after it.
                    .filter_map(|k| since(set).map_or(&sets[set].uses, |s| &s.uses).get(k).map(|u| (k, u)))
                    .filter(|(k, u)| !since(on).map_or(&sets[on].same, |s| &s.same).contains(*k) || breaks(&sets[on], k, u))
                    .collect();
                if hits.is_empty() {
                    continue;
                }
                // A weak use alone still leaves the shared screens to check.
                linked |= hits.iter().any(|(_, u)| u.note.is_none());
                hits.sort_by_key(|(k, u)| (u.note.is_some(), u.chain.len(), (*k).clone()));
                let (k, u) = hits[0];
                out.push(Conflict::BuildsOn {
                    set,
                    on,
                    id: k.clone(),
                    chain: u.chain.clone(),
                    note: u.note,
                    more: hits.len() - 1,
                });
            }
            if !linked {
                // A screen both draw, on platforms that meet: an iOS-only and a web-only change never show together.
                // Past a shared fork, only what the changes made after it draw on.
                let drawn = |x: usize| since(x).map_or(&sets[x].screens, |s| &s.screens);
                let layouts = |x: usize| since(x).map_or(&sets[x].layouts, |s| &s.layouts);
                let on = |x: usize, id: &String, mask: u8| drawn(x).get(id).is_some_and(|m| m & mask != 0);
                let shared: Vec<String> =
                    drawn(a).iter().filter(|(id, m)| on(b, id, **m)).map(|(id, _)| id.clone()).collect();
                if !shared.is_empty() {
                    screens.push(Conflict::Screen { a, b, screens: shared, layout: None });
                } else {
                    // A layout one set draws wraps screens the other draws (or the other draws it too).
                    'found: for (x, y) in [(a, b), (b, a)] {
                        for (file, platform, wraps) in layouts(x) {
                            let mask = waterline_core::label_platforms(platform.as_deref());
                            let shared: Vec<String> = wraps.iter().filter(|id| on(y, id, mask)).cloned().collect();
                            if !shared.is_empty() {
                                let layout = Some((Some(x), file.clone(), platform.clone()));
                                screens.push(Conflict::Screen { a, b, screens: shared, layout });
                                break 'found;
                            }
                            // Both draw the layout, on platforms that meet (no platform is every platform): any screen
                            // under it shows both, so none is listed (the root layout wraps every screen).
                            let meets = |p: &Option<String>| waterline_core::label_platforms(p.as_deref()) & mask != 0;
                            if layouts(y).iter().any(|(f, p, _)| f == file && meets(p)) {
                                let layout = Some((None, file.clone(), platform.clone()));
                                screens.push(Conflict::Screen { a, b, screens: Vec::new(), layout });
                                break 'found;
                            }
                        }
                    }
                }
            }
        }
    }
    out.extend(screens);
    out
}

/// Land a set before the sets that build or are stacked on it. Sets that change the same declaration, or build on
/// each other in a cycle, get no order: they coordinate, and the sets that build on them land after. Returns layers
/// (each runs in parallel), the sets that coordinate, and the sets that wait for them.
fn order(n: usize, conflicts: &[Conflict]) -> (Vec<Vec<usize>>, Vec<usize>, Vec<Vec<usize>>) {
    let mut coord: BTreeSet<usize> = BTreeSet::new();
    let mut before: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n]; // before[x]: sets x waits for
    for c in conflicts {
        match c {
            // Which entry goes first in a list of commands says nothing of the rest.
            Conflict::Same { picks: true, .. } => {}
            Conflict::Same { a, b, .. } => {
                coord.insert(*a);
                coord.insert(*b);
            }
            // A weak use (through a hub, only in a handler, only types) is reported but sets no order.
            Conflict::BuildsOn { set, on, note: None, .. } => {
                before[*set].insert(*on);
            }
            Conflict::BuildsOn { set, on, note: Some(ANY_ORDER), .. } => coord.extend([*set, *on]),
            Conflict::BuildsOn { .. } => {}
            Conflict::Sql(f) => {
                if let [Some(a), Some(b)] = f.sets {
                    coord.extend([a, b]);
                }
            }
            // Neither order helps.
            Conflict::Relies(f) => coord.extend([f.set, f.on]),
            Conflict::Stacked { upper, lower } => {
                before[*upper].insert(*lower);
            }
            // Lines that clash say nothing of which goes first: the second one is rebased, in any order.
            Conflict::Screen { .. } | Conflict::Merge { .. } | Conflict::Shared { .. } => {}
        }
    }
    // Layers of sets whose waits are all done; `done` starts with what may be taken as landed.
    let layers_from = |done: &mut BTreeSet<usize>, skip: &BTreeSet<usize>| {
        let mut layers = Vec::new();
        loop {
            let layer: Vec<usize> =
                (0..n).filter(|x| !done.contains(x) && !skip.contains(x) && before[*x].is_subset(done)).collect();
            if layer.is_empty() {
                return layers;
            }
            done.extend(layer.iter().copied());
            layers.push(layer);
        }
    };
    let mut done = BTreeSet::new();
    let layers = layers_from(&mut done, &coord);
    // Then what waits for the sets that coordinate.
    // Sets left over that wait on themselves through others are in a cycle: they coordinate too.
    let left: BTreeSet<usize> = (0..n).filter(|x| !done.contains(x) && !coord.contains(x)).collect();
    let in_cycle = |x: usize| {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<usize> = before[x].iter().copied().filter(|p| left.contains(p)).collect();
        while let Some(p) = stack.pop() {
            if p == x {
                return true;
            }
            if seen.insert(p) {
                stack.extend(before[p].iter().copied().filter(|q| left.contains(q)));
            }
        }
        false
    };
    let cycle: Vec<usize> = left.iter().copied().filter(|&x| in_cycle(x)).collect();
    coord.extend(cycle);
    // Then what waits for the sets that coordinate.
    let mut done_after = done.clone();
    done_after.extend(coord.iter().copied());
    let after = layers_from(&mut done_after, &coord);
    (layers, coord.into_iter().collect(), after)
}

impl Run {
    /// A worktree that could not be read also fails the gate: its conflicts are unknown.
    pub fn fails(&self, level: Level) -> bool {
        !self.skipped.is_empty() || self.conflicts.iter().any(|c| match c {
            Conflict::Same { .. } | Conflict::Merge { .. } | Conflict::Sql(_) => true,
            Conflict::Relies(_) => level == Level::BuildsOn,
            Conflict::BuildsOn { note, .. } => level == Level::BuildsOn && matches!(note, None | Some(ANY_ORDER)),
            Conflict::Screen { .. } | Conflict::Stacked { .. } | Conflict::Shared { .. } => false,
        })
    }

    fn names(&self, xs: &[usize]) -> String {
        let names: Vec<&str> = xs.iter().map(|&x| self.sets[x].name.as_str()).collect();
        match names.as_slice() {
            [] => String::new(),
            [one] => one.to_string(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        }
    }

    /// `id@line` when the set's graph knows the line.
    fn at(&self, set: usize, id: &str) -> String {
        match self.sets[set].lines.get(id) {
            Some(l) => format!("{id}@{l}"),
            None => id.to_string(),
        }
    }

    fn hop(&self, set: usize, id: &str) -> Value {
        json!({ "id": id, "line": self.sets[set].lines.get(id) })
    }

    /// Why a set's findings can be incomplete: a graph with unresolved imports or files that failed to parse.
    fn uncertain(&self) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        for (i, s) in self.sets.iter().enumerate() {
            let [_, _, unresolved, parse_errors, _] = s.graph;
            if unresolved > 0 {
                out.push((i, format!("{unresolved} unresolved imports: a chain through them is not seen")));
            }
            if parse_errors > 0 {
                out.push((i, format!("{parse_errors} files failed to parse: their uses are not seen")));
            }
        }
        out
    }

    /// Sets with no stacked, same, shared, merge or builds-on finding: they can go ahead in parallel.
    fn independent(&self) -> Vec<usize> {
        let mut linked = BTreeSet::new();
        for c in &self.conflicts {
            match c {
                Conflict::Same { a, b, .. }
                | Conflict::Shared { a, b, .. }
                | Conflict::Merge { a, b, .. }
                | Conflict::Stacked { upper: a, lower: b }
                | Conflict::BuildsOn { set: a, on: b, .. } => {
                    linked.insert(*a);
                    linked.insert(*b);
                }
                Conflict::Sql(f) => linked.extend(f.sets.iter().flatten()),
                Conflict::Relies(f) => linked.extend([f.set, f.on]),
                Conflict::Screen { .. } => {}
            }
        }
        // With `--focus`, the others are not compared with each other: only the plan can be called independent.
        (0..self.sets.len()).filter(|i| !linked.contains(i) && self.focus.is_none_or(|f| f == *i)).collect()
    }

    /// Sets that change SQL and that the report would let go ahead: independent, or in parallel with another such set.
    fn partly(&self) -> Vec<usize> {
        let sql = |i: &usize| self.sets[*i].sql > 0;
        let mut out: BTreeSet<usize> = self.independent().into_iter().filter(sql).collect();
        for l in self.order.iter().chain(&self.after) {
            let both: Vec<usize> = l.iter().copied().filter(sql).collect();
            // With `--focus`, the others are not compared with each other.
            if both.len() > 1 && self.focus.is_none_or(|f| both.contains(&f)) {
                out.extend(both);
            }
        }
        out.into_iter().collect()
    }

    fn order_line(&self) -> Option<String> {
        if self.sets.len() < 2 {
            return None;
        }
        if let Some(f) = self.focus {
            return self.focus_order(f);
        }
        let parts: Vec<String> = self
            .order
            .iter()
            .map(|l| if l.len() > 1 { format!("{} in parallel", self.names(l)) } else { self.names(l) })
            .collect();
        let mut line = String::new();
        if !parts.is_empty() {
            line = format!("Suggested order: {}", parts.join(", then "));
        }
        if !self.coordinate.is_empty() {
            if !line.is_empty() {
                line.push_str("; ");
            }
            line.push_str(&format!(
                "coordinate {} (same declaration{}, or each builds on the other)",
                self.names(&self.coordinate),
                if self.sql().any(|f| f.sets[1].is_some() && f.sets[0].is_some()) { " or database object" } else { "" }
            ));
            if !self.after.is_empty() {
                let waits: Vec<String> = self.after.iter().map(|l| self.names(l)).collect();
                line.push_str(&format!("; after them: {}", waits.join(", then ")));
            }
        }
        if self.conflicts.iter().any(|c| matches!(c, Conflict::Merge { .. })) {
            line.push_str("; land a pair git cannot merge one at a time, and rebase the second");
        }
        line.push_str(" (advisory: a chain proves use, not that landing first is safe)");
        Some(line)
    }

    fn sql(&self) -> impl Iterator<Item = &sql::Found> {
        self.conflicts.iter().filter_map(|c| if let Conflict::Sql(f) = c { Some(&**f) } else { None })
    }

    fn sql_text(&self) {
        let n = self.sql().count();
        if n > 0 {
            println!("\nSame database object in two migrations, which Git merges without a word: {n}");
            for f in self.sql() {
                for l in f.lines(|i| self.sets[i].name.clone(), &self.base) {
                    println!("{l}");
                }
            }
        }
    }

    fn behind_text(&self) {
        let old: Vec<&Set> = self.sets.iter().filter(|s| !s.old_sql.is_empty()).collect();
        if !old.is_empty() {
            println!("\nBehind: holds migrations that {} has with another text (rebase first; these were not compared with the other sets): {}", self.base, old.len());
            for s in old {
                println!("  {}   {}", s.name, cut(&s.old_sql, 3));
            }
        }
    }

    /// What to run instead when `--mine` has no change to compare: the plan is checked with `--focus`.
    fn mine_hint(&self) -> Option<String> {
        if self.mine != Some(None) {
            return None;
        }
        Some(match self.planned.as_slice() {
            [] => "--mine compares only edits already made here. To check a plan before its first edit: \
                   waterline --conflicts --focus NAME --set NAME=FILE[:SYMBOL]"
                .to_string(),
            [first, ..] => format!(
                "--mine compares only edits already made here, so --set {first} was not checked. To check it: \
                 the same command with --focus {first} in place of --mine"
            ),
        })
    }

    fn set_line(&self, i: usize, w: usize) {
        let s = &self.sets[i];
        let from = match (&s.pr, &s.path) {
            (Some(p), _) => {
                let draft = if p.draft == Some(true) { " (draft)" } else { "" };
                format!("{}{draft}", s.branch.as_deref().unwrap_or("pull request"))
            }
            (None, Some(path)) => path.clone(),
            (None, None) if s.source == "branch" => "branch".to_string(),
            (None, None) => "declared".to_string(),
        };
        if let Some(files) = s.outside {
            println!("  {:w$}  {from}  {files} changed files, none in the graph: checked only for merge conflicts and text that clashes", s.name);
            return;
        }
        let gone = if s.removed.is_empty() { String::new() } else { format!(", {} removed", s.removed.len()) };
        let same = if s.same.is_empty() { String::new() } else { format!(", {} only moved or re-exported", s.same.difference(&s.removed).count()) };
        // Rust code is drawn by no screen.
        let screens = if s.screens.is_empty() && s.changed.iter().chain(&s.removed).all(|i| rust::is_target(i)) { String::new() } else { format!(", draws on {} screens", s.screens.len()) };
        println!("  {:w$}  {from}  {} declarations{gone}{same}{screens}", s.name, s.changed.len());
    }

    /// The pull requests listed and left out, and the sets with no changes.
    fn left_out(&self) {
        if let Some(p) = &self.prs {
            let older = if p.older > 0 { format!(", {} more not updated in the --since span", p.older) } else { String::new() };
            println!("  ({} pull requests of {}{older})", p.count + p.held.len(), p.repo);
            for (pr, by) in &p.held {
                println!("  ({pr} left out: the worktree {by} holds it)");
            }
        }
        if self.clean > 0 {
            println!("  ({} {} with no changes left out)", self.clean, if self.prs.is_some() { "worktrees or pull requests" } else { "worktrees" });
        }
    }

    fn head(&self, all: bool) {
        let w = self.sets.iter().map(|s| s.name.len()).max().unwrap_or(0);
        println!("base {}, {} change sets", self.base, self.sets.len());
        let (show, rest) = first(self.sets.len(), all);
        for i in 0..show {
            self.set_line(i, w);
        }
        rest.iter().for_each(|l| println!("{l}"));
        self.left_out();
        for (n, p, files) in &self.outside {
            println!("  left out {n}  {p}: {files} changed files, none in the graph");
        }
        for (p, why) in &self.skipped {
            println!("  skipped {p}: {why}");
        }
        for (i, why) in self.uncertain() {
            println!("  uncertain {}: {why}", self.sets[i].name);
        }
    }

    /// What Git merges without a word comes first. Of a long list only the first few are shown, unless `all`.
    pub fn text(&self, all: bool) {
        match self.focus {
            Some(f) => self.focus_head(f),
            None => self.head(all),
        }
        if let Some(hint) = self.mine_hint() {
            println!("\nThis worktree has no change in the graph: nothing to compare.\n{hint}");
            return;
        }
        if self.sets.len() < 2 {
            self.sql_text();
            self.behind_text();
            match self.focus {
                Some(f) => println!("\nNo other change set to compare {} with: nothing was checked.", self.sets[f].name),
                None => println!("\nFewer than two change sets: nothing to compare."),
            }
            return;
        }
        let same: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::Same { .. })).collect();
        let builds: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::BuildsOn { .. })).collect();
        let screens: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::Screen { .. })).collect();
        let stacked: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::Stacked { .. })).collect();
        self.sql_text();
        self.behind_text();
        let relies: Vec<&relies::Found> = self.conflicts.iter().filter_map(|c| if let Conflict::Relies(f) = c { Some(&**f) } else { None }).collect();
        if !relies.is_empty() {
            println!("\nEach works alone, but not together, in any merge order: {}", relies.len());
            relies::text(&relies, all, |i| self.sets[i].name.clone()).iter().for_each(|l| println!("{l}"));
        }
        if !stacked.is_empty() {
            println!("\nStacked (one branch holds the other's commits; not compared further): {}", stacked.len());
            let (show, rest) = first(stacked.len(), all);
            for c in stacked.iter().copied().take(show) {
                if let Conflict::Stacked { upper, lower } = c {
                    println!("  {} is stacked on {}", self.sets[*upper].name, self.sets[*lower].name);
                }
            }
            rest.iter().for_each(|l| println!("{l}"));
        }
        let shared: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::Shared { .. })).collect();
        if !shared.is_empty() {
            println!("\nAlready in both (same change, files identical; nothing to coordinate): {}", shared.len());
            let (show, rest) = first(shared.len(), all);
            for c in shared.iter().copied().take(show) {
                if let Conflict::Shared { a, b, ids } = c {
                    let shown: Vec<String> = ids.iter().map(|i| self.at(*a, i)).collect();
                    println!("  {} and {}   {}", self.sets[*a].name, self.sets[*b].name, cut(&shown, 3));
                }
            }
            rest.iter().for_each(|l| println!("{l}"));
        }
        let merges: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::Merge { .. })).collect();
        if (self.prs.is_some() || !merges.is_empty()) && self.focus.is_none() {
            println!("\nGit cannot merge (files in the graph or not): {}", merges.len());
            let (show, rest) = first(merges.len(), all);
            for c in merges.iter().copied().take(show) {
                if let Conflict::Merge { a, b, files, generated } = c {
                    println!("  {} and {}", self.sets[*a].name, self.sets[*b].name);
                    for (what, list) in [("by hand", files), ("generated", generated)] {
                        if !list.is_empty() {
                            println!("      {what}: {}", cut(list, 5));
                        }
                    }
                }
            }
            rest.iter().for_each(|l| println!("{l}"));
        }
        let old: Vec<&Set> = self.sets.iter().filter(|s| !s.base_clash.is_empty()).collect();
        if !old.is_empty() {
            println!("\nGit cannot merge into {} as it is now (rebase first: its other clashes can change): {}", self.base, old.len());
            for s in old {
                println!("  {}   {}", s.name, cut(&s.base_clash, 5));
            }
        }
        println!("\nSame declaration: {}", same.len());
        let (show, rest) = first(same.len(), all);
        for c in same.iter().copied().take(show) {
            if let Conflict::Same { a, b, ids, picks } = c {
                let shown: Vec<String> = ids.iter().map(|i| self.at(*a, i)).collect();
                let note = if *picks { format!("  [{PICKS}]") } else { String::new() };
                println!("  {} and {}   {}{note}", self.sets[*a].name, self.sets[*b].name, cut(&shown, 3));
            }
        }
        rest.iter().for_each(|l| println!("{l}"));
        println!("\nBuilds on another set's change: {}", builds.len());
        let (show, rest) = first(builds.len(), all);
        for c in builds.iter().copied().take(show) {
            if let Conflict::BuildsOn { set, on, id, chain, note, more } = c {
                let more = if *more > 0 { format!("  (+{more} more)") } else { String::new() };
                let together = *note == Some(ANY_ORDER);
                let note = note.filter(|_| !together).map(|n| format!("  [{n}]")).unwrap_or_default();
                println!("  {} builds on {}   {}{more}{note}", self.sets[*set].name, self.sets[*on].name, self.at(*on, id));
                let hops: Vec<String> = chain.iter().map(|h| self.at(*set, h)).collect();
                println!("      {}", hops.join("  >  "));
                if let (true, [user, used]) = (together, chain.as_slice()) {
                    println!("      {}", sql::advice(user, used));
                }
            }
        }
        rest.iter().for_each(|l| println!("{l}"));
        println!("\nSame screens, no chain between the changes: {}", screens.len());
        let (show, rest) = first(screens.len(), all);
        for c in screens.iter().copied().take(show) {
            if let Conflict::Screen { a, b, screens, layout } = c {
                let via = match layout {
                    Some((x, f, p)) => {
                        let on = p.as_ref().map(|p| format!(" on {p}")).unwrap_or_default();
                        match x {
                            Some(x) => format!("  (through layout {f}{on}, drawn by {})", self.sets[*x].name),
                            None => format!("both draw layout {f}{on}: check any screen under it"),
                        }
                    }
                    None => String::new(),
                };
                println!("  {} and {}   {}{via}", self.sets[*a].name, self.sets[*b].name, cut(screens, 5));
            }
        }
        rest.iter().for_each(|l| println!("{l}"));
        match self.order_line() {
            Some(l) => println!("\n{l}"),
            None => println!(),
        }
        let sql = self.partly();
        let free: Vec<usize> = self.independent().into_iter().filter(|i| !sql.contains(i)).collect();
        if !free.is_empty() {
            println!("Independent (no shared code found): {}", self.names(&free));
        }
        if !sql.is_empty() {
            println!("SQL was only partly compared (objects that two sets define, and calls between them): {}", self.names(&sql));
        }
    }

    /// One line per worktree it could not read, per `same` and per strong `builds_on`, then the order; nothing when
    /// there are none.
    pub fn brief(&self) {
        // Silence would read as "no conflict" for a plan that was not compared.
        if let Some(hint) = self.mine_hint().filter(|_| !self.planned.is_empty()) {
            println!("waterline: {hint}");
        }
        for (p, why) in &self.skipped {
            let what = if p.starts_with('#') { "" } else { "worktree " };
            println!("waterline: could not read {what}{p}: {why}");
        }
        for s in self.sets.iter().filter(|s| !s.base_clash.is_empty()) {
            println!("waterline: git cannot merge {} into {}: {}", s.name, self.base, cut(&s.base_clash, 3));
        }
        for s in self.sets.iter().filter(|s| !s.old_sql.is_empty()) {
            println!("waterline: {} is behind: {} has other text in {}", s.name, self.base, cut(&s.old_sql, 3));
        }
        let mut any = false;
        for c in &self.conflicts {
            match c {
                Conflict::Same { a, b, ids, .. } => {
                    println!("waterline: {} and {} change the same code: {}", self.sets[*a].name, self.sets[*b].name, cut(ids, 3));
                }
                Conflict::BuildsOn { set, on, id, note: None, .. } => {
                    println!("waterline: {} builds on {}'s change to {id}", self.sets[*set].name, self.sets[*on].name);
                }
                Conflict::BuildsOn { set, on, id, chain, note: Some(ANY_ORDER), .. } => {
                    let advice = if let [user, used] = chain.as_slice() { format!("; {}", sql::advice(user, used)) } else { String::new() };
                    println!("waterline: {} builds on {}'s change to {id}{advice}", self.sets[*set].name, self.sets[*on].name);
                }
                Conflict::Merge { a, b, files, generated } => {
                    let all: Vec<String> = files.iter().cloned().chain(generated.iter().map(|f| format!("{f} (generated)"))).collect();
                    println!("waterline: git cannot merge {} and {}: {}", self.sets[*a].name, self.sets[*b].name, cut(&all, 3));
                }
                Conflict::Sql(f) => {
                    println!("waterline: {}", f.brief(|i| self.sets[i].name.clone(), &self.base));
                    any |= f.sets.iter().all(Option::is_some);
                    continue;
                }
                Conflict::Relies(f) => println!("waterline: {}", f.brief(|i| self.sets[i].name.clone())),
                Conflict::BuildsOn { .. } | Conflict::Screen { .. } | Conflict::Stacked { .. } | Conflict::Shared { .. } => continue,
            }
            any = true;
        }
        if any {
            if let Some(l) = self.order_line() {
                println!("waterline: {l}");
            }
        }
    }

    pub fn json(&self) {
        let name = |i: &usize| self.sets[*i].name.clone();
        let sets: Vec<Value> = self
            .sets
            .iter()
            .map(|s| {
                json!({
                    "name": s.name, "source": s.source, "branch": s.branch, "path": s.path, "head": s.head,
                    "pr": s.pr.as_ref().map(|p| json!({ "number": p.number, "url": p.url, "draft": p.draft })),
                    "outside_files": s.outside, "sql_files": s.sql, "base_conflicts": s.base_clash, "old_migrations": s.old_sql,
                    "changed": s.changed, "removed": s.removed, "same": s.same, "screens": s.screens.len(),
                    "graph": { "files": s.graph[0], "declarations": s.graph[1], "unresolved": s.graph[2],
                               "parse_errors": s.graph[3], "ms": s.graph[4], "cached": s.cached },
                })
            })
            .collect();
        let conflicts: Vec<Value> = self
            .conflicts
            .iter()
            .map(|c| match c {
                Conflict::Same { a, b, ids, .. } | Conflict::Shared { a, b, ids } => {
                    let decls: Vec<Value> = ids
                        .iter()
                        .map(|i| json!({ "id": i, "lines": { name(a): self.sets[*a].lines.get(i), name(b): self.sets[*b].lines.get(i) } }))
                        .collect();
                    let kind = if matches!(c, Conflict::Shared { .. }) { "shared" } else { "same" };
                    {
                        let mut v = json!({ "kind": kind, "sets": [name(a), name(b)], "declarations": decls });
                        if matches!(c, Conflict::Same { picks: true, .. }) {
                            v["note"] = json!(PICKS);
                        }
                        v
                    }
                }
                Conflict::BuildsOn { set, on, id, chain, note, more } => json!({
                    "kind": "builds_on", "set": name(set), "on": name(on), "declaration": self.hop(*on, id),
                    "chain": chain.iter().map(|h| self.hop(*set, h)).collect::<Vec<_>>(), "note": note, "more": more,
                }),
                Conflict::Screen { a, b, screens, layout } => json!({
                    "kind": "screen", "sets": [name(a), name(b)], "screens": screens,
                    "layout": layout.as_ref().map(|(x, f, p)| json!({ "file": f, "platform": p, "set": x.as_ref().map(name) })),
                }),
                Conflict::Merge { a, b, files, generated } => json!({
                    "kind": "merge", "sets": [name(a), name(b)], "files": files, "generated": generated,
                }),
                Conflict::Sql(f) => f.json(|i| name(&i)),
                Conflict::Relies(f) => f.json(|i| name(&i)),
                Conflict::Stacked { upper, lower } => json!({ "kind": "stacked", "set": name(upper), "on": name(lower) }),
            })
            .collect();
        let skipped: Vec<Value> = self.skipped.iter().map(|(p, r)| json!({ "path": p, "reason": r })).collect();
        let order: Vec<Vec<String>> = self.order.iter().map(|l| l.iter().map(name).collect()).collect();
        let v = json!({
            "schema": report::SCHEMA, "waterline": report::VERSION, "build": report::BUILD,
            "base": self.base, "sets": sets, "clean": self.clean, "skipped": skipped,
            "prs": self.prs.as_ref().map(|p| json!({
                "repo": p.repo, "count": p.count, "older": p.older,
                "held": p.held.iter().map(|(n, by)| json!({ "name": n, "worktree": by })).collect::<Vec<_>>(),
            })),
            "mine": self.mine.map(|m| m.map(|i| name(&i))),
            "focus": self.focus.map(|i| name(&i)), "own": self.own, "hint": self.mine_hint(),
            "outside": self.outside.iter().map(|(n, p, f)| json!({ "name": n, "path": p, "files": f })).collect::<Vec<_>>(),
            "conflicts": conflicts,
            "order": {
                "advisory": true, "layers": order,
                "coordinate": self.coordinate.iter().map(name).collect::<Vec<_>>(),
                "after": self.after.iter().map(|l| l.iter().map(name).collect::<Vec<_>>()).collect::<Vec<_>>(),
                "independent": self.independent().iter().filter(|&&i| self.sets[i].sql == 0).map(name).collect::<Vec<_>>(),
                "partly": self.partly().iter().map(name).collect::<Vec<_>>(),
            },
            "uncertain": self.uncertain().iter().map(|(i, r)| json!({ "set": name(i), "reason": r })).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    }
}

fn cut(xs: &[String], n: usize) -> String {
    let mut s = xs.iter().take(n).cloned().collect::<Vec<_>>().join(", ");
    if xs.len() > n {
        s.push_str(&format!(" (+{} more)", xs.len() - n));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builds(set: usize, on: usize) -> Conflict {
        Conflict::BuildsOn { set, on, id: String::new(), chain: Vec::new(), note: None, more: 0 }
    }

    #[test]
    fn a_set_that_waits_on_a_cycle_lands_after_it() {
        // 0 and 1 build on each other; 2 builds on 0; 3 is free.
        let (layers, coord, after) = order(4, &[builds(0, 1), builds(1, 0), builds(2, 0)]);
        assert_eq!(layers, [vec![3]]);
        assert_eq!(coord, [0, 1]);
        assert_eq!(after, [vec![2]]);
    }

    /// Read from git's files, the worktrees come out as `git worktree list` gives them: same paths, branches, commits
    /// and order (by the bytes of the path: `x-b` before `x/a`), without the prunable ones.
    #[test]
    fn worktrees_read_from_files_match_git() {
        let base = std::env::temp_dir().join(format!("waterline-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let main = base.join("x");
        std::fs::create_dir_all(&main).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "one"]);
        for (dir, args) in [
            ("x/a", vec!["-b", "a"]),
            ("x-b", vec!["--detach"]),
            ("x-c", vec!["-b", "c"]),
            ("gone", vec!["-b", "gone"]),
        ] {
            let mut a = vec!["worktree", "add", "-q"];
            a.extend(args);
            let p = base.join(dir);
            a.push(p.to_str().unwrap());
            git(&main, &a);
        }
        git(&main, &["pack-refs", "--all"]);
        std::fs::remove_dir_all(base.join("gone")).unwrap();
        let from_git = {
            let text = diff::git(&main, &["worktree", "list", "--porcelain"]).unwrap();
            let mut out = Vec::new();
            for block in text.split("\n\n") {
                let get = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)).map(String::from);
                if block.lines().any(|l| l.starts_with("prunable")) {
                    continue;
                }
                let branch = get("branch ").map(|b| b.trim_start_matches("refs/heads/").to_string());
                out.push((PathBuf::from(get("worktree ").unwrap()), branch, get("HEAD ")));
            }
            out
        };
        let read: Vec<_> = read_worktrees(&diff::common_dir(&main).unwrap())
            .unwrap()
            .into_iter()
            .map(|w| (w.path.canonicalize().unwrap(), w.branch, w.head))
            .collect();
        let from_git: Vec<_> = from_git.into_iter().map(|(p, b, h)| (p.canonicalize().unwrap(), b, h)).collect();
        assert_eq!(read.len(), 4);
        assert_eq!(read, from_git);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn weak_builds_on_sets_no_order() {
        let weak = Conflict::BuildsOn { set: 1, on: 0, id: String::new(), chain: Vec::new(), note: Some("via a hub"), more: 0 };
        let (layers, _, _) = order(2, &[weak]);
        assert_eq!(layers, [vec![0, 1]]);
    }
}

/// What another active worktree changes, kept for the agent hook: its changed (and removed) declaration ids, the ids
/// its changed code uses directly, and the files whose code uses its change directly. Direct uses only, over strong
/// edges (values): a transitive walk reaches most of an app and would flag every file. Read against its fork point with this
/// worktree when they share commits past the base, so inherited changes do not count.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Other {
    pub name: String,
    pub changed: Vec<String>,
    pub uses: Vec<String>,
    pub dependents: Vec<String>,
}

/// Every other worktree with git activity in `since` seconds, as `Other`s, most recently active first. Read through
/// the shared cache, so only a worktree whose state changed builds a graph; `each` sees the list so far after every
/// worktree, so the hook can use the first results while the rest are read.
pub fn others(root: &Path, config: Option<&Path>, since: u64, each: impl Fn(&[&Other], bool) + Sync) -> Result<Vec<Other>> {
    let base = default_branch::find(root, config, Ask::Spaced)?.0;
    let repo = Repo::new(root, config, base)?;
    let me = root.canonicalize()?;
    let all = worktrees(root)?;
    let is_me = |w: &Worktree| w.path.file_name() == me.file_name() && w.path.canonicalize().is_ok_and(|p| p == me);
    let my_head = match all.iter().find(|w| is_me(w)).and_then(|w| w.head.clone()) {
        Some(h) => h,
        None => diff::git(root, &["rev-parse", "HEAD"])?,
    };
    let mine: HashSet<String> = repo.past(&my_head).into_iter().collect();
    let mut active: Vec<(&Worktree, u64)> =
        all.iter().filter(|w| w.head.is_some() && !is_me(w)).filter_map(|w| w.idle().filter(|&i| i <= since).map(|i| (w, i))).collect();
    active.sort_by_key(|(_, i)| *i);
    let read = |_: usize, (w, _): &(&Worktree, u64)| -> Option<Other> {
        let wroot = w.path.canonicalize().ok()?;
        let head = w.head.as_ref()?;
        let mb = repo.merge_base(head)?;
        // The newest commit past the base that this worktree also has: the fork point.
        let from = repo.past(head).into_iter().find(|c| mine.contains(c)).unwrap_or(mb);
        let (parts, _) = repo.parts(Some(&wroot), head, &[from]).ok()?;
        let p = &parts[0].0;
        let changed: BTreeSet<String> = p.changed.iter().chain(&p.removed).chain(&p.same).cloned().collect();
        if changed.is_empty() {
            return None;
        }
        Some(Other { name: w.name(), changed: changed.into_iter().collect(), uses: p.direct.clone(), dependents: p.dependents.clone() })
    };
    let out = pool(&active, read, |so_far| {
        let list: Vec<&Other> = so_far.iter().flatten().flatten().collect();
        each(&list, so_far.iter().all(Option::is_some));
    });
    Ok(out.into_iter().flatten().collect())
}

/// Whether code that `on` moved away word for word (`id`) is missed by a use of it: its old place is gone, and the file
/// that names it there is not one that `on` changed, as it changes every import it has itself.
fn breaks(on: &Set, id: &str, u: &Use) -> bool {
    let user = u.chain.len().checked_sub(2).map(|i| u.chain[i].as_str());
    on.removed.contains(id) && user.is_none_or(|x| !on.files.contains(x) && !x.match_indices(':').any(|(i, _)| on.files.contains(&x[..i])))
}

/// Over strong edges (values, not types, side effects, handlers or callbacks of unknown timing): the ids the
/// changed nodes use, and the files (other than their own) with a node that uses one of them.
fn direct(built: &Built, engine: &Engine, starts: &[u32]) -> (Vec<String>, Vec<String>) {
    const WEAK: u32 = TYPE_ONLY | SIDE_EFFECT | LATER;
    let g = &built.graph;
    let maybe: HashSet<(u32, u32)> = g.maybe.iter().copied().collect();
    let strong = |from: u32, to: u32, fl: u32| fl & WEAK == 0 && !maybe.contains(&(from, to));
    let is_start: HashSet<u32> = starts.iter().copied().collect();
    let mut uses: BTreeSet<String> = BTreeSet::new();
    for &s in starts {
        for (to, fl) in engine.deps(s) {
            if strong(s, to, fl) && !is_start.contains(&to) {
                uses.insert(id(built, to));
            }
        }
    }
    let own: HashSet<u32> = starts.iter().map(|&s| g.node_file[s as usize]).collect();
    let mut files: BTreeSet<String> = BTreeSet::new();
    for nd in 0..g.node_name.len() as u32 {
        let f = g.node_file[nd as usize];
        if own.contains(&f) {
            continue;
        }
        if engine.deps(nd).any(|(to, fl)| is_start.contains(&to) && strong(nd, to, fl)) {
            files.insert(g.files[f as usize].clone());
        }
    }
    (uses.into_iter().collect(), files.into_iter().collect())
}
