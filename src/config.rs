//! `waterline.toml` plus auto-detection: one plain `Config` value for the rest of the tool.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;

pub const CONFIG_FILE: &str = "waterline.toml";

/// What the user may write in `waterline.toml`. Every key is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    /// The branch changes are checked against, when the clone's default branch is not it or not known (see
    /// `default_branch`, which reads it with `base`).
    #[allow(dead_code)]
    pub base: Option<String>,
    pub adapter: Option<String>,
    /// The app package directory (where its package.json is). Detected from the framework dependency.
    pub app: Option<String>,
    pub sources: Option<Vec<String>>,
    pub routes: Option<String>,
    /// For the glob adapter: files that are screens.
    pub screens: Option<Vec<String>>,
    /// For the glob adapter: files that wrap screens, as a layout does (see `routes::glob`).
    pub layout: Option<Vec<crate::routes::glob::LayoutFile>>,
    /// For the glob adapter: the address each screen file is served at (see `routes::addresses`).
    pub addresses: Option<BTreeMap<String, crate::routes::addresses::AddressFile>>,
    pub hubs: Option<Vec<String>>,
    pub ignore: Option<Vec<String>>,
    pub platforms: Option<Vec<String>>,
    pub aliases: Option<BTreeMap<String, String>>,
    pub packages: Option<BTreeMap<String, String>>,
    /// For `--architecture`: feature name to path rules (a directory ends in `/`), plus `allow`: feature to the
    /// features it may use, and `entry`: feature to its entry files.
    pub features: Option<toml::Table>,
    /// For `--surfaces`: what makes a popup or card a node (see `surfaces`).
    pub surfaces: Option<crate::surfaces::RulesFile>,
    /// For `--impact`: the rest of the system beside the app (see `system`).
    pub system: Option<crate::system::SystemFile>,
    /// For `--review`: things outside the app to refresh when a change reaches what they show (see `refresh`).
    pub refresh: Option<Vec<crate::refresh::EntryFile>>,
    /// For `--tests` and `--impact`: what existing Playwright specs visit (see `playwright`).
    pub playwright: Option<Vec<crate::playwright::Mapping>>,
    /// For `--tests` and `--impact`: tests that lines holding a text require (see `guards`).
    pub guard: Option<Vec<crate::guards::RuleFile>>,
    /// For `--test-plan`: Maestro flows, lists of manual checks and device packages (see `end_to_end`).
    pub tests: Option<crate::end_to_end::Rules>,
    /// For `--scenarios`: what the source cannot say about checking a screen (see `scenarios`).
    pub verify: Option<crate::scenarios::config::Verify>,
    /// For `--data`: fields that should not go just anywhere, and the app's own functions that send (see `private`).
    pub private: Option<Vec<crate::private::Group>>,
    pub wrappers: Option<crate::private::Wrappers>,
    /// For `--review`: the dictionaries and the functions that read them, to match changed keys (see `translations`).
    pub translations: Option<crate::translations::RulesFile>,
    /// Whether `--review` asks React Compiler about the change (see `compiler::review`).
    pub compiler: Option<crate::compiler::review::CompilerFile>,
    /// For `waterline watch`, which reads it with `watch`.
    #[allow(dead_code)]
    pub watch: Option<crate::watch::WatchFile>,
}

/// `base` alone, without the detection `Config::load` does: the hooks and `--conflicts` need it before any config.
pub fn base(root: &Path, explicit: Option<&Path>) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct Only {
        base: Option<String>,
    }
    let path = explicit.map(Path::to_path_buf).unwrap_or_else(|| root.join(CONFIG_FILE));
    let Ok(text) = fs::read_to_string(&path) else { return Ok(None) };
    let only: Only = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
    match only.base {
        Some(b) if !crate::base::is_revision(&b) => bail!("base = {b:?} in {}: write a branch name", path.display()),
        b => Ok(b),
    }
}

/// `[watch]` alone: any repo can be watched, also one without an app that waterline knows.
pub fn watch(root: &Path, explicit: Option<&Path>) -> Result<crate::watch::WatchFile> {
    #[derive(Deserialize)]
    struct Only {
        watch: Option<crate::watch::WatchFile>,
    }
    let path = explicit.map(Path::to_path_buf).unwrap_or_else(|| root.join(CONFIG_FILE));
    let Ok(text) = fs::read_to_string(&path) else { return Ok(Default::default()) };
    let only: Only = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
    Ok(only.watch.unwrap_or_default())
}

#[derive(Debug, Clone)]
pub struct Config {
    pub root: PathBuf,
    pub adapter: String,
    pub app: String,
    pub sources: Vec<String>,
    pub routes: String,
    /// `routes` came from waterline.toml, not detection.
    pub routes_explicit: bool,
    pub screens: Vec<String>,
    /// `[[layout]]` entries, in file order. Only with the glob adapter.
    pub layouts: Vec<crate::routes::glob::LayoutRule>,
    /// `[addresses]`, the entry that decides first. Only with the glob adapter.
    pub addresses: Vec<crate::routes::addresses::Rule>,
    pub hubs: Vec<String>,
    pub ignore: Vec<String>,
    pub platforms: Vec<String>,
    /// Prefix to repo-relative target, longest prefix first.
    pub aliases: Vec<(String, String)>,
    /// Workspace package name to its source directory.
    pub packages: Vec<(String, String)>,
    /// Feature name to path rules, by name.
    pub features: Vec<(String, Vec<String>)>,
    /// Feature to the features it may use besides itself and `shared`.
    pub allow: Vec<(String, Vec<String>)>,
    /// Feature to its entry files, the only ones another feature should import.
    pub entry: Vec<(String, Vec<String>)>,
    /// With `--tests`: test files are in the graph, so the tests that reach a change can be found. Off by default.
    pub tests: bool,
    /// `[surfaces]`, with the defaults filled in.
    pub surfaces: crate::surfaces::Rules,
    /// `[system]`: migrations, SQL tests, generated files and entry points. None when the file has no `[system]`,
    /// unless `system::detect` filled it in.
    pub system: Option<crate::system::System>,
    /// `[[refresh]]` entries, in file order. Empty when none are declared.
    pub refresh: Vec<crate::refresh::Entry>,
    /// `[[playwright]]` entries, in file order.
    pub playwright: Vec<crate::playwright::Mapping>,
    /// `[[guard]]` rules, in file order. Empty when none are declared.
    pub guards: Vec<crate::guards::Rule>,
    /// `[tests]`, or its defaults.
    pub end_to_end: crate::end_to_end::Rules,
    /// `[verify]`, or its defaults.
    pub verify: crate::scenarios::config::Verify,
    /// `[[private]]` tables, in file order, and `[wrappers]`.
    pub private: Vec<crate::private::Group>,
    pub wrappers: crate::private::Wrappers,
    /// `[translations]`. None when the file has none.
    pub translations: Option<crate::translations::Rules>,
    /// `[compiler]`, or its defaults.
    pub compiler: crate::compiler::review::CompilerFile,
}

type Lists = Vec<(String, Vec<String>)>;

/// `[features]`: arrays are features; the `allow` table lists allowed dependencies and the `entry` table entry files.
fn features_of(t: Option<toml::Table>) -> Result<(Lists, Lists, Lists)> {
    let strings = |k: &str, v: &toml::Value| -> Result<Vec<String>> {
        let Some(a) = v.as_array() else { bail!("features.{k}: write a list of paths") };
        a.iter()
            .map(|x| x.as_str().map(String::from).with_context(|| format!("features.{k}: every entry is a path string")))
            .collect()
    };
    let (mut features, mut allow, mut entry) = (Vec::new(), Vec::new(), Vec::new());
    for (k, v) in t.unwrap_or_default() {
        if k == "allow" {
            let Some(t) = v.as_table() else { bail!("features.allow: write a table of feature = [features]") };
            for (f, to) in t {
                allow.push((f.clone(), strings(&format!("allow.{f}"), to)?));
            }
        } else if let Some(t) = v.as_table().filter(|_| k == "entry") {
            // A list is a feature that happens to be named `entry`.
            for (f, files) in t {
                entry.push((f.clone(), strings(&format!("entry.{f}"), files)?));
            }
        } else {
            features.push((k.clone(), strings(&k, &v)?));
        }
    }
    let names: Vec<&String> = features.iter().map(|(n, _)| n).collect();
    for (f, to) in &allow {
        for n in std::iter::once(f).chain(to) {
            if !names.contains(&n) {
                bail!("features.allow: {n} is not a feature");
            }
        }
    }
    if let Some((n, _)) = entry.iter().find(|(n, _)| !names.contains(&n)) {
        bail!("features.entry: {n} is not a feature");
    }
    Ok((features, allow, entry))
}

pub const DEFAULT_IGNORE: [&str; 7] = [
    "**/__tests__/**",
    "**/__mocks__/**",
    "**/test/**",
    "**/tests/**",
    "**/*.test.*",
    "**/*.spec.*",
    "**/*.stories.*",
];
/// A test file: `*.test.*`, `*.spec.*`, or any file under `__tests__/`.
pub fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.contains(".test.") || name.contains(".spec.") || path.starts_with("__tests__/") || path.contains("/__tests__/")
}

pub const DEFAULT_PLATFORMS: [&str; 4] = ["web", "ios", "android", "native"];

impl Config {
    pub fn load(root: &Path, explicit: Option<&Path>) -> Result<Config> {
        let path = explicit
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.join(CONFIG_FILE));
        let fc: FileConfig = if path.exists() {
            let text =
                fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            toml::from_str(&text).with_context(|| format!("in {}", path.display()))?
        } else if explicit.is_some() {
            bail!("no config file at {}", path.display());
        } else {
            FileConfig::default()
        };
        Self::resolve(root, fc)
    }

    fn resolve(root: &Path, fc: FileConfig) -> Result<Config> {
        let packages_found = workspace_packages(root);
        let detected = detect_app(root, &packages_found);
        let (app, adapter) = match (&fc.app, &fc.adapter) {
            (Some(a), Some(k)) => (a.clone(), k.clone()),
            (Some(a), None) => {
                let k = package_json(&root.join(a))
                    .as_ref()
                    .and_then(framework_of)
                    .unwrap_or("glob")
                    .to_string();
                (a.clone(), k)
            }
            (None, k) => match detected {
                Some((a, d)) => (a, k.clone().unwrap_or(d.to_string())),
                None => (String::new(), k.clone().unwrap_or("glob".into())),
            },
        };
        let app = app.trim_end_matches('/').to_string();
        let join = |p: &str| {
            if app.is_empty() {
                p.to_string()
            } else {
                format!("{app}/{p}")
            }
        };

        let routes_explicit = fc.routes.is_some();
        let routes = match fc.routes {
            Some(r) => r.trim_end_matches('/').to_string(),
            None => routes_dir(root, &app, &adapter),
        };

        // Workspace packages: name -> source dir. Only packages that resolve to source count.
        let mut packages: Vec<(String, String)> = match fc.packages {
            Some(p) => p
                .into_iter()
                .map(|(k, v)| (k, v.trim_end_matches('/').to_string()))
                .collect(),
            None => packages_found
                .iter()
                .filter_map(|(name, dir)| Some((name.clone(), package_source(root, dir)?)))
                .collect(),
        };

        let sources = match fc.sources {
            Some(s) => s
                .into_iter()
                .map(|x| x.trim_end_matches('/').to_string())
                .collect(),
            None => {
                let mut s = vec![if app.is_empty() {
                    ".".to_string()
                } else {
                    app.clone()
                }];
                // Workspace packages the app depends on, at their source dir.
                let deps = package_json(&root.join(&app))
                    .map(|p| dependency_names(&p))
                    .unwrap_or_default();
                for (name, dir) in &packages {
                    if deps.contains(name) && !dir.starts_with(&format!("{app}/")) {
                        s.push(dir.clone());
                    }
                }
                s
            }
        };

        let mut aliases: Vec<(String, String)> = tsconfig_aliases(root, &app);
        if let Some(a) = fc.aliases {
            for (k, v) in a {
                aliases.retain(|(x, _)| x != &k);
                aliases.push((k, v));
            }
        }
        aliases.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
        packages.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));

        let (features, allow, entry) = features_of(fc.features)?;
        let surfaces = crate::surfaces::Rules::from_file(fc.surfaces)?;
        let system = fc.system.map(crate::system::System::from_file).transpose()?;
        let refresh = crate::refresh::from_file(fc.refresh)?;
        let playwright = crate::playwright::from_file(fc.playwright)?;
        let guards = crate::guards::from_file(fc.guard)?;
        let end_to_end = fc.tests.unwrap_or_default().check()?;
        let verify = fc.verify.unwrap_or_default().check()?;
        let private = crate::private::check(fc.private.unwrap_or_default())?;
        let layouts = crate::routes::glob::from_file(fc.layout, &adapter)?;
        let addresses = crate::routes::addresses::from_file(fc.addresses, &adapter)?;
        let translations = fc.translations.map(crate::translations::Rules::from_file).transpose()?;
        Ok(Config {
            root: root.to_path_buf(),
            adapter,
            sources,
            routes,
            routes_explicit,
            screens: fc.screens.unwrap_or_default(),
            layouts,
            addresses,
            hubs: fc.hubs.unwrap_or_default(),
            ignore: fc
                .ignore
                .unwrap_or_else(|| DEFAULT_IGNORE.iter().map(|s| s.to_string()).collect()),
            platforms: fc
                .platforms
                .unwrap_or_else(|| DEFAULT_PLATFORMS.iter().map(|s| s.to_string()).collect()),
            aliases,
            packages,
            app: join("").trim_end_matches('/').to_string(),
            features,
            allow,
            entry,
            tests: false,
            surfaces,
            system,
            refresh,
            playwright,
            guards,
            end_to_end,
            verify,
            private,
            wrappers: fc.wrappers.unwrap_or_default(),
            translations,
            compiler: fc.compiler.unwrap_or_default(),
        })
    }

    /// Put test files and their helpers in the graph: drop the `ignore` globs that name tests or specs.
    pub fn with_tests(&mut self) {
        self.tests = true;
        const TESTS: [&str; 7] = ["__tests__", "/test/", "/tests/", "/spec/", "/specs/", ".test.", ".spec."];
        self.ignore.retain(|g| !TESTS.iter().any(|t| format!("/{g}/").contains(t)));
    }

    pub fn is_hub(&self, file: &str) -> bool {
        self.hubs.iter().any(|h| file.starts_with(h.as_str()))
    }
}

pub fn read_json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&strip_jsonc(&text)).ok()
}

pub fn package_json(dir: &Path) -> Option<Value> {
    read_json(&dir.join("package.json"))
}

pub fn dependency_names(p: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for k in ["dependencies", "devDependencies", "peerDependencies"] {
        if let Some(o) = p.get(k).and_then(Value::as_object) {
            out.extend(o.keys().cloned());
        }
    }
    out
}

/// The routing framework a package.json depends on.
pub fn framework_of(p: &Value) -> Option<&'static str> {
    let deps = dependency_names(p);
    let has = |n: &str| deps.iter().any(|d| d == n);
    if has("expo-router") {
        Some("expo-router")
    } else if has("next") {
        Some("next")
    } else if has("react-router") || has("@react-router/dev") {
        Some("react-router")
    } else {
        None
    }
}

/// The first package (root first, then workspace packages in path order) that depends on a routing framework.
fn detect_app(root: &Path, packages: &[(String, String)]) -> Option<(String, &'static str)> {
    if let Some(k) = package_json(root).as_ref().and_then(framework_of) {
        return Some((String::new(), k));
    }
    let mut dirs: Vec<&String> = packages.iter().map(|(_, d)| d).collect();
    dirs.sort();
    dirs.into_iter().find_map(|d| {
        package_json(&root.join(d))
            .as_ref()
            .and_then(framework_of)
            .map(|k| (d.clone(), k))
    })
}

fn routes_dir(root: &Path, app: &str, adapter: &str) -> String {
    let base = |p: &str| {
        if app.is_empty() {
            p.to_string()
        } else {
            format!("{app}/{p}")
        }
    };
    let candidates: &[&str] = match adapter {
        "expo-router" => &["src/app", "app"],
        "next" => &["src/app", "app", "src/pages", "pages"],
        "react-router" => &["app", "src"],
        _ => &["src"],
    };
    candidates
        .iter()
        .map(|c| base(c))
        .find(|p| root.join(p).is_dir())
        .unwrap_or_else(|| base(candidates[0]))
}

/// Workspace packages as (name, dir), from pnpm-workspace.yaml or package.json `workspaces`.
pub fn workspace_packages(root: &Path) -> Vec<(String, String)> {
    let mut globs: Vec<String> = Vec::new();
    if let Ok(text) = fs::read_to_string(root.join("pnpm-workspace.yaml")) {
        let mut in_packages = false;
        for line in text.lines() {
            let t = line.trim();
            if !line.starts_with(' ')
                && !line.starts_with('-')
                && !t.is_empty()
                && !t.starts_with('#')
            {
                in_packages = t.starts_with("packages:");
                continue;
            }
            if in_packages {
                if let Some(g) = t.strip_prefix("- ") {
                    globs.push(g.trim().trim_matches(['\'', '"']).to_string());
                }
            }
        }
    }
    if let Some(p) = package_json(root) {
        let ws = p.get("workspaces");
        let list = ws
            .and_then(Value::as_array)
            .or_else(|| ws.and_then(|w| w.get("packages")).and_then(Value::as_array));
        if let Some(list) = list {
            globs.extend(list.iter().filter_map(Value::as_str).map(String::from));
        }
    }
    let mut out = Vec::new();
    for g in globs {
        if g.starts_with('!') {
            continue;
        }
        let dirs: Vec<String> =
            if let Some(prefix) = g.strip_suffix("/**").or_else(|| g.strip_suffix("/*")) {
                fs::read_dir(root.join(prefix))
                    .map(|rd| {
                        rd.filter_map(|e| e.ok())
                            .filter(|e| e.path().is_dir())
                            .map(|e| format!("{prefix}/{}", e.file_name().to_string_lossy()))
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                vec![g.trim_end_matches('/').to_string()]
            };
        for d in dirs {
            if let Some(name) = package_json(&root.join(&d))
                .and_then(|p| p.get("name").and_then(Value::as_str).map(String::from))
            {
                out.push((name, d));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The directory a workspace package's imports should land in: the directory of a TS `main`/`types`/`source`
/// entry, else `src/` when it has an index, else the package root.
fn package_source(root: &Path, dir: &str) -> Option<String> {
    let p = package_json(&root.join(dir))?;
    for k in ["source", "main", "types", "module"] {
        if let Some(entry) = p.get(k).and_then(Value::as_str) {
            let entry = entry.trim_start_matches("./");
            if [".ts", ".tsx", ".js", ".jsx", ".mjs"]
                .iter()
                .any(|e| entry.ends_with(e))
                && !entry.ends_with(".d.ts")
                && root.join(dir).join(entry).exists()
            {
                let parent = Path::new(entry)
                    .parent()
                    .map(|x| x.to_string_lossy().to_string())
                    .unwrap_or_default();
                return Some(if parent.is_empty() {
                    dir.to_string()
                } else {
                    format!("{dir}/{parent}")
                });
            }
        }
    }
    if ["index.ts", "index.tsx", "index.js"]
        .iter()
        .any(|f| root.join(dir).join("src").join(f).exists())
    {
        return Some(format!("{dir}/src"));
    }
    Some(dir.to_string())
}

/// tsconfig `paths` of the app (following relative `extends`), as prefix aliases.
fn tsconfig_aliases(root: &Path, app: &str) -> Vec<(String, String)> {
    let dir = root.join(app);
    let mut paths: Option<(PathBuf, serde_json::Map<String, Value>)> = None;
    let mut base_url: Option<(PathBuf, String)> = None;
    let mut file = dir.join("tsconfig.json");
    for _ in 0..8 {
        let Some(j) = read_json(&file) else { break };
        let here = file.parent().unwrap_or(&dir).to_path_buf();
        let co = j.get("compilerOptions");
        if paths.is_none() {
            if let Some(p) = co.and_then(|c| c.get("paths")).and_then(Value::as_object) {
                paths = Some((here.clone(), p.clone()));
            }
        }
        if base_url.is_none() {
            if let Some(b) = co.and_then(|c| c.get("baseUrl")).and_then(Value::as_str) {
                base_url = Some((here.clone(), b.to_string()));
            }
        }
        match j.get("extends").and_then(Value::as_str) {
            Some(e) if e.starts_with('.') => {
                let mut next = here.join(e);
                if next.extension().is_none() {
                    next.set_extension("json");
                }
                file = next;
            }
            _ => break,
        }
    }
    let Some((pdir, map)) = paths else {
        return Vec::new();
    };
    let base = match &base_url {
        Some((d, b)) => d.join(b),
        None => pdir,
    };
    let mut out = Vec::new();
    for (k, v) in map {
        let Some(target) = v.as_array().and_then(|a| a.first()).and_then(Value::as_str) else {
            continue;
        };
        let (Some(kp), Some(tp)) = (k.strip_suffix('*'), target.strip_suffix('*')) else {
            continue;
        };
        let abs = normalize(&base.join(tp));
        let Ok(rel) = abs.strip_prefix(root) else {
            continue;
        };
        let mut rel = rel.to_string_lossy().replace('\\', "/");
        if !rel.is_empty() && !rel.ends_with('/') {
            rel.push('/');
        }
        out.push((kp.to_string(), rel));
    }
    out
}

pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// Drops `//` and `/* */` comments and trailing commas so tsconfig-style JSONC parses as JSON.
pub fn strip_jsonc(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c as char);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
        } else if c == b'"' {
            in_str = true;
            out.push('"');
            i += 1;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
        } else if c == b',' {
            let rest = s[i + 1..].trim_start();
            if !(rest.starts_with('}') || rest.starts_with(']')) {
                out.push(',');
            }
            i += 1;
        } else {
            // Copy one UTF-8 char.
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}
