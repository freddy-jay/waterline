//! `--coverage FILE`: which outcomes of each path the test runs took, from the JSON report of Istanbul
//! (`coverage-final.json`), which Jest writes by default and Vitest with `--coverage.reporter=json`. It turns "a test
//! reaches this" into "this ran". It says nothing about what a test checked, or which test it was.

use rustc_hash::FxHashMap as HashMap;
use std::fmt;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, Visitor};

use super::paths::{Kind, PathPoint, Pos};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Every outcome the report tells apart.
    Run,
    Partly,
    Not,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Run => "run",
            State::Partly => "partly",
            State::Not => "not run",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    pub state: State,
    /// The outcomes that never happened: `holds`, `does not hold`, an operand or a case as written, `default`, `left out`.
    pub missing: Vec<String>,
}

#[derive(Deserialize)]
struct Loc {
    start: At,
    end: At,
}

/// Lines count from 1, columns from 0 in UTF-16 units. Some reports leave parts out.
#[derive(Deserialize)]
struct At {
    line: Option<u32>,
    column: Option<u32>,
}

impl Loc {
    fn starts(&self, p: Pos) -> bool {
        self.start.line == Some(p.0) && self.start.column == Some(p.1)
    }

    fn holds(&self, p: Pos) -> bool {
        let from = (self.start.line.unwrap_or(u32::MAX), self.start.column.unwrap_or(0));
        let to = (self.end.line.unwrap_or(0), self.end.column.unwrap_or(u32::MAX));
        from <= p && p <= to
    }
}

#[derive(Deserialize)]
struct Branch {
    #[serde(rename = "type")]
    kind: String,
    loc: Loc,
}

#[derive(Deserialize)]
struct FileCover {
    #[serde(rename = "statementMap")]
    statements: HashMap<String, Loc>,
    #[serde(rename = "branchMap")]
    branches: HashMap<String, Branch>,
    s: HashMap<String, u64>,
    b: HashMap<String, Vec<u64>>,
}

impl FileCover {
    /// The counts of the branch of a type that starts at `at`, one per outcome.
    fn branch(&self, kind: &str, at: Pos) -> Option<&Vec<u64>> {
        let (id, _) = self.branches.iter().find(|(_, b)| b.kind == kind && b.loc.starts(at))?;
        self.b.get(id)
    }

    /// How often the innermost statement around `at` ran.
    fn statement(&self, at: Pos) -> Option<u64> {
        let around = self.statements.iter().filter(|(_, l)| l.holds(at));
        let (id, _) = around.max_by_key(|(_, l)| (l.start.line, l.start.column))?;
        self.s.get(id).copied()
    }

    /// Each outcome the report tells apart, with its count. None when the report does not know the path.
    fn outcomes(&self, p: &PathPoint) -> Option<Vec<(String, u64)>> {
        let zip = |names: Vec<String>, n: &[u64]| -> Vec<(String, u64)> {
            // The report splits an expression that mixes `&&` and `||` further than the plan does.
            let same = names.len() == n.len();
            n.iter().enumerate().map(|(i, &c)| (if same { names[i].clone() } else { format!("operand {} of {}", i + 1, n.len()) }, c)).collect()
        };
        let sides = || vec!["holds".to_string(), "does not hold".to_string()];
        let of_test = || {
            let mut out = Vec::new();
            // The first operand always runs.
            if p.parts.len() > 1 && let Some(n) = self.branch("binary-expr", p.test_at) {
                out.extend(zip(p.parts.clone(), n).into_iter().skip(1));
            }
            out
        };
        Some(match p.kind {
            Kind::If => zip(sides(), self.branch("if", p.at)?).into_iter().chain(of_test()).collect(),
            Kind::Ternary => zip(sides(), self.branch("cond-expr", p.at)?).into_iter().chain(of_test()).collect(),
            Kind::And | Kind::Or | Kind::Fallback => {
                let mut names = if p.parts.is_empty() { vec![p.text.clone()] } else { p.parts.clone() };
                let n = self.branch("binary-expr", p.at)?;
                // `open && <Panel/>`: the last operand is what the test decides on.
                if n.len() == names.len() + 1 {
                    names.push(if p.kind == Kind::And { "holds" } else { "does not hold" }.to_string());
                }
                zip(names, n)
            }
            Kind::Switch => {
                let n = self.branch("switch", p.at)?;
                let mut names = p.cases.clone();
                if let Some(at) = p.default_at {
                    names.insert(at.min(names.len()), "default".to_string());
                }
                zip(names, n)
            }
            Kind::Default => vec![("left out".to_string(), *self.branch("default-arg", p.at)?.first()?)],
            Kind::Loop => vec![(String::new(), self.statement(p.at)?), ("an item".to_string(), self.statement(p.inner?)?)],
            // The whole `try` is reached or not; the block may never fail.
            Kind::Catch => vec![(String::new(), self.statement(p.at)?), ("it fails".to_string(), self.statement(p.inner?)?)],
            // A statement that ran may have left the comparison out (`ok ? n : a > b`): only the opposite is known.
            Kind::Compare => match self.statement(p.at)? {
                0 => vec![(String::new(), 0)],
                _ => return None,
            },
        })
    }
}

/// The reports of one run: one per package, say.
pub struct Coverage {
    files: Vec<(String, FileCover)>,
    /// Files changed after a report that covers them was written: its lines may be others now.
    pub stale: Vec<String>,
}

/// Reads only the files asked for: a report holds every file of the app.
struct Only<'a>(&'a dyn Fn(&str) -> Option<String>);

impl<'de> DeserializeSeed<'de> for Only<'_> {
    type Value = Vec<(String, FileCover)>;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Only<'_> {
    type Value = Vec<(String, FileCover)>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a coverage-final.json: an object with a key per file")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::new();
        while let Some(k) = m.next_key::<String>()? {
            match (self.0)(&k) {
                Some(f) => out.push((f, m.next_value()?)),
                None => {
                    m.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(out)
    }
}

/// What the reports say of `wanted` (paths from the repo root).
pub fn read(root: &Path, reports: &[std::path::PathBuf], wanted: &[&str]) -> Result<Coverage> {
    let mut c = Coverage { files: Vec::new(), stale: Vec::new() };
    for r in reports {
        let name = r.display();
        let text = std::fs::read_to_string(r).with_context(|| format!("--coverage {name}"))?;
        if !text.trim_start().starts_with('{') {
            bail!("--coverage {name}: not JSON. Pass coverage-final.json: Jest writes it, Vitest with --coverage.reporter=json");
        }
        // A report made on another machine has other paths above the repo.
        let file = |key: &str| {
            let key = key.replace('\\', "/");
            wanted.iter().find(|w| key == **w || key.strip_suffix(**w).is_some_and(|r| r.ends_with('/'))).map(|w| w.to_string())
        };
        let found = Only(&file)
            .deserialize(&mut serde_json::Deserializer::from_str(&text))
            .with_context(|| format!("--coverage {name}: not an Istanbul report (coverage-final.json)"))?;
        let when = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let made = when(r);
        for (f, cover) in found {
            if when(&root.join(&f)) > made {
                c.stale.push(f);
            } else {
                c.files.push((f, cover));
            }
        }
    }
    c.stale.sort();
    c.stale.dedup();
    Ok(c)
}

impl Coverage {
    pub fn has(&self, file: &str) -> bool {
        self.files.iter().any(|(f, _)| f == file)
    }

    /// Which outcomes of a path ran, over all reports.
    pub fn of(&self, file: &str, p: &PathPoint) -> Option<Taken> {
        let mut all: Vec<(String, u64)> = Vec::new();
        for o in self.files.iter().filter(|(f, _)| f == file).filter_map(|(_, c)| c.outcomes(p)) {
            if all.is_empty() {
                all = o;
            } else if all.len() == o.len() {
                all.iter_mut().zip(o).for_each(|(a, b)| a.1 += b.1);
            }
        }
        if all.is_empty() {
            return None;
        }
        let ran = all.iter().any(|(_, n)| *n > 0);
        let missing: Vec<String> = all.into_iter().filter(|(name, n)| *n == 0 && !name.is_empty()).map(|(name, _)| name).collect();
        Some(Taken { state: if !ran { State::Not } else if missing.is_empty() { State::Run } else { State::Partly }, missing })
    }
}
