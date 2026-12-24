//! What the source says about how a change can look: the window widths where its layout switches, its input fields,
//! the states it draws, and whether its text is translated. Read from the changed declarations, what they draw and
//! call, and the chain from the screen down to them; no other file is parsed again.

use std::collections::{BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use rayon::prelude::*;
use waterline_core::{INIT, LATER, PLATFORM_BITS, TYPE_ONLY, label_platforms};

use super::widths::{Ex, bound, given, returned};
use crate::parse::static_string;
use crate::report::Report;

/// Widths outside this range are not window breakpoints (an icon, a column, a canvas).
const WINDOW: std::ops::RangeInclusive<f64> = 240.0..=2560.0;
/// How far below the change the walk goes, and how many declarations it reads at most.
const DEPTH: u32 = 4;
const MOST: usize = 240;
/// How many declarations are read at most to learn what one wrapper field takes.
const WRAPPERS: usize = 16;
/// Tailwind's default screens.
const TAILWIND: [(&str, f64); 5] = [("sm", 640.0), ("md", 768.0), ("lg", 1024.0), ("xl", 1280.0), ("2xl", 1536.0)];

/// A window width where a layout switches: the narrowest width of the wider layout.
#[derive(Debug, Clone, PartialEq)]
pub struct Switch {
    pub at: u32,
    /// The test as written.
    pub test: String,
    pub file: String,
    pub line: u32,
    /// Steps from the change (0: in the changed declaration).
    pub distance: u32,
    /// The platforms its file runs on: none for all, else `web`, `native`, ...
    pub platform: Option<String>,
}

/// A text field.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// Its element (`TextInput`, `QtyField`).
    pub element: String,
    /// `kind`, `name` or a plain label, when the source has one.
    pub name: Option<String>,
    pub numeric: bool,
    pub max_length: Option<u32>,
    pub file: String,
    pub line: u32,
}

/// A state the change draws differently in, from a test beside its markup.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    /// `loading`, `error`, `empty`, `disabled` or `offline`.
    pub kind: &'static str,
    pub test: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Default)]
pub struct Facts {
    pub switches: Vec<Switch>,
    pub fields: Vec<Field>,
    pub states: Vec<State>,
    /// Roles a test compares with (`role === 'admin'`).
    pub roles: Vec<String>,
    /// Some text comes from a translation call.
    pub translated: bool,
}

/// A number in the source: written out, or a name to look up.
#[derive(Debug, Clone)]
enum Num {
    Is(f64),
    Name(String),
}

/// How a width is compared: the first width of the wider layout is the number itself, or the next one.
struct Compare {
    pos: u32,
    num: Num,
    next: bool,
    test: String,
    /// The number is about the window whatever holds the test (a media query, a Tailwind prefix).
    window: bool,
}

struct RawField {
    pos: u32,
    element: String,
    name: Option<String>,
    numeric: bool,
    max: Option<Num>,
}

/// A constant or a parameter, and what it holds.
pub(super) struct Binding {
    pub name: String,
    pub line: u32,
    pub holds: Ex,
    /// Outside every function.
    pub top: bool,
}

/// A test markup can hang on, as `states` writes it: without a leading `!`.
pub(super) struct Test {
    pub text: String,
    pub line: u32,
    pub holds: Ex,
}

#[derive(Default)]
pub(super) struct Raw {
    compares: Vec<Compare>,
    fields: Vec<RawField>,
    states: Vec<(u32, &'static str, String)>,
    roles: Vec<(u32, String)>,
    translated: Vec<u32>,
    /// Where the window's size is read, directly or through a hook named for it.
    windows: Vec<u32>,
    /// Numbers with a name: `const WIDE = 600`, `const screens = { md: 768 }` as `screens.md`.
    consts: HashMap<String, f64>,
    /// Local name to the imported one.
    pub(super) imports: HashMap<String, String>,
    pub(super) bindings: Vec<Binding>,
    pub(super) tests: Vec<Test>,
    /// Names given a new value after they are declared.
    pub(super) assigned: HashSet<String>,
    /// What each top-level function returns.
    pub(super) functions: HashMap<String, Ex>,
    line_starts: Vec<u32>,
}

impl Raw {
    fn line(&self, pos: u32) -> u32 {
        self.line_starts.partition_point(|&s| s <= pos) as u32
    }
}

/// `width`, `windowWidth`, `layout.width`, `size.w`: the last name of an expression that holds a width.
fn is_width(e: &Expression) -> bool {
    match e.without_parentheses() {
        Expression::Identifier(i) => names_width(&i.name),
        Expression::StaticMemberExpression(m) => names_width(&m.property.name),
        Expression::CallExpression(c) => c.callee_name().is_some_and(names_width),
        _ => false,
    }
}

fn names_width(n: &str) -> bool {
    n == "w" || n == "vw" || n.to_ascii_lowercase().contains("width")
}

/// `user`, `session.user`, `currentMember`: something with an account's role.
fn is_person(e: &Expression) -> bool {
    let name = match e.without_parentheses() {
        Expression::Identifier(i) => i.name.as_str(),
        Expression::StaticMemberExpression(m) => m.property.name.as_str(),
        _ => return false,
    };
    let n = name.to_ascii_lowercase();
    ["user", "session", "profile", "account", "member", "viewer", "auth"].iter().any(|k| n.contains(k)) || n == "me"
}

/// A hook or a global that gives the window's size.
fn reads_window(n: &str) -> bool {
    matches!(n, "useWindowDimensions" | "Dimensions" | "innerWidth" | "matchMedia" | "useMediaQuery" | "useWindowSize" | "useBreakpoint" | "useBreakpoints" | "clientWidth")
        || n.strip_prefix("use").is_some_and(|r| {
            let r = r.to_ascii_lowercase();
            // `useSizeClass` names the window by a class of its size.
            r.ends_with("class") || ["window", "breakpoint", "viewport", "screensize", "mediaquery"].iter().any(|k| r.contains(k))
        })
}

fn num_of(e: &Expression) -> Option<Num> {
    match e.without_parentheses() {
        Expression::NumericLiteral(n) => Some(Num::Is(n.value)),
        Expression::Identifier(i) => Some(Num::Name(i.name.to_string())),
        Expression::StaticMemberExpression(m) => match m.object.without_parentheses() {
            Expression::Identifier(o) => Some(Num::Name(format!("{}.{}", o.name, m.property.name))),
            _ => None,
        },
        _ => None,
    }
}

/// The widths of a media query's `min-width` and `max-width`: (width, the wider layout starts at the next one).
pub(super) fn media_widths(s: &str) -> Vec<(f64, bool)> {
    let mut out = Vec::new();
    for (key, next) in [("min-width", false), ("max-width", true)] {
        for (i, _) in s.match_indices(key) {
            let rest = s[i + key.len()..].trim_start().strip_prefix(':').map(str::trim_start);
            let Some(rest) = rest else { continue };
            let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
            let Ok(n) = rest[..end].parse::<f64>() else { continue };
            let px = match &rest[end..] {
                r if r.starts_with("px") => n,
                r if r.starts_with("em") || r.starts_with("rem") => n * 16.0,
                _ => continue,
            };
            out.push((px, next));
        }
    }
    out
}

/// The Tailwind widths of a class list: `md:grid-cols-2`, `max-lg:hidden`.
fn tailwind_widths(s: &str) -> Vec<(f64, String)> {
    s.split_ascii_whitespace()
        .filter_map(|c| {
            let (prefix, class) = c.split_once(':')?;
            let name = prefix.strip_prefix("max-").unwrap_or(prefix);
            let w = TAILWIND.iter().find(|t| t.0 == name)?.1;
            (!class.is_empty() && class.starts_with(|ch: char| ch.is_ascii_lowercase() || ch == '-' || ch == '[' || ch == '!')).then(|| (w, c.to_string()))
        })
        .collect()
}

/// The states a test can name, by the words in its names.
fn state_of(test: &str) -> Option<&'static str> {
    let mut words: Vec<String> = Vec::new();
    for part in test.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut cur = String::new();
        for ch in part.chars() {
            if ch.is_ascii_uppercase() && !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            cur.push(ch.to_ascii_lowercase());
        }
        words.push(cur);
    }
    let has = |l: &[&str]| words.iter().any(|w| l.contains(&w.as_str()));
    if has(&["loading", "pending", "fetching"]) {
        Some("loading")
    } else if has(&["error", "errors", "failed", "invalid"]) {
        Some("error")
    } else if has(&["offline"]) {
        Some("offline")
    } else if has(&["empty"]) || test.contains("length === 0") || test.contains("length == 0") || (test.starts_with('!') && test.ends_with(".length")) {
        Some("empty")
    } else if has(&["disabled"]) {
        Some("disabled")
    } else {
        None
    }
}

struct Reader<'t> {
    text: &'t str,
    /// How many functions the walk is in.
    deep: u32,
    raw: Raw,
}

impl Reader<'_> {
    fn src(&self, s: Span) -> String {
        let t: String = self.text[s.start as usize..s.end as usize].split_whitespace().collect::<Vec<_>>().join(" ");
        if t.chars().count() > 80 { format!("{}…", t.chars().take(79).collect::<String>()) } else { t }
    }

    fn string(&mut self, pos: u32, s: &str) {
        if s.contains("-width") {
            for (w, next) in media_widths(s) {
                let test = s.split_whitespace().collect::<Vec<_>>().join(" ");
                let test = if test.chars().count() > 80 { format!("{}…", test.chars().take(79).collect::<String>()) } else { test };
                self.raw.compares.push(Compare { pos, num: Num::Is(w), next, test, window: true });
            }
        } else if s.contains(':') {
            for (w, test) in tailwind_widths(s) {
                self.raw.compares.push(Compare { pos, num: Num::Is(w), next: false, test, window: true });
            }
        }
    }

    fn test(&mut self, e: &Expression) {
        let t = self.src(e.span());
        if let Some(k) = state_of(&t) {
            self.raw.states.push((e.span().start, k, t));
        }
    }

    fn branch(&mut self, e: &Expression) {
        let mut inner = e.without_parentheses();
        while let Expression::UnaryExpression(u) = inner
            && u.operator == UnaryOperator::LogicalNot
        {
            inner = u.argument.without_parentheses();
        }
        let (text, _) = crate::states::test_text(e, self.text);
        self.raw.tests.push(Test { text, line: self.raw.line(e.span().start), holds: Ex::of(inner) });
    }

    fn bind(&mut self, id: &BindingPattern, holds: Ex) {
        let (line, top) = (self.raw.line(id.span().start), self.deep == 0);
        self.raw.bindings.extend(bound(id, holds).into_iter().map(|(name, holds)| Binding { name, line, holds, top }));
    }

    fn function(&mut self, f: &Function) {
        if let (Some(id), Some(b)) = (&f.id, &f.body) {
            self.raw.functions.insert(id.name.to_string(), returned(&b.statements));
        }
    }

    fn constant(&mut self, d: &VariableDeclarator) {
        let Some(name) = d.id.get_identifier_name() else { return };
        if let Some(e @ (Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_))) = &d.init {
            self.raw.functions.insert(name.to_string(), given(e));
        }
        let mut init = d.init.as_ref().map(Expression::without_parentheses);
        while let Some(Expression::TSAsExpression(a)) = init {
            init = Some(a.expression.without_parentheses());
        }
        match init {
            Some(Expression::NumericLiteral(n)) => {
                self.raw.consts.insert(name.to_string(), n.value);
            }
            Some(Expression::ObjectExpression(o)) => {
                for p in &o.properties {
                    if let ObjectPropertyKind::ObjectProperty(p) = p
                        && let Expression::NumericLiteral(n) = p.value.without_parentheses()
                        && let Some(k) = p.key.static_name()
                    {
                        self.raw.consts.insert(format!("{name}.{}", k.as_str().unwrap_or_default()), n.value);
                    }
                }
            }
            _ => {}
        }
    }
}

/// True when markup hangs on the expression (`<A/>`, `null`, a nested choice of them).
fn draws(e: &Expression) -> bool {
    match e.without_parentheses() {
        Expression::JSXElement(_) | Expression::JSXFragment(_) => true,
        Expression::ConditionalExpression(c) => draws(&c.consequent) || draws(&c.alternate),
        Expression::LogicalExpression(l) => draws(&l.right),
        _ => false,
    }
}

fn returns_markup(s: &Statement) -> bool {
    match s {
        Statement::ReturnStatement(r) => r.argument.as_ref().is_some_and(draws),
        Statement::BlockStatement(b) => b.body.iter().any(returns_markup),
        _ => false,
    }
}

impl<'a> Visit<'a> for Reader<'_> {
    fn visit_function(&mut self, f: &Function<'a>, flags: oxc_semantic::ScopeFlags) {
        self.deep += 1;
        walk::walk_function(self, f, flags);
        self.deep -= 1;
    }

    fn visit_arrow_function_expression(&mut self, f: &ArrowFunctionExpression<'a>) {
        self.deep += 1;
        walk::walk_arrow_function_expression(self, f);
        self.deep -= 1;
    }

    fn visit_formal_parameter(&mut self, p: &FormalParameter<'a>) {
        self.bind(&p.pattern, Ex::Unknown);
        walk::walk_formal_parameter(self, p);
    }

    fn visit_variable_declaration(&mut self, v: &VariableDeclaration<'a>) {
        for d in &v.declarations {
            let holds = d.init.as_ref().filter(|_| v.kind == VariableDeclarationKind::Const).map_or(Ex::Unknown, Ex::of);
            self.bind(&d.id, holds);
        }
        walk::walk_variable_declaration(self, v);
    }

    fn visit_binary_expression(&mut self, b: &BinaryExpression<'a>) {
        let pos = b.span.start;
        let side = match b.operator {
            BinaryOperator::LessThan | BinaryOperator::GreaterEqualThan => Some(false),
            BinaryOperator::LessEqualThan | BinaryOperator::GreaterThan => Some(true),
            _ => None,
        };
        if let Some(next) = side {
            // `w < 600` and `w >= 600`: the wider layout starts at 600. `600 > w` reads the other way round.
            let named = |n: &Num| matches!(n, Num::Name(n) if names_width(n) || n.to_ascii_lowercase().contains("breakpoint"));
            let right = num_of(&b.right).filter(|n| is_width(&b.left) || named(n));
            let left = num_of(&b.left).filter(|n| is_width(&b.right) || named(n));
            let test = self.src(b.span);
            // Both sides can be names (`inner >= TABLET_WIDTH`): the one that turns out to be a number counts.
            if let Some(num) = right {
                self.raw.compares.push(Compare { pos, num, next, test: test.clone(), window: false });
            }
            if let Some(num) = left {
                self.raw.compares.push(Compare { pos, num, next: !next, test, window: false });
            }
        }
        if matches!(b.operator, BinaryOperator::StrictEquality | BinaryOperator::StrictInequality | BinaryOperator::Equality | BinaryOperator::Inequality) {
            for (a, s) in [(&b.left, &b.right), (&b.right, &b.left)] {
                // `user.role` or `userRole`; a bare `role` is as often an accessibility role or a text style.
                let role = match a.without_parentheses() {
                    Expression::Identifier(i) => i.name.ends_with("Role") && !i.name.starts_with("accessibility") && !i.name.starts_with("aria"),
                    Expression::StaticMemberExpression(m) => m.property.name == "role" && is_person(&m.object) || m.property.name == "userRole",
                    _ => false,
                };
                if let Some(s) = static_string(s).filter(|_| role) {
                    self.raw.roles.push((pos, s));
                }
            }
        }
        walk::walk_binary_expression(self, b);
    }

    fn visit_assignment_expression(&mut self, a: &AssignmentExpression<'a>) {
        if let AssignmentTarget::AssignmentTargetIdentifier(i) = &a.left {
            self.raw.assigned.insert(i.name.to_string());
        }
        walk::walk_assignment_expression(self, a);
    }

    fn visit_update_expression(&mut self, u: &UpdateExpression<'a>) {
        if let SimpleAssignmentTarget::AssignmentTargetIdentifier(i) = &u.argument {
            self.raw.assigned.insert(i.name.to_string());
        }
        walk::walk_update_expression(self, u);
    }

    fn visit_conditional_expression(&mut self, c: &ConditionalExpression<'a>) {
        if draws(&c.consequent) || draws(&c.alternate) {
            self.test(&c.test);
        }
        self.branch(&c.test);
        walk::walk_conditional_expression(self, c);
    }

    fn visit_logical_expression(&mut self, l: &LogicalExpression<'a>) {
        if l.operator == LogicalOperator::And && draws(&l.right) {
            self.test(&l.left);
        }
        self.branch(&l.left);
        walk::walk_logical_expression(self, l);
    }

    fn visit_if_statement(&mut self, s: &IfStatement<'a>) {
        if returns_markup(&s.consequent) {
            self.test(&s.test);
        }
        self.branch(&s.test);
        walk::walk_if_statement(self, s);
    }

    fn visit_identifier_reference(&mut self, i: &IdentifierReference<'a>) {
        if reads_window(&i.name) {
            self.raw.windows.push(i.span.start);
        }
    }

    fn visit_static_member_expression(&mut self, m: &StaticMemberExpression<'a>) {
        if reads_window(&m.property.name) {
            self.raw.windows.push(m.span.start);
        }
        walk::walk_static_member_expression(self, m);
    }

    fn visit_call_expression(&mut self, c: &CallExpression<'a>) {
        if matches!(c.callee_name(), Some("t" | "translate" | "$t" | "formatMessage" | "useTranslation" | "useTranslations")) {
            self.raw.translated.push(c.span.start);
        }
        walk::walk_call_expression(self, c);
    }

    fn visit_string_literal(&mut self, s: &StringLiteral<'a>) {
        if let Some(v) = s.value.as_str() {
            self.string(s.span.start, v);
        }
    }

    fn visit_template_element(&mut self, q: &TemplateElement<'a>) {
        self.string(q.span.start, q.value.raw.as_str());
    }

    fn visit_jsx_element(&mut self, el: &JSXElement<'a>) {
        let o = &el.opening_element;
        if let Some(element) = crate::surfaces::triggers::element_name(&o.name) {
            if matches!(element.as_str(), "FormattedMessage" | "Trans") {
                self.raw.translated.push(o.span.start);
            }
            let mut f = RawField { pos: o.span.start, element: element.clone(), name: None, numeric: false, max: None };
            let own = matches!(element.as_str(), "input" | "textarea" | "TextInput");
            let wrapper = ["Field", "Input", "TextArea", "Textarea"].iter().any(|k| element.ends_with(k));
            let (mut field, mut typed, mut choice) = (own || wrapper, false, false);
            let mut rank = 9;
            for item in &o.attributes {
                let JSXAttributeItem::Attribute(a) = item else { continue };
                let key = crate::surfaces::triggers::attr_name(a);
                let (text, expr) = match a.value.as_ref() {
                    Some(JSXAttributeValue::StringLiteral(s)) => (s.value.as_str().map(String::from), None),
                    Some(JSXAttributeValue::ExpressionContainer(c)) => {
                        let e = c.expression.as_expression();
                        (e.and_then(|e| static_string(e.without_parentheses())), e)
                    }
                    _ => (None, None),
                };
                match key.as_str() {
                    "keyboardType" | "inputMode" | "type" => {
                        // A choice (`whole ? 'number-pad' : 'decimal-pad'`) reads as the words in it.
                        let t = text.or_else(|| expr.map(|e| self.src(e.span()))).unwrap_or_default();
                        f.numeric |= ["number", "numeric", "decimal", "number-pad", "decimal-pad"].iter().any(|k| {
                            t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).any(|w| w == *k)
                        });
                        choice |= matches!(t.as_str(), "checkbox" | "radio" | "file" | "hidden" | "submit" | "button" | "range" | "color" | "image" | "reset" | "password");
                        field |= key == "keyboardType";
                    }
                    "maxLength" => {
                        f.max = expr.and_then(num_of).or_else(|| text.and_then(|t| t.parse().ok()).map(Num::Is));
                        field = true;
                    }
                    "onChangeText" => typed = true,
                    "kind" | "name" | "accessibilityLabel" | "aria-label" | "label" | "placeholder" => {
                        let r = ["kind", "name", "accessibilityLabel", "aria-label", "label", "placeholder"].iter().position(|k| *k == key).unwrap();
                        if let Some(t) = text.filter(|t| t.chars().any(char::is_alphanumeric) && r < rank) {
                            rank = r;
                            f.name = Some(t);
                        }
                    }
                    _ => {}
                }
            }
            if (field || typed) && !choice {
                self.raw.fields.push(f);
            }
        }
        walk::walk_jsx_element(self, el);
    }
}

fn read(root: &Path, file: &str) -> Option<Raw> {
    let text = std::fs::read_to_string(root.join(file)).ok()?;
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, &text, SourceType::from_path(Path::new(file)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return None;
    }
    let mut r = Reader { text: &text, deep: 0, raw: Raw::default() };
    r.raw.line_starts = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    for st in &ret.program.body {
        match st {
            Statement::ImportDeclaration(d) => {
                for s in d.specifiers.iter().flatten() {
                    if let ImportDeclarationSpecifier::ImportSpecifier(s) = s {
                        r.raw.imports.insert(s.local.name.to_string(), s.imported.name().to_string());
                    }
                }
            }
            Statement::FunctionDeclaration(f) => r.function(f),
            Statement::VariableDeclaration(v) => v.declarations.iter().for_each(|d| r.constant(d)),
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::VariableDeclaration(v) => v.declarations.iter().for_each(|d| r.constant(d)),
                Declaration::FunctionDeclaration(f) => r.function(f),
                _ => {}
            },
            _ => {}
        }
    }
    r.visit_program(&ret.program);
    Some(r.raw)
}

fn is_component(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_uppercase()) && n.chars().any(|c| c.is_ascii_lowercase())
}

/// A name a breakpoint goes by: `WIDE`, `breakpoints`, `screenWidths`.
fn names_number(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    !n.chars().any(|c| c.is_ascii_lowercase()) || ["breakpoint", "width", "screens"].iter().any(|k| l.contains(k))
}

/// A file of the graph that holds declarations.
fn read_known(rep: &Report, file: u32) -> Option<Raw> {
    let path = rep.file(file);
    if rep.built.ranges.contains_key(path) { read(&rep.cfg.root, path) } else { None }
}

/// The files one run has read: two screens that share declarations parse a file once.
#[derive(Default)]
pub struct Read(HashMap<u32, Option<Raw>>);

impl Read {
    fn load(&mut self, rep: &Report, file: u32) {
        self.0.entry(file).or_insert_with(|| read_known(rep, file));
    }

    pub(super) fn of(&self, file: u32) -> Option<&Raw> {
        self.0.get(&file)?.as_ref()
    }
}

/// The declarations whose source matters to `changed` on a screen, each with its distance: down from the change through
/// all it runs while drawing, and from the declarations between the screen and it (`above`) through hooks, helpers and
/// constants, not through the components beside the change. Only what runs on one of the platforms `on`: a platform
/// file (`Panel.web.tsx`) is followed on its own platform, its plain twin on the others.
fn around(rep: &Report, changed: &[u32], above: &[u32], on: u8) -> Vec<(u32, u32, bool)> {
    let g = &rep.built.graph;
    let mut dist: HashMap<u32, (u32, bool)> = HashMap::default();
    let mut order = Vec::new();
    let mut queue: VecDeque<(u32, u32, bool)> = changed.iter().map(|&n| (n, 0, true)).collect();
    queue.extend(above.iter().rev().enumerate().map(|(i, &n)| (n, i as u32 + 1, false)));
    while let Some((n, d, below)) = queue.pop_front() {
        if dist.contains_key(&n) || order.len() >= MOST || label_platforms(rep.engine.file_label(g.node_file[n as usize]).as_deref()) & on == 0 {
            continue;
        }
        dist.insert(n, (d, below));
        order.push((n, d, below));
        // The chain's own declarations go at most DEPTH below themselves, however far above the change they sit.
        let from_above = above.contains(&n);
        if rep.engine.is_hub(n) {
            continue;
        }
        let last = !from_above && !below && d > above.len() as u32 + DEPTH || below && d >= DEPTH;
        for (t, flags) in rep.engine.deps(n) {
            if flags & (TYPE_ONLY | LATER) != 0 || !runs_on(flags, on) || rep.built.types.contains(&t) || g.node_name[t as usize] == INIT {
                continue;
            }
            let name = &g.node_name[t as usize];
            // A test's number can sit one step past the last declaration read.
            if last && !names_number(name) {
                continue;
            }
            if below || !is_component(name) {
                // A re-export is not a step.
                if rep.built.reexports.contains(&t) && !last { queue.push_front((t, d, below)) } else { queue.push_back((t, d + 1, below)) }
            }
        }
    }
    order
}

/// True when an edge with these flags is taken on one of the platforms `on`.
fn runs_on(flags: u32, on: u8) -> bool {
    let p = ((flags & PLATFORM_BITS) >> 3) as u8;
    p == 0 || p & on != 0
}

/// What `node` uses by this name, in the file it has on one of these platforms (`useHover.web.ts`).
pub(super) fn used(rep: &Report, node: u32, name: &str, on: u8) -> Option<u32> {
    rep.engine.deps(node).find(|&(t, flags)| runs_on(flags, on) && rep.built.graph.node_name[t as usize] == name).map(|d| d.0)
}

/// A named number, looked up in the file and then where its import leads.
pub(super) fn value(rep: &Report, read: &Read, node: u32, name: &str, on: u8) -> Option<f64> {
    let g = &rep.built.graph;
    let raw = read.0.get(&g.node_file[node as usize])?.as_ref()?;
    if let Some(v) = raw.consts.get(name) {
        return Some(*v);
    }
    let (head, tail) = name.split_once('.').map_or((name, None), |(h, t)| (h, Some(t)));
    let imported = raw.imports.get(head)?;
    let mut at = node;
    for _ in 0..4 {
        at = used(rep, at, imported, on)?;
        let key = tail.map_or(imported.clone(), |t| format!("{imported}.{t}"));
        if let Some(Some(r)) = read.0.get(&g.node_file[at as usize])
            && let Some(v) = r.consts.get(&key)
        {
            return Some(*v);
        }
    }
    None
}

/// What a wrapper field takes, from the fields in its declaration.
#[derive(Default)]
struct Takes {
    numeric: bool,
    max_length: Option<u32>,
}

impl Takes {
    /// With several fields inside, the shortest limit: a value that fits it fits them all.
    fn add(&mut self, o: Takes) {
        self.numeric |= o.numeric;
        self.max_length = self.max_length.into_iter().chain(o.max_length).min();
    }
}

/// What `element`, drawn by `node`, takes by its own declaration on the platforms `on`. Reads only that declaration and
/// the wrappers inside it, at most `WRAPPERS`.
fn inside_of(rep: &Report, read: &mut Read, node: u32, element: &str, on: u8, seen: &mut HashSet<u32>) -> Takes {
    let g = &rep.built.graph;
    let here = |flags: u32| flags & TYPE_ONLY == 0 && runs_on(flags, on);
    let name = read.of(g.node_file[node as usize]).and_then(|r| r.imports.get(element)).map_or(element, String::as_str);
    let mut to: Vec<u32> = rep.engine.deps(node).filter(|&(t, flags)| here(flags) && g.node_name[t as usize] == name).map(|d| d.0).collect();
    let mut out = Takes::default();
    while let Some(n) = to.pop() {
        if seen.len() >= WRAPPERS || !seen.insert(n) {
            continue;
        }
        // A re-export leads to the declaration, which can have another name.
        if rep.built.reexports.contains(&n) {
            to.extend(rep.engine.deps(n).filter(|d| here(d.1)).map(|d| d.0));
            continue;
        }
        let fi = g.node_file[n as usize];
        read.load(rep, fi);
        let lines = rep.built.ranges.get(rep.file(fi)).and_then(|r| r.iter().find(|r| r.0 == g.node_name[n as usize])).map(|r| (r.1, r.2));
        let (Some(raw), Some((a, b))) = (read.of(fi), lines) else { continue };
        let fields: Vec<(String, bool, Option<Num>)> =
            raw.fields.iter().filter(|f| (a..=b).contains(&raw.line(f.pos))).map(|f| (f.element.clone(), f.numeric, f.max.clone())).collect();
        for (element, numeric, max) in fields {
            let max = max.and_then(|m| match m {
                Num::Is(v) => Some(v),
                Num::Name(s) => {
                    load_value(rep, read, n, &s, on);
                    value(rep, read, n, &s, on)
                }
            });
            let inner = inside_of(rep, read, n, &element, on, seen);
            out.add(Takes { numeric: numeric || inner.numeric, max_length: max.map(|m| m as u32).or(inner.max_length) });
        }
    }
    out
}

/// Read the files `value` looks in for an imported number.
fn load_value(rep: &Report, read: &mut Read, node: u32, name: &str, on: u8) {
    let g = &rep.built.graph;
    let head = name.split('.').next().unwrap_or(name);
    let Some(imported) = read.of(g.node_file[node as usize]).and_then(|r| r.imports.get(head)).cloned() else { return };
    let mut at = node;
    for _ in 0..4 {
        let Some(next) = used(rep, at, &imported, on) else { return };
        at = next;
        read.load(rep, g.node_file[at as usize]);
    }
}

/// What the source says about `changed` on the platforms `on` (bits, as `mask_of_name` gives them).
pub fn find(rep: &Report, read_files: &mut Read, changed: &[u32], above: &[u32], on: u8) -> Facts {
    let g = &rep.built.graph;
    let nodes = around(rep, changed, above, on);
    let need: BTreeSet<u32> = nodes.iter().map(|n| g.node_file[n.0 as usize]).filter(|f| !read_files.0.contains_key(f)).collect();
    let got: Vec<(u32, Option<Raw>)> = need.into_par_iter().map(|f| (f, read_known(rep, f))).collect();
    read_files.0.extend(got);
    let read = &*read_files;

    let mut out = Facts::default();
    let mut seen: HashSet<(u32, u32)> = HashSet::default();
    // Each field with the declaration that draws it.
    let mut fields: Vec<(u32, Field)> = Vec::new();
    for &(n, distance, below) in &nodes {
        let fi = g.node_file[n as usize];
        let Some(Some(raw)) = read.0.get(&fi) else { continue };
        let file = rep.file(fi);
        let name = &g.node_name[n as usize];
        // A re-export is not where the declaration is.
        if rep.built.reexports.contains(&n) {
            continue;
        }
        let lines = rep.built.ranges.get(file).and_then(|r| r.iter().find(|r| &r.0 == name)).map(|r| (r.1, r.2));
        let Some((a, b)) = lines else { continue };
        let inside = |pos: u32| (a..=b).contains(&raw.line(pos));
        let window = raw.windows.iter().any(|&p| inside(p));
        for c in raw.compares.iter().filter(|c| (c.window || window) && inside(c.pos)) {
            let v = match &c.num {
                Num::Is(v) => Some(*v),
                Num::Name(s) => value(rep, read, n, s, on),
            };
            let Some(v) = v.filter(|v| WINDOW.contains(v)) else { continue };
            let at = if c.next { v.floor() as u32 + 1 } else { v.ceil() as u32 };
            let line = raw.line(c.pos);
            out.switches.push(Switch { at, test: c.test.clone(), file: file.to_string(), line, distance, platform: rep.engine.file_label(fi) });
        }
        out.translated |= raw.translated.iter().any(|&p| inside(p));
        out.roles.extend(raw.roles.iter().filter(|r| inside(r.0)).map(|r| r.1.clone()));
        if !below {
            continue;
        }
        if distance == 0 {
            for (pos, kind, test) in raw.states.iter().filter(|s| inside(s.0)) {
                if !out.states.iter().any(|s| s.kind == *kind) {
                    out.states.push(State { kind, test: test.clone(), file: file.to_string(), line: raw.line(*pos) });
                }
            }
        }
        for f in raw.fields.iter().filter(|f| inside(f.pos) && seen.insert((fi, f.pos))) {
            let max_length = f.max.as_ref().and_then(|m| match m {
                Num::Is(v) => Some(*v),
                Num::Name(s) => value(rep, read, n, s, on),
            });
            let field = Field {
                element: f.element.clone(),
                name: f.name.clone(),
                numeric: f.numeric,
                max_length: max_length.map(|m| m as u32),
                file: file.to_string(),
                line: raw.line(f.pos),
            };
            fields.push((n, field));
        }
    }
    // One row per element and name; the field inside a listed wrapper adds nothing.
    let mut keep: HashSet<(String, Option<String>)> = HashSet::default();
    let has_wrapper = fields.iter().any(|(_, f)| f.name.is_some());
    fields.retain(|(_, f)| (f.name.is_some() || !has_wrapper) && keep.insert((f.element.clone(), f.name.clone())));
    // A wrapper field (`<QtyField name="quantity"/>`) takes what the field inside it takes, however deep the walk ended.
    for (n, f) in &mut fields {
        let inner = inside_of(rep, read_files, *n, &f.element, on, &mut HashSet::default());
        f.numeric |= inner.numeric;
        f.max_length = f.max_length.or(inner.max_length);
    }
    out.fields = fields.into_iter().map(|(_, f)| f).collect();
    out.switches.sort_by(|a, b| (a.at, a.distance, &a.file, a.line).cmp(&(b.at, b.distance, &b.file, b.line)));
    out.switches.dedup_by(|b, a| a.at == b.at && a.platform == b.platform);
    out.roles.sort();
    out.roles.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_queries_give_the_first_width_of_the_wider_layout() {
        assert_eq!(media_widths("(min-width: 768px)"), [(768.0, false)]);
        assert_eq!(media_widths("@media (max-width:47.5em)"), [(760.0, true)]);
        assert!(media_widths("(min-width: var(--x))").is_empty());
    }

    #[test]
    fn tailwind_prefixes_are_widths_and_other_text_is_not() {
        let of = |s: &str| tailwind_widths(s).into_iter().map(|w| w.0).collect::<Vec<_>>();
        assert_eq!(of("grid md:grid-cols-2 max-lg:hidden"), [768.0, 1024.0]);
        assert!(of("size md: medium, hover:underline").is_empty());
    }

    #[test]
    fn states_go_by_whole_words() {
        assert_eq!(state_of("isLoading"), Some("loading"));
        assert_eq!(state_of("items.length === 0"), Some("empty"));
        assert_eq!(state_of("terrorLevel"), None);
        assert_eq!(state_of("open"), None);
    }
}
