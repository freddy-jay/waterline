//! `[addresses]`: where the glob adapter's screens are served. An entry is a file, or a pattern with one `*` for the
//! rest of the path, and gives one address, several (a page in two languages) or `false` for none.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::Deserialize;
use waterline_core::Graph;

/// An entry's right side as written.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum AddressFile {
    One(String),
    Many(Vec<String>),
    /// Only `false`: the file has no address of its own.
    Off(bool),
}

#[derive(Debug, Clone)]
pub struct Rule {
    /// The file or pattern as written, without a leading `./`.
    pub from: String,
    /// The addresses, each with a `*` where the pattern's goes. Empty: none.
    pub to: Vec<String>,
}

impl Rule {
    /// What the `*` stands for in `file` (empty for an exact entry), if the rule matches it.
    fn rest<'f>(&self, file: &'f str) -> Option<&'f str> {
        match self.from.split_once('*') {
            None => (self.from == file).then_some(""),
            Some((head, tail)) => file.strip_prefix(head)?.strip_suffix(tail),
        }
    }
}

/// The rules, the one that decides first: a file before a pattern, then the pattern with more text.
pub fn from_file(map: Option<BTreeMap<String, AddressFile>>, adapter: &str) -> Result<Vec<Rule>> {
    let map = map.unwrap_or_default();
    if !map.is_empty() && adapter != "glob" {
        bail!("addresses: {adapter} finds addresses by itself; [addresses] is only for adapter = \"glob\"");
    }
    let mut out: Vec<Rule> = Vec::new();
    for (from, to) in map {
        let from = from.trim().trim_start_matches("./").to_string();
        let stars = from.matches('*').count();
        if from.is_empty() || stars > 1 {
            bail!("addresses {from:?}: write a file, or a pattern with one `*` for the rest of the path");
        }
        let to = match to {
            AddressFile::One(a) => vec![a],
            AddressFile::Many(list) if !list.is_empty() => list,
            AddressFile::Off(false) => Vec::new(),
            _ => bail!("addresses {from:?}: write an address, a list of them, or false for a file without one"),
        };
        for a in &to {
            if !a.starts_with('/') || a.matches('*').count() > stars {
                bail!("addresses {from:?}: {a:?} must start with `/`, and can hold one `*` only when the pattern has one");
            }
        }
        if out.iter().any(|r| r.from == from) {
            bail!("addresses: two entries for {from}");
        }
        out.push(Rule { from, to });
    }
    out.sort_by_key(|r| (r.from.contains('*'), std::cmp::Reverse(r.from.len())));
    Ok(out)
}

/// The addresses of a file. Empty when no rule matches it or its rule says it has none.
pub fn of(rules: &[Rule], file: &str) -> Vec<String> {
    let Some((rule, rest)) = rules.iter().find_map(|r| Some((r, r.rest(file)?))) else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for to in &rule.to {
        let a = to.replace('*', rest);
        // A folder's index file is served at the folder.
        let a = if to.contains('*') && a.ends_with("/index") { &a[..a.len() - "index".len()] } else { &a };
        let a = a.trim_end_matches('/');
        let a = if a.is_empty() { "/" } else { a };
        if !out.iter().any(|o| o == a) {
            out.push(a.to_string());
        }
    }
    out
}

/// The entries that match no screen.
pub fn problems(rules: &[Rule], g: &Graph) -> Vec<String> {
    let used = |r: &Rule| g.screens.iter().flat_map(|s| &s.files).any(|&f| r.rest(&g.files[f as usize]).is_some());
    rules
        .iter()
        .filter(|r| !g.screens.is_empty() && !used(r))
        .map(|r| format!("addresses {:?}: matches no screen (paths are from the repository root)", r.from))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(entries: &[(&str, &[&str])]) -> Vec<Rule> {
        let map = entries.iter().map(|(f, to)| {
            let to = if to.is_empty() { AddressFile::Off(false) } else { AddressFile::Many(to.iter().map(|a| a.to_string()).collect()) };
            (f.to_string(), to)
        });
        from_file(Some(map.collect()), "glob").unwrap()
    }

    #[test]
    fn a_pattern_drops_its_folder_extension_and_index() {
        let r = rules(&[("site/*.ts", &["/*"])]);
        for (file, address) in [
            ("site/pricing.ts", "/pricing"),
            ("site/docs/setup.ts", "/docs/setup"),
            ("site/index.ts", "/"),
            ("site/docs/index.ts", "/docs"),
            // Only a file named index.
            ("site/card-index.ts", "/card-index"),
        ] {
            assert_eq!(of(&r, file), [address], "{file}");
        }
        assert!(of(&r, "other/pricing.ts").is_empty());
    }

    #[test]
    fn the_most_exact_entry_decides() {
        let r = rules(&[
            ("site/*.ts", &["/*"]),
            ("site/docs/*.ts", &["/help/*", "/de/help/*"]),
            ("site/docs/faq.ts", &["/questions/"]),
            ("site/404.ts", &[]),
        ]);
        assert_eq!(of(&r, "site/docs/setup.ts"), ["/help/setup", "/de/help/setup"]);
        assert_eq!(of(&r, "site/docs/faq.ts"), ["/questions"]);
        assert!(of(&r, "site/404.ts").is_empty());
    }

    #[test]
    fn a_pattern_needs_its_whole_text() {
        // The head and the tail may not share characters.
        assert!(of(&rules(&[("a/b*b.ts", &["/*"])]), "a/b.ts").is_empty());
    }
}
