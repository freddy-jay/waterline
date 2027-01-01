//! What one branch relies on and another changes, where git merges both and no merge order helps: each works alone.
//! Read from the code that the two branches change, file by file, without a graph: names tell what belongs together, so
//! only shapes that leave little doubt are listed.

use std::collections::BTreeSet;

use anyhow::Result;
use serde_json::{Value, json};

use super::{Conflict, Repo, merge, pool};
use crate::config::is_test_file;
use crate::diff;
use crate::resolve::CODE_EXT;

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
    /// `set` compares whole objects of a type, and `on` adds a field that is written after the object was made.
    Whole { kind: String, written: At, without: BTreeSet<String> },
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

/// Compares every pair that `skip` does not leave out.
pub fn find(repo: &Repo, sides: &[merge::Side], read: &merge::Read, skip: impl Fn(usize, usize) -> bool) -> Result<Vec<Conflict>> {
    let code = |f: &&String| f.rsplit_once('.').is_some_and(|(_, e)| CODE_EXT.contains(&e)) && !f.ends_with(".d.ts") && !is_test_file(f);
    let with: Vec<usize> = (0..sides.len()).filter(|&i| read.files[i].iter().any(|f| code(&f))).collect();
    if with.len() < 2 {
        return Ok(Vec::new());
    }
    let facts = pool(
        &with,
        |_, &i| -> Result<(usize, whole::Facts)> {
            let names: Vec<&str> = read.files[i].iter().filter(code).map(String::as_str).collect();
            let now = diff::blobs(&repo.root, &read.heads[i], &names)?;
            let Some(from) = repo.merge_base(sides[i].head) else { return Ok((i, whole::Facts::default())) };
            let was = diff::blobs(&repo.root, &from, &names)?;
            let files: Vec<File> =
                names.iter().zip(now).zip(was).filter_map(|((n, now), was)| Some(File { name: n.to_string(), now: now?, was })).collect();
            Ok((i, whole::read(&files)))
        },
        |_| {},
    );
    let facts: Vec<(usize, whole::Facts)> = facts.into_iter().collect::<Result<_>>()?;
    let mut out = Vec::new();
    for (i, (a, fa)) in facts.iter().enumerate() {
        for (b, fb) in &facts[i + 1..] {
            let (a, b) = (sides[*a].set, sides[*b].set);
            if skip(a, b) {
                continue;
            }
            out.extend(whole::clash(a, fa, b, fb));
            out.extend(whole::clash(b, fb, a, fa));
        }
    }
    Ok(out.into_iter().map(|f| Conflict::Relies(Box::new(f))).collect())
}

impl Found {
    fn subject(&self) -> String {
        match &self.why {
            Why::Whole { kind, .. } => format!("{kind}.{}", self.field),
        }
    }

    pub fn lines(&self, name: impl Fn(usize) -> String) -> Vec<String> {
        let (set, on, f) = (name(self.set), name(self.on), &self.field);
        let mut out = vec![format!("  {set} relies on what {on} changes   {}", self.subject())];
        match &self.why {
            Why::Whole { kind, written, without } => {
                out.push(format!("      {on} adds the field `{f}` ({}), and sets it on an object that is there already: {written}", self.changed));
                out.push(format!("      {set} compares whole {kind} objects ({}), so a new `{f}` makes two copies differ", self.relies));
                if !without.is_empty() {
                    let all: Vec<String> = without.iter().map(|w| format!("`{w}`")).collect();
                    out.push(format!("      it leaves out {}: should `{f}` be left out too?", all.join(", ")));
                }
            }
        }
        out
    }

    pub fn brief(&self, name: impl Fn(usize) -> String) -> String {
        let (set, on, f) = (name(self.set), name(self.on), &self.field);
        match &self.why {
            Why::Whole { kind, .. } => format!("{set} compares whole {kind} objects and {on} adds `{f}` to them ({})", self.relies),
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
        }
        v
    }
}
