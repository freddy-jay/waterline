//! What the test runner replaces before any test runs: `vi.mock` or `jest.mock` in a setup file, an alias in the config
//! that points a package at a file of the repo, and Jest's `__mocks__` folder. Read from the Vitest or Jest config next
//! to the tests. The config is code, and is not run: a value it computes in a way not known here is left out.

use rustc_hash::FxHashMap as HashMap;
use std::path::Path;

use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::parse::{self, static_string};
use crate::resolve::{CODE_EXT, join};

const VITEST: [&str; 2] = ["vitest.config", "vite.config"];
const EXT: [&str; 6] = ["ts", "mts", "cts", "js", "mjs", "cjs"];

/// `vi.mock(spec)` in effect for a test, from outside its file. `from`: the file the specifier is written in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    pub from: String,
    pub spec: String,
    /// None: every name.
    pub names: Option<Vec<String>>,
}

/// A value in a config. Paths are from the repo root.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    Text(String),
    Path(String),
    /// The source of a regular expression.
    Pattern(String),
    List(Vec<Val>),
    Map(Vec<(String, Val)>),
    Unknown,
}

impl Val {
    fn get(&self, key: &str) -> Option<&Val> {
        match self {
            // The last one wins.
            Val::Map(m) => m.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn at(&self, keys: &[&str]) -> Option<&Val> {
        keys.iter().try_fold(self, |v, k| v.get(k))
    }

    /// One value, or the values of a list.
    fn each(&self) -> &[Val] {
        match self {
            Val::List(l) => l,
            v => std::slice::from_ref(v),
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Val::Text(t) | Val::Path(t) => Some(t),
            _ => None,
        }
    }
}

/// Tests that share a setup.
struct Project {
    /// Of paths from the config's directory. Empty: every test.
    include: GlobSet,
    replaced: Vec<Replaced>,
}

pub struct Setups<'r> {
    root: &'r Path,
    /// By directory: the config in it, if any.
    configs: HashMap<String, Option<Vec<Project>>>,
}

impl<'r> Setups<'r> {
    pub fn new(root: &'r Path) -> Self {
        Setups { root, configs: HashMap::default() }
    }

    /// What is replaced for a test file: by the first project of the nearest config that includes it.
    pub fn of(&mut self, test: &str) -> &[Replaced] {
        let mut dir = test.rfind('/').map_or("", |i| &test[..i]);
        loop {
            if !self.configs.contains_key(dir) {
                let read = config(self.root, dir);
                self.configs.insert(dir.to_string(), read);
            }
            if self.configs[dir].is_some() {
                break;
            }
            if dir.is_empty() {
                return &[];
            }
            dir = dir.rfind('/').map_or("", |i| &dir[..i]);
        }
        let inner = test.strip_prefix(dir).unwrap_or(test).trim_start_matches('/');
        let list = self.configs[dir].as_deref().unwrap_or_default();
        list.iter().find(|p| p.include.is_empty() || p.include.is_match(inner)).map_or(&[], |p| &p.replaced)
    }
}

fn globs(list: &[String]) -> GlobSet {
    let mut out = GlobSetBuilder::new();
    for g in list {
        let g = g.trim_start_matches("<rootDir>/").trim_start_matches("./");
        out.add(GlobBuilder::new(g).literal_separator(true).build().unwrap_or_else(|_| Glob::new("[!/]/never").unwrap()));
    }
    out.build().unwrap_or_default()
}

fn config(root: &Path, dir: &str) -> Option<Vec<Project>> {
    let read = |name: &str| std::fs::read_to_string(root.join(dir).join(name)).ok();
    for base in VITEST {
        if let Some((name, text)) = EXT.iter().map(|e| format!("{base}.{e}")).find_map(|n| read(&n).map(|t| (n, t))) {
            return Some(vitest(root, dir, &eval(&name, &text, dir)));
        }
    }
    if let Some((name, text)) = EXT.iter().map(|e| format!("jest.config.{e}")).find_map(|n| read(&n).map(|t| (n, t))) {
        return Some(jest(root, dir, &eval(&name, &text, dir)));
    }
    // JSON is an expression of JavaScript.
    if let Some(text) = read("jest.config.json") {
        return Some(jest(root, dir, &eval("a.js", &format!("export default {text}"), dir)));
    }
    let package = read("package.json")?;
    let v: serde_json::Value = serde_json::from_str(&package).ok()?;
    let own = v.get("jest")?;
    Some(jest(root, dir, &eval("a.js", &format!("export default {own}"), dir)))
}

fn vitest(root: &Path, dir: &str, v: &Val) -> Vec<Project> {
    let projects = v.at(&["test", "projects"]).or_else(|| v.at(&["test", "workspace"]));
    let Some(Val::List(list)) = projects else { return vec![vitest_project(root, dir, &[v])] };
    // A project named by its path has a config of its own.
    let own = list.iter().filter(|p| matches!(p, Val::Map(_)));
    own.map(|p| if p.get("extends") == Some(&Val::Text("true".into())) { vitest_project(root, dir, &[v, p]) } else { vitest_project(root, dir, &[p]) }).collect()
}

/// `layers`: the config a project extends, then its own.
fn vitest_project(root: &Path, dir: &str, layers: &[&Val]) -> Project {
    let mut include = Vec::new();
    let mut out = Project { include: GlobSet::empty(), replaced: Vec::new() };
    for v in layers {
        include.extend(texts(v.at(&["test", "include"])));
        for f in v.at(&["test", "setupFiles"]).into_iter().flat_map(Val::each) {
            out.replaced.extend(setup_file(root, dir, f));
        }
        for a in [v.at(&["resolve", "alias"]), v.at(&["test", "alias"])].into_iter().flatten() {
            out.replaced.extend(aliases(root, dir, a));
        }
    }
    out.include = globs(&include);
    out
}

fn jest(root: &Path, dir: &str, v: &Val) -> Vec<Project> {
    let one = |v: &Val| {
        let base = v.get("rootDir").and_then(Val::text).map_or(dir.to_string(), |r| join(dir, r));
        let mut out = Project { include: globs(&texts(v.get("testMatch"))), replaced: Vec::new() };
        for f in ["setupFiles", "setupFilesAfterEnv"].iter().filter_map(|k| v.get(k)).flat_map(Val::each) {
            out.replaced.extend(setup_file(root, &base, f));
        }
        if let Some(Val::Map(m)) = v.get("moduleNameMapper") {
            for (find, to) in m {
                let to = to.each().first().unwrap_or(&Val::Unknown);
                out.replaced.extend(literal(find).filter(|_| is_file(root, &base, to)).map(whole));
            }
        }
        out.replaced.extend(folder(&root.join(&base).join("__mocks__"), ""));
        out
    };
    match v.get("projects") {
        Some(Val::List(l)) if l.iter().any(|p| matches!(p, Val::Map(_))) => l.iter().filter(|p| matches!(p, Val::Map(_))).map(one).collect(),
        _ => vec![one(v)],
    }
}

fn texts(v: Option<&Val>) -> Vec<String> {
    v.into_iter().flat_map(Val::each).filter_map(Val::text).map(String::from).collect()
}

fn whole(spec: String) -> Replaced {
    Replaced { from: String::new(), spec, names: None }
}

/// A path in a config, from the repo root.
fn place(dir: &str, v: &Val) -> Option<String> {
    match v {
        Val::Path(p) => Some(p.clone()),
        Val::Text(t) => Some(join(dir, t.trim_start_matches("<rootDir>/"))),
        _ => None,
    }
}

/// The file at a path that may leave out its extension.
fn on_disk(root: &Path, path: &str) -> Option<String> {
    let with = CODE_EXT.iter().flat_map(|e| [format!("{path}.{e}"), format!("{path}/index.{e}")]);
    std::iter::once(path.to_string()).chain(with).find(|p| root.join(p).is_file())
}

/// Whether a replacement is a file of the repo: a stand-in, not another build of a package.
fn is_file(root: &Path, dir: &str, to: &Val) -> bool {
    place(dir, to).is_some_and(|p| !p.split('/').any(|s| s == "node_modules") && on_disk(root, &p).is_some())
}

fn setup_file(root: &Path, dir: &str, v: &Val) -> Vec<Replaced> {
    let Some(file) = place(dir, v).and_then(|p| on_disk(root, &p)) else { return Vec::new() };
    let Ok(text) = std::fs::read_to_string(root.join(&file)) else { return Vec::new() };
    let mocks = parse::parse(Path::new(&file), &text, false).mocks;
    mocks.into_iter().map(|(spec, names)| Replaced { from: file.clone(), spec, names }).collect()
}

fn aliases(root: &Path, dir: &str, v: &Val) -> Vec<Replaced> {
    let pairs: Vec<(Option<String>, &Val)> = match v {
        Val::Map(m) => m.iter().map(|(k, to)| (Some(k.clone()), to)).collect(),
        Val::List(l) => l.iter().filter_map(|a| Some((name(a.get("find")?), a.get("replacement")?))).collect(),
        _ => Vec::new(),
    };
    pairs.into_iter().filter(|(_, to)| is_file(root, dir, to)).filter_map(|(find, _)| find).map(whole).collect()
}

fn name(find: &Val) -> Option<String> {
    match find {
        Val::Text(t) => Some(t.clone()),
        Val::Pattern(p) => literal(p),
        _ => None,
    }
}

/// The one name a pattern stands for: `^@acme\/db$` is `@acme/db`. None when it matches several.
fn literal(pattern: &str) -> Option<String> {
    let p = pattern.strip_prefix('^')?.strip_suffix('$')?;
    let mut out = String::new();
    let mut chars = p.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push(chars.next().filter(|c| !c.is_alphanumeric())?),
            '(' | ')' | '[' | ']' | '{' | '}' | '*' | '+' | '?' | '|' | '^' | '$' => return None,
            c => out.push(c),
        }
    }
    Some(out)
}

/// `__mocks__/@acme/db.ts` stands for the package without a call.
fn folder(dir: &Path, scope: &str) -> Vec<Replaced> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if e.path().is_dir() {
            out.extend(folder(&e.path(), &format!("{scope}{name}/")));
        } else if let Some((base, ext)) = name.rsplit_once('.')
            && CODE_EXT.contains(&ext)
        {
            out.push(whole(format!("{scope}{base}")));
        }
    }
    out
}

/// The value a config file exports.
fn eval(name: &str, text: &str, dir: &str) -> Val {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(name)).unwrap_or_default()).parse();
    let mut e = Eval { dir, vars: HashMap::default(), depth: 0 };
    let mut out = Val::Unknown;
    for s in &ret.program.body {
        match s {
            Statement::VariableDeclaration(v) => e.declare(v),
            Statement::ExportDeclaration(x) => {
                if let Declaration::VariableDeclaration(v) = &x.declaration {
                    e.declare(v);
                }
            }
            Statement::FunctionDeclaration(f) => {
                if let (Some(id), Some(body)) = (&f.id, &f.body) {
                    e.vars.insert(id.name.as_str(), Bound::Function(&f.params, body));
                }
            }
            Statement::ExportDefaultDeclaration(x) => {
                if let Some(x) = x.declaration.as_expression() {
                    out = e.value(x);
                }
            }
            // module.exports = {...}
            Statement::ExpressionStatement(s) => {
                if let Expression::AssignmentExpression(a) = &s.expression
                    && let AssignmentTarget::StaticMemberExpression(m) = &a.left
                    && m.property.name == "exports"
                {
                    out = e.value(&a.right);
                }
            }
            _ => {}
        }
    }
    out
}

#[derive(Clone)]
enum Bound<'b, 'a> {
    Expr(&'b Expression<'a>),
    Function(&'b FormalParameters<'a>, &'b FunctionBody<'a>),
    Val(Val),
}

struct Eval<'b, 'a, 'd> {
    dir: &'d str,
    vars: HashMap<&'b str, Bound<'b, 'a>>,
    depth: u32,
}

impl<'b, 'a> Eval<'b, 'a, '_> {
    fn declare(&mut self, v: &'b VariableDeclaration<'a>) {
        for d in &v.declarations {
            if let (BindingPattern::BindingIdentifier(id), Some(e)) = (&d.id, &d.init) {
                self.vars.insert(id.name.as_str(), Bound::Expr(e));
            }
        }
    }

    fn value(&mut self, e: &'b Expression<'a>) -> Val {
        // A variable that names itself, or code that is no plain config.
        if self.depth > 40 {
            return Val::Unknown;
        }
        self.depth += 1;
        let v = self.read(e);
        self.depth -= 1;
        v
    }

    fn read(&mut self, e: &'b Expression<'a>) -> Val {
        if let Some(s) = static_string(e) {
            return Val::Text(s);
        }
        match e.get_inner_expression() {
            Expression::BooleanLiteral(b) => Val::Text(b.value.to_string()),
            Expression::RegExpLiteral(r) => Val::Pattern(r.regex.pattern.text.to_string()),
            Expression::ArrayExpression(l) => {
                let mut out = Vec::new();
                for x in &l.elements {
                    match x {
                        ArrayExpressionElement::SpreadElement(s) => match self.value(&s.argument) {
                            Val::List(l) => out.extend(l),
                            _ => out.push(Val::Unknown),
                        },
                        x => out.extend(x.as_expression().map(|x| self.value(x))),
                    }
                }
                Val::List(out)
            }
            Expression::ObjectExpression(o) => {
                let mut out = Vec::new();
                for p in &o.properties {
                    match p {
                        ObjectPropertyKind::SpreadProperty(s) => {
                            if let Val::Map(m) = self.value(&s.argument) {
                                out.extend(m);
                            }
                        }
                        ObjectPropertyKind::ObjectProperty(p) => {
                            if let Some(k) = p.key.static_name().and_then(|n| n.as_str().map(String::from)) {
                                out.push((k, self.value(&p.value)));
                            }
                        }
                        _ => {}
                    }
                }
                Val::Map(out)
            }
            Expression::Identifier(id) if id.name == "__dirname" => Val::Path(self.dir.to_string()),
            Expression::Identifier(id) => match self.vars.get(id.name.as_str()).cloned() {
                Some(Bound::Expr(e)) => self.value(e),
                Some(Bound::Val(v)) => v,
                _ => Val::Unknown,
            },
            // `new URL('./x', import.meta.url)`
            Expression::NewExpression(n) => {
                let first = n.arguments.first().and_then(|a| a.as_expression());
                match first.map(|x| self.value(x)) {
                    Some(Val::Text(t)) if n.arguments.len() == 2 => Val::Path(join(self.dir, &t)),
                    _ => Val::Unknown,
                }
            }
            Expression::StaticMemberExpression(m) if m.property.name == "pathname" => self.value(&m.object),
            Expression::StaticMemberExpression(m) if m.property.name == "dirname" && matches!(m.object, Expression::ImportMeta(_)) => Val::Path(self.dir.to_string()),
            Expression::TemplateLiteral(t) => match t.expressions.first().map(|x| self.value(x)) {
                // `${__dirname}/test/setup.ts`
                Some(Val::Path(p)) if t.expressions.len() == 1 && t.quasis[0].value.raw.is_empty() => Val::Path(join(&p, t.quasis[1].value.raw.as_str())),
                _ => Val::Unknown,
            },
            Expression::ArrowFunctionExpression(f) => match &f.body {
                ArrowFunctionBody::FunctionBody(b) => self.returned(b),
                b => b.as_expression().map_or(Val::Unknown, |x| self.value(x)),
            },
            Expression::FunctionExpression(f) => f.body.as_ref().map_or(Val::Unknown, |b| self.returned(b)),
            Expression::CallExpression(c) => self.call(c),
            _ => Val::Unknown,
        }
    }

    fn returned(&mut self, b: &'b FunctionBody<'a>) -> Val {
        for s in &b.statements {
            match s {
                Statement::VariableDeclaration(v) => self.declare(v),
                Statement::ReturnStatement(r) => return r.argument.as_ref().map_or(Val::Unknown, |x| self.value(x)),
                _ => {}
            }
        }
        Val::Unknown
    }

    fn call(&mut self, c: &'b CallExpression<'a>) -> Val {
        let name = match c.callee.get_inner_expression() {
            Expression::Identifier(i) => i.name.as_str(),
            Expression::StaticMemberExpression(m) => m.property.name.as_str(),
            _ => return Val::Unknown,
        };
        let args: Vec<Val> = c.arguments.iter().filter_map(|a| a.as_expression()).map(|x| self.value(x)).collect();
        let own = match self.vars.get(name).cloned() {
            Some(Bound::Expr(Expression::ArrowFunctionExpression(f))) => {
                let params: &FormalParameters = &f.params;
                Some((params, None, Some(&f.body)))
            }
            Some(Bound::Function(p, b)) => Some((p, Some(b), None)),
            _ => None,
        };
        if let Some((params, body, arrow)) = own {
            for (p, v) in params.items.iter().zip(args) {
                if let BindingPattern::BindingIdentifier(id) = &p.pattern {
                    self.vars.insert(id.name.as_str(), Bound::Val(v));
                }
            }
            return match (body, arrow) {
                (Some(b), _) => self.returned(b),
                (_, Some(ArrowFunctionBody::FunctionBody(b))) => self.returned(b),
                (_, Some(b)) => b.as_expression().map_or(Val::Unknown, |x| self.value(x)),
                _ => Val::Unknown,
            };
        }
        match name {
            // What a config is merged from: the later one wins, and lists of both count.
            "mergeConfig" => args.into_iter().reduce(merge).unwrap_or(Val::Unknown),
            "resolve" | "join" => {
                let mut out: Option<String> = None;
                for a in &args {
                    out = match (a, out) {
                        (Val::Path(p), None) => Some(p.clone()),
                        (Val::Text(t), Some(o)) => Some(join(&o, t)),
                        // `require.resolve('./setup')`, `path.resolve('test/setup.ts')`
                        (Val::Text(t), None) if args.len() == 1 => Some(join(self.dir, t)),
                        _ => return Val::Unknown,
                    };
                }
                out.map_or(Val::Unknown, Val::Path)
            }
            // `defineConfig(x)`, `fileURLToPath(x)`, `createJestConfig(x)`: about what they are given.
            _ => args.into_iter().next().unwrap_or(Val::Unknown),
        }
    }
}

fn merge(a: Val, b: Val) -> Val {
    match (a, b) {
        (Val::Map(mut a), Val::Map(b)) => {
            for (k, v) in b {
                match a.iter().position(|(x, _)| *x == k) {
                    Some(i) => {
                        let old = std::mem::replace(&mut a[i].1, Val::Unknown);
                        a[i].1 = merge(old, v);
                    }
                    None => a.push((k, v)),
                }
            }
            Val::Map(a)
        }
        (Val::List(mut a), Val::List(b)) => {
            a.extend(b);
            Val::List(a)
        }
        (a, Val::Unknown) => a,
        (_, b) => b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn specs(files: &[(&str, &str)], test: &str) -> Vec<String> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("waterline-setup-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        for (f, t) in files {
            std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
            std::fs::write(dir.join(f), t).unwrap();
        }
        let out = Setups::new(&dir).of(test).iter().map(|r| r.spec.clone()).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        out
    }

    const SETUP: (&str, &str) = ("app/test/setup.ts", "import { vi } from 'vitest';\nvi.mock('@acme/db', () => ({}));\njest.mock('../src/x');\n");
    const STUB: (&str, &str) = ("app/test/stub.ts", "export {};");

    #[test]
    fn vitest_projects_and_aliases() {
        let config = "import { fileURLToPath } from 'node:url';
const here = (p: string) => fileURLToPath(new URL(p, import.meta.url));
export default defineConfig({
  resolve: { alias: { '@': here('./src'), '@acme/all': here('./test/stub') } },
  test: { projects: [
    { extends: true, test: { include: ['test/**/*.test.ts'], setupFiles: ['test/setup.ts'] } },
    { extends: true, test: { include: ['test/**/*.test.tsx'] }, resolve: { alias: [
      { find: /^@acme\\/map$/, replacement: here('./test/stub.ts') },
      { find: /^@acme\\/(a|b)$/, replacement: here('./test/stub.ts') },
      { find: '@acme/svg', replacement: here('../node_modules/@acme/svg/index.js') },
      { find: '@acme/web', replacement: 'other-package' },
    ] } },
    { test: { include: ['plain/*.test.ts'] } },
  ] },
});";
        let files = [("app/vitest.config.mts", config), SETUP, STUB, ("node_modules/@acme/svg/index.js", "")];
        assert_eq!(specs(&files, "app/test/a/b.test.ts"), ["@acme/all", "@acme/db", "../src/x"]);
        assert_eq!(specs(&files, "app/test/b.test.tsx"), ["@acme/all", "@acme/map"]);
        assert!(specs(&files, "app/plain/b.test.ts").is_empty());
        assert!(specs(&files, "other/b.test.ts").is_empty());
    }

    #[test]
    fn ways_to_write_a_config() {
        for config in [
            "export default { test: { setupFiles: './test/setup.ts' } }",
            "const base = { setupFiles: [path.resolve(__dirname, 'test', 'setup.ts')] };\nexport default defineConfig(({ mode }) => { const test = { ...base }; return { test }; });",
            "export default mergeConfig(shared, defineConfig({ test: { setupFiles: [`${__dirname}/test/setup.ts`] } }))",
        ] {
            assert_eq!(specs(&[("app/vite.config.ts", config), SETUP], "app/x.test.ts"), ["@acme/db", "../src/x"], "{config}");
        }
        let loops = "const a = b; const b = a;\nexport default { test: a };";
        assert!(specs(&[("app/vite.config.ts", loops)], "app/x.test.ts").is_empty());
    }

    #[test]
    fn jest_configs() {
        let json = r#"{ "setupFilesAfterEnv": ["<rootDir>/test/setup.ts"], "moduleNameMapper": { "^@acme/map$": "<rootDir>/test/stub.ts", "\\.png$": "<rootDir>/test/stub.ts" } }"#;
        let all = ["@acme/db", "../src/x", "@acme/map", "@acme/auto"];
        let auto = ("app/__mocks__/@acme/auto.js", "");
        assert_eq!(specs(&[("app/jest.config.json", json), SETUP, STUB, auto], "app/src/x.test.ts"), all);
        assert_eq!(specs(&[("app/jest.config.js", &format!("module.exports = {json};")), SETUP, STUB, auto], "app/src/x.test.ts"), all);
        assert_eq!(specs(&[("app/package.json", &format!("{{\"jest\":{json}}}")), SETUP, STUB, auto], "app/src/x.test.ts"), all);
    }
}
