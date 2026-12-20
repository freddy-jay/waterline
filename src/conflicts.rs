//! `--conflicts`: where one change set (one agent's work) reaches another's. A set is a git worktree's diff or a
//! declared list of files and declarations. Each set is walked in its own graph; sets meet on declaration ids
//! (`file:name`), which hold no line number, so they match across branches.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use waterline_core::{Engine, INIT, LATER, MAYBE_LATER, SIDE_EFFECT, TYPE_ONLY, WHOLE};
use serde_json::{Value, json};

use crate::config::Config;
use crate::graph::{self, Built};
use crate::{diff, report, routes};

/// The levels a `--fail-on` can name, weakest last.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Same,
    BuildsOn,
}

pub struct Set {
    name: String,
    /// `worktree` or `declared`.
    source: &'static str,
    branch: Option<String>,
    path: Option<String>,
    /// The commit a worktree is on.
    head: Option<String>,
    /// Ids of the declarations it changes.
    changed: BTreeSet<String>,
    /// Ids of declarations it deletes, renames or moves away: gone from its branch, still used elsewhere.
    removed: BTreeSet<String>,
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
}

/// What a set changes after a fork point, and what that code uses.
struct Since {
    ids: BTreeSet<String>,
    uses: HashMap<String, Use>,
}

struct Use {
    /// Changed declaration first, the used declaration last.
    chain: Vec<String>,
    /// Why the use is weak, when it is: through a hub, only in a handler or effect, only types, a side-effect import.
    note: Option<&'static str>,
}

enum Conflict {
    Same { a: usize, b: usize, ids: Vec<String> },
    /// `set` changes code that uses what `on` changes.
    BuildsOn { set: usize, on: usize, id: String, chain: Vec<String>, note: Option<&'static str>, more: usize },
    /// Both draw on these screens. With `layout`: set `.0` draws layout `.1` (on platform `.2`), which wraps them;
    /// `.0` is `None` when both draw the layout, and `screens` is then empty (any screen under it shows both).
    Screen { a: usize, b: usize, screens: Vec<String>, layout: Option<(Option<usize>, String, Option<String>)> },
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
    let mut out: HashMap<String, Use> = HashMap::new();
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

/// Where a set comes from: its name, `worktree` or `declared`, branch, path and commit.
struct Origin {
    name: String,
    source: &'static str,
    branch: Option<String>,
    path: Option<String>,
    head: Option<String>,
}

fn summarize(o: Origin, built: &Built, ms: u128, engine: &Engine, starts: &[u32], removed: BTreeSet<String>) -> Set {
    let g = &built.graph;
    let impact = engine.impact(starts);
    let mut lines = HashMap::new();
    for nd in 0..g.node_name.len() as u32 {
        let f = &g.files[g.node_file[nd as usize] as usize];
        let n = &g.node_name[nd as usize];
        if let Some(l) = built.ranges.get(f).and_then(|r| r.iter().find(|(m, _, _)| m == n)) {
            lines.entry(id(built, nd)).or_insert(l.1);
        }
    }
    Set {
        name: o.name,
        source: o.source,
        branch: o.branch,
        path: o.path,
        head: o.head,
        changed: starts.iter().map(|&s| id(built, s)).collect(),
        removed,
        lines,
        graph: [g.files.len(), g.node_name.len(), built.unresolved.len(), built.parse_errors.len(), ms as usize],
        uses: uses(built, engine, starts),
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
        since: HashMap::new(),
    }
}

struct Worktree {
    path: PathBuf,
    branch: Option<String>,
    head: Option<String>,
}

impl Worktree {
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
        self.branch.clone().unwrap_or_else(|| {
            self.path.file_name().map_or_else(|| self.path.display().to_string(), |n| n.to_string_lossy().into_owned())
        })
    }
}

fn worktrees(root: &Path) -> Result<Vec<Worktree>> {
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
            out.push(Worktree { path, branch, head });
        }
    }
    Ok(out)
}

/// The graph of one checkout, with its own config.
fn build(root: &Path, config: Option<&Path>) -> Result<(Config, Built, u128)> {
    let cfg = Config::load(root, config)?;
    let adapter = routes::adapter(&cfg)?;
    let t0 = std::time::Instant::now();
    let built = graph::build(&cfg, adapter.as_ref())?;
    Ok((cfg, built, t0.elapsed().as_millis()))
}

/// Declarations the worktree's changes remove: in a changed, deleted or renamed file's base version and not in its
/// current graph. Read with git's rename detection, from the base version of each such file.
fn removed(root: &Path, base: &str, cfg: &Config, built: &Built) -> Result<BTreeSet<String>> {
    let merge_base = diff::git(root, &["merge-base", base, "HEAD"]).unwrap_or_else(|_| base.to_string());
    let status = diff::git(root, &["diff", "--name-status", "-M", "--no-color", &merge_base])?;
    // The files the graph would read: code under the sources, not matched by `ignore` (tests, stories, mocks).
    let mut ob = ignore::overrides::OverrideBuilder::new(&cfg.root);
    for g in &cfg.ignore {
        ob.add(&format!("!{g}"))?;
    }
    let ignored = ob.build()?;
    let in_sources = |f: &str| {
        let ext = Path::new(f).extension().and_then(|e| e.to_str()).unwrap_or("");
        crate::resolve::CODE_EXT.contains(&ext)
            && !f.ends_with(".d.ts")
            && !ignored.matched(cfg.root.join(f), false).is_ignore()
            && cfg.sources.iter().any(|s| s.is_empty() || s == "." || f.starts_with(&format!("{}/", s.trim_end_matches('/'))))
    };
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
    for (old, text) in olds.iter().zip(blobs(root, &merge_base, &olds)?) {
        let Some(text) = text else { continue };
        let m = crate::parse::parse(Path::new(old), &text);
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

/// Each file's text at `rev`, through one `git cat-file --batch`: one process, not one per file. `None` when missing.
fn blobs(root: &Path, rev: &str, files: &[&str]) -> Result<Vec<Option<String>>> {
    use std::io::{BufRead, Read, Write};
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let mut child = std::process::Command::new("git")
        .args(["--no-optional-locks", "cat-file", "--batch"])
        .current_dir(root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let input: String = files.iter().map(|f| format!("{rev}:{f}\n")).collect();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let mut r = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut out = Vec::with_capacity(files.len());
    for _ in files {
        let mut head = String::new();
        r.read_line(&mut head)?;
        // `<sha> blob <size>`, or `<name> missing`.
        let size = head.trim_end().rsplit(' ').next().and_then(|n| n.parse::<usize>().ok());
        match size.filter(|_| head.contains(" blob ")) {
            Some(n) => {
                let mut buf = vec![0; n + 1];
                r.read_exact(&mut buf)?;
                buf.pop();
                out.push(Some(String::from_utf8_lossy(&buf).into_owned()));
            }
            None => out.push(None),
        }
    }
    writer.join().unwrap()?;
    child.wait()?;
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
}

/// What to compare: worktrees picked by path or branch (or all of them), and planned sets as `NAME=FILE[:SYMBOL]`,
/// one target each; the same name again adds a target.
pub struct Select<'a> {
    pub worktrees: &'a [String],
    pub all: bool,
    /// With `all`: only worktrees with git activity in this many seconds.
    pub since: Option<u64>,
    pub sets: &'a [String],
}

impl Select<'_> {
    pub fn is_empty(&self) -> bool {
        self.worktrees.is_empty() && !self.all && self.sets.is_empty()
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
    let base = match base {
        Some(b) if !b.is_empty() => b.to_string(),
        _ => diff::default_base(root)?,
    };
    let mut sets: Vec<Set> = Vec::new();
    let mut skipped = Vec::new();
    let mut clean = 0;
    let mut outside = Vec::new();
    let known = worktrees(root)?;
    let chosen: Vec<&Worktree> = if pick.all {
        known.iter().filter(|w| pick.since.is_none_or(|s| w.idle().is_some_and(|i| i <= s))).collect()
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
    // Two worktrees whose branches share commits past the base: each is also read against their fork point, so
    // changes both inherited do not count as a conflict.
    // One `git rev-list` per head lists its commits past the base, newest first; two heads that share one have a
    // fork past the base, and the first shared commit in that order is the fork point. No git call per pair, so
    // hundreds of worktrees stay cheap.
    let mut past: HashMap<&String, Vec<String>> = HashMap::new();
    for h in chosen.iter().filter_map(|w| w.head.as_ref()) {
        if !past.contains_key(h) {
            let list = diff::git(root, &["rev-list", "--topo-order", &format!("{base}..{h}")]).unwrap_or_default();
            past.insert(h, list.lines().map(String::from).collect());
        }
    }
    let mut holders: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, w) in chosen.iter().enumerate() {
        for c in w.head.as_ref().and_then(|h| past.get(h)).into_iter().flatten() {
            holders.entry(c.as_str()).or_default().push(i);
        }
    }
    let mut forks: Vec<BTreeSet<String>> = vec![BTreeSet::new(); chosen.len()];
    let mut fork_of: HashMap<(String, String), String> = HashMap::new();
    for (i, w) in chosen.iter().enumerate() {
        let Some(hi) = &w.head else { continue };
        let mut met = HashSet::new();
        for c in past.get(hi).into_iter().flatten() {
            for &j in &holders[c.as_str()] {
                // Two worktrees can share a head, so pairs are counted by worktree, not by head.
                if j == i || !met.insert(j) {
                    continue;
                }
                forks[i].insert(c.clone());
                if let Some(hj) = &chosen[j].head {
                    fork_of.entry((hi.clone(), hj.clone())).or_insert_with(|| c.clone());
                }
            }
        }
    }
    for (wi, wt) in chosen.into_iter().enumerate() {
        let shown = wt.path.display().to_string();
        let set = (|| -> Result<Option<Left>> {
            let wroot = wt.path.canonicalize()?;
            // A worktree with no history in common with the base (another project checked out here) would show every
            // file as changed.
            if diff::git(&wroot, &["merge-base", &base, "HEAD"]).is_err() {
                bail!("no history in common with {base}");
            }
            let (cfg, built, ms) = build(&wroot, config)?;
            let engine = Engine::new(&built.graph);
            let (starts, _, _) = crate::from_diff(&wroot, &base, &built, &engine, &cfg.sources)?;
            let gone = removed(&wroot, &base, &cfg, &built)?;
            if starts.is_empty() && gone.is_empty() {
                // Changes git sees that the graph does not hold: design files, docs, other packages.
                let mb = diff::git(&wroot, &["merge-base", &base, "HEAD"]).unwrap_or_else(|_| base.clone());
                let files = diff::git(&wroot, &["--no-optional-locks", "diff", "--name-only", mb.trim()]).map(|o| o.lines().count()).unwrap_or(0);
                return Ok((files > 0).then_some(Left::Outside(files)));
            }
            let o = Origin { name: wt.name(), source: "worktree", branch: wt.branch.clone(), path: Some(shown.clone()), head: wt.head.clone() };
            let mut set = summarize(o, &built, ms, &engine, &starts, gone);
            for mb in &forks[wi] {
                let (s2, _, _) = crate::from_diff(&wroot, mb, &built, &engine, &cfg.sources)?;
                let mut ids: BTreeSet<String> = s2.iter().map(|&s| id(&built, s)).collect();
                ids.extend(removed(&wroot, mb, &cfg, &built)?);
                set.since.insert(mb.clone(), Since { ids, uses: uses(&built, &engine, &s2) });
            }
            Ok(Some(Left::Set(Box::new(set))))
        })();
        match set {
            Ok(Some(Left::Set(s))) => sets.push(*s),
            Ok(Some(Left::Outside(files))) => outside.push((wt.name(), shown, files)),
            Ok(None) => clean += 1,
            Err(e) => skipped.push((shown, format!("{e:#}"))),
        }
    }
    if !pick.sets.is_empty() {
        // One target per --set, split at the first `=` only: paths may hold commas.
        let mut planned: Vec<(String, Vec<String>)> = Vec::new();
        for d in pick.sets {
            let Some((name, target)) = d.split_once('=').filter(|(n, t)| !n.is_empty() && !t.is_empty()) else {
                bail!("--set {d}: write NAME=FILE[:SYMBOL], one target per --set");
            };
            match planned.iter_mut().find(|(n, _)| n == name) {
                Some((_, ts)) => ts.push(target.to_string()),
                None => planned.push((name.to_string(), vec![target.to_string()])),
            }
        }
        let (_, built, ms) = build(root, config)?;
        let engine = Engine::new(&built.graph);
        for (name, targets) in planned {
            let (starts, _) = crate::from_targets(root, &targets, &built, &engine)?;
            let o = Origin { name, source: "declared", branch: None, path: None, head: None };
            sets.push(summarize(o, &built, ms, &engine, &starts, BTreeSet::new()));
        }
    }
    // Names must tell the sets apart.
    let mut used: HashSet<String> = HashSet::new();
    for s in &mut sets {
        let mut name = s.name.clone();
        let mut c = 1;
        while !used.insert(name.clone()) {
            c += 1;
            name = format!("{}#{c}", s.name);
        }
        s.name = name;
    }
    let conflicts = compare(root, &sets, &fork_of);
    let (order, coordinate, after) = order(sets.len(), &conflicts);
    Ok(Run { base, sets, skipped, clean, outside, conflicts, order, coordinate, after })
}

fn compare(root: &Path, sets: &[Set], fork_of: &HashMap<(String, String), String>) -> Vec<Conflict> {
    let mut out = Vec::new();
    let mut screens = Vec::new();
    let holds = |x: &str, y: &str| x != y && diff::git(root, &["merge-base", "--is-ancestor", x, y]).is_ok();
    // A lower worktree with uncommitted work holds more than its commits: compare it as any other set.
    let clean = |s: &Set| {
        s.path.as_ref().is_some_and(|p| diff::git(Path::new(p), &["--no-optional-locks", "status", "--porcelain"]).is_ok_and(|o| o.is_empty()))
    };
    for a in 0..sets.len() {
        for b in a + 1..sets.len() {
            if let (Some(ha), Some(hb)) = (&sets[a].head, &sets[b].head) {
                let stacked = if holds(ha, hb) && clean(&sets[a]) {
                    Some((b, a))
                } else if holds(hb, ha) && clean(&sets[b]) {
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
                    None => sets[x].changed.iter().chain(&sets[x].removed).collect(),
                }
            };
            let ids: Vec<String> = touched(a).intersection(&touched(b)).map(|s| (*s).clone()).collect();
            let mut linked = !ids.is_empty();
            if linked {
                out.push(Conflict::Same { a, b, ids });
            }
            for (set, on) in [(a, b), (b, a)] {
                let mine = touched(set);
                let mut hits: Vec<(&String, &Use)> = touched(on)
                    .into_iter()
                    .filter(|k| !mine.contains(*k))
                    // Past a shared fork, only chains from changes made after it.
                    .filter_map(|k| since(set).map_or(&sets[set].uses, |s| &s.uses).get(k).map(|u| (k, u)))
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
                let on = |x: usize, id: &String, mask: u8| sets[x].screens.get(id).is_some_and(|m| m & mask != 0);
                let shared: Vec<String> =
                    sets[a].screens.iter().filter(|(id, m)| on(b, id, **m)).map(|(id, _)| id.clone()).collect();
                if !shared.is_empty() {
                    screens.push(Conflict::Screen { a, b, screens: shared, layout: None });
                } else {
                    // A layout one set draws wraps screens the other draws (or the other draws it too).
                    'found: for (x, y) in [(a, b), (b, a)] {
                        for (file, platform, wraps) in &sets[x].layouts {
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
                            if sets[y].layouts.iter().any(|(f, p, _)| f == file && meets(p)) {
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
            Conflict::Same { a, b, .. } => {
                coord.insert(*a);
                coord.insert(*b);
            }
            // A weak use (through a hub, only in a handler, only types) is reported but sets no order.
            Conflict::BuildsOn { set, on, note: None, .. } => {
                before[*set].insert(*on);
            }
            Conflict::BuildsOn { .. } => {}
            Conflict::Stacked { upper, lower } => {
                before[*upper].insert(*lower);
            }
            Conflict::Screen { .. } => {}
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
            Conflict::Same { .. } => true,
            Conflict::BuildsOn { note, .. } => level == Level::BuildsOn && note.is_none(),
            Conflict::Screen { .. } | Conflict::Stacked { .. } => false,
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

    /// Sets with no stacked, same or builds-on finding: they can go ahead in parallel.
    fn independent(&self) -> Vec<usize> {
        let mut linked = BTreeSet::new();
        for c in &self.conflicts {
            match c {
                Conflict::Same { a, b, .. } | Conflict::Stacked { upper: a, lower: b } | Conflict::BuildsOn { set: a, on: b, .. } => {
                    linked.insert(*a);
                    linked.insert(*b);
                }
                Conflict::Screen { .. } => {}
            }
        }
        (0..self.sets.len()).filter(|i| !linked.contains(i)).collect()
    }

    fn order_line(&self) -> Option<String> {
        if self.sets.len() < 2 {
            return None;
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
                "coordinate {} (same declaration, or each builds on the other)",
                self.names(&self.coordinate)
            ));
            if !self.after.is_empty() {
                let waits: Vec<String> = self.after.iter().map(|l| self.names(l)).collect();
                line.push_str(&format!("; after them: {}", waits.join(", then ")));
            }
        }
        line.push_str(" (advisory: a chain proves use, not that landing first is safe)");
        Some(line)
    }

    pub fn text(&self) {
        let w = self.sets.iter().map(|s| s.name.len()).max().unwrap_or(0);
        println!("base {}, {} change sets", self.base, self.sets.len());
        for s in &self.sets {
            let from = s.path.as_deref().unwrap_or("declared");
            let gone = if s.removed.is_empty() { String::new() } else { format!(", {} removed", s.removed.len()) };
            println!(
                "  {:w$}  {from}  {} declarations{gone}, draws on {} screens",
                s.name,
                s.changed.len(),
                s.screens.len()
            );
        }
        if self.clean > 0 {
            println!("  ({} worktrees with no changes left out)", self.clean);
        }
        for (n, p, files) in &self.outside {
            println!("  left out {n}  {p}: {files} changed files, none in the graph");
        }
        for (p, why) in &self.skipped {
            println!("  skipped {p}: {why}");
        }
        for (i, why) in self.uncertain() {
            println!("  uncertain {}: {why}", self.sets[i].name);
        }
        if self.sets.len() < 2 {
            println!("\nFewer than two change sets: nothing to compare.");
            return;
        }
        let same: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::Same { .. })).collect();
        let builds: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::BuildsOn { .. })).collect();
        let screens: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::Screen { .. })).collect();
        let stacked: Vec<&Conflict> = self.conflicts.iter().filter(|c| matches!(c, Conflict::Stacked { .. })).collect();
        if !stacked.is_empty() {
            println!("\nStacked (one branch holds the other's commits; not compared further): {}", stacked.len());
            for c in stacked {
                if let Conflict::Stacked { upper, lower } = c {
                    println!("  {} is stacked on {}", self.sets[*upper].name, self.sets[*lower].name);
                }
            }
        }
        println!("\nSame declaration: {}", same.len());
        for c in same {
            if let Conflict::Same { a, b, ids } = c {
                let shown: Vec<String> = ids.iter().map(|i| self.at(*a, i)).collect();
                println!("  {} and {}   {}", self.sets[*a].name, self.sets[*b].name, cut(&shown, 3));
            }
        }
        println!("\nBuilds on another set's change: {}", builds.len());
        for c in builds {
            if let Conflict::BuildsOn { set, on, id, chain, note, more } = c {
                let more = if *more > 0 { format!("  (+{more} more)") } else { String::new() };
                let note = note.map(|n| format!("  [{n}]")).unwrap_or_default();
                println!("  {} builds on {}   {}{more}{note}", self.sets[*set].name, self.sets[*on].name, self.at(*on, id));
                let hops: Vec<String> = chain.iter().map(|h| self.at(*set, h)).collect();
                println!("      {}", hops.join("  >  "));
            }
        }
        println!("\nSame screens, no chain between the changes: {}", screens.len());
        for c in screens {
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
        if let Some(l) = self.order_line() {
            println!("\n{l}");
        }
        let free = self.independent();
        if !free.is_empty() {
            println!("Independent (no shared code found): {}", self.names(&free));
        }
    }

    /// One line per worktree it could not read, per `same` and per strong `builds_on`, then the order; nothing when
    /// there are none.
    pub fn brief(&self) {
        for (p, why) in &self.skipped {
            println!("waterline: could not read worktree {p}: {why}");
        }
        let mut any = false;
        for c in &self.conflicts {
            match c {
                Conflict::Same { a, b, ids } => {
                    println!("waterline: {} and {} change the same code: {}", self.sets[*a].name, self.sets[*b].name, cut(ids, 3));
                }
                Conflict::BuildsOn { set, on, id, note: None, .. } => {
                    println!("waterline: {} builds on {}'s change to {id}", self.sets[*set].name, self.sets[*on].name);
                }
                Conflict::BuildsOn { .. } | Conflict::Screen { .. } | Conflict::Stacked { .. } => continue,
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
                    "changed": s.changed, "removed": s.removed, "screens": s.screens.len(),
                    "graph": { "files": s.graph[0], "declarations": s.graph[1], "unresolved": s.graph[2],
                               "parse_errors": s.graph[3], "ms": s.graph[4] },
                })
            })
            .collect();
        let conflicts: Vec<Value> = self
            .conflicts
            .iter()
            .map(|c| match c {
                Conflict::Same { a, b, ids } => {
                    let decls: Vec<Value> = ids
                        .iter()
                        .map(|i| json!({ "id": i, "lines": { name(a): self.sets[*a].lines.get(i), name(b): self.sets[*b].lines.get(i) } }))
                        .collect();
                    json!({ "kind": "same", "sets": [name(a), name(b)], "declarations": decls })
                }
                Conflict::BuildsOn { set, on, id, chain, note, more } => json!({
                    "kind": "builds_on", "set": name(set), "on": name(on), "declaration": self.hop(*on, id),
                    "chain": chain.iter().map(|h| self.hop(*set, h)).collect::<Vec<_>>(), "note": note, "more": more,
                }),
                Conflict::Screen { a, b, screens, layout } => json!({
                    "kind": "screen", "sets": [name(a), name(b)], "screens": screens,
                    "layout": layout.as_ref().map(|(x, f, p)| json!({ "file": f, "platform": p, "set": x.as_ref().map(name) })),
                }),
                Conflict::Stacked { upper, lower } => json!({ "kind": "stacked", "set": name(upper), "on": name(lower) }),
            })
            .collect();
        let skipped: Vec<Value> = self.skipped.iter().map(|(p, r)| json!({ "path": p, "reason": r })).collect();
        let order: Vec<Vec<String>> = self.order.iter().map(|l| l.iter().map(name).collect()).collect();
        let v = json!({
            "schema": report::SCHEMA, "waterline": report::VERSION, "build": report::BUILD,
            "base": self.base, "sets": sets, "clean": self.clean, "skipped": skipped,
            "outside": self.outside.iter().map(|(n, p, f)| json!({ "name": n, "path": p, "files": f })).collect::<Vec<_>>(),
            "conflicts": conflicts,
            "order": {
                "advisory": true, "layers": order,
                "coordinate": self.coordinate.iter().map(name).collect::<Vec<_>>(),
                "after": self.after.iter().map(|l| l.iter().map(name).collect::<Vec<_>>()).collect::<Vec<_>>(),
                "independent": self.independent().iter().map(name).collect::<Vec<_>>(),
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

/// Every other worktree with git activity in `since` seconds, as `Other`s. Builds one graph each: slow, so the hook
/// runs it in the background and keeps the result.
pub fn others(root: &Path, config: Option<&Path>, since: u64) -> Result<Vec<Other>> {
    let base = diff::default_base(root)?;
    let me = root.canonicalize()?;
    let mine: HashSet<String> =
        diff::git(root, &["rev-list", &format!("{base}..HEAD")]).unwrap_or_default().lines().map(String::from).collect();
    let mut out = Vec::new();
    for w in worktrees(root)? {
        let Some(head) = &w.head else { continue };
        if w.idle().is_none_or(|i| i > since) || w.path.canonicalize().ok().as_ref() == Some(&me) {
            continue;
        }
        let one = (|| -> Result<Option<Other>> {
            let wroot = w.path.canonicalize()?;
            if diff::git(&wroot, &["merge-base", &base, "HEAD"]).is_err() {
                return Ok(None);
            }
            // The newest commit past the base that this worktree also has: the fork point.
            let past = diff::git(root, &["rev-list", "--topo-order", &format!("{base}..{head}")]).unwrap_or_default();
            let from = past.lines().find(|c| mine.contains(*c)).map_or(base.clone(), String::from);
            let (cfg, built, _) = build(&wroot, config)?;
            let engine = Engine::new(&built.graph);
            let (starts, _, _) = crate::from_diff(&wroot, &from, &built, &engine, &cfg.sources)?;
            let mut changed: BTreeSet<String> = starts.iter().map(|&s| id(&built, s)).collect();
            changed.extend(removed(&wroot, &from, &cfg, &built)?);
            if changed.is_empty() {
                return Ok(None);
            }
            let (uses, dependents) = direct(&built, &engine, &starts);
            Ok(Some(Other { name: w.name(), changed: changed.into_iter().collect(), uses, dependents }))
        })();
        if let Ok(Some(o)) = one {
            out.push(o);
        }
    }
    Ok(out)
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
