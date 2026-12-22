//! The commands that run Playwright specs: a `[system.run]` command that matches, else `npx playwright test` where the
//! repo sets Playwright up. A spec with neither gets no command.

use std::collections::BTreeMap;
use std::path::Path;

use crate::config::{Config, dependency_names, package_json};
use crate::system::run;
use crate::test_reach::Run;

const RUNNER: &str = "npx playwright test";

/// Where to run a spec from: the nearest directory above it with a Playwright config, else with a package.json that
/// depends on Playwright.
fn home(root: &Path, spec: &str) -> Option<String> {
    let up = || Path::new(spec).ancestors().skip(1);
    up().find(|d| super::read::config_in(&root.join(d)).is_some())
        .or_else(|| up().find(|d| package_json(&root.join(d)).is_some_and(|p| dependency_names(&p).iter().any(|n| n == "@playwright/test"))))
        .map(|d| d.to_string_lossy().replace('\\', "/"))
}

/// Playwright reads each path as a regular expression: escape what is special in one (`[id].spec.ts`), and quote for
/// the shell when needed. A plain dot matches itself.
fn argument(file: &str) -> String {
    let mut out = String::new();
    for c in file.chars() {
        if "[](){}+*?^$|\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    let plain = |c: char| c.is_alphanumeric() || "/._-@".contains(c);
    if out.chars().all(plain) { out } else { format!("'{}'", out.replace('\'', "'\\''")) }
}

/// A command written for another runner: a wide glob (`**/*.spec.ts`) can take Playwright's files with its own.
fn other_runner(command: &str) -> bool {
    command.split(|c: char| !c.is_alphanumeric()).any(|w| w == "vitest" || w == "jest")
}

pub fn commands(cfg: &Config, specs: &[String]) -> Vec<Run> {
    let (declared, mut rest) = run::commands(cfg, specs);
    let mut out = Vec::new();
    for c in declared {
        if other_runner(&c.written) {
            rest.extend(c.files);
        } else {
            out.push(Run { dir: String::new(), runner: Some(c.written), command: c.line, files: c.files });
        }
    }
    let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for f in rest {
        if let Some(dir) = home(&cfg.root, &f) {
            let rel = if dir.is_empty() { f } else { f[dir.len() + 1..].to_string() };
            by.entry(dir).or_default().push(rel);
        }
    }
    out.extend(by.into_iter().map(|(dir, mut files)| {
        files.sort();
        let list = files.iter().map(|f| argument(f)).collect::<Vec<_>>().join(" ");
        let cd = if dir.is_empty() { String::new() } else { format!("cd {dir} && ") };
        Run { command: format!("{cd}{RUNNER} {list}"), runner: Some(RUNNER.to_string()), dir, files }
    }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_safe_for_playwright_and_the_shell() {
        assert_eq!(argument("e2e/a-b.spec.ts"), "e2e/a-b.spec.ts");
        assert_eq!(argument("e2e/[id].spec.ts"), r"'e2e/\[id\].spec.ts'");
        assert_eq!(argument("e2e/my list.spec.ts"), "'e2e/my list.spec.ts'");
    }

    #[test]
    fn a_vitest_command_is_not_playwrights() {
        assert!(other_runner("pnpm --filter app exec vitest run {files}"));
        assert!(!other_runner("npm run e2e -- {files}"));
    }
}
