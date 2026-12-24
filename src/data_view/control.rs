//! What in one declaration starts a save: the control whose handler makes it, or an effect that runs when it opens.
//! Read from the source: `<Button onPress={() => send(order)}>`, also through names of the declaration that hold or
//! call the save (`const { mutate } = useSendOrder()`, `const submit = () => mutate(order)`).

use std::collections::BTreeSet;
use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, SemanticBuilder};
use oxc_span::{GetSpan, SourceType, Span};

use crate::parse::{LATER_CALLS, is_handler_name};
use crate::surfaces::triggers::{LABELS, Label, Trigger, element_name, label_of, label_of_expr};

/// How the code names a save.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Words {
    /// Functions and hooks: `sendOrder`.
    pub names: BTreeSet<String>,
    /// Actions of a store, read from it by name: `useCart((s) => s.send)`.
    pub fields: BTreeSet<String>,
    /// Names given as text to a call that saves or sends: `.from('orders').insert(...)`, `.rpc('save_order')`.
    pub texts: BTreeSet<String>,
    /// Positions of the calls in the file, when they are known.
    pub at: Vec<u32>,
}

impl Words {
    pub fn name(n: &str) -> Words {
        Words { names: BTreeSet::from([n.to_string()]), ..Default::default() }
    }

    pub fn text(t: &str) -> Words {
        Words { texts: BTreeSet::from([t.to_string()]), ..Default::default() }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum What {
    /// The element, and the prop that holds the handler.
    Control(Trigger, String),
    /// An effect: it runs when the component opens or when what it watches changes.
    Effect,
}

#[derive(Debug, Default)]
pub struct Found {
    /// Each with its line.
    pub starts: Vec<(u32, What)>,
    /// The declaration draws something.
    pub draws: bool,
    /// The declaration gives the save to what calls it.
    pub given: bool,
}

/// Calls that save a row or run code on a server.
const SAVES: [&str; 6] = ["insert", "update", "upsert", "delete", "rpc", "invoke"];

/// What a hook gives beside the function that saves.
fn is_state(name: &str) -> bool {
    matches!(name, "data" | "error" | "status" | "loading" | "variables") || name.strip_prefix("is").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// Whether the call saves to `texts`: one of them stands in its chain or its arguments.
fn saves_to(c: &CallExpression, texts: &BTreeSet<String>) -> bool {
    let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() else { return false };
    if !SAVES.contains(&m.property.name.as_str()) {
        return false;
    }
    let first = |c: &CallExpression| matches!(c.arguments.first().and_then(|a| a.as_expression()), Some(Expression::StringLiteral(s)) if s.value.as_str().is_some_and(|v| texts.contains(v.strip_prefix("public.").unwrap_or(v))));
    if first(c) {
        return true;
    }
    let mut on = &m.object;
    loop {
        match on.get_inner_expression() {
            Expression::CallExpression(c) if first(c) => return true,
            Expression::CallExpression(c) => on = &c.callee,
            Expression::StaticMemberExpression(m) => on = &m.object,
            _ => return false,
        }
    }
}

/// The names a pattern makes, each with the field it takes.
#[derive(Default)]
struct Bound(Vec<(Option<String>, String)>);

impl<'a> Visit<'a> for Bound {
    fn visit_binding_property(&mut self, it: &BindingProperty<'a>) {
        match it.value.get_binding_identifier() {
            Some(b) => self.0.push((it.key.static_name().and_then(|k| k.as_str().map(String::from)), b.name.to_string())),
            None => walk::walk_binding_property(self, it),
        }
    }

    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        self.0.push((None, it.name.to_string()));
    }
}

struct Reader<'a, 'b> {
    nodes: &'b AstNodes<'a>,
    /// The declaration's nodes.
    own: Vec<NodeId>,
    words: Words,
    /// Where the save is named.
    hits: Vec<Span>,
}

impl<'a> Reader<'a, '_> {
    fn mark(&mut self) {
        let w = &self.words;
        self.hits = self
            .own
            .iter()
            .filter(|&&n| match self.nodes.kind(n) {
                AstKind::IdentifierReference(i) => w.names.contains(i.name.as_str()),
                AstKind::StaticMemberExpression(m) => w.fields.contains(m.property.name.as_str()),
                AstKind::CallExpression(c) => w.at.contains(&c.span.start) || saves_to(c, &w.texts),
                _ => false,
            })
            .map(|&n| self.nodes.kind(n).span())
            .collect();
    }

    fn holds(&self, s: Span) -> bool {
        self.hits.iter().any(|h| s.start <= h.start && h.end <= s.end)
    }

    /// The names inside the declaration that hold or call the save.
    fn follow(&mut self) {
        loop {
            self.mark();
            let mut add: BTreeSet<String> = BTreeSet::new();
            for &n in &self.own {
                // Only names made inside a function: the declaration itself is not one of them.
                let inside = || self.nodes.ancestor_kinds(n).any(|k| matches!(k, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)));
                match self.nodes.kind(n) {
                    AstKind::VariableDeclarator(d) if inside() => {
                        let Some(init) = &d.init else { continue };
                        let mut b = Bound::default();
                        b.visit_binding_pattern(&d.id);
                        let field = |k: &Option<String>| k.as_ref().is_some_and(|k| self.words.fields.contains(k));
                        if b.0.iter().any(|(k, _)| field(k)) {
                            add.extend(b.0.into_iter().filter(|(k, _)| field(k)).map(|(_, n)| n));
                        } else if self.holds(init.span()) {
                            add.extend(b.0.into_iter().filter(|(k, _)| !k.as_deref().is_some_and(is_state)).map(|(_, n)| n));
                        }
                    }
                    AstKind::Function(f) if f.is_declaration() && inside() && self.holds(f.span) => add.extend(f.id.iter().map(|i| i.name.to_string())),
                    _ => {}
                }
            }
            let before = self.words.names.len();
            self.words.names.extend(add);
            if self.words.names.len() == before {
                return;
            }
        }
    }

    /// The element around a node.
    fn element(&self, n: NodeId) -> Option<&JSXElement<'a>> {
        self.nodes.ancestor_kinds(n).find_map(|k| if let AstKind::JSXElement(e) = k { Some(e) } else { None })
    }

    fn starts(&self) -> Vec<(u32, What)> {
        let is_control = |n: &str| is_handler_name(n) || matches!(n, "action" | "formAction");
        let mut out = Vec::new();
        for &n in &self.own {
            match self.nodes.kind(n) {
                AstKind::JSXAttribute(a) if self.holds(a.span) => {
                    let JSXAttributeName::Identifier(name) = &a.name else { continue };
                    let Some(e) = self.element(n).filter(|_| is_control(name.name.as_str())) else { continue };
                    let Some(element) = element_name(&e.opening_element.name) else { continue };
                    out.push((e.span.start, What::Control(Trigger { element, label: label_of(e) }, name.name.to_string())));
                }
                // `{ label: 'Send', onPress: send }` in a list of buttons. One inside a handler belongs to that one.
                AstKind::ObjectProperty(p) if self.holds(p.value.span()) && p.key.static_name().is_some_and(|k| k.as_str().is_some_and(is_handler_name)) => {
                    let handler = self.nodes.ancestor_kinds(n).any(|k| matches!(k, AstKind::JSXAttribute(a) if matches!(&a.name, JSXAttributeName::Identifier(i) if is_control(i.name.as_str()))));
                    let AstKind::ObjectExpression(o) = self.nodes.parent_kind(n) else { continue };
                    // The callbacks of a mutation are no controls.
                    let label = LABELS.iter().find_map(|l| {
                        o.properties.iter().find_map(|p| match p {
                            ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|k| k == *l) => label_of_expr(&p.value),
                            _ => None,
                        })
                    });
                    if handler || label.is_none() {
                        continue;
                    }
                    let element = self.element(n).and_then(|e| element_name(&e.opening_element.name)).unwrap_or_else(|| "button".into());
                    out.push((o.span.start, What::Control(Trigger { element, label }, p.key.static_name().map(|k| k.as_str().unwrap_or_default().to_string()).unwrap_or_default())));
                }
                AstKind::CallExpression(c) if self.holds(c.span) && c.callee_name().is_some_and(|n| n.starts_with("use") && LATER_CALLS.contains(&n)) => {
                    out.push((c.span.start, What::Effect));
                }
                _ => {}
            }
        }
        out
    }
}

/// `lines`: where the declaration stands in the file, first and last.
pub fn find(path: &str, text: &str, lines: (u32, u32), words: Words) -> Found {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Found::default();
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let starts: Vec<u32> = std::iter::once(0).chain(text.bytes().enumerate().filter(|b| b.1 == b'\n').map(|b| b.0 as u32 + 1)).collect();
    let line = |pos: u32| starts.partition_point(|&s| s <= pos) as u32;
    let nodes = sem.nodes();
    let own = nodes.iter().filter(|n| (lines.0..=lines.1).contains(&line(n.kind().span().start))).map(|n| n.id()).collect();
    let mut r = Reader { nodes, own, words, hits: Vec::new() };
    r.follow();
    let draws = r.own.iter().any(|&n| matches!(nodes.kind(n), AstKind::JSXElement(_) | AstKind::JSXFragment(_)));
    let given = |n: NodeId| match nodes.kind(n) {
        AstKind::ReturnStatement(s) => s.argument.as_ref().is_some_and(|a| r.holds(a.span())) && nodes.ancestor_kinds(n).filter(|k| matches!(k, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_))).count() == 1,
        AstKind::ArrowFunctionExpression(a) => a.body.as_expression().is_some_and(|e| r.holds(e.span())) && !nodes.ancestor_kinds(n).any(|k| matches!(k, AstKind::Function(_) | AstKind::ArrowFunctionExpression(_))),
        _ => false,
    };
    let given = r.own.iter().any(|&n| given(n));
    let mut seen = HashSet::default();
    let starts = r.starts().into_iter().filter(|(at, _)| seen.insert(*at)).map(|(at, w)| (line(at), w)).collect();
    Found { starts, draws, given }
}

/// A label as written, or as the locale file has it.
pub fn label(l: &Label, locale: Option<&serde_json::Value>) -> (Option<String>, Option<String>) {
    match l {
        Label::Text(s) => (Some(s.clone()), None),
        Label::Key(k) => (locale.and_then(|v| crate::surfaces::lookup(v, k)), Some(k.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts(src: &str, words: Words) -> Vec<String> {
        let of = |w: &What| match w {
            What::Effect => "effect".to_string(),
            What::Control(t, _) => match &t.label {
                Some(Label::Text(l)) => format!("{} {l}", t.element),
                _ => t.element.clone(),
            },
        };
        find("a.tsx", src, (1, u32::MAX), words).starts.iter().map(|(_, w)| of(w)).collect()
    }

    #[test]
    fn a_save_is_followed_to_its_control() {
        for (src, want) in [
            ("function A() { return <Button title='Send' onPress={() => send(o)} />; }", "Button Send"),
            ("function A() { return <Button title='Send' onPress={send} />; }", "Button Send"),
            ("function A() { const go = async () => { await send(o); }; return <Pressable onPress={go}><Text>Go</Text></Pressable>; }", "Pressable Go"),
            ("function A() { const { mutate } = useMutation({ mutationFn: send, onSuccess: () => done() }); return <Button title='Go' onPress={() => mutate(1)} />; }", "Button Go"),
            ("function A() { const m = useMutation({ mutationFn: (o) => send(o) }); function go() { m.mutate(1); } return <form onSubmit={go} />; }", "form"),
            ("function A() { useEffect(() => { send(o); }, []); return <Text>hi</Text>; }", "effect"),
            ("function A() { const ask = () => Alert.alert('Sure?', '', [{ text: 'Yes', onPress: () => send(o) }]); return <Button title='Del' onPress={ask} />; }", "button Yes|Button Del"),
            // Others beside it.
            ("function A() { const { data } = send(); return <Button title='Open' onPress={() => open(data)} />; }", ""),
            ("function A() { send; return <Button title='Open' onPress={() => open()} />; }", ""),
        ] {
            assert_eq!(starts(src, Words::name("send")).join("|"), want, "{src}");
        }
        let add = Words { fields: BTreeSet::from(["add".to_string()]), ..Default::default() };
        for src in [
            "function A() { const add = useCart((s) => s.add); return <Button title='Add' onPress={() => add(1)} />; }",
            "function A() { const { add: put, items } = useCart(); return <><Row onPress={() => open(items)} /><Button title='Add' onPress={() => put(1)} /></>; }",
            "function A() { return <Button title='Add' onPress={() => useCart.getState().add(1)} />; }",
        ] {
            assert_eq!(starts(src, add.clone()), ["Button Add"], "{src}");
        }
        for (src, want) in [
            ("function A() { const go = () => db.from('orders').insert({ a: 1 }); return <Button title='Go' onPress={go} />; }", "Button Go"),
            ("function A() { const go = () => db.from('orders').update({ a: 1 }).eq('id', 1); return <Button title='Go' onPress={go} />; }", "Button Go"),
            ("function A() { const load = () => db.from('orders').select('*'); return <Button title='Load' onPress={load} />; }", ""),
        ] {
            assert_eq!(starts(src, Words::text("orders")).join("|"), want, "{src}");
        }
    }
}
