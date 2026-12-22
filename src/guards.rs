//! `[[guard]]`: tests a change must pass that no import or written path ties to it, such as a test that scans a whole
//! directory for unregistered build variables. Each rule in `waterline.toml` names files, a literal and tests. It
//! matches when a changed line of one of the files holds the literal, on the added or the removed side, so deleting a
//! guarded pattern counts too. A target named on the command line has no changed lines: its own code is checked.
//! Only declared rules are read, and nothing is run.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result, bail};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::diff::git;
use crate::report::{Changed, Report};

/// One `[[guard]]` table as written.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleFile {
    /// What it guards: `Public build variables`.
    pub name: String,
    /// Globs of the files it watches. A path that ends in `/` is a directory.
    pub files: Vec<String>,
    /// The text a changed line must hold: any one of these.
    pub contains: Vec<String>,
    /// The test files to run.
    pub tests: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub name: String,
    files: Vec<String>,
    set: GlobSet,
    contains: Vec<String>,
    pub tests: Vec<String>,
}

pub fn from_file(list: Option<Vec<RuleFile>>) -> Result<Vec<Rule>> {
    let mut out: Vec<Rule> = Vec::new();
    for r in list.unwrap_or_default() {
        let name = r.name.trim().to_string();
        if name.is_empty() {
            bail!("guard: every rule needs a name");
        }
        if out.iter().any(|o| o.name == name) {
            bail!("guard: two rules are named {name}");
        }
        for (key, list) in [("files", &r.files), ("contains", &r.contains), ("tests", &r.tests)] {
            if list.is_empty() || list.iter().any(|x| x.trim().is_empty()) {
                bail!("guard {name}: {key} needs at least one entry, and no empty ones");
            }
        }
        if r.contains.iter().any(|c| c.contains('\n')) {
            bail!("guard {name}: contains is matched line by line: leave out line breaks");
        }
        let clean = |p: &String| p.trim().trim_start_matches("./").to_string();
        let files: Vec<String> =
            r.files.iter().map(clean).map(|f| if f.ends_with('/') { format!("{f}**") } else { f }).collect();
        let mut set = GlobSetBuilder::new();
        for f in &files {
            set.add(Glob::new(f).with_context(|| format!("guard {name}: files"))?);
        }
        out.push(Rule { set: set.build()?, files, name, contains: r.contains, tests: r.tests.iter().map(clean).collect() });
    }
    Ok(out)
}

impl Rule {
    fn watches(&self, file: &str) -> bool {
        // `app/[id].tsx` names a route file as written, though a glob reads the brackets as a set.
        self.set.is_match(file) || self.files.iter().any(|f| f == file)
    }

    fn holds(&self, line: &str) -> Option<&str> {
        self.contains.iter().find(|c| line.contains(c.as_str())).map(String::as_str)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    Added,
    Removed,
    /// In the code named on the command line: not a change.
    Named,
}

impl Side {
    fn word(self) -> &'static str {
        match self {
            Side::Added => "added",
            Side::Removed => "removed",
            Side::Named => "named",
        }
    }
}

/// A line to check.
struct Line {
    file: String,
    /// 1-based. For a removed line, its number before the change.
    line: u32,
    side: Side,
    text: String,
}

/// Where a rule matched.
pub struct Match {
    pub file: String,
    pub line: u32,
    pub side: Side,
    /// The entry of `contains` on that line.
    pub contains: String,
}

pub struct Hit {
    pub rule: usize,
    pub matches: Vec<Match>,
}

#[derive(Default)]
pub struct Guards {
    pub hits: Vec<Hit>,
    /// Rule and a test of it that is not there.
    pub missing: Vec<(usize, String)>,
}

/// The directory a glob starts in: what is before its first special character, up to a `/`.
fn base_dir(glob: &str) -> &str {
    let plain = glob.find(['*', '?', '[', '{', '\\']).map_or(glob, |at| &glob[..at]);
    plain.rsplit_once('/').map_or("", |(d, _)| d)
}

/// The added and removed lines of a `git diff -U0`. Hunk sizes are counted, so a changed line that itself starts with
/// `--` or `++` is not read as a file header.
fn parse(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let (mut old, mut new) = (None::<String>, None::<String>);
    let (mut old_at, mut old_left, mut new_at, mut new_left) = (0u32, 0u32, 0u32, 0u32);
    // Git ends a path that holds a space with a tab.
    let path = |p: &str, side: &str| p.trim_end_matches('\t').strip_prefix(side).map(String::from);
    let range = |r: &str| -> (u32, u32) {
        let (at, n) = r.split_once(',').unwrap_or((r, "1"));
        (at.parse().unwrap_or(0), n.parse().unwrap_or(0))
    };
    for ln in text.split('\n') {
        if old_left > 0 && let Some(t) = ln.strip_prefix('-') {
            if let Some(f) = &old {
                out.push(Line { file: f.clone(), line: old_at, side: Side::Removed, text: t.to_string() });
            }
            (old_at, old_left) = (old_at + 1, old_left - 1);
        } else if new_left > 0 && let Some(t) = ln.strip_prefix('+') {
            if let Some(f) = &new {
                out.push(Line { file: f.clone(), line: new_at, side: Side::Added, text: t.to_string() });
            }
            (new_at, new_left) = (new_at + 1, new_left - 1);
        } else if let Some(p) = ln.strip_prefix("--- ") {
            old = path(p, "a/");
        } else if let Some(p) = ln.strip_prefix("+++ ") {
            new = path(p, "b/");
        } else if let Some(h) = ln.strip_prefix("@@ -") {
            let mut parts = h.split(' ');
            (old_at, old_left) = range(parts.next().unwrap_or(""));
            (new_at, new_left) = range(parts.next().unwrap_or("").trim_start_matches('+'));
        }
    }
    out
}

/// The changed lines since `merge_base` of the files the rules watch, untracked files included. A renamed file counts
/// as removed from one path and added at the other: it may have left what a rule watches.
fn changed_lines(root: &Path, rules: &[Rule], merge_base: &str) -> Result<Vec<Line>> {
    let mut dirs: BTreeSet<&str> = rules.iter().flat_map(|r| &r.files).map(|f| base_dir(f)).collect();
    if dirs.contains("") {
        dirs = BTreeSet::from(["."]);
    }
    let run = |args: &[&str]| {
        let mut all = vec!["-c", "core.quotePath=false", "--literal-pathspecs"];
        all.extend(args);
        all.push("--");
        all.extend(&dirs);
        git(root, &all)
    };
    let diff = || run(&[
        "diff", "-U0", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames", "--src-prefix=a/", "--dst-prefix=b/", merge_base,
    ]);
    let (diff, untracked) = rayon::join(diff, || run(&["ls-files", "-z", "--others", "--exclude-standard"]));
    let mut out = parse(&diff?);
    for f in untracked?.split('\0') {
        if f.is_empty() || !rules.iter().any(|r| r.watches(f)) {
            continue;
        }
        // A file that is not text holds no line to match.
        let Ok(text) = std::fs::read_to_string(root.join(f)) else { continue };
        out.extend(text.lines().zip(1..).map(|(t, n)| Line { file: f.to_string(), line: n, side: Side::Added, text: t.to_string() }));
    }
    Ok(out)
}

/// The lines of the targets: a whole file, or the declarations named in it.
fn named_lines(rep: &Report, changed: &[Changed]) -> Vec<Line> {
    let mut out = Vec::new();
    for c in changed.iter().filter(|c| rep.cfg.guards.iter().any(|r| r.watches(&c.file))) {
        let Ok(text) = std::fs::read_to_string(rep.cfg.root.join(&c.file)) else { continue };
        let spans: Option<Vec<(u32, u32)>> = c.names.as_ref().map(|names| {
            let all = rep.built.ranges.get(&c.file).map_or(&[][..], Vec::as_slice);
            all.iter().filter(|(n, _, _)| names.contains(n)).map(|&(_, a, b)| (a, b)).collect()
        });
        for (t, n) in text.lines().zip(1u32..) {
            if spans.as_ref().is_none_or(|s| s.iter().any(|&(a, b)| (a..=b).contains(&n))) {
                out.push(Line { file: c.file.clone(), line: n, side: Side::Named, text: t.to_string() });
            }
        }
    }
    out
}

/// The rules a change matches: its lines since `merge_base`, or the code of `targets` when there is no diff.
pub fn find(rep: &Report, merge_base: Option<&str>, targets: &[Changed]) -> Result<Guards> {
    let rules = &rep.cfg.guards;
    if rules.is_empty() {
        return Ok(Guards::default());
    }
    let lines = match merge_base {
        Some(mb) => changed_lines(&rep.cfg.root, rules, mb)?,
        None => named_lines(rep, targets),
    };
    let mut hits = Vec::new();
    let mut missing = Vec::new();
    for (i, r) in rules.iter().enumerate() {
        let mut matches: Vec<Match> = lines
            .iter()
            .filter_map(|l| {
                let contains = r.holds(&l.text)?.to_string();
                r.watches(&l.file).then(|| Match { file: l.file.clone(), line: l.line, side: l.side, contains })
            })
            .collect();
        matches.sort_by(|a, b| (&a.file, a.side, a.line).cmp(&(&b.file, b.side, b.line)));
        if !matches.is_empty() {
            hits.push(Hit { rule: i, matches });
        }
        missing.extend(r.tests.iter().filter(|t| !rep.cfg.root.join(t).is_file()).map(|t| (i, t.clone())));
    }
    Ok(Guards { hits, missing })
}

/// Matches shown per rule: the first are evidence enough.
const SHOWN: usize = 10;

impl Guards {
    fn is_missing(&self, rule: usize, test: &str) -> bool {
        self.missing.iter().any(|(i, t)| *i == rule && t == test)
    }

    /// The tests to run, from the repo root, each once. A test that is not there is left out: the command would fail.
    pub fn tests(&self, rep: &Report) -> Vec<String> {
        let all = self.hits.iter().flat_map(|h| {
            rep.cfg.guards[h.rule].tests.iter().filter(|t| !self.is_missing(h.rule, t)).cloned()
        });
        all.collect::<BTreeSet<_>>().into_iter().collect()
    }

    pub fn text(&self, rep: &Report, all: bool) {
        let rules = &rep.cfg.guards;
        if !self.hits.is_empty() {
            println!("  {} {}", rep.b("Required by [[guard]] rules:"), self.tests(rep).len());
        }
        for h in &self.hits {
            let r = &rules[h.rule];
            for t in r.tests.iter().filter(|t| !self.is_missing(h.rule, t)) {
                println!("    {t}{}", rep.d(&format!("  rule \"{}\"", r.name)));
            }
            let limit = if all { usize::MAX } else { 3 };
            for m in h.matches.iter().take(limit) {
                let side = if m.side == Side::Named { "in" } else { m.side.word() };
                println!("      {}", rep.d(&format!("`{}` {side} {}:{}", m.contains, m.file, m.line)));
            }
            if h.matches.len() > limit {
                println!("      {}", rep.d(&format!("+{} more (--all lists them)", h.matches.len() - limit)));
            }
        }
        for (i, t) in &self.missing {
            println!("  {}", rep.b(&format!("Guard \"{}\" names {t}, which does not exist: fix [[guard]] in waterline.toml", rules[*i].name)));
        }
    }

    pub fn json(&self, rep: &Report) -> Value {
        let rules = &rep.cfg.guards;
        json!({
            "declared": rules.len(),
            "matched": self.hits.iter().map(|h| json!({
                "rule": rules[h.rule].name,
                "tests": rules[h.rule].tests,
                "matches": h.matches.iter().take(SHOWN).map(|m| json!({
                    "file": m.file,
                    "line": m.line,
                    "change": m.side.word(),
                    "contains": m.contains,
                })).collect::<Vec<_>>(),
                "matches_more": h.matches.len().saturating_sub(SHOWN),
            })).collect::<Vec<_>>(),
            "missing": self.missing.iter().map(|(i, t)| json!({ "rule": rules[*i].name, "test": t })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_of_a_hunk() {
        let d = "--- a/app/a b.tsx\t\n+++ b/app/a b.tsx\t\n@@ -3 +3,2 @@ x\n--- old\n+++ new\n+two\n\\ No newline at end of file\n--- a/gone.ts\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-one\n-two\n";
        let got: Vec<(String, u32, Side, String)> = parse(d).into_iter().map(|l| (l.file, l.line, l.side, l.text)).collect();
        let want = [
            ("app/a b.tsx", 3, Side::Removed, "-- old"),
            ("app/a b.tsx", 3, Side::Added, "++ new"),
            ("app/a b.tsx", 4, Side::Added, "two"),
            ("gone.ts", 1, Side::Removed, "one"),
            ("gone.ts", 2, Side::Removed, "two"),
        ]
        .map(|(f, n, s, t)| (f.to_string(), n, s, t.to_string()));
        assert_eq!(got, want);
    }

    #[test]
    fn globs_start_in_a_directory() {
        assert_eq!(base_dir("app/**/*.tsx"), "app");
        assert_eq!(base_dir("apps/app/src/[id].tsx"), "apps/app/src");
        assert_eq!(base_dir("app/index.tsx"), "app");
        assert_eq!(base_dir("**/*.ts"), "");
        assert_eq!(base_dir("{app,lib}/*.ts"), "");
    }

    #[test]
    fn rules_name_files_text_and_tests() {
        let rule = |files: &str, contains: &str| {
            from_file(Some(vec![RuleFile {
                name: "Flags".into(),
                files: vec![files.into()],
                contains: vec![contains.into()],
                tests: vec!["./test/a.test.ts".into()],
            }]))
        };
        let r = &rule("app/[id].tsx", "X").unwrap()[0];
        assert!(r.watches("app/[id].tsx") && !r.watches("app/id.tsx"));
        assert_eq!(r.tests, ["test/a.test.ts"]);
        let r = &rule("./app/", "X").unwrap()[0];
        assert!(r.watches("app/a/b.tsx") && !r.watches("apps/a.tsx"));
        assert!(rule("app/", " ").is_err() && rule("app/", "a\nb").is_err() && rule("app/{", "X").is_err());
    }
}
