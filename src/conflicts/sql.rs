//! Two migrations that define the same database object. Each is a file of its own, so git merges them without a word,
//! and the one that runs last (the later file name) replaces the other, whichever branch lands first. It is a loss only
//! when its text leaves out what the other changed: a body that started from the other's is fine. An open branch is also
//! compared with what the base got since the branch began.
//!
//! Git alone is asked, no graph is needed: a branch that changes only SQL is compared too.

use std::collections::BTreeSet;
use rustc_hash::FxHashMap as HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::Result;
use serde_json::{Value, json};

use super::{Conflict, Repo, merge, pool};
use crate::diff;

mod acts;
mod calls;
mod carried;
mod grouped;

use acts::{Act, Does, Kind};
pub use calls::advice;
use carried::Left;
pub use grouped::text;

/// What goes wrong when both are there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The last one replaces the other, without what that one changed.
    Replaced,
    /// One drops it, and the last one defines it again.
    Back,
    /// One defines it, and the last one drops it.
    Dropped,
    /// Both add it (a table, a column): the second one fails, or is skipped with `if not exists`.
    Twice,
}

impl Problem {
    fn word(self) -> &'static str {
        match self {
            Problem::Replaced => "replaced",
            Problem::Back => "back",
            Problem::Dropped => "dropped",
            Problem::Twice => "twice",
        }
    }
}

/// Where a definition is: the file and its line.
type At = (String, u32);

pub struct Found {
    /// The one whose change is lost, then the one that stays. `None` is the base.
    pub sets: [Option<usize>; 2],
    object: String,
    kind: Kind,
    at: [At; 2],
    /// What the lost one started from.
    start: Option<At>,
    pub problem: Problem,
    left: Left,
    /// The one that stays is not last by name: it runs last only on a database that already has the other.
    late: bool,
    /// Postgres refuses the one that stays: `create or replace` can't change what a function gives back.
    refused: bool,
}

/// The migrations a set or the base changes, and what they do.
struct Side {
    set: Option<usize>,
    /// The commit its changes start from.
    from: String,
    acts: Vec<Act>,
    /// The migrations it removes.
    gone: Vec<String>,
}

/// The files at a commit, by commit and directory: read once however many pairs ask.
type Older = Mutex<HashMap<(String, String), Arc<Vec<OldFile>>>>;

/// A migration and what it does, read when an object that it names is asked for.
struct OldFile {
    name: String,
    text: String,
    /// The text in lower case.
    low: String,
    acts: OnceLock<Vec<Act>>,
}

fn is_sql(f: &str) -> bool {
    f.len() > 4 && f[f.len() - 4..].eq_ignore_ascii_case(".sql")
}

/// How many SQL files each side changes.
pub fn counts(files: &[BTreeSet<String>]) -> Vec<usize> {
    files.iter().map(|f| f.iter().filter(|f| is_sql(f)).count()).collect()
}

/// What was found, and the lines of the declarations that it names: the set, the id and the line.
#[derive(Default)]
pub struct All {
    pub conflicts: Vec<Conflict>,
    pub lines: Vec<(usize, String, u32)>,
    /// The sets that hold migrations which are in the base with another text, and those.
    pub behind: Vec<(usize, Vec<String>)>,
}

/// Compares every pair that `skip` does not leave out, and each side that `alone` takes with the base.
pub fn find(repo: &Repo, sides: &[merge::Side], read: &merge::Read, skip: impl Fn(usize, usize) -> bool, alone: impl Fn(usize) -> bool + Sync) -> Result<All> {
    let with: Vec<usize> = (0..sides.len()).filter(|&i| read.files[i].iter().any(|f| is_sql(f))).collect();
    if with.is_empty() {
        return Ok(All::default());
    }
    let sql = |files: &BTreeSet<String>| -> Vec<String> { files.iter().filter(|f| is_sql(f)).cloned().collect() };
    // Each side with what the base did since it began.
    let got = pool(
        &with,
        |_, &i| -> Result<Option<(Side, Option<Side>, Vec<String>)>> {
            let Some(from) = repo.merge_base(sides[i].head) else { return Ok(None) };
            let mut mine = side(repo, Some(sides[i].set), &from, &read.heads[i], &sql(&read.files[i]))?;
            let base = repo.base_rev();
            if mine.acts.is_empty() || from == base || !alone(sides[i].set) {
                return Ok(Some((mine, None, Vec::new())));
            }
            let files = merge::between(repo, &from, base)?;
            let theirs = side(repo, None, &from, base, &sql(&files))?;
            // A migration that the base has too by now is an earlier form of that one: the base's is what the others meet.
            let both: Vec<String> = sql(&read.files[i]).into_iter().filter(|f| files.contains(f) && !acts::undoes(f)).collect();
            let names: Vec<&str> = both.iter().map(String::as_str).collect();
            let texts = diff::blobs(&repo.root, &read.heads[i], &names)?.into_iter().zip(diff::blobs(&repo.root, base, &names)?);
            let old: Vec<String> = both.iter().zip(texts).filter(|(_, (a, b))| a.is_some() && b.is_some() && a != b).map(|(f, _)| f.clone()).collect();
            let landed: BTreeSet<&String> = theirs.acts.iter().map(|a| &a.file).collect();
            mine.acts.retain(|a| !landed.contains(&a.file));
            Ok(Some((mine, Some(theirs), old)))
        },
        |_| {},
    );
    let got: Vec<(Side, Option<Side>, Vec<String>)> = got.into_iter().collect::<Result<Vec<_>>>()?.into_iter().flatten().collect();
    let older = Older::default();
    let mut out = Vec::new();
    let mut all = All::default();
    for (i, (a, base, old)) in got.iter().enumerate() {
        if let (Some(s), false) = (a.set, old.is_empty()) {
            all.behind.push((s, old.clone()));
        }
        if let Some(b) = base {
            pair(repo, &older, a, b, &mut out)?;
        }
        for (b, ..) in &got[i + 1..] {
            if let (Some(x), Some(y)) = (a.set, b.set)
                && !skip(x, y)
            {
                pair(repo, &older, a, b, &mut out)?;
                for (on, o) in [(a, b), (b, a)] {
                    calls::find(repo, &older, on, o, &mut all)?;
                }
            }
        }
    }
    all.conflicts.splice(0..0, out.into_iter().map(|f| Conflict::Sql(Box::new(f))));
    Ok(all)
}

/// What `files` do at `head` that they did not do at `from`.
fn side(repo: &Repo, set: Option<usize>, from: &str, head: &str, files: &[String]) -> Result<Side> {
    let names: Vec<&str> = files.iter().map(String::as_str).filter(|f| !acts::undoes(f)).collect();
    let (now, was) = (diff::blobs(&repo.root, head, &names)?, diff::blobs(&repo.root, from, &names)?);
    let (mut acts, mut gone) = (Vec::new(), Vec::new());
    for ((f, now), was) in names.iter().zip(now).zip(was) {
        let Some(now) = now else {
            gone.push(f.to_string());
            continue;
        };
        let old = was.map(|t| acts::read(f, &t)).unwrap_or_default();
        acts.extend(acts::read(f, &now).into_iter().filter(|a| !old.iter().any(|o| o.same_object(a) && o.words() == a.words())));
    }
    Ok(Side { set, from: from.to_string(), acts, gone })
}

/// The last act on each object, in the files that the other side does not change too: git merges those, or says so.
fn last<'a>(s: &'a Side, other: &Side) -> Vec<&'a Act> {
    let free: Vec<&Act> = s.acts.iter().filter(|a| !other.acts.iter().any(|o| o.file == a.file)).collect();
    free.iter().filter(|a| !free.iter().any(|b| a.before(b) && a.same_object(b))).copied().collect()
}

fn pair(repo: &Repo, older: &Older, a: &Side, b: &Side, out: &mut Vec<Found>) -> Result<()> {
    let (la, lb) = (last(a, b), last(b, a));
    for x in &la {
        for y in lb.iter().filter(|y| x.same_object(y) && x.place == y.place) {
            if restates(repo, older, a, x)? || restates(repo, older, b, y)? {
                continue;
            }
            let a_first = x.before(y);
            let (first, then) = if a_first { ((a, *x), (b, *y)) } else { ((b, *y), (a, *x)) };
            if let Some(f) = clash(repo, older, first, then, false)? {
                out.push(f);
            } else if first.0.set.is_some() && then.0.set.is_none()
                // The branch's file has the earlier name, and the base's has run already where the base is live.
                && let Some(f) = clash(repo, older, then, first, true)?
            {
                out.push(f);
            }
        }
    }
    Ok(())
}

/// The migration that had the object is gone: many were joined into one, or one got a new name. That is no change of it.
fn restates(repo: &Repo, older: &Older, s: &Side, x: &Act) -> Result<bool> {
    Ok(!s.gone.is_empty() && before(repo, older, &s.from, x)?.is_some_and(|w| s.gone.contains(&w.file)))
}

/// What is lost when `then` runs after `first`.
fn clash(repo: &Repo, older: &Older, first: (&Side, &Act), then: (&Side, &Act), late: bool) -> Result<Option<Found>> {
    let (x, y) = (first.1, then.1);
    let found = |object: String, start: Option<At>, problem: Problem, left: Left| Found {
        sets: [first.0.set, then.0.set],
        object,
        kind: x.kind,
        at: [x, y].map(|a| (a.file.clone(), a.line)),
        start,
        problem,
        left,
        late,
        refused: x.kind == Kind::Function
            && problem == Problem::Replaced
            && !y.afresh
            && !then.0.acts.iter().any(|d| d.does == Does::Drop && d.same_object(y) && d.before(y))
            && acts::gives(x).zip(acts::gives(y)).is_some_and(|(x, y)| x != y),
    };
    let mut start = None;
    let mut left = Left::default();
    let problem = match (x.does, y.does) {
        (Does::Drop, Does::Drop) => return Ok(None),
        (Does::Drop, Does::Define) => Problem::Back,
        (Does::Define, Does::Drop) => Problem::Dropped,
        (Does::Define, Does::Define) if x.kind.adds() => {
            if x.optional && y.optional && x.words() == y.words() {
                return Ok(None);
            }
            Problem::Twice
        }
        (Does::Define, Does::Define) => {
            if x.words() == y.words() {
                return Ok(None);
            }
            match &y.wraps {
                // Both give the version before theirs the same name: the second one fails.
                Some(name) if x.wraps.as_ref() == Some(name) => return Ok(Some(found(format!("{} {name}", x.kind.word()), None, Problem::Twice, left))),
                // It renames what it finds, and uses that.
                Some(_) => return Ok(None),
                None => {}
            }
            let was = before(repo, older, &first.0.from, x)?;
            left = carried::left(was.as_ref().map(|w| &w.text[..]).unwrap_or(""), &x.text, &y.text, x.line);
            if left.is_empty() {
                return Ok(None);
            }
            start = was.map(|w| (w.file, w.line));
            Problem::Replaced
        }
    };
    Ok(Some(found(x.shown(), start, problem, left)))
}

/// The definition of the same object that was in force at `rev`.
fn before(repo: &Repo, older: &Older, rev: &str, x: &Act) -> Result<Option<Act>> {
    let key = (rev.to_string(), x.place.clone());
    let kept = older.lock().unwrap().get(&key).cloned();
    let files = match kept {
        Some(f) => f,
        None => {
            let dir = if x.place.is_empty() { "." } else { &x.place };
            let text = diff::git(&repo.root, &["ls-tree", "-r", "-z", "--full-tree", "--name-only", rev, "--", dir])?;
            let names: Vec<&str> = text.split('\0').filter(|f| is_sql(f) && !acts::undoes(f) && acts::place(f) == x.place).collect();
            let texts = diff::blobs(&repo.root, rev, &names)?;
            let old = |(f, t): (&&str, Option<String>)| t.map(|text| OldFile { name: f.to_string(), low: text.to_lowercase(), text, acts: OnceLock::new() });
            let all: Vec<OldFile> = names.iter().zip(texts).filter_map(old).collect();
            let all = Arc::new(all);
            older.lock().unwrap().insert(key, all.clone());
            all
        }
    };
    let name = x.bare_name().to_lowercase();
    let mut found: Option<Act> = None;
    for f in files.iter().filter(|f| f.low.contains(&name)) {
        for a in f.acts.get_or_init(|| acts::read(&f.name, &f.text)) {
            if a.same_object(x) && found.as_ref().is_none_or(|o| o.before(a)) {
                found = Some(a.clone());
            }
        }
    }
    Ok(found.filter(|a| a.does == Does::Define))
}

impl Found {
    /// `gift and coupon`, `gift and the base`; `name` gives a set's.
    fn who(&self, name: impl Fn(usize) -> String, base: &str) -> [String; 2] {
        self.sets.map(|s| s.map_or_else(|| base.to_string(), &name))
    }

    fn lines(&self, name: impl Fn(usize) -> String, base: &str) -> Vec<String> {
        let [lost, stays] = self.who(name, base);
        let [x, y] = &self.at;
        let from = self.start.as_ref().map(|(f, l)| format!(", {lost} started from {f}:{l}")).unwrap_or_default();
        let mut out = vec![format!("  {lost} and {stays}   {}", self.object), format!("      {}:{} and {}:{}{from}", x.0, x.1, y.0, y.1)];
        let when = if self.late {
            format!("on a database that already has the one of {lost}, the one of {stays} runs last")
        } else {
            format!("the one of {stays} runs last, by file name")
        };
        match self.problem {
            Problem::Replaced => {
                if self.refused {
                    out.push(format!("      {when}: Postgres refuses it, because what it gives back differs from what the other gives (it must drop that one first)"));
                } else {
                    out.push(format!("      {when}: it replaces the other, without what {lost} changed"));
                }
                if let Some((text, line)) = self.left.missing.first() {
                    let more = more(self.left.missing.len());
                    out.push(format!("      missing there: {text}  ({}:{line}){more}", x.0));
                }
                if let Some(text) = self.left.again.first() {
                    out.push(format!("      {lost} took this out, and it is back: {text}{}", more(self.left.again.len())));
                }
                out.push(match self.sets {
                    [Some(_), Some(_)] => "      the second one to land must start from the text of the first, in a file that runs after it".to_string(),
                    _ => format!("      start again from the text of {base}, in a file that runs after it"),
                });
            }
            Problem::Back => out.push(format!("      {lost} drops it, and {when}: it defines it again")),
            Problem::Dropped => out.push(format!("      {when}: it drops what {lost} defines")),
            Problem::Twice => out.push("      both add it: the second one fails, or is skipped with `if not exists`".to_string()),
        }
        out
    }

    pub fn brief(&self, name: impl Fn(usize) -> String, base: &str) -> String {
        let [lost, stays] = self.who(name, base);
        let what = &self.object;
        match self.problem {
            Problem::Replaced if self.refused => format!("{stays} redefines {what} after {lost} changed what it gives back, and Postgres refuses that"),
            Problem::Replaced => format!("{stays} replaces {what} without what {lost} changed in it, and git merges both"),
            Problem::Back => format!("{lost} drops {what} and {stays} defines it again, and git merges both"),
            Problem::Dropped => format!("{stays} drops {what} that {lost} defines, and git merges both"),
            Problem::Twice => format!("{lost} and {stays} both add {what}, and git merges both"),
        }
    }

    pub fn json(&self, name: impl Fn(usize) -> String) -> Value {
        let named = self.sets.map(|s| s.map(&name));
        let missing: Vec<Value> = self.left.missing.iter().map(|(text, line)| json!({ "text": text, "line": line })).collect();
        json!({
            "kind": "sql", "sets": named, "object": self.object, "type": self.kind.word(), "problem": self.problem.word(),
            "definitions": self.at.iter().map(|(f, l)| json!({ "file": f, "line": l })).collect::<Vec<_>>(),
            "start": self.start.as_ref().map(|(f, l)| json!({ "file": f, "line": l })),
            "missing": missing, "back": self.left.again, "by_name": !self.late, "refused": self.refused,
        })
    }
}

fn more(n: usize) -> String {
    if n > 1 { format!("  (+{} more)", n - 1) } else { String::new() }
}
