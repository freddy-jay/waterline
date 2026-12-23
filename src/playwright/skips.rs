//! What a Playwright spec skips: `test.skip` and `test.fixme` on a file, a `describe` or one test, with the condition
//! and the reason as written. Whether a condition holds is not known, only that the spec can leave its tests out.

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_semantic::ScopeFlags;
use oxc_span::{GetSpan, Span};


use crate::parse::static_string;

/// Words of a condition that Playwright answers per project: the test still runs in another browser.
const PROJECT: [&str; 6] = ["browserName", "defaultBrowserType", "isMobile", "hasTouch", "channel", "project"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Skip {
    pub line: u32,
    /// The condition as written. None: always.
    pub when: Option<String>,
    pub reason: Option<String>,
    /// `file`, `describe` or `test`.
    pub covers: &'static str,
    /// Decided while the tests run, or per browser: a default run may still take them.
    pub sometimes: bool,
    /// In a test's own code: where, as what runs before it is not skipped.
    from: Option<u32>,
}

impl Skip {
    /// `skipped when !process.env.CI (line 3: needs the server)`.
    pub fn text(&self) -> String {
        let when = self.when.as_ref().map_or("always skipped".to_string(), |w| format!("skipped when {w}"));
        format!("{when} (line {}{})", self.line, self.reason.as_ref().map_or(String::new(), |r| format!(": {r}")))
    }
}

struct Scope {
    kind: &'static str,
    span: Span,
    parent: Option<usize>,
    skips: Vec<Skip>,
}

/// The file, its `describe` blocks and its tests, with what skips each.
pub struct Skips {
    scopes: Vec<Scope>,
}

/// What a call on `test` does.
enum Call {
    /// `describe` or `test` with a callback, and whether it is skipped.
    Block(&'static str, bool),
    /// `beforeEach`, `beforeAll`.
    Hook,
    /// `test.skip()`, `test.skip(condition, reason)`.
    Skip,
}

fn is_function(a: &Argument) -> bool {
    matches!(a, Argument::ArrowFunctionExpression(_) | Argument::FunctionExpression(_))
}

/// The scope the code being read belongs to.
struct Frame {
    scope: usize,
    /// How many functions deep its own statements are: one in a helper function says nothing about the scope.
    depth: usize,
    ifs: usize,
    /// The body of a test or a hook, which runs with the tests.
    running: bool,
}

struct Reader<'t> {
    text: &'t str,
    /// The local names of `test`.
    names: Vec<String>,
    scopes: Vec<Scope>,
    frames: Vec<Frame>,
    depth: usize,
    /// The conditions around the code being read. None: one that is not followed.
    ifs: Vec<Option<String>>,
}

impl Reader<'_> {
    fn say(&self, s: Span) -> String {
        let t = self.text[s.start as usize..s.end as usize].split_whitespace().collect::<Vec<_>>().join(" ");
        if t.chars().count() > 100 { t.chars().take(99).chain(['…']).collect() } else { t }
    }

    fn call(&self, c: &CallExpression) -> Option<Call> {
        let mut e = c.callee.get_inner_expression();
        let mut words = Vec::new();
        while let Expression::StaticMemberExpression(m) = e {
            words.push(m.property.name.as_str());
            e = m.object.get_inner_expression();
        }
        let Expression::Identifier(root) = e else { return None };
        if !self.names.iter().any(|n| root.name == n.as_str()) {
            return None;
        }
        let off = words.iter().any(|w| matches!(*w, "skip" | "fixme"));
        if words.iter().any(|w| matches!(*w, "beforeEach" | "beforeAll")) {
            return Some(Call::Hook);
        }
        let callback = c.arguments.last().is_some_and(is_function);
        if words.contains(&"describe") {
            return callback.then_some(Call::Block("describe", off));
        }
        // `test.skip('title', body)` declares a test; `test.skip(() => condition, 'reason')` does not.
        let titled = c.arguments.first().and_then(|a| a.as_expression()).is_some_and(|e| static_string(e).is_some());
        if c.arguments.len() > 1 && (callback || titled) && words.iter().all(|w| matches!(*w, "skip" | "fixme" | "only" | "fail")) {
            return Some(Call::Block("test", off));
        }
        (off && words.len() == 1).then_some(Call::Skip)
    }

    /// `test.skip(condition, reason)`: the scope it is written in.
    fn skip(&mut self, c: &CallExpression) {
        let f = self.frames.last().unwrap();
        let around = &self.ifs[f.ifs..];
        if self.depth != f.depth || around.iter().any(Option::is_none) {
            return;
        }
        let mut conditions: Vec<String> = around.iter().flatten().cloned().collect();
        let mut asks = false;
        match c.arguments.first().and_then(|a| a.as_expression()).map(|e| e.get_inner_expression()) {
            None => {}
            Some(Expression::BooleanLiteral(b)) => {
                if !b.value {
                    return;
                }
            }
            Some(Expression::ArrowFunctionExpression(a)) => {
                asks = !a.params.items.is_empty();
                conditions.push(self.say(a.body.span()));
            }
            Some(e) => conditions.push(self.say(e.span())),
        }
        let when = (!conditions.is_empty()).then(|| conditions.join(" && "));
        let has = |word: &str| when.as_ref().is_some_and(|w| w.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).any(|x| x == word));
        let sometimes = asks || PROJECT.iter().any(|p| has(p)) || (f.running && when.is_some() && !when.as_ref().unwrap().contains("process.env"));
        let kind = self.scopes[f.scope].kind;
        let skip = Skip {
            line: self.line(c.span.start),
            when,
            reason: c.arguments.get(1).and_then(|a| a.as_expression()).and_then(static_string),
            covers: kind,
            sometimes,
            from: (f.running && kind == "test").then_some(c.span.start),
        };
        self.scopes[f.scope].skips.push(skip);
    }

    fn line(&self, at: u32) -> u32 {
        self.text.as_bytes()[..at as usize].iter().filter(|b| **b == b'\n').count() as u32 + 1
    }

    fn unknown(&mut self, walk: impl FnOnce(&mut Self)) {
        self.ifs.push(None);
        walk(self);
        self.ifs.pop();
    }
}

impl<'a> Visit<'a> for Reader<'_> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let parent = self.frames.last().unwrap().scope;
        let (scope, running) = match self.call(it) {
            Some(Call::Skip) => {
                self.skip(it);
                return;
            }
            Some(Call::Block(kind, off)) => {
                let always = Skip { line: self.line(it.span.start), when: None, reason: None, covers: kind, sometimes: false, from: None };
                self.scopes.push(Scope { kind, span: it.span, parent: Some(parent), skips: if off { vec![always] } else { Vec::new() } });
                (self.scopes.len() - 1, kind == "test")
            }
            Some(Call::Hook) => (parent, true),
            None => return walk::walk_call_expression(self, it),
        };
        self.frames.push(Frame { scope, depth: self.depth + 1, ifs: self.ifs.len(), running });
        walk::walk_call_expression(self, it);
        self.frames.pop();
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.depth += 1;
        walk::walk_function(self, it, flags);
        self.depth -= 1;
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.depth += 1;
        walk::walk_arrow_function_expression(self, it);
        self.depth -= 1;
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        self.ifs.push(Some(self.say(it.test.span())));
        self.visit_statement(&it.consequent);
        self.ifs.pop();
        if let Some(other) = &it.alternate {
            self.unknown(|r| r.visit_statement(other));
        }
    }

    fn visit_logical_expression(&mut self, it: &LogicalExpression<'a>) {
        self.unknown(|r| walk::walk_logical_expression(r, it));
    }

    fn visit_conditional_expression(&mut self, it: &ConditionalExpression<'a>) {
        self.unknown(|r| walk::walk_conditional_expression(r, it));
    }

    fn visit_switch_statement(&mut self, it: &SwitchStatement<'a>) {
        self.unknown(|r| walk::walk_switch_statement(r, it));
    }

    fn visit_try_statement(&mut self, it: &TryStatement<'a>) {
        self.unknown(|r| walk::walk_try_statement(r, it));
    }
}

/// `import { test as it } from ...` gives `it`.
fn names(program: &Program) -> Vec<String> {
    let mut out = vec!["test".to_string()];
    for s in &program.body {
        let Statement::ImportDeclaration(d) = s else { continue };
        for s in d.specifiers.iter().flatten() {
            if let ImportDeclarationSpecifier::ImportSpecifier(s) = s
                && s.imported.name() == "test"
            {
                out.push(s.local.name.to_string());
            }
        }
    }
    out
}

impl Skips {
    pub fn read(program: &Program, text: &str) -> Skips {
        let file = Scope { kind: "file", span: program.span, parent: None, skips: Vec::new() };
        let mut r = Reader { text, names: names(program), scopes: vec![file], frames: vec![Frame { scope: 0, depth: 0, ifs: 0, running: false }], depth: 0, ifs: Vec::new() };
        if text.contains("skip") || text.contains("fixme") {
            r.visit_program(program);
        }
        Skips { scopes: r.scopes }
    }

    /// The skips on a scope and on those around it. `at`: only those that come before this place.
    fn on(&self, scope: usize, at: Option<u32>) -> Vec<&Skip> {
        let up = std::iter::successors(Some(scope), |&s| self.scopes[s].parent);
        up.flat_map(|s| &self.scopes[s].skips).filter(|s| s.from.is_none_or(|f| at.is_none_or(|at| f < at))).collect()
    }

    fn inside(&self, scope: usize, of: usize) -> bool {
        std::iter::successors(Some(scope), |&s| self.scopes[s].parent).any(|s| s == of)
    }

    /// What can skip the code at an offset; with None, the whole file. Code outside every test, such as a helper or a
    /// `beforeEach`, is skipped when each test of its block is.
    pub fn at(&self, at: Option<u32>) -> Vec<Skip> {
        let holds = |s: &Scope| at.is_some_and(|at| s.span.start <= at && at < s.span.end);
        // A scope comes after the one around it.
        let scope = self.scopes.iter().rposition(holds).unwrap_or(0);
        let mut out = self.on(scope, at);
        if self.scopes[scope].kind != "test" && out.iter().all(|s| s.sometimes) {
            let tests: Vec<Vec<&Skip>> = (0..self.scopes.len()).filter(|&t| self.scopes[t].kind == "test" && self.inside(t, scope)).map(|t| self.on(t, None)).collect();
            if !tests.is_empty() && tests.iter().all(|l| skipped(l.iter().copied())) {
                out.extend(tests.into_iter().flatten());
            }
        }
        let mut out: Vec<Skip> = out.into_iter().cloned().collect();
        out.sort();
        out.dedup();
        out
    }
}

/// Whether a default run cannot be counted on to take what these are on.
pub fn skipped<'s>(list: impl IntoIterator<Item = &'s Skip>) -> bool {
    list.into_iter().any(|s| !s.sometimes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playwright::read::spec;

    /// Per `goto`: whether it is skipped, and the texts.
    fn of(body: &str) -> Vec<(bool, Vec<String>)> {
        let text = format!("import {{ test }} from '@playwright/test';\n{body}");
        spec("a.spec.ts", &text, None).gotos.iter().map(|g| (skipped(&g.skips), g.skips.iter().map(Skip::text).collect())).collect()
    }

    fn one(body: &str) -> (bool, Vec<String>) {
        of(body).remove(0)
    }

    const VISIT: &str = "test('a', async ({ page }) => { await page.goto('/a'); });\n";

    #[test]
    fn a_whole_file() {
        let say = |s: &str| (true, vec![s.to_string()]);
        assert_eq!(one(&format!("test.skip(!process.env.PICTURES, 'makes pictures');\n{VISIT}")), say("skipped when !process.env.PICTURES (line 2: makes pictures)"));
        assert_eq!(one(&format!("{VISIT}test.fixme();")), say("always skipped (line 3)"));
        assert_eq!(one(&format!("test.skip(() => !ready, 'later');\n{VISIT}")), say("skipped when !ready (line 2: later)"));
        assert_eq!(one(&format!("if (!process.env.X) test.skip();\n{VISIT}")), say("skipped when !process.env.X (line 2)"));
        assert_eq!(one(&format!("test.beforeEach(() => {{ test.skip(!process.env.X) }});\n{VISIT}")), say("skipped when !process.env.X (line 2)"));
    }

    #[test]
    fn a_describe_and_one_test() {
        let two = of(&format!("test.describe.skip('old', () => {{ {VISIT} }});\ntest.describe('new', () => {{ {VISIT} }});"));
        assert_eq!(two, [(true, vec!["always skipped (line 2)".to_string()]), (false, vec![])]);
        assert!(one(&format!("test.describe('x', () => {{ test.skip(off); {VISIT} }});")).0);
        assert_eq!(of(&format!("{}{VISIT}", VISIT.replace("test(", "test.fixme("))).iter().map(|g| g.0).collect::<Vec<_>>(), [true, false]);
        // A helper is skipped only when every test is.
        let helper = "const open = (page) => page.goto('/a');\ntest.skip('a', async ({ page }) => open(page));\n";
        assert!(one(helper).0);
        assert!(!one(&format!("{helper}test('b', async ({{ page }}) => open(page));")).0);
    }

    #[test]
    fn a_default_run_may_still_take_it() {
        // Per browser.
        assert_eq!(one(&format!("test.skip(({{ browserName }}) => browserName !== 'chromium', 'one is enough');\n{VISIT}")),
            (false, vec!["skipped when browserName !== 'chromium' (line 2: one is enough)".to_string()]));
        // Decided by what the test finds.
        assert!(!one("test('a', async ({ page }) => { const n = await count(); test.skip(!n, 'empty'); await page.goto('/a'); });").0);
        // After the visit.
        assert_eq!(one("test('a', async ({ page }) => { await page.goto('/a'); test.skip(); });"), (false, vec![]));
        // Not on the file: in a helper, under a condition that is not followed, or never.
        for s in ["function f() { test.skip(); }", "ready && test.skip();", "test.skip(false);", "other.skip();"] {
            assert_eq!(one(&format!("{s}\n{VISIT}")), (false, vec![]), "{s}");
        }
    }
}
