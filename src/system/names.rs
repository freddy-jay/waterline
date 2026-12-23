//! The names of tables, database functions and edge functions that the code does not write as a string where it calls
//! them. `.from(ORDERS)` and `.rpc(FN.save)` are followed to their constants. In `call = (name) => db.rpc(name)` the
//! name comes from whoever calls it, so `call('list_orders')` counts as a call of `list_orders` where it is written,
//! and `call` itself reaches nothing. A select kept in a constant is followed too. A name that is still not known stays None, and `link` lists it.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use waterline_core::{Graph, TYPE_ONLY};

use super::Crossing;
use super::calls::Call;
use super::joins;
use crate::config::Config;
use crate::graph::Deps;
use crate::parse::INIT;
use crate::values::{Expr, Lower, Value, Values};

/// How many functions a name is passed through: `load('orders')` calls `call(name)`, which calls `db.rpc(name)`.
const DEPTH: usize = 3;

type Ranges = HashMap<String, Vec<(String, u32, u32)>>;

/// A call whose name is not known yet.
struct Open {
    node: u32,
    call: Call,
    name: Value,
}

/// Whether the links add something to `node`: it calls the database, or a function that takes the name to call.
pub fn crosses(node: u32, deps: &Deps, code: &[Crossing]) -> bool {
    if code.iter().any(|c| c.node == node) {
        return true;
    }
    let takes: HashSet<u32> = code.iter().filter(|c| c.calls.iter().any(|c| c.name.is_none())).map(|c| c.node).collect();
    let mut seen = HashSet::from([node]);
    let mut todo = vec![node];
    for _ in 0..DEPTH {
        if takes.is_empty() {
            return false;
        }
        todo = todo.iter().flat_map(|&n| deps.get(n as usize)).flatten().map(|d| *d.0).filter(|&n| seen.insert(n)).collect();
        if todo.iter().any(|n| takes.contains(n)) {
            return true;
        }
    }
    false
}

/// Give the calls their names, and the callers of a function that takes a name the calls it makes for them.
pub fn follow(cfg: &Config, g: &Graph, ranges: &Ranges, reexports: &HashSet<u32>, deps: &Deps, code: &mut Vec<Crossing>) {
    let files: HashSet<String> = g.files.iter().cloned().collect();
    let values = Values::new(cfg, &files);
    let file = |n: u32| g.files[g.node_file[n as usize] as usize].as_str();
    let mut open: Vec<Open> = Vec::new();
    for x in code.iter_mut() {
        for c in &mut x.calls {
            let Some(e) = c.select_say.take() else { continue };
            for t in values.texts(&Value::new(e, file(x.node))) {
                c.select = std::mem::take(&mut c.select).with(joins::read(&t.head)).with(joins::read(&t.tail));
            }
        }
        x.calls.retain(|c| match &c.say {
            Some(e) => {
                open.push(Open { node: x.node, call: c.clone(), name: Value::new(e.clone(), file(x.node)) });
                false
            }
            None => true,
        });
    }
    if open.is_empty() {
        return;
    }
    let mut made: Vec<(u32, Call)> = Vec::new();
    let mut read: HashMap<&str, Vec<(u32, Value)>> = HashMap::new();
    for step in 0..=DEPTH {
        for o in std::mem::take(&mut open) {
            let texts = values.texts(&o.name);
            let (known, rest): (Vec<_>, Vec<_>) = texts.iter().partition(|t| t.whole);
            // Two names or more: one of them, not known which.
            let inferred = o.call.inferred || texts.len() > 1;
            made.extend(known.iter().map(|t| (o.node, Call { name: Some(t.head.clone()), say: None, inferred, ..o.call.clone() })));
            if rest.is_empty() {
                continue;
            }
            let wants = o.name.open();
            let mut callers = Vec::new();
            if step < DEPTH && !wants.is_empty() {
                for n in users(o.node, deps, reexports) {
                    let calls = read.entry(file(n)).or_insert_with_key(|f| calls_in(f, &std::fs::read_to_string(cfg.root.join(f)).unwrap_or_default()));
                    let of = ranges.get(file(n)).map_or(&[][..], |r| r.as_slice());
                    for (line, call) in calls.iter().filter(|c| within(of, &g.node_name[n as usize], c.0)) {
                        callers.extend(values.enter(call).iter().filter(|e| wants.iter().any(|p| e.gives(p))).map(|e| {
                            let call = Call { line: *line, whole: false, ..o.call.clone() };
                            Open { node: n, call, name: o.name.inside(e) }
                        }));
                    }
                }
            }
            if callers.is_empty() {
                made.push((o.node, Call { say: None, ..o.call }));
            }
            open.extend(callers);
        }
    }
    let mut at: HashMap<u32, usize> = code.iter().enumerate().map(|(i, x)| (x.node, i)).collect();
    for (node, call) in made {
        let i = *at.entry(node).or_insert_with(|| {
            code.push(Crossing { node, calls: Vec::new(), strings: Vec::new() });
            code.len() - 1
        });
        code[i].calls.push(call);
    }
}

/// The declarations that use `node`, by its own name or a re-export of it.
fn users(node: u32, deps: &Deps, reexports: &HashSet<u32>) -> Vec<u32> {
    let mut names = HashSet::from([node]);
    loop {
        let uses = |d: &HashMap<u32, u32>| names.iter().any(|n| d.get(n).is_some_and(|f| f & TYPE_ONLY == 0));
        let (passed_on, out): (Vec<u32>, Vec<u32>) = (0..deps.len() as u32).filter(|&n| uses(&deps[n as usize])).partition(|n| reexports.contains(n));
        let before = names.len();
        names.extend(passed_on);
        if names.len() == before {
            return out;
        }
    }
}

/// Whether a line belongs to the declaration `name` of a file whose declarations are `of`.
fn within(of: &[(String, u32, u32)], name: &str, line: u32) -> bool {
    let on = |r: &(String, u32, u32)| (r.1..=r.2).contains(&line);
    match name {
        INIT => !of.iter().any(|r| r.0 != INIT && on(r)),
        name => of.iter().any(|r| r.0 == name && on(r)),
    }
}

struct Found<'a, 'b> {
    lower: Lower<'a, 'b>,
    file: Arc<str>,
    /// Where each line starts.
    lines: Vec<u32>,
    out: Vec<(u32, Value)>,
}

impl<'a> Visit<'a> for Found<'a, '_> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if matches!(it.callee.get_inner_expression(), Expression::Identifier(_) | Expression::StaticMemberExpression(_)) && !it.arguments.is_empty() {
            let line = self.lines.partition_point(|&l| l <= it.span.start) as u32;
            let call: Expr = self.lower.called(it);
            self.out.push((line, Value::new(call, &self.file)));
        }
        walk::walk_call_expression(self, it);
    }
}

fn calls_in(file: &str, text: &str) -> Vec<(u32, Value)> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(file)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return Vec::new();
    }
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let lines = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i as u32 + 1)).collect();
    let mut f = Found { lower: Lower { nodes: sem.nodes(), scoping: sem.scoping() }, file: file.into(), lines, out: Vec::new() };
    f.visit_program(&ret.program);
    f.out
}
