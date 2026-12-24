//! A `const` object that only gained members (`size` got `huge`) changes nothing for code that reads the others. When
//! every use of it reads other members, or sits in a declaration this change edits anyway, the object is no change of
//! its own, and `--review` says which members nothing reads yet.
//!
//! Anything not read here (a spread, the object passed on whole, a computed key, a use that was not found) counts as
//! reading them all.

use std::collections::BTreeMap;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, SemanticBuilder};
use oxc_span::{ContentEq, GetSpan, SourceType};
use rayon::prelude::*;
use waterline_core::{INIT, TYPE_ONLY};

use crate::diff::Touched;
use crate::props::declared;
use crate::report::{Changed, Report};
use crate::resolve::Resolver;

type Keys = Vec<String>;

/// The start of the note of a changed file with such members.
pub const UNREAD: &str = "adds members that no unchanged code reads: ";

/// A `const` object that only gained members.
#[derive(Debug, Clone)]
pub struct Added {
    pub file: String,
    pub name: String,
    /// The members, by their keys from the object on.
    pub paths: Vec<Keys>,
    /// The first and last line of the declaration.
    pub lines: (u32, u32),
}

impl Added {
    /// `size.huge`
    pub fn names(&self) -> impl Iterator<Item = String> + '_ {
        self.paths.iter().map(|p| format!("{}.{}", self.name, p.join(".")))
    }
}

/// The object a statement holds in a `const` or exports as the default, with the binding when there is one.
fn held<'p, 'a>(st: &'p Statement<'a>) -> Option<(Option<&'p BindingPattern<'a>>, &'p Expression<'a>)> {
    let d = match st {
        Statement::ExportDefaultDeclaration(d) => return Some((None, d.declaration.as_expression()?)),
        Statement::ExportDeclaration(d) => &d.declaration,
        st => st.as_declaration()?,
    };
    let Declaration::VariableDeclaration(v) = d else { return None };
    match v.declarations.as_slice() {
        [d] if v.kind == VariableDeclarationKind::Const && d.type_annotation.is_none() && matches!(d.id, BindingPattern::BindingIdentifier(_)) => {
            Some((Some(&d.id), d.init.as_ref()?))
        }
        _ => None,
    }
}

/// The members `new` has and `old` has not, when that is all that differs.
pub fn added(old: &Statement, new: &Statement) -> Option<Vec<Keys>> {
    if std::mem::discriminant(old) != std::mem::discriminant(new) {
        return None;
    }
    let ((was_id, was), (id, now)) = (held(old)?, held(new)?);
    let mut out = Vec::new();
    let same_id = match (was_id, id) {
        (Some(a), Some(b)) => a.content_eq(b),
        (a, b) => a.is_none() && b.is_none(),
    };
    let only = same_id && gained(was, now, &mut Vec::new(), &mut out);
    (only && !out.is_empty() && !uses_this(now)).then_some(out)
}

/// The object inside `as const`, `satisfies T`, `Object.freeze(...)` and `StyleSheet.create(...)`, which keep its keys.
fn object<'p, 'a>(e: &'p Expression<'a>) -> Option<&'p ObjectExpression<'a>> {
    match e {
        Expression::ObjectExpression(o) => Some(o),
        Expression::ParenthesizedExpression(p) => object(&p.expression),
        Expression::TSAsExpression(a) => object(&a.expression),
        Expression::TSSatisfiesExpression(a) => object(&a.expression),
        Expression::CallExpression(c) => {
            let Expression::StaticMemberExpression(m) = &c.callee else { return None };
            let Expression::Identifier(on) = &m.object else { return None };
            let keeps = matches!((on.name.as_str(), m.property.name.as_str()), ("Object", "freeze") | ("StyleSheet", "create"));
            match c.arguments.as_slice() {
                [a] if keeps => object(a.as_expression()?),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether what is around the object is the same: `as const` on one side only is a change.
fn same_shell(a: &Expression, b: &Expression) -> bool {
    match (a, b) {
        (Expression::ObjectExpression(_), Expression::ObjectExpression(_)) => true,
        (Expression::ParenthesizedExpression(a), Expression::ParenthesizedExpression(b)) => same_shell(&a.expression, &b.expression),
        (Expression::TSAsExpression(a), Expression::TSAsExpression(b)) => {
            a.type_annotation.content_eq(&b.type_annotation) && same_shell(&a.expression, &b.expression)
        }
        (Expression::TSSatisfiesExpression(a), Expression::TSSatisfiesExpression(b)) => {
            a.type_annotation.content_eq(&b.type_annotation) && same_shell(&a.expression, &b.expression)
        }
        (Expression::CallExpression(a), Expression::CallExpression(b)) => {
            let arg = |c: &CallExpression| c.arguments.len();
            a.callee.content_eq(&b.callee)
                && arg(a) == 1
                && arg(b) == 1
                && a.arguments[0].as_expression().zip(b.arguments[0].as_expression()).is_some_and(|(a, b)| same_shell(a, b))
        }
        _ => false,
    }
}

/// Its members by key. None with a spread, a computed key or a key given twice: an added one may then replace another.
fn members<'p, 'a>(o: &'p ObjectExpression<'a>) -> Option<Vec<(String, &'p ObjectPropertyKind<'a>)>> {
    let mut out: Vec<(String, &ObjectPropertyKind)> = Vec::new();
    for p in &o.properties {
        let key = match p {
            ObjectPropertyKind::ObjectProperty(p) => &p.key,
            ObjectPropertyKind::MethodProperty(p) => &p.key,
            ObjectPropertyKind::SpreadProperty(_) => return None,
        };
        let key = key.static_name()?.as_str()?.to_string();
        if key == "__proto__" || out.iter().any(|(k, _)| *k == key) {
            return None;
        }
        out.push((key, p));
    }
    Some(out)
}

/// What a member holds; None for a method, a getter or a setter.
fn value<'p, 'a>(p: &'p ObjectPropertyKind<'a>) -> Option<&'p Expression<'a>> {
    match p {
        ObjectPropertyKind::ObjectProperty(p) => Some(&p.value),
        _ => None,
    }
}

fn gained(was: &Expression, now: &Expression, at: &mut Keys, out: &mut Vec<Keys>) -> bool {
    let (Some(a), Some(b)) = (object(was), object(now)) else { return false };
    if !same_shell(was, now) {
        return false;
    }
    let (Some(a), Some(b)) = (members(a), members(b)) else { return false };
    if !a.iter().all(|(k, _)| b.iter().any(|(n, _)| n == k)) {
        return false;
    }
    let olds: HashMap<&str, &ObjectPropertyKind> = a.iter().map(|(k, p)| (k.as_str(), *p)).collect();
    b.iter().all(|(k, p)| {
        at.push(k.clone());
        let ok = match olds.get(k.as_str()) {
            Some(old) => old.content_eq(p) || value(old).zip(value(p)).is_some_and(|(old, now)| gained(old, now, at, out)),
            None => {
                out.push(at.clone());
                inert_member(p)
            }
        };
        at.pop();
        ok
    })
}

fn inert_member(p: &ObjectPropertyKind) -> bool {
    match p {
        ObjectPropertyKind::ObjectProperty(p) => p.key.static_name().is_some() && inert(&p.value),
        ObjectPropertyKind::MethodProperty(p) => p.key.static_name().is_some(),
        ObjectPropertyKind::SpreadProperty(s) => inert(&s.argument),
    }
}

/// Making the value runs no other code.
fn inert(e: &Expression) -> bool {
    match e {
        Expression::ParenthesizedExpression(p) => inert(&p.expression),
        Expression::TSAsExpression(a) => inert(&a.expression),
        Expression::TSSatisfiesExpression(a) => inert(&a.expression),
        Expression::TSNonNullExpression(a) => inert(&a.expression),
        Expression::UnaryExpression(u) => u.operator != UnaryOperator::Delete && inert(&u.argument),
        Expression::BinaryExpression(b) => inert(&b.left) && inert(&b.right),
        Expression::LogicalExpression(b) => inert(&b.left) && inert(&b.right),
        Expression::ConditionalExpression(c) => inert(&c.test) && inert(&c.consequent) && inert(&c.alternate),
        Expression::TemplateLiteral(t) => t.expressions.iter().all(inert),
        Expression::StaticMemberExpression(m) => inert(&m.object),
        Expression::ComputedMemberExpression(m) => inert(&m.object) && inert(&m.expression),
        Expression::ArrayExpression(a) => a.elements.iter().all(|e| matches!(e, ArrayExpressionElement::Elision(_)) || e.as_expression().is_some_and(inert)),
        Expression::ObjectExpression(o) => o.properties.iter().all(inert_member),
        Expression::StringLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::RegExpLiteral(_)
        | Expression::Identifier(_)
        | Expression::ArrowFunctionExpression(_)
        | Expression::FunctionExpression(_)
        | Expression::JSXElement(_)
        | Expression::JSXFragment(_) => true,
        _ => false,
    }
}

/// A member that uses `this` may read any other.
fn uses_this(e: &Expression) -> bool {
    struct This(bool);
    impl<'a> Visit<'a> for This {
        fn visit_this_expression(&mut self, _: &ThisExpression) {
            self.0 = true;
        }
        fn visit_super(&mut self, _: &Super) {
            self.0 = true;
        }
        fn visit_expression(&mut self, it: &Expression<'a>) {
            if !self.0 {
                walk::walk_expression(self, it);
            }
        }
    }
    let mut v = This(false);
    v.visit_expression(e);
    v.0
}

/// Members nothing else reads, per file: `size.huge`.
#[derive(Default)]
pub struct Unread(BTreeMap<String, Vec<String>>);

impl Unread {
    /// Says so on the changed files.
    pub fn note(&self, changed: &mut [Changed]) {
        for c in changed {
            let Some(names) = self.0.get(&c.file) else { continue };
            let mut shown: Vec<String> = names.iter().take(8).cloned().collect();
            if names.len() > 8 {
                shown.push(format!("+{}", names.len() - 8));
            }
            c.note = Some(format!("{UNREAD}{}", shown.join(", ")));
        }
    }
}

/// Takes the objects of `added` whose new members no unchanged declaration reads out of `touched`.
/// `starts`: the declarations a set of touched lines changes.
pub fn leave_out(rep: &Report, added: Vec<Added>, touched: &mut Touched, starts: impl Fn(&Touched) -> Vec<u32>) -> Unread {
    let mut out = Unread::default();
    if added.is_empty() {
        return out;
    }
    let g = &rep.built.graph;
    let node = |a: &Added| {
        let &f = rep.built.file_index.get(&a.file)?;
        rep.engine.file_nodes[f as usize].iter().copied().find(|&n| g.node_name[n as usize] == a.name)
    };
    let nodes: Vec<(u32, Added)> = added.into_iter().filter_map(|a| Some((node(&a)?, a))).collect();
    // Per object, the declarations that read a new member, or None when some use could not be read.
    let readers = readers(rep, &nodes);
    let edited: HashSet<u32> = starts(touched).into_iter().collect();
    let own: HashSet<u32> = nodes.iter().map(|n| n.0).collect();
    for ((_, a), by) in nodes.into_iter().zip(readers) {
        // A new member read only inside another object that only gained members is left as a change.
        if !by.is_some_and(|by| by.iter().all(|r| edited.contains(r) && !own.contains(r))) {
            continue;
        }
        if let Some(Some(lines)) = touched.get_mut(&a.file) {
            lines.retain(|l| !(a.lines.0..=a.lines.1).contains(l));
        }
        out.0.entry(a.file.clone()).or_default().extend(a.names());
    }
    out
}

/// Every name an object goes by (itself and its re-exports) to its place in `nodes`, and the uses of each by file.
fn readers(rep: &Report, nodes: &[(u32, Added)]) -> Vec<Option<HashSet<u32>>> {
    let g = &rep.built.graph;
    let mut stands: HashMap<u32, usize> = nodes.iter().enumerate().map(|(i, n)| (n.0, i)).collect();
    // file -> (user, the name's node)
    let mut users: BTreeMap<u32, Vec<(u32, u32)>> = nodes.iter().map(|n| (g.node_file[n.0 as usize], Vec::new())).collect();
    let mut now: HashSet<u32> = stands.keys().copied().collect();
    while !now.is_empty() {
        let mut fresh = HashSet::default();
        for n in 0..g.node_file.len() as u32 {
            for (to, flags) in rep.engine.deps(n) {
                if flags & TYPE_ONLY != 0 || !now.contains(&to) {
                    continue;
                }
                if !rep.built.reexports.contains(&n) {
                    users.entry(g.node_file[n as usize]).or_default().push((n, to));
                } else if !stands.contains_key(&n) {
                    stands.insert(n, stands[&to]);
                    fresh.insert(n);
                }
            }
        }
        now = fresh;
    }
    let files: HashSet<String> = g.files.iter().cloned().collect();
    let resolver = Resolver::new(rep.cfg, &files);
    let users: Vec<(u32, Vec<(u32, u32)>)> = users.into_iter().collect();
    let found: Vec<Vec<(usize, Option<u32>)>> = users.par_iter().map(|(f, uses)| in_file(rep, &resolver, *f, uses, &stands, nodes)).collect();
    let mut out: Vec<Option<HashSet<u32>>> = nodes.iter().map(|_| Some(HashSet::default())).collect();
    for (i, by) in found.into_iter().flatten() {
        match (by, &mut out[i]) {
            (Some(by), Some(set)) => {
                set.insert(by);
            }
            (_, slot) => *slot = None,
        }
    }
    out
}

/// The declarations of one file that read a new member: (object, declaration), with None for one that is not known.
fn in_file(rep: &Report, resolver: &Resolver, file: u32, uses: &[(u32, u32)], stands: &HashMap<u32, usize>, nodes: &[(u32, Added)]) -> Vec<(usize, Option<u32>)> {
    let g = &rep.built.graph;
    let path = rep.file(file);
    // Every use, and the objects this file declares.
    let mut targets: Vec<u32> = uses.iter().map(|u| u.1).chain(nodes.iter().map(|n| n.0).filter(|&n| g.node_file[n as usize] == file)).collect();
    targets.sort_unstable();
    targets.dedup();
    let unknown = || targets.iter().map(|t| (stands[t], None)).collect::<Vec<_>>();
    let Ok(text) = std::fs::read_to_string(rep.cfg.root.join(path)) else { return unknown() };
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, &text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return unknown();
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let (nodes_of, scoping) = (sem.nodes(), sem.scoping());
    let decls = declared(&ret.program);
    let mut out = Vec::new();
    let mut seen: HashSet<(String, u32)> = HashSet::default();
    for &t in &targets {
        let object = &nodes[stands[&t]].1;
        for (local, inside) in locals(rep, resolver, &ret.program, file, t) {
            let Some(symbol) = scoping.get_root_binding(local.as_str().into()) else { continue };
            for r in scoping.get_resolved_references(symbol).filter(|r| !r.is_type()) {
                let at = nodes_of.kind(r.node_id()).span().start;
                let by = decls.iter().find(|d| (d.span.start..d.span.end).contains(&at)).map_or(INIT.to_string(), |d| d.name.clone());
                let hits = match read(nodes_of, r.node_id()) {
                    Read::Nothing => false,
                    Read::Members { paths, called } => {
                        // `tokens.size.small`, of `import * as tokens`. A path to another export of it is no use.
                        let paths: Vec<Keys> = match &inside {
                            Some(name) => paths.into_iter().filter(|p| p.first().is_none_or(|k| k == name)).map(|p| p.into_iter().skip(1).collect()).collect(),
                            None => paths,
                        };
                        if paths.is_empty() {
                            continue;
                        }
                        paths.into_iter().any(|mut keys| {
                            // A method the object does not declare (`size.hasOwnProperty(k)`) may look at all of what
                            // it is on.
                            if called && !has(rep, object, &keys) {
                                keys.pop();
                            }
                            object.paths.iter().any(|p| p.starts_with(&keys) || keys.starts_with(p))
                        })
                    }
                };
                seen.insert((by.clone(), t));
                if hits {
                    out.push((stands[&t], uses.iter().map(|u| u.0).find(|&n| g.node_name[n as usize] == by)));
                }
            }
        }
    }
    // A user with no use found here reaches it in a way that is not read (`import()`, `require`).
    let unseen = uses.iter().filter(|(n, t)| !seen.contains(&(g.node_name[*n as usize].clone(), *t)));
    out.extend(unseen.map(|(_, t)| (stands[t], None)));
    out
}

/// The names a file knows a declaration by. The second: it is inside a namespace, under this key.
fn locals(rep: &Report, resolver: &Resolver, program: &Program, file: u32, t: u32) -> Vec<(String, Option<String>)> {
    let g = &rep.built.graph;
    let (tf, name) = (g.node_file[t as usize], &g.node_name[t as usize]);
    if tf == file {
        return vec![(name.clone(), None)];
    }
    let mut out = Vec::new();
    let mut by_default = None;
    for st in &program.body {
        let Statement::ImportDeclaration(d) = st else { continue };
        if d.specifiers.is_none() || !resolver.resolve(rep.file(file), &crate::parse::js_text(d.source.value)).iter().any(|f| f == rep.file(tf)) {
            continue;
        }
        for s in d.specifiers.iter().flatten() {
            let (local, imported) = match s {
                ImportDeclarationSpecifier::ImportSpecifier(s) => (s.local.name.to_string(), s.imported.name().to_string()),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (s.local.name.to_string(), "default".into()),
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                    out.push((s.local.name.to_string(), Some(name.clone())));
                    continue;
                }
            };
            if imported == *name {
                out.push((local, None));
            } else if imported == "default" {
                by_default = Some((local, None));
            }
        }
    }
    if out.iter().all(|o| o.1.is_some()) {
        out.extend(by_default);
    }
    out
}

/// Whether the object declares the member at `keys`.
fn has(rep: &Report, object: &Added, keys: &[String]) -> bool {
    let Ok(text) = std::fs::read_to_string(rep.cfg.root.join(&object.file)) else { return false };
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, &text, SourceType::from_path(Path::new(&object.file)).unwrap_or_default()).parse();
    let decls = declared(&ret.program);
    let mut at = decls.iter().find(|d| d.name == object.name).and_then(|d| d.init);
    for k in keys {
        let found = at.and_then(|e| members(self::object(e)?)?.into_iter().find(|(n, _)| n == k));
        let Some((_, p)) = found else { return false };
        at = value(p);
    }
    true
}

/// What a reference to an object reads of it.
enum Read {
    /// It only exports the name: whoever imports it is a user of its own.
    Nothing,
    /// The members at these keys, whole. `called`: as a function, which gets the object it is on as `this`.
    Members { paths: Vec<Keys>, called: bool },
}

fn read(nodes: &AstNodes, at: NodeId) -> Read {
    let mut keys = Keys::new();
    let mut at = at;
    loop {
        let span = nodes.kind(at).span();
        let up = nodes.parent_id(at);
        match nodes.kind(up) {
            AstKind::ExportSpecifier(_) | AstKind::ExportDefaultDeclaration(_) if keys.is_empty() => return Read::Nothing,
            AstKind::ParenthesizedExpression(_)
            | AstKind::ChainExpression(_)
            | AstKind::TSNonNullExpression(_)
            | AstKind::TSAsExpression(_)
            | AstKind::TSSatisfiesExpression(_) => {}
            AstKind::StaticMemberExpression(m) if m.object.span() == span => keys.push(m.property.name.to_string()),
            AstKind::JSXMemberExpression(m) if m.object.span() == span => keys.push(m.property.name.to_string()),
            AstKind::ComputedMemberExpression(m) if m.object.span() == span && matches!(m.expression, Expression::StringLiteral(_)) => {
                keys.extend(crate::parse::static_string(&m.expression));
            }
            AstKind::VariableDeclarator(d) if d.init.as_ref().is_some_and(|i| i.span() == span) => {
                let paths = match taken(&d.id) {
                    Some(names) => names.into_iter().map(|n| keys.iter().cloned().chain([n]).collect()).collect(),
                    None => vec![keys],
                };
                return Read::Members { paths, called: false };
            }
            AstKind::CallExpression(c) if c.callee.span() == span => return Read::Members { called: !keys.is_empty(), paths: vec![keys] },
            _ => return Read::Members { paths: vec![keys], called: false },
        }
        at = up;
    }
}

/// The keys of `const { small, large: l } = size`. None when it may take others.
fn taken(p: &BindingPattern) -> Option<Keys> {
    let BindingPattern::ObjectPattern(o) = p else { return None };
    if o.rest.is_some() || o.properties.is_empty() {
        return None;
    }
    o.properties.iter().map(|p| Some(p.key.static_name()?.as_str()?.to_string())).collect()
}
