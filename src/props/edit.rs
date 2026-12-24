//! What a caller must pass for an edit inside a component to show: the props in the tests around the edited code
//! (`{warning && ...}`, `size === 'lg' ? ... : ...`, `if (!onClose) return ...`) and the props the edited code reads.

use std::collections::BTreeMap;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use anyhow::Result;
use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, Scoping, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType, Span};

use super::calls::{passes_through, value};
use super::{Edit, Test, Val, Want};

/// One hunk of `git diff -U0`: the first new line (1-based), how many, and the old lines.
pub struct Hunk {
    pub start: usize,
    pub count: usize,
    pub old: Vec<String>,
}

pub fn hunks<'f>(root: &Path, base: &'f str, files: impl Iterator<Item = &'f str>) -> Result<HashMap<String, Vec<Hunk>>> {
    let mut args = vec!["diff", "-U0", "--no-color", "--no-ext-diff", base, "--"];
    args.extend(files);
    Ok(parse(&crate::diff::git(root, &args)?))
}

/// The hunks of a diff, by the current path of each file.
pub fn parse(text: &str) -> HashMap<String, Vec<Hunk>> {
    let mut out: HashMap<String, Vec<Hunk>> = HashMap::default();
    let mut cur: Option<String> = None;
    // Old and new lines still to come in the hunk: a removed line can itself start with `-- ` or `++ `.
    let (mut old_left, mut new_left) = (0, 0);
    for l in text.split('\n') {
        if old_left > 0 && l.starts_with('-') {
            old_left -= 1;
            if let Some(h) = cur.as_ref().and_then(|c| out.get_mut(c)).and_then(|h| h.last_mut()) {
                h.old.push(l[1..].to_string());
            }
        } else if new_left > 0 && l.starts_with('+') {
            new_left -= 1;
        } else if let Some(f) = l.strip_prefix("+++ ") {
            cur = f.strip_prefix("b/").map(String::from);
        } else if let Some(h) = l.strip_prefix("@@ -") {
            let pair = |s: &str| -> (usize, usize) {
                let (a, b) = s.split_once(',').unwrap_or((s, "1"));
                (a.parse().unwrap_or(0), b.parse().unwrap_or(0))
            };
            let mut it = h.split(' ');
            let (_, old) = pair(it.next().unwrap_or(""));
            let (start, count) = pair(it.next().unwrap_or("").trim_start_matches('+'));
            (old_left, new_left) = (old, count);
            if let Some(c) = &cur {
                out.entry(c.clone()).or_default().push(Hunk { start, count, old: Vec::new() });
            }
        }
    }
    out
}

/// The old text, from the new one. None when a hunk does not fit it: the file changed since the diff was read.
pub fn undo(new: &str, hunks: &[Hunk]) -> Option<String> {
    let lines: Vec<&str> = new.split('\n').collect();
    let mut old: Vec<&str> = Vec::with_capacity(lines.len());
    let mut at = 0;
    for h in hunks {
        // A pure deletion sits after line `start`.
        let first = if h.count == 0 { h.start } else { h.start.checked_sub(1)? };
        old.extend(lines.get(at..first)?);
        old.extend(h.old.iter().map(String::as_str));
        at = first + h.count;
    }
    old.extend(lines.get(at..)?);
    Some(old.join("\n"))
}

/// One edit as the bytes it covers in the new text and in the old one.
type Piece = (Span, Span);

/// The old text, and each edit: line by line when a hunk keeps its line count, else the whole hunk, without the text
/// both sides start and end with.
fn pieces(new: &str, hunks: &[Hunk]) -> (String, Vec<Piece>) {
    let lines: Vec<&str> = new.split('\n').collect();
    let mut starts = vec![0usize];
    starts.extend(new.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1));
    let mut old = String::new();
    let mut out = Vec::new();
    let mut at = 0; // new lines copied so far
    for h in hunks {
        // A pure deletion sits after line `start`.
        let first = if h.count == 0 { h.start } else { h.start.saturating_sub(1) };
        if first < at || first + h.count > lines.len() {
            break;
        }
        for l in &lines[at..first] {
            old.push_str(l);
            old.push('\n');
        }
        let changed = &lines[first..first + h.count];
        let new_at = starts.get(first).copied().unwrap_or(new.len());
        let mut add = |a: &str, a_at: usize, b: &str, b_at: usize| {
            let pre: usize = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum();
            let post: usize = a[pre..].chars().rev().zip(b[pre..].chars().rev()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum();
            let cut = |t: &str, at: usize| {
                let (s, e) = (pre, t.len() - post);
                let inner = &t[s..e];
                let s = s + (inner.len() - inner.trim_start().len());
                Span::new((at + s) as u32, (at + s + inner.trim().len()) as u32)
            };
            out.push((cut(a, a_at), cut(b, b_at)));
        };
        let mut old_at = old.len();
        if h.old.len() == h.count {
            let mut n_at = new_at;
            for (a, b) in changed.iter().zip(&h.old) {
                if a != b {
                    add(a, n_at, b, old_at);
                }
                n_at += a.len() + 1;
                old_at += b.len() + 1;
            }
        } else {
            add(&changed.join("\n"), new_at, &h.old.join("\n"), old_at);
        }
        for l in &h.old {
            old.push_str(l);
            old.push('\n');
        }
        at = first + h.count;
    }
    old.push_str(&lines[at.min(lines.len())..].join("\n"));
    (old, out)
}

/// A top-level declaration.
pub struct Declared<'p, 'a> {
    pub name: String,
    pub span: Span,
    /// What a `const` or an `export default` holds.
    pub init: Option<&'p Expression<'a>>,
    function: Option<Component<'p, 'a>>,
}

#[derive(Clone, Copy)]
pub struct Component<'p, 'a> {
    params: &'p FormalParameters<'a>,
    span: Span,
}

impl<'p, 'a> Declared<'p, 'a> {
    /// The function that takes the props, through `memo(...)` and `forwardRef(...)`.
    pub fn component(&self) -> Option<Component<'p, 'a>> {
        self.function.or_else(|| function_in(self.init?))
    }
}

fn function_in<'p, 'a>(e: &'p Expression<'a>) -> Option<Component<'p, 'a>> {
    match e.without_parentheses() {
        Expression::ArrowFunctionExpression(f) => Some(Component { params: &f.params, span: f.span }),
        Expression::FunctionExpression(f) => Some(Component { params: &f.params, span: f.span }),
        Expression::CallExpression(c) if passes_through(c) => function_in(c.arguments.first()?.as_expression()?),
        Expression::TSAsExpression(a) => function_in(&a.expression),
        _ => None,
    }
}

/// The program's top-level declarations, under the names `parse` gives them.
pub fn declared<'p, 'a>(program: &'p Program<'a>) -> Vec<Declared<'p, 'a>> {
    fn func<'p, 'a>(f: &'p Function<'a>) -> Declared<'p, 'a> {
        let name = f.id.as_ref().map_or("default".into(), |i| i.name.to_string());
        Declared { name, span: f.span, init: None, function: Some(Component { params: &f.params, span: f.span }) }
    }
    fn of<'p, 'a>(d: &'p Declaration<'a>, out: &mut Vec<Declared<'p, 'a>>) {
        match d {
            Declaration::FunctionDeclaration(f) => out.push(func(f)),
            Declaration::VariableDeclaration(v) => out.extend(v.declarations.iter().flat_map(|d| {
                d.id.get_binding_identifiers().into_iter().map(|id| Declared { name: id.name.to_string(), span: d.span, init: d.init.as_ref(), function: None })
            })),
            Declaration::ClassDeclaration(c) => {
                out.push(Declared { name: c.id.as_ref().map_or("default".into(), |i| i.name.to_string()), span: c.span, init: None, function: None })
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for st in &program.body {
        match st {
            Statement::ExportDeclaration(d) => of(&d.declaration, &mut out),
            Statement::ExportDefaultDeclaration(d) => match &d.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(f) => out.push(func(f)),
                other => {
                    if let Some(e) = other.as_expression() {
                        out.push(Declared { name: "default".into(), span: e.span(), init: Some(e), function: None });
                    }
                }
            },
            st => {
                if let Some(d) = st.as_declaration() {
                    of(d, &mut out);
                }
            }
        }
    }
    out
}

/// The names a component's props parameter binds.
pub fn bound_names(c: Component) -> HashSet<String> {
    c.params.items.first().map(|p| p.pattern.get_binding_identifiers().iter().map(|i| i.name.to_string()).collect()).unwrap_or_default()
}

/// Per name, the edits to that component. Empty for a declaration that is not one.
pub fn read(file: &str, text: &str, hunks: &[Hunk], names: &[&str]) -> Vec<Vec<Edit>> {
    let (old, pieces) = pieces(text, hunks);
    let new_side: Vec<Span> = pieces.iter().map(|p| p.0).collect();
    let old_side: Vec<Span> = pieces.iter().map(|p| p.1).collect();
    let now = side(file, text, &new_side, names);
    let before = side(file, &old, &old_side, names);
    now.into_iter()
        .zip(before)
        .map(|(now, before)| {
            now.into_iter()
                .zip(before)
                .filter_map(|(n, b)| match (n, b) {
                    (Found::Edit(mut n), Found::Edit(b)) => {
                        n.more.extend(b.more.into_iter().chain(b.must));
                        Some(n)
                    }
                    // Only added, or only removed.
                    (Found::Edit(e), _) | (_, Found::Edit(e)) => Some(e),
                    _ => None,
                })
                .collect()
        })
        .collect()
}

enum Found {
    /// Nothing there that draws: another declaration, a comment, a type.
    Nothing,
    Edit(Edit),
}

/// What one side of each piece asks, per name.
fn side(file: &str, text: &str, spans: &[Span], names: &[&str]) -> Vec<Vec<Found>> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(file)).unwrap_or_default()).parse();
    let none = || spans.iter().map(|_| Found::Nothing).collect::<Vec<_>>();
    if ret.fatal_error {
        return names.iter().map(|_| none()).collect();
    }
    let program = &ret.program;
    let sem = SemanticBuilder::new().with_build_nodes(true).build(program).semantic;
    let decls = declared(program);
    names
        .iter()
        .map(|name| {
            let Some((d, c)) = decls.iter().find(|d| d.name == *name).and_then(|d| Some((d, d.component()?))) else { return none() };
            let r = Reader::new(program, sem.nodes(), sem.scoping(), c);
            spans.iter().map(|&s| if s.is_empty() || !overlap(s, d.span) { Found::Nothing } else { r.edit(s) }).collect()
        })
        .collect()
}

fn overlap(a: Span, b: Span) -> bool {
    a.start < b.end && b.start < a.end
}

fn inside(a: Span, b: Span) -> bool {
    a.start >= b.start && a.end <= b.end
}

/// What a name inside the component stands for.
enum Local<'p, 'a> {
    Prop(String, Option<Val>),
    /// The whole props object.
    Props,
    /// `const label = warning?.trim()`
    Const(&'p Expression<'a>),
}

struct Reader<'p, 'a> {
    program: &'p Program<'a>,
    nodes: &'p AstNodes<'a>,
    scoping: &'p Scoping,
    component: Component<'p, 'a>,
    locals: HashMap<SymbolId, Local<'p, 'a>>,
    /// Where a prop's default is written, with the prop.
    defaults: Vec<(Span, String)>,
    /// Props the type says every call passes.
    required: HashSet<String>,
}

/// The names of `{ a: string; b?: string }` that are not optional, through a type of the same file.
fn required(program: &Program, ty: &TSType, depth: u8, out: &mut HashSet<String>) {
    fn members(list: &[TSSignature], out: &mut HashSet<String>) {
        for m in list {
            if let TSSignature::TSPropertySignature(p) = m
                && !p.optional
                && let Some(n) = p.key.static_name()
            {
                out.insert(n.as_str().unwrap_or_default().to_string());
            }
        }
    }
    if depth > 4 {
        return;
    }
    match ty {
        TSType::TSTypeLiteral(t) => members(&t.members, out),
        TSType::TSIntersectionType(t) => t.types.iter().for_each(|t| required(program, t, depth + 1, out)),
        TSType::TSTypeReference(r) => {
            let TSTypeName::IdentifierReference(id) = &r.type_name else { return };
            for st in &program.body {
                let d = match st {
                    Statement::ExportDeclaration(d) => Some(&d.declaration),
                    st => st.as_declaration(),
                };
                match d {
                    Some(Declaration::TSTypeAliasDeclaration(t)) if t.id.name == id.name => required(program, &t.type_annotation, depth + 1, out),
                    Some(Declaration::TSInterfaceDeclaration(t)) if t.id.name == id.name => members(&t.body.body, out),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

impl<'p, 'a> Reader<'p, 'a> {
    fn new(program: &'p Program<'a>, nodes: &'p AstNodes<'a>, scoping: &'p Scoping, component: Component<'p, 'a>) -> Self {
        let mut r = Reader { program, nodes, scoping, component, locals: HashMap::default(), defaults: Vec::new(), required: HashSet::default() };
        if let Some(p) = component.params.items.first() {
            r.pattern(&p.pattern);
            if let Some(t) = &p.type_annotation {
                required(program, &t.type_annotation, 0, &mut r.required);
            }
        }
        for n in nodes.iter() {
            let AstKind::VariableDeclarator(d) = n.kind() else { continue };
            let Some(init) = d.init.as_ref().filter(|_| inside(d.span, component.span)) else { continue };
            match &d.id {
                // One that is set again later may hold something else.
                BindingPattern::BindingIdentifier(id) if !scoping.symbol_is_mutated(id.symbol_id()) => {
                    r.locals.insert(id.symbol_id(), Local::Const(init));
                }
                p @ BindingPattern::ObjectPattern(_) if matches!(init.without_parentheses(), Expression::Identifier(i) if r.is_props(i)) => r.pattern(p),
                _ => {}
            }
        }
        r
    }

    /// Read `props`, or `{ value, size = 'md', ...rest }`.
    fn pattern(&mut self, p: &'p BindingPattern<'a>) {
        match p {
            BindingPattern::BindingIdentifier(id) => {
                self.locals.insert(id.symbol_id(), Local::Props);
            }
            BindingPattern::ObjectPattern(o) => {
                for p in &o.properties {
                    let Some(key) = p.key.static_name().and_then(|n| n.as_str().map(String::from)) else { continue };
                    let (id, default) = match &p.value {
                        BindingPattern::BindingIdentifier(id) => (id, None),
                        BindingPattern::AssignmentPattern(a) => {
                            self.defaults.push((a.right.span(), key.clone()));
                            let BindingPattern::BindingIdentifier(id) = &a.left else { continue };
                            (id, Some(value(&a.right)))
                        }
                        _ => continue,
                    };
                    self.locals.insert(id.symbol_id(), Local::Prop(key, default));
                }
            }
            _ => {}
        }
    }

    fn want(&self, prop: String, test: Test, default: Option<Val>) -> Want {
        Want { required: self.required.contains(&prop), prop, test, default }
    }

    fn local(&self, i: &IdentifierReference) -> Option<&Local<'p, 'a>> {
        self.locals.get(&self.scoping.get_reference(i.reference_id.get()?).symbol_id()?)
    }

    fn is_props(&self, i: &IdentifierReference) -> bool {
        matches!(self.local(i), Some(Local::Props))
    }

    /// The prop an expression is, or is read from: (prop, its default, the expression is the prop itself).
    fn prop(&self, e: &Expression, depth: u8) -> Option<(String, Option<Val>, bool)> {
        if depth > 12 {
            return None;
        }
        let part = |e: &Expression| self.prop(e, depth + 1).map(|(p, d, _)| (p, d, false));
        let member = |m: &StaticMemberExpression| match &m.object {
            Expression::Identifier(i) if self.is_props(i) => Some((m.property.name.to_string(), None, true)),
            o => part(o),
        };
        // `warning.trim()` is the prop's; `format(warning)` is not.
        let call = |c: &CallExpression| match c.callee.without_parentheses() {
            Expression::StaticMemberExpression(m) => member(m).map(|(p, d, _)| (p, d, false)),
            _ => None,
        };
        match e.without_parentheses() {
            Expression::Identifier(i) => match self.local(i)? {
                Local::Prop(p, d) => Some((p.clone(), d.clone(), true)),
                Local::Props => None,
                Local::Const(e) => self.prop(e, depth + 1),
            },
            Expression::StaticMemberExpression(m) => member(m),
            Expression::ComputedMemberExpression(m) => part(&m.object),
            Expression::CallExpression(c) => call(c),
            Expression::ChainExpression(c) => match &c.expression {
                ChainElement::StaticMemberExpression(m) => member(m),
                ChainElement::ComputedMemberExpression(m) => part(&m.object),
                ChainElement::CallExpression(c) => call(c),
                _ => None,
            },
            Expression::TSNonNullExpression(n) => self.prop(&n.expression, depth + 1),
            Expression::TSAsExpression(n) => self.prop(&n.expression, depth + 1),
            _ => None,
        }
    }

    /// What must be true of the props when `e` is truthy (`side`) or falsy. Leaves out what it cannot read.
    fn holds(&self, e: &Expression, side: bool, depth: u8, out: &mut Vec<Want>) {
        if depth > 12 {
            return;
        }
        match e.without_parentheses() {
            Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => self.holds(&u.argument, !side, depth + 1, out),
            Expression::LogicalExpression(l) if (l.operator == LogicalOperator::And && side) || (l.operator == LogicalOperator::Or && !side) => {
                self.holds(&l.left, side, depth + 1, out);
                self.holds(&l.right, side, depth + 1, out);
            }
            Expression::BinaryExpression(b) => {
                let same = match b.operator {
                    BinaryOperator::Equality | BinaryOperator::StrictEquality => side,
                    BinaryOperator::Inequality | BinaryOperator::StrictInequality => !side,
                    // `count > 0`: a prop left out fails it.
                    _ => {
                        if side && matches!(b.operator, BinaryOperator::GreaterThan | BinaryOperator::GreaterEqualThan | BinaryOperator::LessThan | BinaryOperator::LessEqualThan) {
                            for x in [&b.left, &b.right] {
                                if let Some((prop, default, _)) = self.prop(x, 0) {
                                    out.push(self.want(prop, Test::Set(true), default));
                                }
                            }
                        }
                        return;
                    }
                };
                for (x, y) in [(&b.left, &b.right), (&b.right, &b.left)] {
                    let Some((prop, default, whole)) = self.prop(x, 0) else { continue };
                    let test = match value(y) {
                        Val::Undefined | Val::Null if whole => Test::Set(!same),
                        Val::Lit(l) if whole => Test::Is(l, same),
                        Val::Lit(_) if same => Test::Set(true),
                        _ => continue,
                    };
                    out.push(self.want(prop, test, default));
                }
            }
            Expression::Identifier(i) if matches!(self.local(i), Some(Local::Const(_))) => {
                let Some(Local::Const(init)) = self.local(i) else { return };
                self.holds(init, side, depth + 1, out);
            }
            e => {
                if let Some((prop, default, whole)) = self.prop(e, 0)
                    && (whole || side)
                {
                    out.push(self.want(prop, Test::Truthy(side), default));
                }
            }
        }
    }

    /// The tests on the way from a node up to the component.
    fn guards(&self, at: NodeId) -> Vec<Want> {
        let mut out = Vec::new();
        crate::states::branches(self.nodes, at, &mut |e, side| self.holds(e, side, 0, &mut out));
        // `warning ?? value`: the right side draws when the left is empty.
        let mut prev = self.nodes.get_node(at).span();
        for a in self.nodes.ancestor_ids(at) {
            if let AstKind::LogicalExpression(l) = self.nodes.kind(a)
                && l.operator == LogicalOperator::Coalesce
                && l.right.span() == prev
                && let Some((prop, default, true)) = self.prop(&l.left, 0)
            {
                out.push(self.want(prop, Test::Set(false), default));
            }
            prev = self.nodes.get_node(a).span();
        }
        out
    }

    fn edit(&self, at: Span) -> Found {
        if self.program.comments.iter().any(|c| inside(at, c.span)) {
            return Found::Nothing;
        }
        if !inside(at, self.component.span) {
            return Found::Edit(Edit::default());
        }
        if let Some((_, prop)) = self.defaults.iter().find(|(s, _)| inside(at, *s)) {
            return Found::Edit(Edit { must: vec![Want { prop: prop.clone(), test: Test::Defaulted, default: None, required: false }], more: Vec::new() });
        }
        // A prop only taken from the parameter draws nothing: its use does.
        if inside(at, self.component.params.span) {
            return Found::Nothing;
        }
        let mut around: Option<(u32, NodeId)> = None;
        for n in self.nodes.iter() {
            let s = n.span();
            if inside(at, s) {
                if matches!(n.kind(), AstKind::TSTypeAnnotation(_) | AstKind::TSTypeParameterInstantiation(_)) {
                    return Found::Nothing;
                }
                // Of nodes with one span the first is the outermost: keep the last.
                if around.is_none_or(|(size, _)| s.size() <= size) {
                    around = Some((s.size(), n.id()));
                }
            }
        }
        let Some((_, node)) = around else { return Found::Edit(Edit::default()) };
        let mut must = self.guards(node);
        // A whole `{warning && <Text />}`: nothing of it draws without the prop.
        let whole = match self.nodes.kind(node) {
            AstKind::JSXExpressionContainer(c) => c.expression.as_expression(),
            AstKind::LogicalExpression(_) | AstKind::ConditionalExpression(_) => self.nodes.iter().find_map(|n| match n.kind() {
                AstKind::JSXExpressionContainer(c) => c.expression.as_expression().filter(|e| e.span() == self.nodes.get_node(node).span()),
                _ => None,
            }),
            _ => None,
        };
        if let Some(e) = whole.map(Expression::without_parentheses)
            && at.start <= e.span().start
            && at.end >= e.span().end
        {
            match e {
                Expression::LogicalExpression(l) if l.operator == LogicalOperator::And => self.holds(&l.left, true, 0, &mut must),
                Expression::ConditionalExpression(c) if value(&c.alternate) == Val::Null => self.holds(&c.test, true, 0, &mut must),
                _ => {}
            }
        }
        // The props the edited code reads, each with the expression read from it.
        let mut more: Vec<Want> = Vec::new();
        let mut tight: Option<(u32, Want)> = None;
        for n in self.nodes.iter() {
            let AstKind::IdentifierReference(i) = n.kind() else { continue };
            if !inside(n.span(), self.component.span) {
                continue;
            }
            let Some(local) = self.local(i) else { continue };
            let mut span = n.span();
            let mut read = match local {
                Local::Prop(p, d) => Some((p.clone(), d.clone())),
                Local::Const(e) => self.prop(e, 0).map(|(p, d, _)| (p, d)),
                Local::Props => None,
            };
            for a in self.nodes.ancestor_ids(n.id()) {
                match self.nodes.kind(a) {
                    AstKind::StaticMemberExpression(m) if m.object.span() == span => {
                        if read.is_none() && matches!(local, Local::Props) {
                            read = Some((m.property.name.to_string(), None));
                        }
                    }
                    AstKind::ComputedMemberExpression(m) if m.object.span() == span => {}
                    AstKind::CallExpression(c) if c.callee.span() == span && (c.arguments.is_empty() || at.start < span.end) => {}
                    AstKind::ChainExpression(_) | AstKind::TSNonNullExpression(_) | AstKind::ParenthesizedExpression(_) => {}
                    _ => break,
                }
                span = self.nodes.get_node(a).span();
            }
            let Some((prop, default)) = read.filter(|(p, _)| overlap(span, at) && !self.required.contains(p)) else { continue };
            let w = self.want(prop, Test::Set(true), default);
            if inside(at, span) && tight.as_ref().is_none_or(|t| span.size() < t.0) {
                tight = Some((span.size(), w.clone()));
            }
            more.push(w);
        }
        must.extend(tight.map(|t| t.1));
        let mut by_prop: BTreeMap<String, Vec<Want>> = BTreeMap::new();
        for w in must {
            let l = by_prop.entry(w.prop.clone()).or_default();
            // `Set` says nothing beside a stronger test of the same prop.
            if w.test == Test::Set(true) && !l.is_empty() || l.contains(&w) {
                continue;
            }
            if matches!(w.test, Test::Truthy(true) | Test::Is(_, true)) {
                l.retain(|x| x.test != Test::Set(true));
            }
            l.push(w);
        }
        Found::Edit(Edit { must: by_prop.into_values().flatten().collect(), more })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The edits to `Field` between two versions of a file, one line each.
    fn edits(old: &str, new: &str) -> Vec<Edit> {
        let (a, b): (Vec<&str>, Vec<&str>) = (old.split('\n').collect(), new.split('\n').collect());
        let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let post = a[pre..].iter().rev().zip(b[pre..].iter().rev()).take_while(|(x, y)| x == y).count();
        let count = b.len() - post - pre;
        let hunk = Hunk { start: if count == 0 { pre } else { pre + 1 }, count, old: a[pre..a.len() - post].iter().map(|s| s.to_string()).collect() };
        read("Field.tsx", new, &[hunk], &["Field"]).remove(0)
    }

    fn field(body: &str) -> String {
        format!("type P = {{ value: string; warning?: string; size?: string; onClose?: () => void }}\nexport function Field({{ value, warning, size = 'md', onClose }}: P) {{\n  const has = !!warning\n{body}\n}}\n")
    }

    /// What the one edit needs: `warning`, `no warning`, `size="lg"`.
    fn needs(old: &str, new: &str) -> Vec<String> {
        let e = edits(&field(old), &field(new));
        assert_eq!(e.len(), 1, "{e:?}");
        e[0].must.iter().map(Want::text).collect()
    }

    #[test]
    fn an_edit_needs_the_props_around_it() {
        let cases: [(&str, &str, &[&str]); 14] = [
            ("  return <A>{warning ?? value}</A>", "  return <A>{warning?.toUpperCase() ?? value}</A>", &["warning"]),
            ("  return <A>{warning ?? value}</A>", "  return <A>{warning ?? value.trim()}</A>", &["no warning"]),
            ("  return <A>{warning && <B>one</B>}</A>", "  return <A>{warning && <B>two</B>}</A>", &["warning"]),
            ("  return <A>{has && <B>one</B>}</A>", "  return <A>{has && <B>two</B>}</A>", &["warning"]),
            ("  return <A tone={warning ? 'red' : 'blue'} />", "  return <A tone={warning ? 'red' : 'grey'} />", &["no warning"]),
            ("  return <A pad={size === 'lg' ? 8 : 4} />", "  return <A pad={size === 'lg' ? 9 : 4} />", &["size=\"lg\""]),
            ("  if (!onClose) return null\n  return <A>one</A>", "  if (!onClose) return null\n  return <A>two</A>", &["onClose"]),
            // Any call shows these.
            ("  return <A>{value}</A>", "  return <A>{value.trim()}</A>", &[]),
            ("  return <A pad={1}>{warning}</A>", "  return <A pad={2}>{warning}</A>", &[]),
            // Added, and taken away.
            ("  return <A>\n  </A>", "  return <A>\n    {warning && <B>{warning}</B>}\n  </A>", &["warning"]),
            ("  return <A>\n    {warning && <B>{warning}</B>}\n  </A>", "  return <A>\n  </A>", &["warning"]),
            ("  return <A>\n  </A>", "  return <A>\n    <B>{warning}</B>\n  </A>", &[]),
            // The handler needs its prop; its argument does not add one.
            ("  return <A go={() => onClose?.()} />", "  return <A go={() => onClose?.call(1)} />", &["onClose"]),
            ("  return <A>{warning && onClose && <B>one</B>}</A>", "  return <A>{warning && onClose && <B>two</B>}</A>", &["onClose", "warning"]),
        ];
        for (old, new, want) in cases {
            assert_eq!(needs(old, new), want, "{old} => {new}");
        }
    }

    #[test]
    fn a_default_shows_where_the_prop_is_left_out() {
        let old = field("  return <A size={size} />");
        let e = edits(&old, &old.replace("'md'", "'sm'"));
        assert_eq!(e[0].must, [Want { prop: "size".into(), test: Test::Defaulted, default: None, required: false }]);
    }

    #[test]
    fn comments_types_and_parameters_draw_nothing() {
        let old = field("  // one\n  return <A />");
        assert!(edits(&old, &old.replace("one", "two")).is_empty());
        assert!(edits(&old, &old.replace(", onClose }", ", onClose, extra }")).is_empty());
    }

    #[test]
    fn the_object_form_and_wrapped_components_are_read() {
        let old = "export const Field = memo(forwardRef((props, ref) => {\n  const { size } = props\n  return <A>{props.warning && <B>one</B>}</A>\n}))\n";
        let e = edits(old, &old.replace("one", "two"));
        assert_eq!(e[0].must[0].prop, "warning");
        let e = edits(&old.replace("props.warning", "size"), &old.replace("props.warning", "size").replace("one", "two"));
        assert_eq!(e[0].must[0].prop, "size");
    }

    #[test]
    fn the_old_text_is_rebuilt() {
        let d = "--- a/a.ts\n+++ b/a.ts\n@@ -1,0 +2 @@\n+b\n@@ -3 +3,0 @@\n-d\n@@ -5 +5 @@\n-f\n+g\n";
        let h = &parse(d)["a.ts"];
        assert_eq!(undo("a\nb\nc\ne\ng\n", h).as_deref(), Some("a\nc\nd\ne\nf\n"));
        assert_eq!(undo("a\n", h), None);
    }

    #[test]
    fn hunks_keep_removed_lines_that_look_like_headers() {
        let h = &parse("--- a/x.tsx\n+++ b/x.tsx\n@@ -2,2 +2 @@ fn\n--- old\n-b\n+++ new\n@@ -9 +8,0 @@\n-z\n")["x.tsx"];
        assert_eq!((h[0].start, h[0].count, h[0].old.as_slice()), (2, 1, ["-- old".to_string(), "b".into()].as_slice()));
        assert_eq!((h[1].start, h[1].count), (8, 0));
    }
}
