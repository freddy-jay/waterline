//! A React context as a way data takes: a provider in a shared layout gives a value, and only the screens that use the
//! context show it. The graph sees the layout, so it can only say "every screen under it".
//!
//! A provider that a screen draws itself needs none of this: what uses the value is drawn on that screen too. A value
//! that never changes (`<Compact.Provider value={true}>`) carries no data.
//!
//! Inferred, not proven: a nearer provider of the same context may give another value.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use serde_json::{Value, json};
use waterline_core::{TYPE_ONLY, Tier, Timing};

use crate::report::Report;

/// How many calls away from a provider a change may feed its value.
const DEPTH: u32 = 3;
const FIRST: usize = 6;
const FIRST_COMPACT: usize = 10;

pub struct Contexts<'r> {
    rep: &'r Report<'r>,
    /// Provider: the contexts it gives a value to.
    given: HashMap<u32, BTreeSet<u32>>,
    /// Context: the declarations that take its value.
    taken: BTreeMap<u32, BTreeSet<u32>>,
}

/// What one declaration does with the contexts it uses, by the name it has for each.
#[derive(Debug, Default, PartialEq)]
struct Uses {
    gives: BTreeSet<String>,
    takes: BTreeSet<String>,
}

/// Whether the source of a value never changes: `true`, `'left'`, `null`. No `value` at all is the same.
fn is_fixed(e: &JSXOpeningElement) -> bool {
    let value = e.attributes.iter().find_map(|a| match a {
        JSXAttributeItem::Attribute(a) if matches!(&a.name, JSXAttributeName::Identifier(n) if n.name == "value") => Some(a.value.as_ref()),
        JSXAttributeItem::SpreadAttribute(_) => Some(None),
        _ => None,
    });
    match value {
        None => true,
        Some(Some(JSXAttributeValue::ExpressionContainer(c))) => c.expression.as_expression().is_some_and(|e| e.get_inner_expression().is_literal()),
        Some(Some(_)) => true,
        Some(None) => false,
    }
}

/// `names`: what the file calls each context. `lines`: where the declaration stands.
fn read(path: &str, text: &str, names: &HashSet<String>, lines: (u32, u32)) -> Uses {
    let mut out = Uses::default();
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return out;
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let starts: Vec<u32> = std::iter::once(0).chain(text.bytes().enumerate().filter(|b| b.1 == b'\n').map(|b| b.0 as u32 + 1)).collect();
    let nodes = sem.nodes();
    for n in nodes.iter() {
        let AstKind::IdentifierReference(id) = n.kind() else { continue };
        let line = starts.partition_point(|&s| s <= id.span.start) as u32;
        if !names.contains(id.name.as_str()) || line < lines.0 || line > lines.1 {
            continue;
        }
        let name = id.name.to_string();
        let member = match nodes.parent_kind(n.id()) {
            AstKind::JSXMemberExpression(m) => Some(m.property.name.as_str()),
            AstKind::StaticMemberExpression(m) => Some(m.property.name.as_str()),
            _ => None,
        };
        let element = nodes.ancestor_kinds(n.id()).take(3).find_map(|k| if let AstKind::JSXOpeningElement(e) = k { Some(e) } else { None });
        match (member, element) {
            // The closing tag says nothing more, and neither does `Orders.displayName`.
            (Some("displayName"), _) => {}
            (Some("Provider"), Some(e)) => drop((!is_fixed(e)).then(|| out.gives.insert(name))),
            (Some("Provider"), None) if nodes.ancestor_kinds(n.id()).take(3).any(|k| matches!(k, AstKind::JSXClosingElement(_))) => {}
            (Some("Provider"), None) => drop(out.gives.insert(name)),
            (None, Some(e)) => drop((!is_fixed(e)).then(|| out.gives.insert(name))),
            (None, None) if matches!(nodes.parent_kind(n.id()), AstKind::JSXClosingElement(_)) => {}
            _ => drop(out.takes.insert(name)),
        }
    }
    out
}

impl<'r> Contexts<'r> {
    pub fn new(rep: &'r Report<'r>) -> Contexts<'r> {
        let mut out = Contexts { rep, given: HashMap::default(), taken: BTreeMap::new() };
        if rep.built.context.is_empty() {
            return out;
        }
        let g = &rep.built.graph;
        // Each declaration with the contexts it uses, through re-exports.
        let mut uses: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for n in 0..g.node_name.len() as u32 {
            if rep.built.reexports.contains(&n) || rep.built.context.contains(&n) || crate::config::is_test_file(rep.file(g.node_file[n as usize])) {
                continue;
            }
            let (mut todo, mut seen) = (vec![n], HashSet::default());
            while let Some(x) = todo.pop() {
                for (to, flags) in rep.engine.deps(x) {
                    if flags & TYPE_ONLY != 0 {
                        continue;
                    }
                    if rep.built.context.contains(&to) {
                        uses.entry(n).or_default().insert(to);
                    } else if rep.built.reexports.contains(&to) && seen.insert(to) {
                        todo.push(to);
                    }
                }
            }
        }
        for (n, contexts) in uses {
            let file = rep.file(g.node_file[n as usize]);
            let lines = rep.built.ranges.get(file).and_then(|r| r.iter().find(|r| r.0 == g.node_name[n as usize])).map_or((1, u32::MAX), |r| (r.1, r.2));
            let Ok(text) = std::fs::read_to_string(rep.cfg.root.join(file)) else { continue };
            let names = local_names(file, &text, contexts.iter().map(|&c| (c, g.node_name[c as usize].as_str())));
            let found = read(file, &text, &names.keys().cloned().collect(), lines);
            out.given.entry(n).or_default().extend(found.gives.iter().map(|x| names[x]));
            for x in &found.takes {
                out.taken.entry(names[x]).or_default().insert(n);
            }
        }
        out.given.retain(|_, c| !c.is_empty());
        out
    }

    /// Who gives a context its value, and who takes it.
    pub fn around(&self, context: u32) -> (BTreeSet<u32>, BTreeSet<u32>) {
        let givers = self.given.iter().filter(|g| g.1.contains(&context)).map(|g| *g.0).collect();
        (givers, self.taken.get(&context).cloned().unwrap_or_default())
    }

    /// The contexts a declaration gives a value to.
    fn given(&self, n: u32) -> impl Iterator<Item = u32> {
        self.given.get(&n).into_iter().flatten().copied()
    }

    /// The screens under the layouts that draw a provider.
    fn under(&self, provider: u32) -> HashSet<u32> {
        let hit = self.rep.engine.impact(&[provider]);
        hit.layouts.iter().filter(|l| l.tier == Tier::Draws).flat_map(|l| self.rep.built.graph.layouts[l.layout as usize].wraps.iter().copied()).collect()
    }

    /// The declarations that take the value a provider in a layout gives, and the screens under that layout.
    fn takers(&self, context: u32, provider: u32) -> (Vec<u32>, HashSet<u32>) {
        let takers = self.taken.get(&context).into_iter().flatten().copied().filter(|&t| t != provider).collect();
        (takers, self.under(provider))
    }

    /// The providers that `starts` are or feed, each with how many calls away it is.
    fn near(&self, starts: &[u32]) -> Vec<(u32, u32)> {
        let users = crate::test_reach::users(self.rep);
        let mut seen: HashSet<u32> = starts.iter().copied().collect();
        let mut todo: VecDeque<(u32, u32)> = starts.iter().map(|&n| (n, 0)).collect();
        let mut out = Vec::new();
        while let Some((n, calls)) = todo.pop_front() {
            if self.given.contains_key(&n) {
                out.push((n, calls));
                continue;
            }
            let name = &self.rep.built.graph.node_name[n as usize];
            // A component gives nothing to what draws it; a function gives its result.
            let gives = self.rep.built.reexports.contains(&n) || name.starts_with(|c: char| c.is_lowercase()) && name != "default";
            if gives && calls < DEPTH {
                todo.extend(users[n as usize].iter().copied().filter(|&u| seen.insert(u)).map(|u| (u, calls + 1)));
            }
        }
        out
    }
}

/// What a file calls each context: its own name, or the one an import gives it.
fn local_names<'c>(path: &str, text: &str, contexts: impl Iterator<Item = (u32, &'c str)>) -> HashMap<String, u32> {
    let mut out: HashMap<String, u32> = HashMap::default();
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    let imports: Vec<(String, String)> = ret
        .program
        .body
        .iter()
        .filter_map(|s| if let Statement::ImportDeclaration(d) = s { Some(d) } else { None })
        .flat_map(|d| d.specifiers.iter().flatten())
        .filter_map(|s| if let ImportDeclarationSpecifier::ImportSpecifier(s) = s { Some((s.imported.name().to_string(), s.local.name.to_string())) } else { None })
        .collect();
    for (c, name) in contexts {
        let local = imports.iter().find(|(i, _)| i == name).map_or(name, |(_, l)| l.as_str());
        out.insert(local.to_string(), c);
    }
    out
}

/// One context that the change gives another value.
struct Given {
    context: u32,
    provider: u32,
    calls: u32,
    /// Each screen with the declaration that takes the value on it.
    screens: Vec<(u32, u32)>,
}

#[derive(Default)]
pub struct Shown(Vec<Given>);

pub fn find(rep: &Report, starts: &[u32]) -> Shown {
    let mut out = Shown::default();
    if starts.is_empty() || rep.built.context.is_empty() {
        return out;
    }
    let contexts = Contexts::new(rep);
    for (provider, calls) in contexts.near(starts) {
        for context in contexts.given(provider) {
            let (takers, under) = contexts.takers(context, provider);
            if under.is_empty() {
                continue;
            }
            // Screen to: the length of its chain, the taker.
            let mut screens: BTreeMap<u32, (usize, u32)> = BTreeMap::new();
            for t in takers {
                for h in rep.engine.impact(&[t]).draws.iter().filter(|h| h.timing != Timing::Later && under.contains(&h.screen)) {
                    let e = screens.entry(h.screen).or_insert((h.chain.len(), t));
                    *e = (*e).min((h.chain.len(), t));
                }
            }
            out.0.push(Given { context, provider, calls, screens: screens.into_iter().map(|(s, (_, t))| (s, t)).collect() });
        }
    }
    out.0.sort_by_key(|g| (g.calls, g.context));
    out
}

fn urls(rep: &Report, g: &Given) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for u in g.screens.iter().map(|s| rep.screen_label(s.0)) {
        if !urls.contains(&u) {
            urls.push(u);
        }
    }
    urls
}

impl Shown {
    pub fn json(&self, rep: &Report, compact: bool) -> Value {
        let first = if compact { FIRST_COMPACT } else { usize::MAX };
        let screen = |&(s, taker): &(u32, u32)| {
            let mut v = if compact { json!({ "url": rep.built.graph.screens[s as usize].url }) } else { json!({ "screen": rep.screen_json(s) }) };
            v["reader"] = json!(rep.decl_id(taker));
            v
        };
        let one = |g: &Given| {
            json!({
                "id": rep.decl_id(g.context),
                "provider": rep.decl_id(g.provider),
                "calls": g.calls,
                "screens": g.screens.iter().take(first).map(screen).collect::<Vec<_>>(),
                "screens_more": g.screens.len().saturating_sub(first),
            })
        };
        self.0.iter().map(one).collect()
    }

    /// `context Orders is used on /orders, /cart`: for a change that a review only finds in a shared layout.
    pub fn lines(&self, rep: &Report) -> Vec<String> {
        let of = |g: &Given| {
            let urls = urls(rep, g);
            let more = if urls.len() > FIRST { format!(" +{} more", urls.len() - FIRST) } else { String::new() };
            let on = if urls.is_empty() { "no screen found".into() } else { urls.into_iter().take(FIRST).collect::<Vec<_>>().join(", ") };
            format!("context {} is used on (inferred): {on}{more}", rep.built.graph.node_name[g.context as usize])
        };
        self.0.iter().take(FIRST).map(of).collect()
    }

    pub fn text(&self, rep: &Report, all: bool) {
        if self.0.is_empty() {
            return;
        }
        let first = if all { usize::MAX } else { FIRST };
        println!("\n{}", rep.b("Who uses the context value it gives (inferred)"));
        for g in self.0.iter().take(first) {
            let name = |n: u32| &rep.built.graph.node_name[n as usize];
            println!("  {}  {}", name(g.context), rep.d(&format!("from {}", rep.decl_id(g.provider))));
            let urls = urls(rep, g);
            if urls.is_empty() {
                println!("    {}", rep.d("no screen under its layout found that uses it"));
                continue;
            }
            let more = if urls.len() > first { format!(" +{} more", urls.len() - first) } else { String::new() };
            println!("    used on {}{more}", urls.into_iter().take(first).collect::<Vec<_>>().join(", "));
        }
        if self.0.len() > first {
            println!("  {}", rep.d(&format!("+{} more (--all lists them)", self.0.len() - first)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_gives_and_a_hook_takes() {
        let uses = |src: &str| {
            let u = read("a.tsx", src, &HashSet::from_iter(["Orders".to_string()]), (1, u32::MAX));
            (!u.gives.is_empty(), !u.takes.is_empty())
        };
        for (src, want) in [
            ("const P = ({ v, children }) => <Orders.Provider value={v}>{children}</Orders.Provider>;", (true, false)),
            ("const P = ({ v, children }) => <Orders value={v}>{children}</Orders>;", (true, false)),
            ("const P = ({ v }) => createElement(Orders.Provider, { value: v });", (true, false)),
            ("const P = () => <Orders.Provider value={{ a: 1 }} />;", (true, false)),
            ("const P = () => <Orders.Provider value={true} />;", (false, false)),
            ("const P = () => <Orders value=\"left\" />;", (false, false)),
            ("const u = () => useContext(Orders);", (false, true)),
            ("const u = () => use(Orders);", (false, true)),
            ("const S = () => <Orders.Consumer>{(o) => o}</Orders.Consumer>;", (false, true)),
            ("Orders.displayName = 'Orders';", (false, false)),
        ] {
            assert_eq!(uses(src), want, "{src}");
        }
    }
}
