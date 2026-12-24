//! Parses one source file into its top-level declarations, imports and exports.
//!
//! A declaration's references come from `oxc_semantic`: only references that resolve to a top-level binding
//! (an import or another top-level declaration) count, so a local variable that shadows an import is not an edge.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;
use std::rc::Rc;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, Scoping, SemanticBuilder, SymbolId};
use oxc_ast::AstKind;
use oxc_span::{GetSpan, SourceType, Span};
use oxc_str::JSStr;
use waterline_core::{ALL, PLATFORMS, mask_of_name};

use crate::whole::Whole;

/// Top-level code that is not a declaration (it runs on import). In a route file it also stands for the screen.
pub const INIT: &str = "(module)";
/// A file the graph does not parse (an asset, JSON).
pub const WHOLE: &str = "*";

#[derive(Debug, Clone)]
pub struct Binding {
    pub spec: String,
    /// The imported name: `default`, `*` for a namespace import, or the export name.
    pub imported: String,
    pub type_only: bool,
}

/// When a reference runs, weakest proof last: only on an event or effect, a function that escapes (a hook's returned
/// callback, a plain prop) so the timing is unknown, or while the declaration draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum When {
    Later,
    Maybe,
    #[default]
    Render,
}

#[derive(Debug, Default)]
pub struct Decl {
    pub name: String,
    /// Top-level bindings this declaration's body references: (name, only in type positions, when it runs: see
    /// `Deferral`).
    /// The fourth: the platform the guards around the references leave (`Platform.OS === 'web'`), over all of them.
    /// The fifth: every reference sits in a top-level expression statement, so it runs on load and draws nothing.
    pub refs: Vec<(String, bool, When, Option<&'static str>, bool)>,
    /// String literals that look like an app path (`/workout/*`).
    pub links: Vec<String>,
    /// `import('x')`, `require('x')` and `import('x')` types: (specifier, type only, the names used when they are
    /// known: `import('x').then(({ f }) => ...)`, `.then((m) => m.f())`, `const { f } = await import('x')`,
    /// `import('x').T`).
    pub dynamic: Vec<(String, bool, Option<Vec<String>>)>,
    pub start_line: u32,
    pub end_line: u32,
    /// Initialised by a `createContext(...)` call.
    pub context: bool,
    /// For a refs entry that is `When::Maybe`: the (name, where the function it sits in escapes) pairs. `Some((Child,
    /// prop))` for `<Child prop={fn} />`, None for any other escape (a hook's return, `<a.B />`).
    pub sites: Vec<(String, Option<(String, String)>)>,
    /// For a component: the props it uses only in deferred places (see `Deferral`), and the props it calls while drawing.
    pub deferred_props: Vec<String>,
    pub drawn_props: Vec<String>,
    /// Calls that may open a popup, as `surfaces::scan` keeps them: (callee as written, title).
    pub calls: Vec<(String, Option<String>)>,
    /// The capitalised elements it draws, as `surfaces::scan` keeps them: (name, how many elements it is inside,
    /// `title`).
    pub elements: Vec<(String, u32, Option<String>)>,
    /// The one component it always draws, when it is a transparent wrapper (`surfaces::wrappers`).
    pub wraps: Option<String>,
    /// The object literals it holds in a `const`, itself or a local (`const cards = { a: <A />, b: <B /> }`): (name,
    /// keys, each with the components its value draws).
    pub objects: Vec<(String, crate::surfaces::scan::Keys)>,
    /// The app paths it returns, when it is a function that does (`playlistHref`), or holds (`const BASKET = '/basket'`).
    pub returns: Vec<String>,
    /// The app paths in its fields, when it is an object or an enum: `("shop.cart", ["/cart"])`.
    pub field_paths: Vec<(String, Vec<String>)>,
    /// Where it navigates when it is called, with no handler between (`resumeOrder() { router.push('/basket') }`).
    pub navigates: Vec<(&'static str, crate::surfaces::triggers::Target)>,
    /// The moves it makes, as `surfaces::triggers` reads them: (line, move).
    pub moves: Vec<(u32, crate::surfaces::triggers::Move)>,
    /// What calling it does that may open a popup elsewhere, and what the functions in the object it gives do, by field
    /// (`surfaces::far`).
    pub does: Vec<(String, crate::surfaces::triggers::Target)>,
    /// The popups it shows while a store's field, or its own state when it is a hook, holds a value.
    pub shown: Vec<crate::surfaces::far::Shown>,
    /// Every declaration of the name is a type alias or an interface (`type Props`, `interface Props`): nothing of it
    /// runs or draws. A name that is also a value (`const Size` and `type Size`) is not.
    pub ty: bool,
    /// Calls into another system (`.rpc('x')`, `.from('t')`, `.functions.invoke('f')`), with their lines.
    pub boundary: Vec<crate::system::calls::Call>,
    /// In a `hubs` file, for a function: the names every call of it uses (see `whole`).
    pub whole: Vec<String>,
    /// For a declaration with a `boundary` call: the short names in its strings, which may be columns.
    pub strings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ReExport {
    pub spec: String,
    pub exported: String,
    pub imported: String,
    pub type_only: bool,
    /// The first and last line of the statement, or of the specifier when the statement has several.
    pub lines: (u32, u32),
}

#[derive(Debug, Default)]
pub struct Module {
    pub bindings: HashMap<String, Binding>,
    pub side_imports: Vec<String>,
    pub decls: Vec<Decl>,
    pub decl_index: HashMap<String, usize>,
    /// The lines of each statement of the top-level code (`INIT`).
    pub top: Vec<(u32, u32)>,
    /// Export name to local declaration name.
    pub exported: Vec<(String, String)>,
    /// Export name to the (first, last) line of its `export { x }` or `export default x`.
    pub export_lines: HashMap<String, (u32, u32)>,
    pub reexports: Vec<ReExport>,
    pub export_all: Vec<String>,
    /// Spec of an `export * from` to the (first, last) line of the statement.
    pub export_all_lines: HashMap<String, (u32, u32)>,
    /// The parser gave up on this file; its declarations may be incomplete.
    pub parse_error: Option<String>,
    /// `vi.mock('x', ...)` and `jest.mock('x', ...)`: (specifier, the names replaced, None for every name).
    pub mocks: Vec<(String, Option<Vec<String>>)>,
}

impl Module {
    pub fn has(&self, name: &str) -> bool {
        self.decl_index.contains_key(name)
    }
    pub fn export_local(&self, name: &str) -> Option<&str> {
        self.exported
            .iter()
            .find(|(e, _)| e == name)
            .map(|(_, l)| l.as_str())
    }
}

/// `lines` from the class's first decorator on: one before `export` is outside the statement's span.
fn with_decorators(c: &Class, mut lines: Span) -> Span {
    if let Some(d) = c.decorators.first() {
        lines.start = lines.start.min(d.span.start);
    }
    lines
}

struct Builder<'s> {
    m: Module,
    /// (start, end, declaration indexes): the source spans whose references belong to a declaration.
    regions: Vec<(u32, u32, Vec<usize>)>,
    line_starts: &'s [u32],
}

impl Builder<'_> {
    fn line(&self, pos: u32) -> u32 {
        self.line_starts.partition_point(|&s| s <= pos) as u32
    }

    /// The declaration of `name`, made on first use. `ty`: this declaration of it is a type alias or an interface.
    fn decl(&mut self, name: &str, lines: Span, ty: bool) -> usize {
        let (a, b) = (self.line(lines.start), self.line(lines.end));
        let idx = match self.m.decl_index.get(name) {
            Some(&i) => {
                self.m.decls[i].ty &= ty;
                i
            }
            None => {
                let i = self.m.decls.len();
                self.m.decls.push(Decl {
                    name: name.to_string(),
                    start_line: u32::MAX,
                    ty,
                    ..Default::default()
                });
                self.m.decl_index.insert(name.to_string(), i);
                i
            }
        };
        let d = &mut self.m.decls[idx];
        d.start_line = d.start_line.min(a);
        d.end_line = d.end_line.max(b);
        idx
    }

    fn region(&mut self, span: Span, decls: Vec<usize>) {
        self.regions.push((span.start, span.end, decls));
    }

    fn lines_of(&self, span: Span) -> (u32, u32) {
        (self.line(span.start), self.line(span.end))
    }

    fn export(&mut self, exported: &str, local: &str) {
        self.m
            .exported
            .push((exported.to_string(), local.to_string()));
    }

    fn declaration(&mut self, d: &Declaration, exported: bool, mut lines: Span) {
        let (name, span): (String, Span) = match d {
            Declaration::VariableDeclaration(v) => {
                for dec in &v.declarations {
                    let mut idxs = Vec::new();
                    let context = dec.init.as_ref().is_some_and(|e| matches!(e.without_parentheses(),
                        Expression::CallExpression(c) if c.callee_name() == Some("createContext")
                            || matches!(c.callee.without_parentheses(), Expression::StaticMemberExpression(m) if m.property.name == "createContext")));
                    for id in dec.id.get_binding_identifiers() {
                        let n = id.name.as_str();
                        let i = self.decl(n, lines, false);
                        self.m.decls[i].context |= context;
                        idxs.push(i);
                        if exported {
                            self.export(n, n);
                        }
                    }
                    self.region(dec.span, idxs);
                }
                return;
            }
            Declaration::FunctionDeclaration(f) => (
                f.id.as_ref()
                    .map_or("default".into(), |i| i.name.to_string()),
                f.span,
            ),
            Declaration::ClassDeclaration(c) => {
                lines = with_decorators(c, lines);
                (c.id.as_ref().map_or("default".into(), |i| i.name.to_string()), c.span)
            }
            Declaration::TSTypeAliasDeclaration(t) => (t.id.name.to_string(), t.span),
            Declaration::TSInterfaceDeclaration(t) => (t.id.name.to_string(), t.span),
            Declaration::TSEnumDeclaration(t) => (t.id.name.to_string(), t.span),
            Declaration::TSNamespaceDeclaration(t) => (t.id.name.to_string(), t.span),
            Declaration::TSExternalModuleDeclaration(t) => ("default".into(), t.span),
            Declaration::TSGlobalDeclaration(t) => ("global".into(), t.span),
            Declaration::TSImportEqualsDeclaration(_) => return,
        };
        let ty = matches!(d, Declaration::TSTypeAliasDeclaration(_) | Declaration::TSInterfaceDeclaration(_));
        let idx = self.decl(&name, lines, ty);
        self.region(span, vec![idx]);
        if exported {
            self.export(&name, &name);
        }
    }

    fn default_export(&mut self, name: Option<&str>, span: Span, lines: Span, ty: bool) {
        let name = name.unwrap_or("default");
        let idx = self.decl(name, lines, ty);
        self.region(span, vec![idx]);
        self.export("default", name);
    }

    fn statement(&mut self, st: &Statement) {
        match st {
            Statement::ImportDeclaration(d) => {
                let spec = js(d.source.value);
                let Some(specs) = &d.specifiers else {
                    self.m.side_imports.push(spec);
                    return;
                };
                let ty = d.import_kind.is_type();
                for s in specs {
                    let (local, imported, t) = match s {
                        ImportDeclarationSpecifier::ImportSpecifier(s) => (
                            s.local.name.to_string(),
                            s.imported.name().to_string(),
                            ty || s.import_kind.is_type(),
                        ),
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                            (s.local.name.to_string(), "default".into(), ty)
                        }
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                            (s.local.name.to_string(), "*".into(), ty)
                        }
                    };
                    self.m.bindings.insert(
                        local,
                        Binding {
                            spec: spec.clone(),
                            imported,
                            type_only: t,
                        },
                    );
                }
            }
            Statement::ExportAllDeclaration(d) => {
                let spec = js(d.source.value);
                match &d.exported {
                    None => {
                        let lines = self.lines_of(d.span);
                        self.m.export_all_lines.insert(spec.clone(), lines);
                        self.m.export_all.push(spec);
                    }
                    Some(e) => {
                        let lines = self.lines_of(d.span);
                        self.m.reexports.push(ReExport {
                            spec,
                            exported: e.name().to_string(),
                            imported: "*".into(),
                            type_only: d.export_kind.is_type(),
                            lines,
                        })
                    }
                }
            }
            Statement::ExportDeclaration(d) => self.declaration(&d.declaration, true, d.span),
            Statement::ExportNamedDeclaration(d) => {
                for s in &d.specifiers {
                    let lines = self.lines_of(if d.specifiers.len() == 1 { d.span } else { s.span });
                    self.m.export_lines.insert(s.exported.name().to_string(), lines);
                    self.m
                        .exported
                        .push((s.exported.name().to_string(), s.local.name().to_string()));
                }
            }
            Statement::ExportFromDeclaration(d) => {
                let spec = js(d.source.value);
                for s in &d.specifiers {
                    let lines = self.lines_of(if d.specifiers.len() == 1 { d.span } else { s.span });
                    self.m.reexports.push(ReExport {
                        spec: spec.clone(),
                        exported: s.exported.name().to_string(),
                        imported: s.local.name().to_string(),
                        type_only: d.export_kind.is_type() || s.export_kind.is_type(),
                        lines,
                    });
                }
            }
            Statement::ExportDefaultDeclaration(d) => match &d.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                    self.default_export(f.id.as_ref().map(|i| i.name.as_str()), f.span, d.span, false)
                }
                ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                    self.default_export(c.id.as_ref().map(|i| i.name.as_str()), c.span, with_decorators(c, d.span), false)
                }
                ExportDefaultDeclarationKind::TSInterfaceDeclaration(t) => {
                    self.default_export(Some(t.id.name.as_str()), t.span, d.span, true)
                }
                ExportDefaultDeclarationKind::Identifier(i) => {
                    let lines = self.lines_of(d.span);
                    self.m.export_lines.insert("default".into(), lines);
                    self.export("default", i.name.as_str())
                }
                other => {
                    let span = other.span();
                    self.default_export(None, span, d.span, false)
                }
            },
            Statement::TSExportAssignment(d) => match &d.expression {
                Expression::Identifier(i) => {
                    let lines = self.lines_of(d.span);
                    self.m.export_lines.insert("default".into(), lines);
                    self.export("default", i.name.as_str())
                }
                e => self.default_export(None, e.span(), d.span, false),
            },
            Statement::TSImportEqualsDeclaration(_) => {}
            st => {
                if let Some(decl) = st.as_declaration() {
                    self.declaration(decl, false, st.span());
                } else {
                    if crate::top_level::is_code(st) {
                        let lines = self.lines_of(st.span());
                        self.m.top.push(lines);
                    }
                    let idx = self.decl(INIT, st.span(), false);
                    self.region(st.span(), vec![idx]);
                }
            }
        }
    }

    /// The declarations a source position belongs to.
    fn owners(&self, pos: u32) -> &[usize] {
        let i = self.regions.partition_point(|r| r.0 <= pos);
        if i == 0 {
            return &[];
        }
        let r = &self.regions[i - 1];
        if pos < r.1 { &r.2 } else { &[] }
    }
}

/// Literals and dynamic imports, with their source position.
#[derive(Default)]
struct Literals {
    links: Vec<(u32, String)>,
    dynamic: Vec<(u32, String, bool, Option<Vec<String>>)>,
    /// Names used from the module of the `import()` that starts at this position, found by its parent node.
    used: HashMap<u32, Vec<String>>,
    mocks: Vec<(String, Option<Vec<String>>)>,
}

/// The names a `vi.mock` or `jest.mock` factory replaces: the keys of the object it returns when that object also
/// spreads other exports in (`...await importOriginal()`); None for the whole module (no factory, no spread, or a
/// factory it cannot read).
fn mock_names(factory: Option<&Argument>) -> Option<Vec<String>> {
    fn returned<'b, 'a>(body: &'b FunctionBody<'a>) -> Option<&'b Expression<'a>> {
        match body.statements.last()? {
            Statement::ReturnStatement(r) => r.argument.as_ref(),
            _ => None,
        }
    }
    let obj = match factory?.as_expression()?.without_parentheses() {
        Expression::ArrowFunctionExpression(a) => match &a.body {
            ArrowFunctionBody::FunctionBody(f) => returned(f)?,
            e => e.as_expression()?,
        },
        Expression::FunctionExpression(f) => returned(f.body.as_ref()?)?,
        _ => return None,
    };
    let Expression::ObjectExpression(o) = obj.without_parentheses() else { return None };
    let mut keys = Vec::new();
    let mut spread = false;
    for p in &o.properties {
        match p {
            ObjectPropertyKind::SpreadProperty(_) => spread = true,
            ObjectPropertyKind::ObjectProperty(op) => keys.push(op.key.static_name()?.as_str()?.to_string()),
            ObjectPropertyKind::MethodProperty(m) => keys.push(m.key.static_name()?.as_str()?.to_string()),
        }
    }
    spread.then_some(keys)
}

/// The start of a static `import('x')`, through parentheses and `await`.
fn import_at(e: &Expression) -> Option<u32> {
    match e.without_parentheses() {
        Expression::ImportExpression(i) if static_string(&i.source).is_some() => Some(i.span.start),
        Expression::AwaitExpression(a) => import_at(&a.argument),
        _ => None,
    }
}

/// The module's export that an import type names: `a` in `import('x').a.b`.
fn first_name(q: &TSImportTypeQualifier) -> String {
    match q {
        TSImportTypeQualifier::Identifier(id) => id.name.to_string(),
        TSImportTypeQualifier::QualifiedName(n) => first_name(&n.left),
    }
}

/// The keys of `{ a, b: c }`, or None when one is computed or there is a rest element.
fn pattern_keys(p: &ObjectPattern) -> Option<Vec<String>> {
    if p.rest.is_some() {
        return None;
    }
    p.properties
        .iter()
        .map(|bp| bp.key.static_name().and_then(|n| n.as_str().map(String::from)))
        .collect()
}

/// Members read from one variable (`m.f`). Any other use of it (passed on, `m[k]`) makes the set unknown.
struct Uses<'n> {
    name: &'n str,
    members: Vec<String>,
    other: bool,
}

impl<'a> Visit<'a> for Uses<'_> {
    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        match &it.object {
            Expression::Identifier(id) if id.name == self.name => {
                self.members.push(it.property.name.to_string())
            }
            _ => walk::walk_static_member_expression(self, it),
        }
    }
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if it.name == self.name {
            self.other = true;
        }
    }
}

/// The names a `.then(callback)` takes from the module it gets.
fn callback_uses(arg: &Argument) -> Option<Vec<String>> {
    let (params, arrow, func) = match arg.as_expression()?.without_parentheses() {
        Expression::ArrowFunctionExpression(a) => (&a.params, Some(a), None),
        Expression::FunctionExpression(f) => (&f.params, None, Some(f)),
        _ => return None,
    };
    let Some(first) = params.items.first() else {
        return Some(Vec::new()); // the module only runs
    };
    match &first.pattern {
        BindingPattern::ObjectPattern(p) => pattern_keys(p),
        BindingPattern::BindingIdentifier(id) => {
            let mut u = Uses { name: id.name.as_str(), members: Vec::new(), other: false };
            if let Some(a) = arrow {
                u.visit_arrow_function_body(&a.body);
            } else if let Some(body) = func.and_then(|f| f.body.as_ref()) {
                u.visit_function_body(body);
            }
            (!u.other).then_some(u.members)
        }
        _ => None,
    }
}

/// A JS string as Rust text (lone surrogates become U+FFFD).
pub fn js_text(s: JSStr) -> String {
    js(s)
}

pub fn js(s: JSStr) -> String {
    s.as_str()
        .map_or_else(|| s.display().to_string(), String::from)
}

pub fn static_string(e: &Expression) -> Option<String> {
    match e {
        Expression::StringLiteral(s) => Some(js(s.value)),
        Expression::TemplateLiteral(t) if t.expressions.is_empty() => t.quasis.first().map(cooked),
        _ => None,
    }
}

pub fn cooked(q: &TemplateElement) -> String {
    q.value.cooked.map_or_else(|| q.value.raw.to_string(), js)
}

impl Literals {
    /// Notes an href that goes to the home screen. `link_of` reads every other path wherever it is written.
    fn home(&mut self, pos: u32, href: Option<String>) {
        if let Some(l) = href.and_then(|s| href_of(&s)).filter(|l| l == "/") {
            self.links.push((pos, l));
        }
    }
}

impl<'a> Visit<'a> for Literals {
    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        if let Some(l) = link_of(&js(it.value)) {
            self.links.push((it.span.start, l));
        }
    }
    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        let mut s = String::new();
        for (i, q) in it.quasis.iter().enumerate() {
            if i > 0 {
                s.push('*');
            }
            s.push_str(&cooked(q));
        }
        if let Some(l) = link_of(&s) {
            self.links.push((it.span.start, l));
        }
        walk::walk_template_literal(self, it);
    }
    fn visit_jsx_attribute(&mut self, it: &JSXAttribute<'a>) {
        // `<Link href="/">`, `<NavLink to="/">`: elsewhere a `"/"` is most often a separator.
        if it.is_identifier("href") || it.is_identifier("to") {
            let s = match &it.value {
                Some(JSXAttributeValue::StringLiteral(s)) => Some(js(s.value)),
                Some(JSXAttributeValue::ExpressionContainer(c)) => c.expression.as_expression().and_then(static_string),
                _ => None,
            };
            self.home(it.span.start, s);
        }
        walk::walk_jsx_attribute(self, it);
    }
    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        if let Some(s) = static_string(&it.source) {
            let used = self.used.remove(&it.span.start);
            self.dynamic.push((it.span.start, s, false, used));
        }
        walk::walk_import_expression(self, it);
    }
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let Some(init) = &it.init {
            match (&it.id, init.without_parentheses()) {
                // const { f } = await import('x')
                (BindingPattern::ObjectPattern(p), e) => {
                    if let (Some(at), Some(keys)) = (import_at(e), pattern_keys(p)) {
                        self.used.insert(at, keys);
                    }
                }
                // const [{ f }, { g }] = await Promise.all([import('x'), import('y')])
                (BindingPattern::ArrayPattern(p), Expression::AwaitExpression(a)) => {
                    if let Expression::CallExpression(c) = a.argument.without_parentheses()
                        && c.callee.is_specific_member_access("Promise", "all")
                    {
                        if let Some(Expression::ArrayExpression(arr)) = c.arguments.first().and_then(|x| x.as_expression())
                            && !arr.elements.iter().any(|x| matches!(x, ArrayExpressionElement::SpreadElement(_)))
                            && p.rest.is_none()
                        {
                            for (el, x) in p.elements.iter().zip(arr.elements.iter()) {
                                let (Some(ArrayPatternElement::ObjectPattern(op)), Some(e)) = (Some(el), x.as_expression()) else {
                                    continue;
                                };
                                if let (Some(at), Some(keys)) = (import_at(e), pattern_keys(op)) {
                                    self.used.insert(at, keys);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        walk::walk_variable_declarator(self, it);
    }
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        // import('x').then(({ f }) => ...)
        if let Expression::StaticMemberExpression(m) = it.callee.without_parentheses() {
            if m.property.name == "then" {
                if let (Some(at), Some(used)) = (import_at(&m.object), it.arguments.first().and_then(callback_uses)) {
                    self.used.insert(at, used);
                }
            }
        }
        // lazy(() => import('./Screen'))
        let lazy = match it.callee.without_parentheses() {
            Expression::Identifier(id) => id.name == "lazy",
            Expression::StaticMemberExpression(m) => m.property.name == "lazy",
            _ => false,
        };
        if lazy {
            if let Some(Expression::ArrowFunctionExpression(a)) = it.arguments.first().and_then(|x| x.as_expression()) {
                if let Some(e) = a.get_expression() {
                    if let Some(at) = import_at(e) {
                        self.used.entry(at).or_insert_with(|| vec!["default".into()]);
                    }
                }
            }
        }
        if let Expression::StaticMemberExpression(m) = it.callee.without_parentheses()
            && matches!(&m.object, Expression::Identifier(o) if o.name == "vi" || o.name == "jest")
            && (m.property.name == "mock" || m.property.name == "doMock")
            && let Some(spec) = it.arguments.first().and_then(|a| a.as_expression()).and_then(static_string)
        {
            self.mocks.push((spec, mock_names(it.arguments.get(1))));
        }
        if let Expression::Identifier(id) = &it.callee {
            // A bare call; `graph` adds those of a router (`router.push('/')`) from its moves.
            if matches!(id.name.as_str(), "navigate" | "redirect" | "permanentRedirect" | "push" | "replace") {
                self.home(it.span.start, it.arguments.first().and_then(|a| a.as_expression()).and_then(static_string));
            }
            if id.name == "require" {
                if let Some(s) = it
                    .arguments
                    .first()
                    .and_then(|a| a.as_expression())
                    .and_then(static_string)
                {
                    self.dynamic.push((it.span.start, s, false, None));
                }
            }
        }
        walk::walk_call_expression(self, it);
    }
    fn visit_ts_import_type(&mut self, it: &TSImportType<'a>) {
        let used = it.qualifier.as_ref().map(|q| vec![first_name(q)]);
        self.dynamic.push((it.span.start, js(it.source.value), true, used));
        walk::walk_ts_import_type(self, it);
    }
}

/// A string that looks like an in-app path, normalised (`?query` and `#hash` dropped), or None.
pub fn link_of(s: &str) -> Option<String> {
    if !s.starts_with('/') || s.len() > 120 || s.starts_with("//") {
        return None;
    }
    let p = s.split(['?', '#']).next().unwrap_or("");
    if p == "/"
        || !p
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-[]().,*/+".contains(c))
    {
        return None;
    }
    const FILES: [&str; 9] = [
        ".png", ".jpg", ".jpeg", ".svg", ".json", ".js", ".css", ".html", ".ts",
    ];
    if FILES.iter().any(|e| p.ends_with(e)) {
        return None;
    }
    Some(p.to_string())
}

/// The app path an href goes to: `link_of`, and `/` for the home screen. For a string known to be an href: most other
/// `"/"` strings are separators.
pub fn href_of(s: &str) -> Option<String> {
    if s.split(['?', '#']).next() == Some("/") { Some("/".to_string()) } else { link_of(s) }
}

/// `hub`: the file is shared state, so also note what each function always uses (`Decl::whole`, `Call::whole`).
pub fn parse(path: &Path, text: &str, hub: bool) -> Module {
    let alloc = Allocator::default();
    let st = SourceType::from_path(path).unwrap_or_default();
    let ret = Parser::new(&alloc, text, st).parse();
    let mut line_starts = vec![0u32];
    line_starts.extend(
        text.bytes()
            .enumerate()
            .filter(|(_, b)| *b == b'\n')
            .map(|(i, _)| i as u32 + 1),
    );
    let mut b = Builder {
        m: Module::default(),
        regions: Vec::new(),
        line_starts: &line_starts,
    };
    if ret.fatal_error {
        b.m.parse_error = Some(
            ret.diagnostics
                .errors()
                .next()
                .map_or("parse failed".into(), |e| e.to_string()),
        );
        return b.m;
    }
    if let Some(e) = ret.diagnostics.errors().next() {
        b.m.parse_error = Some(e.to_string());
    }
    let program = &ret.program;
    for st in &program.body {
        b.statement(st);
    }
    // `export { x }` and `export default x` can name an import binding: that is a re-export.
    let exported = std::mem::take(&mut b.m.exported);
    for (e, local) in exported {
        if !b.m.has(&local) {
            if let Some(bd) = b.m.bindings.get(&local) {
                let lines = b.m.export_lines.get(&e).copied().unwrap_or((1, 1));
                let r = ReExport {
                    spec: bd.spec.clone(),
                    exported: e,
                    imported: bd.imported.clone(),
                    type_only: bd.type_only,
                    lines,
                };
                b.m.reexports.push(r);
                continue;
            }
        }
        b.m.exported.push((e, local));
    }
    b.regions.sort_by_key(|r| r.0);

    // References to top-level bindings, attributed to the declaration whose span holds them.
    let sem = SemanticBuilder::new()
        .with_build_nodes(true)
        .build(program)
        .semantic;
    let scoping = sem.scoping();
    let nodes = sem.nodes();
    let mut jsx: Vec<u32> = nodes
        .iter()
        .filter(|n| matches!(n.kind(), AstKind::JSXElement(_) | AstKind::JSXFragment(_)))
        .map(|n| n.span().start)
        .collect();
    jsx.sort_unstable();
    let mut dfr = Deferral { nodes, scoping, jsx: &jsx, memo: HashMap::default(), maybe_memo: HashMap::default() };
    let aliases = platform_aliases(nodes, scoping.symbol_names());
    let mut refs: Vec<Vec<(&str, bool, When, Option<&'static str>, bool)>> = vec![Vec::new(); b.m.decls.len()];
    for sym in scoping.iter_bindings_in(scoping.root_scope_id()) {
        let name = scoping.symbol_name(sym);
        for &rid in scoping.get_resolved_reference_ids(sym) {
            let reference = scoping.get_reference(rid);
            let pos = nodes.get_node(reference.node_id()).span().start;
            let later = dfr.when_ref(reference.node_id());
            let module_call = module_call(nodes, reference.node_id());
            let plat = guard_of(nodes, reference.node_id(), &aliases);
            let whole = hub && reference.is_value() && Whole { dfr: &dfr }.reference(reference.node_id());
            let mut sites = Vec::new();
            if later == When::Maybe {
                dfr.maybe_sites(reference.node_id(), &mut sites, &mut Vec::new());
                if sites.is_empty() {
                    sites.push(None);
                }
            }
            for d in b.owners(pos).to_vec() {
                refs[d].push((name, !reference.is_value(), later, plat, module_call));
                if whole {
                    b.m.decls[d].whole.push(name.to_string());
                }
                b.m.decls[d].sites.extend(sites.iter().map(|s| (name.to_string(), s.clone())));
            }
        }
    }
    for n in nodes.iter() {
        let Some((name, f)) = dfr.component(n.id()) else { continue };
        let Some(&d) = b.m.decl_index.get(&name) else { continue };
        let (deferred, drawn) = dfr.component_props(f);
        b.m.decls[d].deferred_props = deferred;
        b.m.decls[d].drawn_props = drawn;
    }
    let mut lits = Literals::default();
    lits.visit_program(program);
    let regions = std::mem::take(&mut b.regions);
    let owners = |pos: u32| -> Vec<usize> {
        let i = regions.partition_point(|r| r.0 <= pos);
        if i == 0 || pos >= regions[i - 1].1 {
            Vec::new()
        } else {
            regions[i - 1].2.clone()
        }
    };
    for (pos, l) in lits.links {
        for d in owners(pos) {
            b.m.decls[d].links.push(l.clone());
        }
    }
    b.m.mocks = std::mem::take(&mut lits.mocks);
    let titles = Rc::new(crate::surfaces::titles::Titles::new(nodes, scoping));
    let mut scan = crate::surfaces::scan::Scan::new(titles.clone());
    scan.visit_program(program);
    for (pos, callee, title) in scan.calls {
        for d in owners(pos) {
            b.m.decls[d].calls.push((callee.clone(), title.clone()));
        }
    }
    for (pos, name, depth, title) in scan.elements {
        for d in owners(pos) {
            b.m.decls[d].elements.push((name.clone(), depth, title.clone()));
        }
    }
    let mut trig = crate::surfaces::triggers::Triggers::new(titles);
    trig.visit_program(program);
    for (pos, m) in trig.moves() {
        // Only an import can name a function of another file.
        if let crate::surfaces::triggers::Target::Made(name, _) = &m.to
            && !imported(&b.m, name)
        {
            continue;
        }
        let line = b.line(pos);
        for d in owners(pos) {
            b.m.decls[d].moves.push((line, m.clone()));
        }
    }
    for d in &mut b.m.decls {
        d.returns = trig.paths(&d.name);
        d.field_paths = trig.field_paths(&d.name);
        d.navigates = trig.navigates(&d.name);
        d.does = trig.does(&d.name);
    }
    for d in 0..b.m.decls.len() {
        let mut does = std::mem::take(&mut b.m.decls[d].does);
        does.retain(|(_, to)| !matches!(to, crate::surfaces::triggers::Target::Made(name, _) if !imported(&b.m, name)));
        b.m.decls[d].does = does;
    }
    for (pos, s) in trig.far_shown() {
        for d in owners(pos) {
            if !s.of.is_empty() || crate::surfaces::far::is_hook(&b.m.decls[d].name) {
                b.m.decls[d].shown.push(s.clone());
            }
        }
    }
    for (name, inner) in crate::surfaces::wrappers::wrappers(program) {
        if let Some(&d) = b.m.decl_index.get(&name) {
            b.m.decls[d].wraps = Some(inner);
        }
    }
    for (pos, name, keys) in scan.objects {
        for d in owners(pos) {
            b.m.decls[d].objects.push((name.clone(), keys.clone()));
        }
    }
    let mut sys = crate::system::calls::Calls::new(crate::values::Lower { nodes, scoping });
    sys.visit_program(program);
    // Where a call or a string that every call of its function meets starts.
    let mut whole: HashSet<u32> = HashSet::default();
    if hub && !sys.calls.is_empty() {
        whole.extend(
            nodes
                .iter()
                .filter(|n| matches!(n.kind(), AstKind::CallExpression(_) | AstKind::StringLiteral(_) | AstKind::TemplateLiteral(_)))
                .filter(|n| Whole { dfr: &dfr }.runs(n.id()))
                .map(|n| n.span().start),
        );
    }
    for (pos, mut c) in sys.calls {
        c.line = b.line(pos);
        c.whole = whole.contains(&pos);
        for d in owners(pos) {
            b.m.decls[d].boundary.push(c.clone());
        }
    }
    for (pos, s) in sys.strings {
        for d in owners(pos) {
            if !b.m.decls[d].boundary.is_empty() {
                b.m.decls[d].strings.push(s.clone());
            }
        }
    }
    for (pos, s, t, used) in lits.dynamic {
        for d in owners(pos) {
            b.m.decls[d].dynamic.push((s.clone(), t, used.clone()));
        }
    }
    // One entry per name: type only when every reference to it is in a type position, as late as the earliest
    // reference, and on every platform one of them runs on.
    let platforms = |p: Option<&str>| p.map_or(ALL, mask_of_name);
    for (d, mut r) in refs.into_iter().enumerate() {
        r.sort_unstable();
        r.dedup_by(|later, first| {
            later.0 == first.0 && {
                first.1 &= later.1;
                first.2 = first.2.max(later.2);
                first.4 &= later.4;
                first.3 = platform_name(platforms(first.3) | platforms(later.3));
                true
            }
        });
        b.m.decls[d].refs = r.into_iter().map(|(n, t, l, p, m)| (n.to_string(), t, l, p, m)).collect();
    }
    for d in &mut b.m.decls {
        d.links.sort();
        d.links.dedup();
        d.dynamic.sort();
        d.dynamic.dedup();
        d.sites.sort();
        d.sites.dedup();
        d.calls.sort();
        d.calls.dedup();
        d.moves.sort();
        d.moves.dedup();
    }
    b.m
}

/// Whether a name, or the object it is a field of, is imported.
fn imported(m: &Module, name: &str) -> bool {
    m.bindings.contains_key(name.split('.').next().unwrap_or(name))
}

/// `onPress`, `onChange`, ...: a prop or key that names an event handler.
pub(crate) fn is_handler_name(n: &str) -> bool {
    n.strip_prefix("on").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// Calls whose function argument runs later, not while the component draws.
pub(crate) const LATER_CALLS: [&str; 9] = [
    "useEffect",
    "useLayoutEffect",
    "useInsertionEffect",
    "useFocusEffect",
    "setTimeout",
    "setInterval",
    "requestAnimationFrame",
    "queueMicrotask",
    "addEventListener",
];

/// Whether a reference sits in a top-level expression statement (`startSync();` in the Program body, in no function).
/// A reference that is the callee of a call standing alone at the top level (`startSyncTriggers();`): it runs once at
/// load and draws nothing. An argument (`registerRootComponent(App)`, `render(<App />)`) still draws.
fn module_call(nodes: &AstNodes, r: NodeId) -> bool {
    let call = nodes.parent_id(r);
    matches!(nodes.kind(call), AstKind::CallExpression(c) if c.callee.span() == nodes.get_node(r).span())
        && matches!(nodes.parent_kind(call), AstKind::ExpressionStatement(_))
        && matches!(nodes.parent_kind(nodes.parent_id(call)), AstKind::Program(_))
}

pub struct Deferral<'a, 'b> {
    pub nodes: &'b AstNodes<'a>,
    pub scoping: &'b Scoping,
    jsx: &'b [u32],
    memo: HashMap<NodeId, bool>,
    maybe_memo: HashMap<NodeId, bool>,
}

impl Deferral<'_, '_> {
    /// When a reference runs: `Later` on proof (see `deferred_ref`), `Maybe` inside a local function that escapes (see
    /// `maybe_fn`), else `Render`.
    fn when_ref(&mut self, r: NodeId) -> When {
        if self.deferred_ref(r) {
            return When::Later;
        }
        let nodes = self.nodes;
        let mut maybe = false;
        for a in nodes.ancestor_ids(r) {
            if matches!(nodes.kind(a), AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)) && self.maybe_fn(a) {
                maybe = true;
            }
        }
        if maybe { When::Maybe } else { When::Render }
    }

    /// Whether a reference runs only later: one of its enclosing functions is deferred, or it is itself a handler or
    /// effect callback (`onPress={save}`).
    fn deferred_ref(&mut self, r: NodeId) -> bool {
        let nodes = self.nodes;
        if self.handler_position(r, nodes.get_node(r).span()) {
            return true;
        }
        for a in nodes.ancestor_ids(r) {
            if matches!(nodes.kind(a), AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)) && self.deferred_fn(a) {
                return true;
            }
        }
        false
    }

    fn deferred_fn(&mut self, f: NodeId) -> bool {
        if let Some(&v) = self.memo.get(&f) {
            return v;
        }
        self.memo.insert(f, false); // in progress: a cycle is not proof
        let v = self.compute(f);
        self.memo.insert(f, v);
        v
    }

    /// The symbol of a local function: a function declaration, or a variable that holds the function (alone or in
    /// `useCallback`). None for a top-level declaration, which is a graph node of its own.
    pub fn local_symbol(&self, f: NodeId) -> Option<SymbolId> {
        let nodes = self.nodes;
        let span = nodes.get_node(f).span();
        let mut p = nodes.parent_id(f);
        while matches!(nodes.kind(p), AstKind::ParenthesizedExpression(_)) {
            p = nodes.parent_id(p);
        }
        let sym = match nodes.kind(f) {
            AstKind::Function(func) if func.is_declaration() => func.id.as_ref().map(|id| id.symbol_id()),
            _ => {
                let mut c = p;
                if let AstKind::CallExpression(call) = nodes.kind(c)
                    && call.callee_name() == Some("useCallback")
                    && call.arguments.first().is_some_and(|a| a.span() == span)
                {
                    c = nodes.parent_id(c);
                    while matches!(nodes.kind(c), AstKind::ParenthesizedExpression(_)) {
                        c = nodes.parent_id(c);
                    }
                }
                match nodes.kind(c) {
                    AstKind::VariableDeclarator(d) if d.init.as_ref().is_some_and(|e| e.span().contains_inclusive(span)) => {
                        d.id.get_binding_identifier().map(|id| id.symbol_id())
                    }
                    _ => None,
                }
            }
        }?;
        (self.scoping.symbol_scope_id(sym) != self.scoping.root_scope_id()).then_some(sym)
    }

    /// Only on positive proof: the function holds no JSX, and it is an `on*` JSX prop or object key, the callback of
    /// an effect hook, a timer or `addEventListener` (`useFocusEffect(useCallback(fn))` too), or a local function
    /// whose every reference is such a place. Anything else counts as drawing.
    fn compute(&mut self, f: NodeId) -> bool {
        let nodes = self.nodes;
        let span = nodes.get_node(f).span();
        let i = self.jsx.partition_point(|&p| p <= span.start);
        if self.jsx.get(i).is_some_and(|&p| p < span.end) {
            return false;
        }
        let mut p = nodes.parent_id(f);
        while matches!(nodes.kind(p), AstKind::ParenthesizedExpression(_)) {
            p = nodes.parent_id(p);
        }
        if self.handler_position(f, span) {
            return true;
        }
        if let AstKind::CallExpression(c) = nodes.kind(p)
            && !c.callee.span().contains_inclusive(span)
            && c.callee_name() == Some("useCallback")
            && matches!(nodes.parent_kind(p), AstKind::CallExpression(o) if o.callee_name() == Some("useFocusEffect"))
        {
            return true;
        }
        // A local binding: every reference to it must be in a deferred place.
        let Some(sym) = self.local_symbol(f) else { return false };
        let refs = self.scoping.get_resolved_reference_ids(sym);
        !refs.is_empty() && refs.iter().all(|&rid| self.deferred_ref(self.scoping.get_reference(rid).node_id()))
    }

    /// The top-level component this node is: its name and function (a function declaration, or a function held by a
    /// top-level variable, alone or in `memo` / `forwardRef`). Names start with a capital.
    fn component(&self, n: NodeId) -> Option<(String, NodeId)> {
        let nodes = self.nodes;
        let root = self.scoping.root_scope_id();
        let name = match nodes.kind(n) {
            AstKind::Function(func) if func.is_declaration() => {
                let id = func.id.as_ref()?;
                (self.scoping.symbol_scope_id(id.symbol_id()) == root).then(|| id.name.to_string())?
            }
            AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) => {
                let mut p = nodes.parent_id(n);
                while matches!(nodes.kind(p), AstKind::ParenthesizedExpression(_)) {
                    p = nodes.parent_id(p);
                }
                if let AstKind::CallExpression(c) = nodes.kind(p)
                    && matches!(c.callee_name(), Some("memo" | "forwardRef"))
                {
                    p = nodes.parent_id(p);
                }
                let AstKind::VariableDeclarator(d) = nodes.kind(p) else { return None };
                let id = d.id.get_binding_identifier()?;
                (self.scoping.symbol_scope_id(id.symbol_id()) == root).then(|| id.name.to_string())?
            }
            _ => return None,
        };
        name.starts_with(|c: char| c.is_ascii_uppercase()).then_some((name, n))
    }

    /// The props a component takes, by how it uses them: (every use is deferred, some use calls it while drawing). Only
    /// a first parameter that is `{ a, b: c }` or `props` used as `props.a`; a prop that is passed on, or any
    /// other shape, is in neither list.
    fn component_props(&mut self, f: NodeId) -> (Vec<String>, Vec<String>) {
        let nodes = self.nodes;
        let params = match nodes.kind(f) {
            AstKind::Function(func) => &func.params,
            AstKind::ArrowFunctionExpression(a) => &a.params,
            _ => return Default::default(),
        };
        let Some(first) = params.items.first() else { return Default::default() };
        let mut uses: Vec<(String, Vec<NodeId>)> = Vec::new();
        match &first.pattern {
            BindingPattern::ObjectPattern(p) => {
                for bp in &p.properties {
                    let Some(key) = bp.key.static_name().and_then(|n| n.as_str().map(String::from)) else { continue };
                    let id = match &bp.value {
                        BindingPattern::BindingIdentifier(id) => id,
                        BindingPattern::AssignmentPattern(a) => match &a.left {
                            BindingPattern::BindingIdentifier(id) => id,
                            _ => continue,
                        },
                        _ => continue,
                    };
                    let refs = self.scoping.get_resolved_reference_ids(id.symbol_id());
                    uses.push((key, refs.iter().map(|&r| self.scoping.get_reference(r).node_id()).collect()));
                }
            }
            BindingPattern::BindingIdentifier(id) => {
                for &r in self.scoping.get_resolved_reference_ids(id.symbol_id()) {
                    let r = self.scoping.get_reference(r).node_id();
                    let m = nodes.parent_id(r);
                    match nodes.kind(m) {
                        AstKind::StaticMemberExpression(e) if e.object.span() == nodes.get_node(r).span() => {
                            let k = e.property.name.to_string();
                            match uses.iter_mut().find(|u| u.0 == k) {
                                Some(u) => u.1.push(m),
                                None => uses.push((k, vec![m])),
                            }
                        }
                        _ => return Default::default(), // `{...props}`, `props[k]`: any prop may go anywhere
                    }
                }
            }
            _ => {}
        }
        let (mut deferred, mut drawn) = (Vec::new(), Vec::new());
        for (name, refs) in uses {
            if !refs.is_empty() && refs.iter().all(|&r| self.deferred_ref(r)) {
                deferred.push(name);
            } else if refs.iter().any(|&r| {
                let call = nodes.parent_id(r);
                matches!(nodes.kind(call), AstKind::CallExpression(c) if c.callee.span() == nodes.get_node(r).span())
                    && self.when_ref(r) == When::Render
            }) {
                drawn.push(name);
            }
        }
        (deferred, drawn)
    }

    /// Where the local functions around a `Maybe` reference escape: `Some((Child, prop))` for `<Child prop={fn} />`,
    /// else None.
    fn maybe_sites(&mut self, r: NodeId, out: &mut Vec<Option<(String, String)>>, seen: &mut Vec<NodeId>) {
        let nodes = self.nodes;
        let fns: Vec<NodeId> = nodes
            .ancestor_ids(r)
            .filter(|&a| matches!(nodes.kind(a), AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)))
            .collect();
        for f in fns {
            if seen.contains(&f) || !self.maybe_fn(f) {
                continue;
            }
            seen.push(f);
            let Some(sym) = self.local_symbol(f) else { continue };
            let span = nodes.get_node(f).span();
            for &rid in self.scoping.get_resolved_reference_ids(sym) {
                let q = self.scoping.get_reference(rid).node_id();
                if span.contains_inclusive(nodes.get_node(q).span()) {
                    continue;
                }
                match self.when_ref(q) {
                    When::Later => {}
                    When::Maybe => self.maybe_sites(q, out, seen),
                    When::Render => out.push(self.prop_site(q)),
                }
            }
        }
    }

    /// `Some((Child, prop))` when the value is the whole value of a plain prop on a `<Child>` element.
    fn prop_site(&self, r: NodeId) -> Option<(String, String)> {
        let nodes = self.nodes;
        let (p, _) = self.value_of(r, nodes.get_node(r).span());
        if !matches!(nodes.kind(p), AstKind::JSXExpressionContainer(_)) {
            return None;
        }
        let AstKind::JSXAttribute(a) = nodes.parent_kind(p) else { return None };
        let JSXAttributeName::Identifier(prop) = &a.name else { return None };
        let AstKind::JSXOpeningElement(e) = nodes.parent_kind(nodes.parent_id(p)) else { return None };
        let JSXElementName::IdentifierReference(el) = &e.name else { return None };
        // A name that is not a top-level binding (a local component, a parameter) is not what graph.rs would look up.
        let top = self.scoping.get_reference(el.reference_id()).symbol_id().is_some_and(|s| self.scoping.symbol_scope_id(s) == self.scoping.root_scope_id());
        (top && el.name.starts_with(|c: char| c.is_ascii_uppercase())).then(|| (el.name.to_string(), prop.name.to_string()))
    }

    fn maybe_fn(&mut self, f: NodeId) -> bool {
        if let Some(&v) = self.maybe_memo.get(&f) {
            return v;
        }
        self.maybe_memo.insert(f, false);
        let v = self.compute_maybe(f);
        self.maybe_memo.insert(f, v);
        v
    }

    /// A local function (no JSX in it) that escapes where waterline cannot prove when it runs: some reference to it is
    /// returned from a hook (`return { save }`) or is the value of a plain prop on a component
    /// (`startTimer={startTimer}`) or sits in another such function, and every other reference is deferred.
    fn compute_maybe(&mut self, f: NodeId) -> bool {
        let span = self.nodes.get_node(f).span();
        let i = self.jsx.partition_point(|&p| p <= span.start);
        if self.jsx.get(i).is_some_and(|&p| p < span.end) {
            return false;
        }
        let Some(sym) = self.local_symbol(f) else { return false };
        let mut unproven = false;
        for &rid in self.scoping.get_resolved_reference_ids(sym) {
            let r = self.scoping.get_reference(rid).node_id();
            if span.contains_inclusive(self.nodes.get_node(r).span()) {
                continue; // a call from inside itself says nothing about when it runs
            }
            match self.when_ref(r) {
                When::Later => {}
                When::Maybe => unproven = true,
                When::Render if self.escapes(r) => unproven = true,
                When::Render => return false,
            }
        }
        unproven
    }

    /// The node and span that stand for the value of `n` after looking through parentheses, `a ? n : b`, `a && n`,
    /// `a || n` and `a ?? n`.
    pub fn value_of(&self, n: NodeId, mut span: Span) -> (NodeId, Span) {
        let nodes = self.nodes;
        let mut p = nodes.parent_id(n);
        loop {
            let up = match nodes.kind(p) {
                AstKind::ParenthesizedExpression(_) => true,
                AstKind::ConditionalExpression(c) => c.test.span() != span,
                AstKind::LogicalExpression(l) => l.operator != LogicalOperator::And || l.right.span() == span,
                _ => false,
            };
            if !up {
                return (p, span);
            }
            span = nodes.get_node(p).span();
            p = nodes.parent_id(p);
        }
    }

    /// Whether a reference leaves its function: a property value or a value in the `return` of a hook (a function
    /// named `use...`), or the value of a plain (not `on*`) prop on a component.
    fn escapes(&self, r: NodeId) -> bool {
        let nodes = self.nodes;
        let (mut p, span) = self.value_of(r, nodes.get_node(r).span());
        if let AstKind::ObjectProperty(op) = nodes.kind(p)
            && op.value.span() == span
        {
            let o = nodes.parent_id(p);
            p = self.value_of(o, nodes.get_node(o).span()).0;
        }
        match nodes.kind(p) {
            AstKind::ReturnStatement(_) => nodes
                .ancestor_ids(p)
                .find(|&a| matches!(nodes.kind(a), AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)))
                .and_then(|f| self.fn_name(f))
                .is_some_and(|n| n.starts_with("use")),
            AstKind::JSXExpressionContainer(_) => match (nodes.parent_kind(p), nodes.parent_kind(nodes.parent_id(p))) {
                (AstKind::JSXAttribute(a), AstKind::JSXOpeningElement(e)) => {
                    matches!(&a.name, JSXAttributeName::Identifier(id) if !is_handler_name(&id.name))
                        && matches!(e.name, JSXElementName::IdentifierReference(_) | JSXElementName::MemberExpression(_))
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// The name of a function: its own, or the variable it is assigned to.
    fn fn_name(&self, f: NodeId) -> Option<&str> {
        let nodes = self.nodes;
        if let AstKind::Function(func) = nodes.kind(f)
            && let Some(id) = &func.id
        {
            return Some(id.name.as_str());
        }
        let mut p = nodes.parent_id(f);
        while matches!(nodes.kind(p), AstKind::ParenthesizedExpression(_)) {
            p = nodes.parent_id(p);
        }
        match nodes.kind(p) {
            AstKind::VariableDeclarator(d) => d.id.get_binding_identifier().map(|id| id.name.as_str()),
            _ => None,
        }
    }

    /// Whether the node (a function or an identifier, with this span) is an `on*` JSX prop value, an `on*` object
    /// value, or an argument of a later call, also through `a ? n : b`, `a && n`, `a || n` and `a ?? n`.
    fn handler_position(&self, n: NodeId, span: Span) -> bool {
        let nodes = self.nodes;
        let (p, span) = self.value_of(n, span);
        match nodes.kind(p) {
            AstKind::JSXExpressionContainer(_) => match nodes.parent_kind(p) {
                AstKind::JSXAttribute(a) => matches!(&a.name, JSXAttributeName::Identifier(id) if is_handler_name(&id.name)),
                _ => false,
            },
            AstKind::ObjectProperty(op) => {
                op.value.span() == span && op.key.static_name().and_then(|k| k.as_str().map(String::from)).is_some_and(|k| is_handler_name(&k))
            }
            AstKind::CallExpression(c) if !c.callee.span().contains_inclusive(span) => {
                matches!(c.callee_name(), Some(n) if LATER_CALLS.contains(&n))
                    // Gesture chains: `Gesture.Pan().onEnd((e) => ...)`.
                    || matches!(c.callee.without_parentheses(), Expression::StaticMemberExpression(m) if is_handler_name(&m.property.name))
            }
            _ => false,
        }
    }
}

/// The platforms on which a test can hold, and on which it can fail (masks as in `waterline_core::mask_of_name`).
/// `ALL` for both says nothing about the platform.
#[derive(Clone, Copy)]
struct PlatformTest {
    holds: u8,
    fails: u8,
}

/// `Platform.OS === 'web'` and the like, joined by `!`, `&&` and `||`. A part that is no platform test (`wide`) can go
/// either way anywhere, so `Platform.OS !== 'web' && wide` holds on native only, but can fail on every platform.
fn platform_test(e: &Expression, aliases: &HashMap<String, PlatformTest>) -> PlatformTest {
    let unknown = PlatformTest { holds: ALL, fails: ALL };
    match e.without_parentheses() {
        Expression::BinaryExpression(b) => {
            let eq = match b.operator {
                BinaryOperator::StrictEquality | BinaryOperator::Equality => true,
                BinaryOperator::StrictInequality | BinaryOperator::Inequality => false,
                _ => return unknown,
            };
            let is_os = |x: &Expression| {
                x.without_parentheses().is_specific_member_access("Platform", "OS")
            };
            let lit = |x: &Expression| match x.without_parentheses() {
                Expression::StringLiteral(s) => ["web", "ios", "android"].into_iter().find(|p| *p == js(s.value)),
                _ => None,
            };
            let p = if is_os(&b.left) { lit(&b.right) } else if is_os(&b.right) { lit(&b.left) } else { None };
            let Some(on) = p.map(mask_of_name) else { return unknown };
            if eq { PlatformTest { holds: on, fails: ALL & !on } } else { PlatformTest { holds: ALL & !on, fails: on } }
        }
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => {
            let t = platform_test(&u.argument, aliases);
            PlatformTest { holds: t.fails, fails: t.holds }
        }
        Expression::LogicalExpression(l) if l.operator != LogicalOperator::Coalesce => {
            let (a, b) = (platform_test(&l.left, aliases), platform_test(&l.right, aliases));
            if l.operator == LogicalOperator::And {
                PlatformTest { holds: a.holds & b.holds, fails: a.fails | b.fails }
            } else {
                PlatformTest { holds: a.holds | b.holds, fails: a.fails & b.fails }
            }
        }
        Expression::Identifier(id) => aliases.get(id.name.as_str()).copied().unwrap_or(unknown),
        _ => unknown,
    }
}

/// Names bound to a platform test: `const WEB = Platform.OS === 'web'`. Only a `const` whose name no other binding in
/// the file has, so a parameter or local of the same name is never read as the test.
fn platform_aliases<'n>(nodes: &AstNodes, names: impl Iterator<Item = &'n str>) -> HashMap<String, PlatformTest> {
    let mut count: HashMap<&str, usize> = HashMap::default();
    for n in names {
        *count.entry(n).or_default() += 1;
    }
    let mut out = HashMap::default();
    for n in nodes.iter() {
        if let AstKind::VariableDeclarator(d) = n.kind()
            && matches!(nodes.parent_kind(n.id()), AstKind::VariableDeclaration(v) if v.kind == VariableDeclarationKind::Const)
            && let (BindingPattern::BindingIdentifier(id), Some(init)) = (&d.id, &d.init)
            && count.get(id.name.as_str()) == Some(&1)
        {
            let t = platform_test(init, &HashMap::default());
            if t.holds & t.fails != ALL {
                out.insert(id.name.to_string(), t);
            }
        }
    }
    out
}

/// The name of a set of platforms. None when it is all of them, or a set with no name (`web` and `ios`).
fn platform_name(mask: u8) -> Option<&'static str> {
    PLATFORMS.into_iter().find(|p| mask_of_name(p) == mask)
}

/// The platform the checks around a reference leave it: every `if`, `? :`, `&&` or `||` on `Platform.OS`, and every
/// `Platform.select({ web: ... })` key. A check that contradicts the ones inside it is ignored.
fn guard_of(nodes: &AstNodes, at: NodeId, aliases: &HashMap<String, PlatformTest>) -> Option<&'static str> {
    let mut mask = ALL;
    let mut prev = nodes.get_node(at).span();
    for a in nodes.ancestor_ids(at) {
        let on = match nodes.kind(a) {
            AstKind::IfStatement(s) if s.consequent.span() == prev => platform_test(&s.test, aliases).holds,
            AstKind::IfStatement(s) if s.alternate.as_ref().is_some_and(|x| x.span() == prev) => {
                platform_test(&s.test, aliases).fails
            }
            AstKind::ConditionalExpression(c) if c.consequent.span() == prev => platform_test(&c.test, aliases).holds,
            AstKind::ConditionalExpression(c) if c.alternate.span() == prev => platform_test(&c.test, aliases).fails,
            AstKind::LogicalExpression(l) if l.right.span() == prev => match l.operator {
                LogicalOperator::And => platform_test(&l.left, aliases).holds,
                LogicalOperator::Or => platform_test(&l.left, aliases).fails,
                LogicalOperator::Coalesce => ALL,
            },
            AstKind::ObjectProperty(p) if p.value.span() == prev => {
                let in_select = matches!(nodes.parent_kind(nodes.parent_id(a)), AstKind::CallExpression(c)
                    if c.callee.without_parentheses().is_specific_member_access("Platform", "select"));
                let key = p.key.static_name().and_then(|k| k.as_str().map(String::from));
                match key.as_deref() {
                    Some(k) if in_select => mask_of_name(k),
                    _ => ALL,
                }
            }
            _ => ALL,
        };
        if mask & on != 0 {
            mask &= on;
        }
        prev = nodes.get_node(a).span();
    }
    platform_name(mask)
}
