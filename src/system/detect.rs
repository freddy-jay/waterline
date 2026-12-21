//! The `[system]` of a repo that does not declare one, read from the layouts whose place in the tree says what they
//! are: a Supabase project (`supabase/migrations`, `supabase/tests`, `supabase/functions/NAME/index.ts`), Cloudflare
//! Workers (the `main` of a wrangler config) and Netlify functions (`netlify/functions`).
//!
//! Only `--impact` and `--doctor` ask for it, so no other query pays for the look, which reads directory names two
//! levels deep and the few files that matter, never the code. A `[system]` table in waterline.toml, even an empty one,
//! turns it off. A layout whose calls waterline cannot follow (Prisma, Drizzle and D1 migrations) is left out: its
//! tables would look as if nothing used them.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use globset::{Glob, GlobSetBuilder};
use serde_json::Value;

use super::{EntryRule, System, entry_name};
use crate::config::{Config, dependency_names, is_test_file, package_json, read_json};
use crate::resolve::{CODE_EXT, join};

/// How deep below the root a server project may sit: `apps/api/wrangler.toml` is two.
const DEPTH: usize = 2;
/// Directories that hold copies of projects, not the repo's own, or build output.
const SKIP: [&str; 15] = [
    "node_modules", "vendor", "dist", "build", "out", "coverage", "docs", "examples", "example", "templates", "fixtures", "test", "tests",
    "__tests__", "__mocks__",
];

#[derive(Default)]
struct Found {
    system: System,
    /// Files per kind of entry point whose name is the one their path gives.
    by_kind: BTreeMap<&'static str, Vec<String>>,
    /// Entry points named in a config file.
    named: Vec<EntryRule>,
    /// Directories (or files) of code the graph needs.
    code: Vec<String>,
}

/// Fill in `cfg.system`, and add the code of its entry points to `cfg.sources`, when waterline.toml has no `[system]`
/// and the repo has a layout that is known.
pub fn apply(cfg: &mut Config) {
    if cfg.system.is_some() {
        return;
    }
    let mut found = Found::default();
    let dirs = project_dirs(&cfg.root, &cfg.app);
    // One database: a second Supabase project's migrations would be read as later changes to the first one's.
    if let Some(dir) = dirs.iter().map(|d| join(d, "supabase")).find(|d| ["migrations", "functions"].iter().any(|s| cfg.root.join(d).join(s).is_dir())) {
        supabase(&cfg.root, &dir, &mut found);
    }
    for d in &dirs {
        worker(cfg, d, &mut found);
        netlify(&cfg.root, d, &mut found);
    }
    if found.system.detected.is_empty() {
        return;
    }
    let mut entries: Vec<EntryRule> = found.by_kind.iter().filter_map(|(kind, files)| rule(kind, files, None, None)).collect();
    entries.extend(found.named);
    found.system.entries = entries;
    for c in found.code {
        if !cfg.sources.iter().any(|s| covers(s, &c)) {
            cfg.sources.push(c);
        }
    }
    cfg.system = Some(found.system);
}

/// Whether reading `source` reads `path` too.
fn covers(source: &str, path: &str) -> bool {
    let source = join("", source);
    source.is_empty() || path == source || path.strip_prefix(&source).is_some_and(|r| r.starts_with('/'))
}

/// The root, the app and every directory up to `DEPTH` below the root, shallowest first.
fn project_dirs(root: &Path, app: &str) -> Vec<String> {
    let walker = ignore::WalkBuilder::new(root)
        .max_depth(Some(DEPTH))
        .require_git(false)
        .filter_entry(|e| e.depth() == 0 || (e.file_type().is_some_and(|t| t.is_dir()) && !e.file_name().to_str().is_some_and(|n| SKIP.contains(&n))))
        .build();
    let mut dirs: Vec<String> = walker
        .flatten()
        .filter_map(|e| Some(e.path().strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/")))
        .collect();
    dirs.push(app.to_string());
    dirs.sort_by(|a, b| (!a.is_empty(), a.matches('/').count(), a).cmp(&(!b.is_empty(), b.matches('/').count(), b)));
    dirs.dedup();
    dirs
}

fn rule(kind: &str, files: &[String], name: Option<String>, who: Option<String>) -> Option<EntryRule> {
    let mut b = GlobSetBuilder::new();
    for f in files {
        b.add(Glob::new(&globset::escape(f)).ok()?);
    }
    Some(EntryRule { kind: kind.to_string(), globs: b.build().ok()?, name, who })
}

/// The names in a directory, sorted, hidden ones left out: (name, is a directory).
fn list(dir: &Path) -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().is_dir()))
        .filter(|(n, _)| !n.starts_with('.'))
        .collect();
    v.sort();
    v
}

/// `dir/stem.ts`, or the same with another code extension.
fn code_file(root: &Path, dir: &str, stem: &str) -> Option<String> {
    CODE_EXT.iter().map(|x| join(dir, &format!("{stem}.{x}"))).find(|f| root.join(f).is_file())
}

/// A function whose name says it is a webhook (`stripe-webhook`) is called from outside; any other is an endpoint.
fn kind_of(name: &str) -> &'static str {
    let hook = name.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w.eq_ignore_ascii_case("webhook") || w.eq_ignore_ascii_case("webhooks"));
    if hook { "webhook" } else { "endpoint" }
}

fn supabase(root: &Path, dir: &str, found: &mut Found) {
    let sub = |s: &str| Some(join(dir, s)).filter(|p| root.join(p).is_dir());
    found.system.detected.push(dir.to_string());
    found.system.migrations.extend(sub("migrations"));
    found.system.sql_tests.extend(sub("tests"));
    let Some(functions) = sub("functions") else { return };
    // `[functions.NAME] entrypoint` in config.toml, relative to the Supabase directory.
    let config: Option<toml::Table> = fs::read_to_string(root.join(dir).join("config.toml")).ok().and_then(|t| toml::from_str(&t).ok());
    let entrypoint = |name: &str| Some(config.as_ref()?.get("functions")?.get(name)?.get("entrypoint")?.as_str()?.to_string());
    for (name, is_dir) in list(&root.join(&functions)) {
        // `_shared` and the like hold code for the functions, and are not deployed.
        if !is_dir || name.starts_with('_') {
            continue;
        }
        let set = entrypoint(&name).map(|e| join(dir, &e)).filter(|f| root.join(f).is_file());
        match set.or_else(|| code_file(root, &join(&functions, &name), "index")) {
            Some(f) if entry_name(&f) == name => found.by_kind.entry(kind_of(&name)).or_default().push(f),
            Some(f) => {
                found.named.extend(rule(kind_of(&name), std::slice::from_ref(&f), Some(name), None));
                found.code.push(f);
            }
            None => {}
        }
    }
    found.code.push(functions);
}

/// The wrangler config of a directory, in the order wrangler looks for it: (file name, content).
fn wrangler(dir: &Path) -> Option<(&'static str, Value)> {
    ["wrangler.json", "wrangler.jsonc", "wrangler.toml"].into_iter().find(|n| dir.join(n).is_file()).and_then(|n| {
        let v = if n.ends_with(".toml") { toml::from_str(&fs::read_to_string(dir.join(n)).ok()?).ok()? } else { read_json(&dir.join(n))? };
        Some((n, v))
    })
}

fn worker(cfg: &Config, dir: &str, found: &mut Found) {
    let root = &cfg.root;
    let Some((file, v)) = wrangler(&root.join(dir)) else { return };
    // A `main` that a build writes (`.open-next/worker.js`, `dist/index.js`) or a package names is not source code.
    let Some(main) = v.get("main").and_then(Value::as_str).map(|m| m.trim_start_matches("./")) else { return };
    let built = main.split('/').any(|p| (p.starts_with('.') && p != "..") || SKIP[..5].contains(&p));
    let main = join(dir, main);
    if built || !CODE_EXT.iter().any(|x| main.ends_with(&format!(".{x}"))) || !root.join(&main).is_file() {
        return;
    }
    let name = v.get("name").and_then(Value::as_str).map_or_else(|| entry_name(&main), String::from);
    let crons: Vec<&str> = v.pointer("/triggers/crons").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let who = (!crons.is_empty())
        .then(|| format!("whoever calls its URL; no one sees its scheduled runs ({}), and a failure there shows only in its logs", crons.join(", ")));
    found.named.extend(rule("worker", std::slice::from_ref(&main), Some(name), who));
    found.system.detected.push(join(dir, file));
    // The package around the worker; at the root, only the directory `main` is in, as the rest is the app's.
    found.code.push(if !dir.is_empty() {
        dir.to_string()
    } else {
        main.rsplit_once('/').map_or_else(|| main.clone(), |(d, _)| d.to_string())
    });
    // The workspace packages it uses, as the app's own are read.
    let deps = package_json(&root.join(dir)).map(|p| dependency_names(&p)).unwrap_or_default();
    found.code.extend(cfg.packages.iter().filter(|(n, _)| deps.contains(n)).map(|(_, d)| d.clone()));
}

/// `netlify/functions/NAME.ts`, `NAME/index.ts` or `NAME/NAME.ts`.
fn netlify(root: &Path, dir: &str, found: &mut Found) {
    let functions = join(dir, "netlify/functions");
    if !root.join(&functions).is_dir() {
        return;
    }
    let before: usize = found.by_kind.values().map(Vec::len).sum();
    for (name, is_dir) in list(&root.join(&functions)) {
        let file = if is_dir {
            let d = join(&functions, &name);
            code_file(root, &d, "index").or_else(|| code_file(root, &d, &name))
        } else {
            let code = CODE_EXT.iter().any(|x| name.ends_with(&format!(".{x}"))) && !name.ends_with(".d.ts");
            Some(join(&functions, &name)).filter(|f| code && !is_test_file(f))
        };
        if let Some(f) = file {
            found.by_kind.entry(kind_of(&entry_name(&f))).or_default().push(f);
        }
    }
    if found.by_kind.values().map(Vec::len).sum::<usize>() > before {
        found.system.detected.push(functions.clone());
        found.code.push(functions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_covers_what_is_under_it() {
        assert!(covers(".", "supabase/functions"));
        assert!(covers("./", "x"));
        assert!(covers("supabase", "supabase/functions"));
        assert!(covers("workers/api", "workers/api"));
        assert!(!covers("workers/api", "workers/api-two"));
        assert!(!covers("supabase/functions/a", "supabase/functions"));
    }

    #[test]
    fn a_webhook_is_known_by_a_word_of_its_name() {
        assert_eq!(kind_of("stripe-webhook"), "webhook");
        assert_eq!(kind_of("webhooks_github"), "webhook");
        assert_eq!(kind_of("rewebhooked"), "endpoint");
        assert_eq!(kind_of("checkout"), "endpoint");
    }
}
