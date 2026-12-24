//! Playwright spec files: which files they are, the URLs they open with a `goto` written in place, and the addresses
//! they check with `toHaveURL` or `waitForURL`.

use std::collections::BTreeSet;
use rustc_hash::FxHashMap as HashMap;
use std::path::Path;

use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};

use crate::config::{Config, workspace_packages};
use crate::parse::{js, static_string};
use crate::resolve::join;

use super::address::{self, Address};
use super::site::{self, App, Constants};
use super::skips::{Skip, Skips};

/// The packages whose `test` is Playwright's.
const RUNNERS: [&str; 2] = ["@playwright/test", "playwright/test"];
/// Imports that show a test runs elsewhere.
const OTHERS: [&str; 6] = ["from 'vitest'", "from \"vitest\"", "from '@jest/globals'", "from \"@jest/globals\"", "from 'bun:test'", "from 'node:test'"];
const CONFIGS: [&str; 6] = ["ts", "js", "mts", "mjs", "cts", "cjs"];
const CODE: [&str; 6] = ["ts", "tsx", "js", "jsx", "mjs", "mts"];

/// Stands for a part of a URL that is only known when the spec runs. It takes the place of `[id]`, not of a sibling's
/// name (`/post/new`), as in a Maestro link.
pub const HOLE: &str = "~";

/// The names of this machine.
pub const LOCAL: [&str; 4] = ["localhost", "127.0.0.1", "0.0.0.0", "[::1]"];

/// What tells the app's URLs in a file from those of another website.
#[derive(Default)]
struct Site<'c> {
    app: Option<&'c App>,
    known: Constants,
}

impl Site<'_> {
    fn elsewhere(&self, url: &Expression) -> bool {
        self.app.is_some_and(|a| self.known.elsewhere(a, url))
    }
}

/// The text of a template literal, `/post/${id}` as `/post/~`. A leading `${baseURL}` is the app's own address, and so
/// is a constant that holds it.
fn template_text(t: &TemplateLiteral, site: &Site) -> Option<String> {
    let mut out = String::new();
    for (i, q) in t.quasis.iter().enumerate() {
        out += q.value.cooked.as_ref()?.as_str()?;
        let Some(e) = t.expressions.get(i) else { continue };
        let name = match e.get_inner_expression() {
            Expression::Identifier(i) => i.name.as_str(),
            Expression::StaticMemberExpression(m) => m.property.name.as_str(),
            _ => "",
        };
        let base = ["url", "base", "origin", "host"].iter().any(|w| name.to_lowercase().contains(w));
        if !(i == 0 && out.is_empty() && (base || site.app.is_some_and(|a| site.known.is_app(a, e)))) {
            out += HOLE;
        }
    }
    Some(out)
}

/// The URL of a template literal. None when a value is only a part of a segment (`/session${query}`): which route that
/// opens is not known.
fn template_url(t: &TemplateLiteral, site: &Site) -> Option<String> {
    let out = template_text(t, site)?;
    let whole = |s: &str| s == HOLE || !s.contains(HOLE);
    app_path(&out)?.split('/').all(whole).then_some(out)
}

/// The path a `goto` opens in the app: a path from the root, or a full URL on this machine, without its query and
/// hash. None for another site.
pub fn app_path(url: &str) -> Option<&str> {
    let path = match url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")) {
        Some(rest) => {
            let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            let host = &rest[..at];
            let name = host.rsplit_once(':').filter(|(_, p)| *p == HOLE || p.bytes().all(|b| b.is_ascii_digit())).map_or(host, |(n, _)| n);
            if !LOCAL.contains(&name) {
                return None;
            }
            &rest[at..]
        }
        None if url.starts_with('/') && !url.starts_with("//") => url,
        None => return None,
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    Some(if path.is_empty() { "/" } else { path })
}

#[derive(Default)]
struct Reader<'t> {
    text: &'t str,
    site: Site<'t>,
    /// `goto` calls with a URL written in place: (offset, as written, with a hole for each runtime value).
    gotos: Vec<(u32, String, String)>,
    /// Address checks: (offset, as written, what it says).
    checks: Vec<(u32, String, Address)>,
    /// Literal `testDir` values.
    dirs: Vec<String>,
    /// A `testDir` that is not literal.
    dir_unknown: bool,
}

/// `expect(page).not.toHaveURL(...)` says where the spec is not.
fn negated(mut e: &Expression) -> bool {
    while let Expression::StaticMemberExpression(m) = e.without_parentheses() {
        if m.property.name == "not" {
            return true;
        }
        e = &m.object;
    }
    false
}

/// What a `toHaveURL` or, with `glob`, a `waitForURL` waits for.
fn address(e: &Expression, glob: bool, site: &Site) -> Address {
    let e = e.get_inner_expression();
    if let Some(s) = static_string(e) {
        return address::string(&s, glob);
    }
    match e {
        Expression::RegExpLiteral(r) => address::regex(&r.regex.pattern.text, r.regex.flags.contains(RegExpFlags::I)),
        Expression::TemplateLiteral(t) => match template_url(t, site) {
            Some(url) if !url.contains('*') => Address::Path(url),
            _ if glob => template_text(t, site).filter(|s| s.contains('*')).map_or(Address::Unread, |s| address::string(&s, true)),
            _ => Address::Unread,
        },
        Expression::NewExpression(n) if n.callee.is_specific_id("RegExp") => {
            let source = n.arguments.first().and_then(|a| a.as_expression()).map(|a| a.get_inner_expression());
            let source = source.and_then(|a| match a {
                Expression::TemplateLiteral(t) => template_text(t, site),
                _ => static_string(a),
            });
            let flags = n.arguments.get(1).map(|a| a.as_expression().and_then(static_string));
            match (source, flags) {
                (Some(s), None) => address::regex(&s, false),
                (Some(s), Some(Some(f))) => address::regex(&s, f.contains('i')),
                _ => Address::Unread,
            }
        }
        _ => Address::Unread,
    }
}

impl<'a> Visit<'a> for Reader<'_> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Expression::StaticMemberExpression(m) = it.callee.without_parentheses()
            && matches!(m.property.name.as_str(), "toHaveURL" | "waitForURL")
            && !negated(&m.object)
            && let Some(e) = it.arguments.first().and_then(|a| a.as_expression())
            && !self.site.elsewhere(e)
        {
            let s = e.get_inner_expression().span();
            let written = self.text[s.start as usize..s.end as usize].split_whitespace().collect::<Vec<_>>().join(" ");
            let mut written = written.trim_matches(['\'', '"', '`']).to_string();
            if written.chars().count() > 60 {
                written = written.chars().take(59).chain(['…']).collect();
            }
            self.checks.push((it.span.start, written, address(e, m.property.name == "waitForURL", &self.site)));
        }
        if let Expression::StaticMemberExpression(m) = it.callee.without_parentheses()
            && m.property.name == "goto"
            && let Some(e) = it.arguments.first().and_then(|a| a.as_expression())
            && !self.site.elsewhere(e)
        {
            if let Some(url) = static_string(e) {
                self.gotos.push((it.span.start, url.clone(), url));
            } else if let Expression::TemplateLiteral(t) = e.get_inner_expression()
                && let Some(url) = template_url(t, &self.site)
            {
                let written = self.text[t.span.start as usize..t.span.end as usize].trim_matches('`').to_string();
                self.gotos.push((it.span.start, written, url));
            }
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if it.key.static_name().is_some_and(|n| n == "testDir") {
            match static_string(&it.value) {
                Some(d) => self.dirs.push(d),
                None => self.dir_unknown = true,
            }
        }
        walk::walk_object_property(self, it);
    }
}

/// The modules a file takes `test` from, by import or re-export.
fn test_sources(program: &Program) -> Vec<String> {
    let mut out = Vec::new();
    for s in &program.body {
        match s {
            Statement::ImportDeclaration(d) if d.import_kind.is_value() => {
                let takes = d.specifiers.iter().flatten().any(|s| match s {
                    ImportDeclarationSpecifier::ImportSpecifier(s) => s.import_kind.is_value() && s.imported.name() == "test",
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => s.local.name == "test" || s.local.name == "base",
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => false,
                });
                if takes {
                    out.push(js(d.source.value));
                }
            }
            Statement::ExportFromDeclaration(d) if d.export_kind.is_value() && d.specifiers.iter().any(|s| s.local.name() == "test") => {
                out.push(js(d.source.value));
            }
            Statement::ExportAllDeclaration(d) if d.export_kind.is_value() => out.push(js(d.source.value)),
            _ => {}
        }
    }
    out
}

fn with_program<T>(file: &str, text: &str, f: impl FnOnce(&Program) -> T) -> Option<T> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(file)).unwrap_or_default()).parse();
    (!ret.fatal_error).then(|| f(&ret.program))
}

/// A `goto` with a URL written in place.
pub struct Goto {
    pub line: u32,
    /// As written.
    pub url: String,
    /// The same, with `~` for each value known only at runtime.
    pub opens: String,
    pub skips: Vec<Skip>,
}

/// A `toHaveURL` or `waitForURL`: the spec is on that page, however it came there.
pub struct Check {
    pub line: u32,
    /// As written.
    pub url: String,
    pub address: Address,
    pub skips: Vec<Skip>,
}

/// What a file opens, and what can skip all of it.
#[derive(Default)]
pub struct Spec {
    pub gotos: Vec<Goto>,
    pub checks: Vec<Check>,
    pub skips: Vec<Skip>,
}

/// `app`: where the Playwright config says the app is.
pub fn spec(file: &str, text: &str, app: Option<&App>) -> Spec {
    let line = |at: u32| text.as_bytes()[..at as usize].iter().filter(|b| **b == b'\n').count() as u32 + 1;
    with_program(file, text, |p| {
        // Only a full URL can be on another site.
        let known = if app.is_some() && text.contains("http") { Constants::read(p) } else { Constants::default() };
        let mut r = Reader { text, site: Site { app, known }, ..Reader::default() };
        r.visit_program(p);
        let skips = Skips::read(p, text);
        let gotos = r.gotos.into_iter().map(|(at, url, opens)| Goto { line: line(at), url, opens, skips: skips.at(Some(at)) }).collect();
        let checks = r.checks.into_iter().map(|(at, url, address)| Check { line: line(at), url, address, skips: skips.at(Some(at)) }).collect();
        Spec { gotos, checks, skips: skips.at(None) }
    })
    .unwrap_or_default()
}

/// Which files run under Playwright: their `test` comes from it, directly or through fixture files.
pub struct Specs<'c> {
    cfg: &'c Config,
    seen: HashMap<String, bool>,
}

impl<'c> Specs<'c> {
    pub fn new(cfg: &'c Config) -> Self {
        Specs { cfg, seen: HashMap::default() }
    }

    pub fn is_spec(&mut self, file: &str) -> bool {
        if let Some(&known) = self.seen.get(file) {
            return known;
        }
        // `split` also gets SQL tests.
        if !file.rsplit_once('.').is_some_and(|(_, e)| CODE.contains(&e)) {
            return false;
        }
        // A cycle of fixture files that never names Playwright ends here.
        self.seen.insert(file.to_string(), false);
        let text = std::fs::read_to_string(self.cfg.root.join(file)).unwrap_or_default();
        // Most tests name their own runner: no need to parse them.
        if !text.contains("playwright") && OTHERS.iter().any(|o| text.contains(o)) {
            return false;
        }
        let sources = with_program(file, &text, test_sources).unwrap_or_default();
        let is = sources.iter().any(|s| RUNNERS.contains(&s.as_str()) || self.local(file, s).is_some_and(|f| self.is_spec(&f)));
        self.seen.insert(file.to_string(), is);
        is
    }

    /// The file a relative or aliased import names, on disk: fixtures are often outside the graph's sources.
    fn local(&self, from: &str, spec: &str) -> Option<String> {
        let base = if spec.starts_with('.') {
            join(from.rsplit_once('/').map_or("", |(d, _)| d), spec)
        } else {
            self.cfg.aliases.iter().find_map(|(a, t)| spec.strip_prefix(a.as_str()).map(|rest| join(t, rest)))?
        };
        // `./fixtures.js` names `fixtures.ts` too.
        let stem = base.rsplit_once('.').filter(|(_, e)| CODE.contains(e)).map_or(base.as_str(), |(s, _)| s);
        std::iter::once(base.clone())
            .chain(CODE.iter().map(|e| format!("{stem}.{e}")))
            .chain(CODE.iter().map(|e| format!("{base}/index.{e}")))
            .find(|f| self.cfg.root.join(f).is_file())
    }
}

/// The Playwright config in a directory.
pub fn config_in(dir: &Path) -> Option<String> {
    CONFIGS.iter().map(|e| format!("playwright.config.{e}")).find(|f| dir.join(f).is_file())
}

/// Where the app is, by the nearest Playwright config above a directory.
pub fn app_of(root: &Path, dir: &Path) -> Option<App> {
    let (d, name) = dir.ancestors().find_map(|d| Some((d, config_in(&root.join(d))?)))?;
    let text = std::fs::read_to_string(root.join(d).join(&name)).ok()?;
    with_program(&name, &text, site::app).filter(|a| !a.is_empty())
}

/// The spec files (`*.spec.*`, `*.test.*`) under the `testDir` of each Playwright config at the root, in a workspace
/// package, or one directory below either: end-to-end tests are often outside the app, so outside the graph.
pub fn discover(cfg: &Config) -> Vec<String> {
    let mut bases: BTreeSet<String> = workspace_packages(&cfg.root).into_iter().map(|(_, d)| d).collect();
    bases.insert(String::new());
    bases.insert(cfg.app.clone());
    let mut dirs = BTreeSet::new();
    for b in &bases {
        for e in std::fs::read_dir(cfg.root.join(b)).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') && name != "node_modules" && e.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.insert(join(b, &name));
            }
        }
    }
    dirs.extend(bases);
    let mut tests: BTreeSet<String> = BTreeSet::new();
    for d in dirs {
        let Some(name) = config_in(&cfg.root.join(&d)) else { continue };
        let mut r = Reader::default();
        if let Ok(text) = std::fs::read_to_string(cfg.root.join(&d).join(&name)) {
            with_program(&name, &text, |p| r.visit_program(p));
        }
        if r.dirs.is_empty() || r.dir_unknown {
            tests.insert(d);
        } else {
            tests.extend(r.dirs.iter().filter(|t| !t.starts_with('/')).map(|t| join(&d, t)));
        }
    }
    let mut out = BTreeSet::new();
    let mut ignored = OverrideBuilder::new(&cfg.root);
    for g in &cfg.ignore {
        // A bad glob has already failed the graph.
        let _ = ignored.add(&format!("!{g}"));
    }
    let Ok(ignored) = ignored.build() else { return Vec::new() };
    for d in tests {
        let walker = WalkBuilder::new(cfg.root.join(&d))
            .overrides(ignored.clone())
            .filter_entry(|e| e.file_name() != "node_modules")
            .require_git(false)
            .build();
        for e in walker.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())) {
            let name = e.file_name().to_string_lossy();
            let code = name.rsplit_once('.').is_some_and(|(_, x)| CODE.contains(&x));
            if code
                && (name.contains(".spec.") || name.contains(".test."))
                && let Ok(rel) = e.path().strip_prefix(&cfg.root)
            {
                out.insert(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_in_the_app_only() {
        assert_eq!(app_path("/session?tab=1#top"), Some("/session"));
        assert_eq!(app_path("http://localhost:3000/session"), Some("/session"));
        assert_eq!(app_path("http://127.0.0.1:3000"), Some("/"));
        assert_eq!(app_path("https://example.com/session"), None);
        assert_eq!(app_path("https://localhost.example.com/session"), None);
        assert_eq!(app_path("//example.com/session"), None);
        assert_eq!(app_path("about:blank"), None);
        assert_eq!(app_path("session"), None);
    }

    #[test]
    fn literal_urls_with_their_lines() {
        let src = "// page.goto('/no')\nawait page.goto('/a');\nawait (page).goto(`/b`, { timeout: 1 });\npage.goto(`/c/${id}`);\npage.goto('/d/' + id);\npage.goto(url);\nconst s = \"page.goto('/e')\";";
        let gotos: Vec<(u32, String)> = spec("x.spec.ts", src, None).gotos.into_iter().map(|g| (g.line, g.url)).collect();
        assert_eq!(gotos, [(2, "/a".to_string()), (3, "/b".to_string()), (4, "/c/${id}".to_string())]);
    }

    #[test]
    fn address_checks_with_their_lines() {
        let src = "await expect(page).toHaveURL('/a');\nawait expect(page).not.toHaveURL('/b');\nawait page.waitForURL(`**/c/${id}`);\nexpect.soft(page).toHaveURL(new RegExp(`/d/${id}$`));\nexpect(page).toHaveURL(url);\nexpect(page).toHaveURL(`${baseURL}/e`);";
        let all: Vec<(u32, String, Address)> = spec("x.spec.ts", src, None).checks.into_iter().map(|c| (c.line, c.url, c.address)).collect();
        let path = |p: &str| Address::Path(p.into());
        assert_eq!(all[0], (1, "/a".into(), path("/a")));
        assert_eq!(all[1], (3, "**/c/${id}".into(), address::string("**/c/~", true)));
        assert_eq!(all[2], (4, "new RegExp(`/d/${id}$`)".into(), address::regex("/d/~$", false)));
        assert_eq!(all[3], (5, "url".into(), Address::Unread));
        assert_eq!(all[4], (6, "${baseURL}/e".into(), path("/e")));
        assert_eq!(all.len(), 5);
    }

    #[test]
    fn a_runtime_value_is_a_hole() {
        let of = |url: &str| spec("x.spec.ts", &format!("page.goto(`{url}`)"), None).gotos.pop().and_then(|g| app_path(&g.opens).map(String::from));
        assert_eq!(of("/post/${id}?tab=${tab}"), Some("/post/~".into()));
        assert_eq!(of("${env.BASE_URL}/post/${post.id}/edit"), Some("/post/~/edit".into()));
        assert_eq!(of("http://localhost:${port}/a"), Some("/a".into()));
        for unknown in ["/session${query}", "/item-${id}", "${path}", "${section}/a", "https://${name}.example.com/a"] {
            assert_eq!(of(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn another_website_is_told_from_the_app() {
        let config = |base: &str| with_program("c.ts", &format!("const PORT = Number(process.env.APP_PORT ?? 4000);\nexport default defineConfig({{ use: {{ baseURL: {base} }} }});"), site::app).unwrap();
        let app = config("`http://127.0.0.1:${PORT}`");
        let src = |url: &str| format!("const DOCS = `http://localhost:${{process.env.DOCS_PORT ?? 4001}}`;\nconst DOCS_URL = DOCS;\nconst APP = `http://127.0.0.1:${{process.env.APP_PORT || 4000}}`;\npage.goto({url});\npage.waitForURL({url});");
        let of = |url: &str, app: &App| {
            let s = spec("x.spec.ts", &src(url), Some(app));
            (s.gotos.into_iter().map(|g| g.opens).collect::<Vec<_>>(), s.checks.into_iter().map(|c| c.address).collect::<Vec<_>>())
        };
        for other in [
            "DOCS", "`${DOCS}/help`", "`${DOCS_URL}/help`", "`${DOCS}${prefix}/help`", "`${DOCS}${it ? '/it/guida' : '/guide'}`", "DOCS + route", "DOCS + '/help'",
            "'http://localhost:4001/help'", "new RegExp(`${DOCS}/help`)", "(url) => url.href.startsWith(DOCS)", "`https://example.com/${page}`",
        ] {
            assert_eq!(of(other, &app), (vec![], vec![]), "{other}");
        }
        for own in ["`${APP}/cart`", "`${baseURL}/cart`", "'/cart'"] {
            assert_eq!(of(own, &app), (vec!["/cart".to_string()], vec![Address::Path("/cart".into())]), "{own}");
        }
        assert_eq!(of("'http://localhost:4000/cart'", &app).0.len(), 1);
        assert!(matches!(of("'http://localhost:*/cart'", &app).1[..], [Address::Pattern(_)]));
        // Not known where it is.
        for unread in ["`http://localhost:${port}${path}`", "`${SITE}/help`", "(url) => url.pathname === '/help'"] {
            assert_eq!(of(unread, &app), (vec![], vec![Address::Unread]), "{unread}");
        }
        // Or where the app is.
        let app = config("process.env.BASE_URL");
        assert_eq!(of("`${DOCS}/help`", &app), (vec![], vec![Address::Unread]));
        // An app at a public address can be opened on this machine too.
        assert_eq!(of("'http://localhost:4001/cart'", &config("'https://shop.example.com'")).0.len(), 1);
    }
}
