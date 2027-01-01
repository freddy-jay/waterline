//! Where code saves or sends what a function gave back.

use std::collections::{BTreeMap, BTreeSet};

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_semantic::{Scoping, SymbolId};
use oxc_span::Span;

use super::{At, Need, at_top, each, line, named};

/// A result that is newly passed on.
pub struct Sent {
    pub src: Src,
    /// The declaration that does it, and the call that takes the result.
    pub by: String,
    pub to: String,
    pub at: At,
    /// The code of `by`.
    pub text: String,
    /// The store whose action takes it.
    store: Option<String>,
}

/// The whole result of a function, or a part of it.
#[derive(Clone, PartialEq, Eq)]
pub struct Src {
    pub function: String,
    /// The part of the result: `lines` in `whole.lines`.
    member: Option<String>,
    /// A selector took that part: `useAccount((s) => s.id)`.
    picked: bool,
    /// The key that it is put under: `open` in `{ open: whole.lines }`.
    pub slot: Option<String>,
    /// Functions that it went through on the way.
    through: BTreeSet<String>,
}

impl Src {
    /// Whether it can hold a field that was in the part `inside` of the result.
    pub fn holds(&self, inside: Option<&str>) -> bool {
        match (self.member.as_deref(), inside) {
            (Some(m), Some(i)) => m == i,
            (Some(m), None) => !self.picked && m != "id" && !m.ends_with("Id") && !m.ends_with("_id"),
            (None, _) => true,
        }
    }
}

impl Sent {
    pub fn same(&self, o: &Sent) -> bool {
        (&self.src.function, &self.src.slot, &self.to) == (&o.src.function, &o.src.slot, &o.to)
    }

    /// What the rest of the code must be like for this to save the result.
    pub fn needs(&self) -> Vec<Need> {
        self.src.through.iter().cloned().map(Need::HandsOn).chain(self.store.clone().map(Need::Stored)).collect()
    }
}

/// Words that start the name of a call that saves or sends what it is given.
const SENDS: [&str; 17] = [
    "insert", "upsert", "update", "save", "send", "post", "put", "patch", "upload", "setItem", "create", "publish", "fetch", "rpc", "invoke",
    "mutate", "write",
];

/// Words that start the name of a store's action that puts nothing in.
const TAKES_OUT: [&str; 6] = ["remove", "clear", "reset", "delete", "drop", "forget"];

fn starts_with(name: &str, words: &[&str]) -> bool {
    words.iter().any(|w| name.strip_prefix(w).is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_lowercase())))
}

/// What the functions of a file save or send of the results of `names`.
pub fn read(path: &str, text: &str, names: &BTreeSet<&str>) -> Vec<Sent> {
    let mut out = Vec::new();
    each(path, text, |by, f, scoping, starts| {
        let mut r = Sends { scoping, names, holds: BTreeMap::new(), actions: BTreeMap::new(), out: Vec::new() };
        f.walk(&mut r);
        let span = f.span();
        for (src, to, store, at) in r.out {
            let text = text[span.start as usize..span.end as usize].to_string();
            out.push(Sent { src, by: by.clone(), to, at: At(path.to_string(), line(starts, at)), text, store });
        }
    });
    out
}

struct Sends<'s> {
    scoping: &'s Scoping,
    names: &'s BTreeSet<&'s str>,
    /// The variables that hold a result.
    holds: BTreeMap<SymbolId, Vec<Src>>,
    /// The variables that hold an action of a store: `const add = useQueue((s) => s.add)`.
    actions: BTreeMap<SymbolId, (String, String)>,
    out: Vec<(Src, String, Option<String>, Span)>,
}

impl Sends<'_> {
    fn symbol(&self, i: &IdentifierReference) -> Option<SymbolId> {
        self.scoping.get_reference(i.reference_id.get()?).symbol_id()
    }

    /// The results that an expression holds, whole or a part that can hold the field.
    fn from(&self, e: &Expression) -> Vec<Src> {
        match e.get_inner_expression() {
            Expression::AwaitExpression(a) => self.from(&a.argument),
            Expression::Identifier(i) => self.symbol(i).and_then(|s| self.holds.get(&s)).cloned().unwrap_or_default(),
            Expression::StaticMemberExpression(m) => {
                let name = m.property.name.as_str();
                let mut all = self.from(&m.object);
                all.retain(|s| s.slot.as_deref().is_none_or(|k| k == name));
                for s in &mut all {
                    if s.slot.take().is_none() && s.member.is_none() {
                        s.member = Some(name.to_string());
                    }
                }
                all
            }
            Expression::CallExpression(c) => self.from_call(c),
            Expression::ConditionalExpression(c) => [&c.consequent, &c.alternate].into_iter().flat_map(|e| self.from(e)).collect(),
            Expression::LogicalExpression(l) => [&l.left, &l.right].into_iter().flat_map(|e| self.from(e)).collect(),
            Expression::ObjectExpression(o) => {
                let mut all = Vec::new();
                for p in &o.properties {
                    match p {
                        ObjectPropertyKind::SpreadProperty(s) => all.extend(self.from(&s.argument)),
                        ObjectPropertyKind::ObjectProperty(p) => {
                            all.extend(self.from(&p.value).into_iter().map(|s| Src { slot: named(&p.key), ..s }));
                        }
                        _ => {}
                    }
                }
                all
            }
            Expression::ArrayExpression(l) => {
                let of = |e: &ArrayExpressionElement| match e {
                    ArrayExpressionElement::SpreadElement(s) => self.from(&s.argument),
                    e => e.as_expression().map(|e| self.from(e)).unwrap_or_default(),
                };
                l.elements.iter().flat_map(of).collect()
            }
            _ => Vec::new(),
        }
    }

    fn from_call(&self, c: &CallExpression) -> Vec<Src> {
        let first = || c.arguments.first().and_then(|a| a.as_expression()).map(|e| self.from(e)).unwrap_or_default();
        match c.callee.get_inner_expression() {
            Expression::Identifier(i) => {
                let name = i.name.as_str();
                let mut all = Vec::new();
                if at_top(self.scoping, i).is_some() {
                    all = first();
                    for s in &mut all {
                        s.through.insert(name.to_string());
                    }
                }
                if self.names.contains(name) {
                    let member = c.arguments.first().and_then(|a| first_member(a.as_expression()?));
                    all.push(Src { function: name.to_string(), picked: member.is_some(), member, slot: None, through: BTreeSet::new() });
                }
                all
            }
            _ if c.callee_name() == Some("stringify") => first(),
            _ => Vec::new(),
        }
    }

    /// The store and the action that a call starts: `useQueue.getState().add(...)`, or `add(...)` with `add` from the hook.
    fn action(&self, c: &CallExpression) -> Option<(String, String)> {
        let (store, name) = match c.callee.get_inner_expression() {
            Expression::Identifier(i) => self.actions.get(&self.symbol(i)?)?.clone(),
            Expression::StaticMemberExpression(m) => {
                let Expression::CallExpression(get) = m.object.get_inner_expression() else { return None };
                let Expression::StaticMemberExpression(g) = get.callee.get_inner_expression() else { return None };
                let Expression::Identifier(store) = g.object.get_inner_expression() else { return None };
                (g.property.name == "getState").then(|| (store.name.to_string(), m.property.name.to_string()))?
            }
            _ => return None,
        };
        (!starts_with(&name, &TAKES_OUT)).then_some((store, name))
    }
}

/// `useQueue((s) => s.add)`.
fn picked(e: &Expression) -> Option<(String, String)> {
    let Expression::CallExpression(c) = e.get_inner_expression() else { return None };
    let Expression::Identifier(store) = c.callee.get_inner_expression() else { return None };
    let name = first_member(c.arguments.first()?.as_expression()?)?;
    store.name.starts_with("use").then(|| (store.name.to_string(), name))
}

/// The part of its argument that a selector takes: `prefs` of `(s) => s.prefs.name`.
fn first_member(e: &Expression) -> Option<String> {
    let Expression::ArrowFunctionExpression(f) = e.get_inner_expression() else { return None };
    let Expression::StaticMemberExpression(m) = f.body.as_expression()?.get_inner_expression() else { return None };
    let mut m = &**m;
    while let Expression::StaticMemberExpression(o) = m.object.get_inner_expression() {
        m = o;
    }
    matches!(m.object.get_inner_expression(), Expression::Identifier(_)).then(|| m.property.name.to_string())
}

impl<'a> Visit<'a> for Sends<'_> {
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (Some(s), Some(e)) = (it.id.get_binding_identifier().and_then(|i| i.symbol_id.get()), &it.init) {
            let from = self.from(e);
            if !from.is_empty() {
                self.holds.insert(s, from);
            }
            if let Some(a) = picked(e) {
                self.actions.insert(s, a);
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let to = match self.action(it) {
            Some((store, name)) => Some((format!("{store}.{name}"), Some(store))),
            None => it.callee_name().filter(|n| !self.names.contains(n) && starts_with(n, &SENDS)).map(|n| (n.to_string(), None)),
        };
        if let Some((to, store)) = to {
            let all: Vec<Src> = it.arguments.iter().filter_map(|a| a.as_expression()).flat_map(|e| self.from(e)).collect();
            for src in all {
                self.out.push((src, to.clone(), store.clone(), it.span));
            }
        }
        walk::walk_call_expression(self, it);
    }
}
