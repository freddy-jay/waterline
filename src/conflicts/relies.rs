//! What one branch relies on and another changes, where git merges both and no merge order helps: each works alone.
//! Read from the code that the two branches change, file by file, without a graph: names tell what belongs together, so
//! only shapes that leave little doubt are listed.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use oxc_ast::ast::PropertyKey;
use rustc_hash::FxHashMap as HashMap;
use serde_json::{Value, json};

use super::{Conflict, Repo, merge, pool};
use crate::config::is_test_file;
use crate::diff;
use crate::resolve::CODE_EXT;

mod left_out;
mod stored;
mod whole;

/// A file and its line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct At(pub String, pub u32);

impl At {
    fn json(&self) -> Value {
        json!({ "file": self.0, "line": self.1 })
    }
}

impl std::fmt::Display for At {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}:{}", self.0, self.1)
    }
}

pub enum Why {
    /// `set` compares whole objects of a type, and `on` adds a field, to it or to the type `owner` inside, that is written
    /// after the object was made.
    Whole { kind: String, owner: String, written: At, without: BTreeSet<String> },
    /// `on` makes a function leave the field out of its result, and `set` newly passes that result `to` a call that saves,
    /// as its `part`. `files` leave it out together, and `needs` is still to be looked up.
    LeftOut { function: String, to: String, part: Option<String>, files: BTreeSet<String>, needs: Vec<left_out::Need> },
    /// `on` no longer writes the field under this key of a store, and `set` newly reads it there.
    Stored { key: String, instead: BTreeSet<String> },
    /// `on` drops a database object that `set` uses in its definition of `user`.
    Dropped { object: String, user: String },
}

pub struct Found {
    pub set: usize,
    pub on: usize,
    field: String,
    /// What `on` changes, and where `set` relies on it.
    changed: At,
    relies: At,
    why: Why,
}

/// A changed file of a side: its path, its text, and its text where the side began.
pub struct File {
    pub name: String,
    pub now: String,
    pub was: Option<String>,
}

/// The name of a key that the source tells.
fn named(k: &PropertyKey) -> Option<String> {
    k.static_name()?.as_str().map(String::from)
}

/// Where each line starts.
fn starts(text: &str) -> Vec<u32> {
    std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i as u32 + 1)).collect()
}

/// What a side changes, for each of the checks.
#[derive(Default)]
struct Changed {
    files: Vec<File>,
    whole: whole::Facts,
    left: Vec<left_out::Left>,
    gone: Vec<stored::Gone>,
}

/// Compares every pair that `skip` does not leave out.
pub fn find(repo: &Repo, sides: &[merge::Side], read: &merge::Read, skip: impl Fn(usize, usize) -> bool) -> Result<Vec<Conflict>> {
    let code = |f: &&String| f.rsplit_once('.').is_some_and(|(_, e)| CODE_EXT.contains(&e)) && !f.ends_with(".d.ts") && !is_test_file(f);
    let with: Vec<usize> = (0..sides.len()).filter(|&i| read.files[i].iter().any(|f| code(&f))).collect();
    if with.len() < 2 {
        return Ok(Vec::new());
    }
    let facts = pool(
        &with,
        |_, &i| -> Result<(usize, Changed)> {
            let names: Vec<&str> = read.files[i].iter().filter(code).map(String::as_str).collect();
            let now = diff::blobs(&repo.root, &read.heads[i], &names)?;
            let Some(from) = repo.merge_base(sides[i].head) else { return Ok((i, Changed::default())) };
            let was = diff::blobs(&repo.root, &from, &names)?;
            let files: Vec<File> =
                names.iter().zip(now).zip(was).filter_map(|((n, now), was)| Some(File { name: n.to_string(), now: now?, was })).collect();
            Ok((i, Changed { whole: whole::read(&files), left: left_out::read(&files), gone: stored::gone(&files), files }))
        },
        |_| {},
    );
    let facts: Vec<(usize, Changed)> = facts.into_iter().collect::<Result<_>>()?;
    let names: BTreeSet<&str> = facts.iter().flat_map(|(_, c)| left_out::names(&c.left)).collect();
    let sent: Vec<Vec<left_out::Sent>> =
        if names.is_empty() { facts.iter().map(|_| Vec::new()).collect() } else { pool(&facts, |_, (_, c)| left_out::sent(&c.files, &names), |_| {}).into_iter().collect() };
    let mut out = Vec::new();
    for (i, (a, fa)) in facts.iter().enumerate() {
        for (j, (b, fb)) in facts.iter().enumerate().skip(i + 1) {
            let (a, b) = (sides[*a].set, sides[*b].set);
            if skip(a, b) {
                continue;
            }
            for (set, mine, sent, on, theirs) in [(a, fa, &sent[i], b, fb), (b, fb, &sent[j], a, fa)] {
                out.extend(whole::clash(set, &mine.whole, on, &theirs.whole));
                out.extend(left_out::clash(set, sent, on, &theirs.left));
                out.extend(stored::clash(set, &mine.files, on, &theirs.gone));
            }
        }
    }
    let head: HashMap<usize, &String> = sides.iter().zip(&read.heads).map(|(s, h)| (s.set, h)).collect();
    let theirs: HashMap<usize, &Changed> = facts.iter().map(|(i, c)| (sides[*i].set, c)).collect();
    let files = |set: usize| theirs.get(&set).map_or(&[][..], |c| &c.files[..]);
    let out = unknown(repo, out, &head, files)?;
    Ok(out.into_iter().map(|f| Conflict::Relies(Box::new(f))).collect())
}

/// Leaves out what one of the two has seen together: `set` has the change of `on` too, or `on` has the code of `set` that
/// relies on it. So it is between branches that hold the same work, or when one began after the other's part landed.
fn unknown<'a>(repo: &Repo, found: Vec<Found>, head: &HashMap<usize, &String>, files: impl Fn(usize) -> &'a [File]) -> Result<Vec<Found>> {
    let found = looked_up(repo, found, &files)?;
    let began = |on: usize, file: &str| files(on).iter().find(|f| f.name == file);
    let mut ask: BTreeMap<usize, BTreeSet<&str>> = BTreeMap::new();
    for f in &found {
        if let Why::LeftOut { files, .. } = &f.why {
            ask.entry(f.set).or_default().extend(files.iter().map(String::as_str));
        }
        ask.entry(f.set).or_default().insert(&f.changed.0);
        ask.entry(f.on).or_default().insert(&f.relies.0);
    }
    let mut texts: HashMap<(usize, String), String> = HashMap::default();
    let ask: Vec<(usize, Vec<&str>)> = ask.into_iter().map(|(set, files)| (set, files.into_iter().collect())).collect();
    for ((set, files), now) in ask.iter().zip(pool(&ask, |_, (set, files)| diff::blobs(&repo.root, head[set], files), |_| {})) {
        for (f, text) in files.iter().zip(now?) {
            texts.extend(text.map(|t| ((*set, f.to_string()), t)));
        }
    }
    // Many pairs hold the same work: the same texts are read once for all of them.
    let mut seen: HashMap<(String, &str, [&str; 2], Vec<Option<&str>>), bool> = HashMap::default();
    let text = |set: usize, file: &String| texts.get(&(set, file.clone())).map(String::as_str);
    let known = |f: &Found| {
        let changed = texts.get(&(f.set, f.changed.0.clone())).map(String::as_str);
        let relies = texts.get(&(f.on, f.relies.0.clone())).map(String::as_str);
        match &f.why {
            Why::Whole { .. } => whole::known(f, changed, relies),
            Why::LeftOut { files, .. } => {
                let theirs: Vec<(&str, &str)> = files.iter().filter_map(|n| Some((n.as_str(), texts.get(&(f.set, n.clone()))?.as_str()))).collect();
                left_out::known(f, &theirs, relies)
            }
            Why::Stored { .. } => stored::known(f, changed, relies, began(f.on, &f.changed.0)),
            Why::Dropped { .. } => false,
        }
    };
    let keep: Vec<bool> = found
        .iter()
        .map(|f| {
            let mut of = vec![text(f.set, &f.changed.0), text(f.on, &f.relies.0)];
            match &f.why {
                Why::LeftOut { files, .. } => of.extend(files.iter().map(|n| text(f.set, n))),
                Why::Stored { .. } => of.extend(began(f.on, &f.changed.0).iter().flat_map(|b| [Some(b.now.as_str()), b.was.as_deref()])),
                _ => {}
            }
            let what = match &f.why {
                Why::Whole { owner, .. } => format!("{} {owner}", f.subject()),
                Why::LeftOut { to, part, .. } => format!("{} {to} {part:?}", f.subject()),
                _ => f.subject(),
            };
            !*seen.entry((what, f.field.as_str(), [f.changed.0.as_str(), f.relies.0.as_str()], of)).or_insert_with(|| known(f))
        })
        .collect();
    Ok(found.into_iter().zip(keep).filter(|(_, k)| *k).map(|(f, _)| f).collect())
}

/// Leaves out the findings that take something for granted which the code of `set` does not meet, and those said twice.
fn looked_up<'a>(repo: &Repo, mut found: Vec<Found>, files: impl Fn(usize) -> &'a [File]) -> Result<Vec<Found>> {
    let mut ask: BTreeMap<usize, BTreeSet<left_out::Need>> = BTreeMap::new();
    for f in &found {
        if let Why::LeftOut { needs, .. } = &f.why {
            ask.entry(f.set).or_default().extend(needs.iter().cloned());
        }
    }
    let definitions = left_out::Definitions::read(&repo.root, repo.base_rev(), &ask.values().flatten().cloned().collect())?;
    let met: BTreeMap<usize, _> = ask.into_iter().map(|(set, needs)| (set, definitions.met(&needs, files(set)))).collect();
    let mut said = BTreeSet::new();
    found.retain(|f| match &f.why {
        Why::LeftOut { needs, .. } => needs.iter().all(|n| met[&f.set].contains(n)) && said.insert((f.set, f.on, f.relies.0.clone(), f.relies.1, f.field.clone())),
        _ => true,
    });
    Ok(found)
}

/// The findings as text. A clash that several pairs share is told once, with the other pairs under it.
pub fn text(found: &[&Found], all: bool, name: impl Fn(usize) -> String) -> Vec<String> {
    let mut groups: Vec<Vec<&Found>> = Vec::new();
    for f in found {
        match groups.iter_mut().find(|g| g[0].same(f)) {
            Some(g) => g.push(f),
            None => groups.push(vec![f]),
        }
    }
    let mut out = Vec::new();
    for g in groups {
        out.extend(g[0].lines(&name));
        let mut told = vec![(g[0].set, g[0].on)];
        for f in &g[1..] {
            if !told.contains(&(f.set, f.on)) {
                told.push((f.set, f.on));
            }
        }
        let also: Vec<String> = told[1..].iter().map(|&(set, on)| format!("{} on {}", name(set), name(on))).collect();
        if !also.is_empty() {
            out.push(format!("      the same: {}", super::cut(&also, if all { also.len() } else { 3 })));
        }
    }
    out
}

impl Found {
    /// A table, a view, a column or a function that `on` drops at `changed`, and that `user` of `set` needs.
    pub fn dropped(set: usize, on: usize, field: &str, (object, changed): (String, At), (user, relies): (String, At)) -> Found {
        Found { set, on, field: field.to_string(), changed, relies, why: Why::Dropped { object, user } }
    }

    fn subject(&self) -> String {
        match &self.why {
            Why::Whole { kind, .. } => format!("{kind}.{}", self.field),
            Why::LeftOut { function, .. } => format!("{function}()"),
            Why::Stored { key, .. } => format!("'{key}' in a store"),
            Why::Dropped { object, .. } => object.clone(),
        }
    }

    /// The same for a clash between other branches that hold the same work.
    fn same(&self, o: &Found) -> bool {
        (self.subject(), &self.field, &self.changed.0, &self.relies.0) == (o.subject(), &o.field, &o.changed.0, &o.relies.0)
    }

    fn lines(&self, name: impl Fn(usize) -> String) -> Vec<String> {
        let (set, on, f) = (name(self.set), name(self.on), &self.field);
        let mut out = vec![format!("  {set} relies on what {on} changes   {}", self.subject())];
        match &self.why {
            Why::Whole { kind, written, without, .. } => {
                out.push(format!("      {on} adds the field `{f}` ({}), and sets it on an object that is there already: {written}", self.changed));
                out.push(format!("      {set} compares whole {kind} objects ({}), so a new `{f}` makes two copies differ", self.relies));
                if !without.is_empty() {
                    let all: Vec<String> = without.iter().map(|w| format!("`{w}`")).collect();
                    out.push(format!("      it leaves out {}: should `{f}` be left out too?", all.join(", ")));
                }
            }
            Why::LeftOut { function, to, part, .. } => {
                let part = part.as_ref().map(|p| format!(" as `{p}`")).unwrap_or_default();
                out.push(format!("      {on} leaves `{f}` out of what {function}() gives back ({})", self.changed));
                out.push(format!("      {set} newly passes that result to {to}{part} ({}), so `{f}` is missing there", self.relies));
                out.push(format!("      test on the joined code: one with `{f}` arrives whole"));
            }
            Why::Stored { key, instead } => {
                let new: Vec<String> = instead.iter().map(|w| format!("`{w}`")).collect();
                let new = if new.is_empty() { String::new() } else { format!("; new there: {}", new.join(", ")) };
                out.push(format!("      {on} no longer stores `{f}` under '{key}' ({}){new}", self.changed));
                out.push(format!("      {set} newly reads `{f}` from there ({}), which is then undefined", self.relies));
            }
            Why::Dropped { object, user } => {
                out.push(format!("      {on} drops {object} ({})", self.changed));
                out.push(format!("      {set} uses it in {user} ({}): whichever runs first, the other one fails or breaks it", self.relies));
            }
        }
        out
    }

    pub fn brief(&self, name: impl Fn(usize) -> String) -> String {
        let (set, on, f) = (name(self.set), name(self.on), &self.field);
        match &self.why {
            Why::Whole { kind, .. } => format!("{set} compares whole {kind} objects and {on} adds `{f}` to them ({})", self.relies),
            Why::LeftOut { function, to, .. } => format!("{set} passes what {function}() gives back to {to}, and {on} leaves `{f}` out of it ({})", self.relies),
            Why::Dropped { object, user } => format!("{set} uses {object} in {user}, and {on} drops it ({})", self.relies),
            Why::Stored { key, .. } => format!("{set} reads `{f}` from '{key}' in a store, and {on} no longer writes it there ({})", self.relies),
        }
    }

    pub fn json(&self, name: impl Fn(usize) -> String) -> Value {
        let mut v = json!({
            "kind": "relies", "set": name(self.set), "on": name(self.on), "subject": self.subject(), "field": self.field,
            "changed": self.changed.json(), "relies": self.relies.json(),
        });
        match &self.why {
            Why::Whole { written, without, .. } => {
                v["reason"] = json!("whole_object");
                v["written"] = written.json();
                v["without"] = json!(without);
            }
            Why::LeftOut { to, part, .. } => {
                v["reason"] = json!("left_out");
                v["to"] = json!(to);
                v["part"] = json!(part);
            }
            Why::Stored { key, instead } => {
                v["reason"] = json!("stored_shape");
                v["key"] = json!(key);
                v["new_fields"] = json!(instead);
            }
            Why::Dropped { user, .. } => {
                v["reason"] = json!("dropped");
                v["in"] = json!(user);
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_is_named_once() {
        let at = |line| At("m/1_gift.sql".to_string(), line);
        let found = |set, line| Found::dropped(set, 0, "gift", ("column orders.gift".to_string(), at(1)), ("view totals".to_string(), at(line)));
        let all = [found(1, 2), found(1, 3), found(2, 2), found(2, 3)];
        let lines = text(&all.iter().collect::<Vec<_>>(), false, |i| format!("#{i}"));
        assert!(lines[0].starts_with("  #1 relies on what #0 changes"), "{lines:?}");
        assert_eq!(lines.last().unwrap(), "      the same: #2 on #0");
    }
}
