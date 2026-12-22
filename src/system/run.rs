//! `[system.run]`: the commands waterline.toml gives for test files, by glob. `--impact` and `--tests` both read them.

use std::collections::BTreeMap;

use crate::config::Config;

/// One command for the files it matches.
pub struct Command {
    /// As waterline.toml writes it, with `{files}`.
    pub written: String,
    /// With the files filled in.
    pub line: String,
    /// From the repo root.
    pub files: Vec<String>,
}

/// The command of each file, from the last glob that matches it, and the files no glob matches.
pub fn commands(cfg: &Config, files: &[String]) -> (Vec<Command>, Vec<String>) {
    let rules = cfg.system.as_ref().map_or(&[][..], |s| &s.run);
    let mut by: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut rest = Vec::new();
    for f in files {
        match rules.iter().rev().find(|(g, _, _)| g.is_match(f)) {
            Some((_, _, c)) => by.entry(c).or_default().push(f.clone()),
            None => rest.push(f.clone()),
        }
    }
    (by.into_iter().map(|(c, files)| Command { written: c.to_string(), line: fill_files(c, &files), files }).collect(), rest)
}

/// A run command with its file lists filled in: `{files}` is the repo-relative paths, `{files:DIR}` the paths relative
/// to DIR, for a command that runs inside a package (`pnpm --filter app exec vitest run {files:apps/app}`).
fn fill_files(command: &str, files: &[String]) -> String {
    let mut out = String::new();
    let mut rest = command;
    while let Some(at) = rest.find("{files") {
        let Some(len) = rest[at..].find('}') else { break };
        let inner = &rest[at + 1..at + len];
        let list = match inner.strip_prefix("files:") {
            Some(dir) => files.iter().map(|f| relative_to(f, dir)).collect::<Vec<_>>().join(" "),
            None if inner == "files" => files.join(" "),
            None => rest[at..=at + len].to_string(),
        };
        out.push_str(&rest[..at]);
        out.push_str(&list);
        rest = &rest[at + len + 1..];
    }
    out.push_str(rest);
    out
}

/// `apps/app/x.test.ts` relative to `apps/app` is `x.test.ts`; `lib/y.ts` relative to `apps/app` is `../../lib/y.ts`.
fn relative_to(file: &str, dir: &str) -> String {
    let dir: Vec<&str> = dir.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let file: Vec<&str> = file.split('/').collect();
    let same = dir.iter().zip(&file).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<&str> = vec![".."; dir.len() - same];
    parts.extend(&file[same..]);
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_lists_relative_to_a_package() {
        let f = vec!["apps/app/src/a.test.ts".to_string(), "apps/app/b.test.tsx".to_string()];
        assert_eq!(fill_files("vitest run {files}", &f), "vitest run apps/app/src/a.test.ts apps/app/b.test.tsx");
        assert_eq!(fill_files("pnpm --filter app exec vitest run {files:apps/app}", &f), "pnpm --filter app exec vitest run src/a.test.ts b.test.tsx");
        assert_eq!(fill_files("x {files:apps/app/}", &f), "x src/a.test.ts b.test.tsx");
        assert_eq!(fill_files("x {files:packages/core}", &f[..1]), "x ../../apps/app/src/a.test.ts");
        assert_eq!(fill_files("run all", &f), "run all");
        assert_eq!(fill_files("x {other} {files:.}", &f[..1]), "x {other} apps/app/src/a.test.ts");
    }
}
