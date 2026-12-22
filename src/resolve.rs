//! Import specifier to every file it can load.
//!
//! Not `oxc_resolver`: waterline needs every platform variant of an import (`Foo.tsx`, `Foo.web.tsx`, `Foo.ios.tsx`), not
//! the one a bundler would pick, and it must work on a bare checkout with no `node_modules`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

use crate::config::Config;

pub const CODE_EXT: [&str; 5] = ["tsx", "ts", "jsx", "js", "mjs"];
pub const ASSET_EXT: [&str; 11] = [
    "png", "jpg", "jpeg", "gif", "webp", "svg", "json", "ttf", "otf", "mp4", "lottie",
];

pub struct Resolver<'c> {
    cfg: &'c Config,
    /// Repo-relative paths of every parsed file.
    files: &'c HashSet<String>,
    cache: Mutex<HashMap<(String, String), Vec<String>>>,
}

fn dir_of(file: &str) -> &str {
    file.rfind('/').map_or("", |i| &file[..i])
}

/// Joins and normalises `a/b` + `../c` without touching the disk.
pub fn join(dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

impl<'c> Resolver<'c> {
    pub fn new(cfg: &'c Config, files: &'c HashSet<String>) -> Self {
        Resolver {
            cfg,
            files,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// A relative import or an alias: something that should be in the repo.
    pub fn is_local(&self, spec: &str) -> bool {
        spec.starts_with('.')
            || self
                .cfg
                .aliases
                .iter()
                .any(|(a, _)| spec.starts_with(a.as_str()))
    }

    /// The repo path a specifier points at, before extension probing, or None for an npm package.
    fn base(&self, from: &str, spec: &str) -> Option<String> {
        if spec.starts_with('.') {
            return Some(join(dir_of(from), spec));
        }
        for (a, t) in &self.cfg.aliases {
            if let Some(rest) = spec.strip_prefix(a.as_str()) {
                return Some(join(t, rest));
            }
        }
        for (p, t) in &self.cfg.packages {
            if spec == p {
                return Some(t.clone());
            }
            if let Some(rest) = spec
                .strip_prefix(p.as_str())
                .and_then(|r| r.strip_prefix('/'))
            {
                return Some(join(t, rest));
            }
        }
        None
    }

    pub fn resolve(&self, from: &str, spec: &str) -> Vec<String> {
        let key = (dir_of(from).to_string(), spec.to_string());
        if let Some(v) = self.cache.lock().unwrap().get(&key) {
            return v.clone();
        }
        let mut out = self.resolve_uncached(from, spec);
        // A generated file (`[system] generated`) stands for the source it is built from.
        if let Some(sys) = &self.cfg.system {
            // Not parsed (ignored, or too big to read): the import still names it.
            if out.is_empty()
                && let Some(base) = self.base(from, spec)
                && let Some((g, _)) = sys.generated.iter().find(|(g, _)| *g == base)
            {
                out.push(g.clone());
            }
            for f in out.iter_mut() {
                if let Some((_, src)) = sys.generated.iter().find(|(g, _)| g == f)
                    && self.files.contains(src)
                {
                    *f = src.clone();
                }
            }
        }
        self.cache.lock().unwrap().insert(key, out.clone());
        out
    }

    fn resolve_uncached(&self, from: &str, spec: &str) -> Vec<String> {
        let Some(mut base) = self.base(from, spec) else {
            return Vec::new();
        };
        let ext = base
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .filter(|e| !e.contains('/'));
        if let Some(e) = &ext {
            if ASSET_EXT.contains(&e.as_str()) {
                let exists = self.files.contains(&base) || self.cfg.root.join(&base).is_file();
                return if exists { vec![base] } else { Vec::new() };
            }
            if CODE_EXT.contains(&e.as_str()) {
                // `./Foo.tsx` names that one file, never `Foo.web.tsx`.
                if self.files.contains(&base) {
                    return vec![base];
                }
                // TS ESM style: `./Foo.js` names `Foo.ts`.
                base.truncate(base.len() - e.len() - 1);
            }
        }
        let found = self.probe(&base);
        if !found.is_empty() {
            return found;
        }
        let found = self.probe(&format!("{base}/index"));
        if !found.is_empty() {
            return found;
        }
        // A local package directory (`modules/foo` with a package.json `main`).
        if let Some(main) = package_main(&self.cfg.root.join(&base)) {
            let target = join(&base, main.trim_start_matches("./"));
            let target = CODE_EXT
                .iter()
                .find_map(|e| target.strip_suffix(&format!(".{e}")))
                .unwrap_or(&target)
                .to_string();
            return self.probe(&target);
        }
        Vec::new()
    }

    /// Every parsed file `base.<ext>` or `base.<platform>.<ext>`.
    fn probe(&self, base: &str) -> Vec<String> {
        let mut out = Vec::new();
        for e in CODE_EXT {
            let f = format!("{base}.{e}");
            if self.files.contains(&f) {
                out.push(f);
            }
            for p in &self.cfg.platforms {
                let f = format!("{base}.{p}.{e}");
                if self.files.contains(&f) {
                    out.push(f);
                }
            }
        }
        out
    }
}

fn package_main(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("main").and_then(|m| m.as_str()).map(String::from)
}
