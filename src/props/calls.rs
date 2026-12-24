//! What each caller of a component passes it, read from the files that use it.

use std::collections::BTreeMap;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use rayon::prelude::*;
use waterline_core::TYPE_ONLY;

use super::{Lit, Val, edit};
use crate::report::Report;
use crate::resolve::Resolver;

/// One use of a component in a declaration.
#[derive(Debug, Clone)]
pub struct Call {
    /// The declaration that holds it.
    pub node: u32,
    pub file: String,
    pub line: u32,
    props: HashMap<String, Val>,
    /// It may pass props it does not name: a spread, or a use that is not an element.
    open: bool,
}

impl Call {
    pub fn gives(&self, prop: &str) -> Val {
        self.props.get(prop).cloned().unwrap_or(if self.open { Val::Unsure } else { Val::Absent })
    }
}

/// The value of an expression as written.
pub(super) fn value(e: &Expression) -> Val {
    match e.without_parentheses() {
        Expression::StringLiteral(s) => Val::Lit(Lit::Str(crate::parse::js_text(s.value))),
        Expression::NumericLiteral(n) => Val::Lit(Lit::Num(n.value)),
        Expression::BooleanLiteral(b) => Val::Lit(Lit::Bool(b.value)),
        Expression::NullLiteral(_) => Val::Null,
        Expression::Identifier(i) if i.name == "undefined" => Val::Undefined,
        e @ Expression::TemplateLiteral(_) => crate::parse::static_string(e).map_or(Val::Dynamic, |s| Val::Lit(Lit::Str(s))),
        Expression::ObjectExpression(_)
        | Expression::ArrayExpression(_)
        | Expression::ArrowFunctionExpression(_)
        | Expression::FunctionExpression(_)
        | Expression::JSXElement(_)
        | Expression::JSXFragment(_) => Val::Solid,
        Expression::TSAsExpression(a) => value(&a.expression),
        Expression::TSSatisfiesExpression(a) => value(&a.expression),
        Expression::TSNonNullExpression(a) => value(&a.expression),
        _ => Val::Dynamic,
    }
}

/// `memo(X)`, `forwardRef(X)`, `observer(X)`: the component under the same props.
pub(super) fn passes_through(c: &CallExpression) -> bool {
    let name = match c.callee.without_parentheses() {
        Expression::Identifier(i) => i.name.as_str(),
        Expression::StaticMemberExpression(m) => m.property.name.as_str(),
        _ => return false,
    };
    matches!(name, "memo" | "forwardRef" | "observer")
}

/// A use found in a file: (start, the target's place, props, open).
type Use = (u32, usize, HashMap<String, Val>, bool);

struct Finder<'n> {
    /// Local name to the target's place.
    names: &'n HashMap<String, usize>,
    /// Per declaration, the names its own props bind: handing one on says nothing about what its caller passed.
    own: HashMap<u32, HashSet<String>>,
    /// The start of the top-level statement the walk is in.
    top: u32,
    uses: Vec<Use>,
}

/// The name an expression starts from: `item` in `item.label ?? ''` is not followed, `item.label` is.
fn head<'e>(e: &'e Expression) -> Option<&'e str> {
    match e.without_parentheses() {
        Expression::Identifier(i) => Some(i.name.as_str()),
        Expression::StaticMemberExpression(m) => head(&m.object),
        Expression::ComputedMemberExpression(m) => head(&m.object),
        Expression::TSNonNullExpression(n) => head(&n.expression),
        Expression::TSAsExpression(n) => head(&n.expression),
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::StaticMemberExpression(m) => head(&m.object),
            ChainElement::ComputedMemberExpression(m) => head(&m.object),
            _ => None,
        },
        _ => None,
    }
}

impl Finder<'_> {
    fn props(&self, el: &JSXElement) -> (HashMap<String, Val>, bool) {
        let mut props: HashMap<String, Val> = HashMap::default();
        let mut open = false;
        let own = self.own.get(&self.top);
        for a in &el.opening_element.attributes {
            match a {
                JSXAttributeItem::SpreadAttribute(_) => {
                    open = true;
                    // The spread may set again what came before it.
                    props.values_mut().for_each(|v| *v = Val::Unsure);
                }
                JSXAttributeItem::Attribute(a) => {
                    let JSXAttributeName::Identifier(id) = &a.name else { continue };
                    let v = match &a.value {
                        None => Val::Lit(Lit::Bool(true)),
                        Some(JSXAttributeValue::StringLiteral(s)) => Val::Lit(Lit::Str(crate::parse::js_text(s.value))),
                        Some(JSXAttributeValue::ExpressionContainer(c)) => match c.expression.as_expression() {
                            Some(e) if head(e).is_some_and(|h| own.is_some_and(|o| o.contains(h))) => Val::Unsure,
                            Some(e) => value(e),
                            None => Val::Absent,
                        },
                        Some(_) => Val::Solid,
                    };
                    props.insert(id.name.to_string(), v);
                }
            }
        }
        let text_only = |c: &JSXChild| matches!(c, JSXChild::Text(t) if t.value.as_str().trim().is_empty());
        if el.children.iter().any(|c| !text_only(c)) {
            let v = if el.children.iter().any(|c| matches!(c, JSXChild::Element(_) | JSXChild::Text(_)) && !text_only(c)) { Val::Solid } else { Val::Dynamic };
            props.insert("children".into(), v);
        }
        (props, open)
    }
}

impl<'a> Visit<'a> for Finder<'_> {
    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        if let JSXElementName::IdentifierReference(id) = &it.opening_element.name
            && let Some(&t) = self.names.get(id.name.as_str())
        {
            let (props, open) = self.props(it);
            self.uses.push((it.span.start, t, props, open));
        } else {
            self.visit_jsx_element_name(&it.opening_element.name);
        }
        for a in &it.opening_element.attributes {
            self.visit_jsx_attribute_item(a);
        }
        for c in &it.children {
            self.visit_jsx_child(c);
        }
    }
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        // `renderItem={Field}`, `createElement(Field, props)`: it is drawn, with props not read here.
        if let Some(&t) = self.names.get(it.name.as_str()) {
            self.uses.push((it.span.start, t, HashMap::default(), true));
        }
    }
    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        // `Field.displayName = ...` draws nothing.
        if !matches!(&it.object, Expression::Identifier(_)) {
            walk::walk_static_member_expression(self, it);
        }
    }
    fn visit_ts_type(&mut self, _: &TSType<'a>) {}
}

/// What one file says about the targets it uses.
#[derive(Default)]
struct FileCalls {
    /// (target, call)
    calls: Vec<(u32, Call)>,
    /// Declarations that are a target under the same props: (declaration, target).
    same: Vec<(u32, u32)>,
}

/// The calls of each of `nodes`, through re-exports and `memo`. A caller that no call was found for (`<UI.Field />`,
/// `lazy`) counts as one open call.
pub fn find(rep: &Report, nodes: &[u32]) -> HashMap<u32, Vec<Call>> {
    let g = &rep.built.graph;
    let files: HashSet<String> = g.files.iter().cloned().collect();
    let resolver = Resolver::new(rep.cfg, &files);
    // Every name a changed component goes by, to that component.
    let mut stands: HashMap<u32, u32> = nodes.iter().map(|&n| (n, n)).collect();
    let mut fresh: Vec<u32> = nodes.to_vec();
    let mut out: HashMap<u32, Vec<Call>> = HashMap::default();
    while !fresh.is_empty() {
        let now: HashSet<u32> = fresh.drain(..).collect();
        // file -> (caller, what it uses)
        let mut users: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
        for n in 0..g.node_file.len() as u32 {
            for (to, flags) in rep.engine.deps(n) {
                if flags & TYPE_ONLY != 0 || !now.contains(&to) {
                    continue;
                }
                if !rep.built.reexports.contains(&n) {
                    users.entry(g.node_file[n as usize]).or_default().push((n, to));
                } else if !stands.contains_key(&n) {
                    stands.insert(n, stands[&to]);
                    fresh.push(n);
                }
            }
        }
        let users: Vec<(u32, Vec<(u32, u32)>)> = users.into_iter().collect();
        let read: Vec<FileCalls> = users.par_iter().map(|(f, uses)| in_file(rep, &resolver, *f, uses)).collect();
        for r in read {
            for (n, to) in r.same {
                if !stands.contains_key(&n) {
                    stands.insert(n, stands[&to]);
                    fresh.push(n);
                }
            }
            for (to, c) in r.calls {
                out.entry(stands[&to]).or_default().push(c);
            }
        }
    }
    out
}

fn in_file(rep: &Report, resolver: &Resolver, file: u32, uses: &[(u32, u32)]) -> FileCalls {
    let g = &rep.built.graph;
    let path = rep.file(file);
    let mut out = FileCalls::default();
    let unread = |n: u32| Call { node: n, file: path.to_string(), line: rep.line_of(n).unwrap_or(1), props: HashMap::default(), open: true };
    let all_unread = || FileCalls { calls: uses.iter().map(|&(n, to)| (to, unread(n))).collect(), same: Vec::new() };
    let Ok(text) = std::fs::read_to_string(rep.cfg.root.join(path)) else { return all_unread() };
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, &text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return all_unread();
    }
    let mut targets: Vec<u32> = uses.iter().map(|u| u.1).collect();
    targets.sort_unstable();
    targets.dedup();
    let mut names: HashMap<String, usize> = HashMap::default();
    for (i, &t) in targets.iter().enumerate() {
        let (tf, name) = (g.node_file[t as usize], &g.node_name[t as usize]);
        if tf == file {
            names.insert(name.clone(), i);
            continue;
        }
        let mut by_default = None;
        let mut named = false;
        for st in &ret.program.body {
            let Statement::ImportDeclaration(d) = st else { continue };
            for s in d.specifiers.iter().flatten() {
                let (local, imported) = match s {
                    ImportDeclarationSpecifier::ImportSpecifier(s) => (s.local.name.to_string(), s.imported.name().to_string()),
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (s.local.name.to_string(), "default".into()),
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => continue,
                };
                if (imported != *name && imported != "default") || !resolver.resolve(path, &crate::parse::js_text(d.source.value)).iter().any(|f| f == rep.file(tf)) {
                    continue;
                }
                if imported == *name {
                    names.insert(local, i);
                    named = true;
                } else {
                    by_default = Some(local);
                }
            }
        }
        if let Some(l) = by_default.filter(|_| !named) {
            names.insert(l, i);
        }
    }
    let line_starts: Vec<u32> = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let mut find = Finder { names: &names, own: HashMap::default(), top: 0, uses: Vec::new() };
    // The declaration each top-level statement (or declarator) makes, by the span it covers.
    let mut owners: Vec<(u32, u32, u32)> = Vec::new();
    let callers: HashMap<&str, u32> = uses.iter().map(|&(n, _)| (g.node_name[n as usize].as_str(), n)).collect();
    for d in edit::declared(&ret.program) {
        let Some(&n) = callers.get(d.name.as_str()) else { continue };
        if let Some(Expression::CallExpression(c)) = d.init
            && passes_through(c)
            && let Some(Expression::Identifier(id)) = c.arguments.first().and_then(|a| a.as_expression())
            && let Some(&t) = names.get(id.name.as_str())
        {
            out.same.push((n, targets[t]));
            continue;
        }
        owners.push((d.span.start, d.span.end, n));
        find.own.insert(d.span.start, d.component().map(edit::bound_names).unwrap_or_default());
    }
    for st in &ret.program.body {
        if matches!(st, Statement::ImportDeclaration(_)) {
            continue;
        }
        let s = st.span();
        // `const A = ..., B = ...`: the declarators share a statement, so their props are read together.
        find.top = owners.iter().find(|o| o.0 >= s.start && o.1 <= s.end).map_or(u32::MAX, |o| o.0);
        find.visit_statement(st);
    }
    let same: HashSet<u32> = out.same.iter().map(|s| s.0).collect();
    let mut found: HashSet<(u32, u32)> = HashSet::default();
    for (pos, t, props, open) in find.uses {
        let Some(&(_, _, n)) = owners.iter().find(|o| pos >= o.0 && pos < o.1) else { continue };
        found.insert((n, targets[t]));
        let line = line_starts.partition_point(|&s| s <= pos) as u32;
        out.calls.push((targets[t], Call { node: n, file: path.to_string(), line, props, open }));
    }
    for &(n, to) in uses {
        if !same.contains(&n) && !found.contains(&(n, to)) {
            out.calls.push((to, unread(n)));
        }
    }
    out
}
