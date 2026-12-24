//! A text that a function is given by whoever calls it: in `const call = (name) => db.rpc(name)`, the name is written
//! where `call('list_orders')` is. So the text belongs to that code, and `call` itself says nothing.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;
use std::sync::Arc;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use waterline_core::Graph;

use crate::config::Config;
use crate::parse::INIT;
use crate::values::{Expr, Lower, Text, Value, Values};

/// How many functions a text is passed through: `load('orders')` calls `call(name)`, which calls `db.rpc(name)`.
pub const DEPTH: usize = 3;

pub type Ranges = HashMap<String, Vec<(String, u32, u32)>>;

/// Where a text is written.
pub struct Site {
    pub node: u32,
    /// The line, and the byte.
    pub at: (u32, u32),
    pub text: Text,
    /// One of several it can be.
    pub choice: bool,
}

pub struct PassedText<'a> {
    cfg: &'a Config,
    g: &'a Graph,
    ranges: &'a Ranges,
    /// The declarations that use one, by its own name or a re-export of it.
    users: Box<dyn Fn(u32) -> Vec<u32> + 'a>,
    /// The calls of the files read so far, with where they are.
    read: HashMap<&'a str, Vec<((u32, u32), Value)>>,
}

impl<'a> PassedText<'a> {
    pub fn new(cfg: &'a Config, g: &'a Graph, ranges: &'a Ranges, users: impl Fn(u32) -> Vec<u32> + 'a) -> PassedText<'a> {
        PassedText { cfg, g, ranges, users: Box::new(users), read: HashMap::default() }
    }

    fn file(&self, n: u32) -> &'a str {
        &self.g.files[self.g.node_file[n as usize] as usize]
    }

    /// What `value`, an expression `at` a line and a byte of `node`, can be, and where each is written. `enough`: whether a text is
    /// known well enough to stop at. There is always one; a text that is not `enough` could not be found.
    pub fn texts(&mut self, values: &Values, node: u32, at: (u32, u32), value: Value, enough: fn(&Text) -> bool) -> Vec<Site> {
        let mut out = Vec::new();
        let mut open = vec![(node, at, value)];
        for step in 0..=DEPTH {
            for (node, at, value) in std::mem::take(&mut open) {
                let texts = values.texts(&value);
                let choice = texts.len() > 1;
                let (known, rest): (Vec<Text>, Vec<Text>) = texts.into_iter().partition(enough);
                out.extend(known.into_iter().map(|text| Site { node, at, text, choice }));
                let Some(text) = rest.into_iter().next() else { continue };
                let wants = value.open();
                let mut callers = Vec::new();
                if step < DEPTH && !wants.is_empty() {
                    for n in (self.users)(node) {
                        let (file, name) = (self.file(n), &self.g.node_name[n as usize]);
                        let cfg = self.cfg;
                        let calls = self.read.entry(file).or_insert_with(|| calls_in(file, &std::fs::read_to_string(cfg.root.join(file)).unwrap_or_default()));
                        let of = self.ranges.get(file).map_or(&[][..], |r| r.as_slice());
                        for (at, call) in calls.iter().filter(|c| within(of, name, c.0.0)) {
                            callers.extend(values.enter(call).iter().filter(|e| wants.iter().any(|p| e.gives(p))).map(|e| (n, *at, value.inside(e))));
                        }
                    }
                }
                if callers.is_empty() {
                    out.push(Site { node, at, text, choice });
                }
                open.extend(callers);
            }
        }
        out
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

/// `node` and the re-exports that stand for it, then what uses one of them. `direct`: what uses one of a set, itself.
pub fn users(node: u32, reexports: &HashSet<u32>, direct: impl Fn(&HashSet<u32>) -> Vec<u32>) -> Vec<u32> {
    let mut names = HashSet::from_iter([node]);
    loop {
        let (passed_on, out): (Vec<u32>, Vec<u32>) = direct(&names).into_iter().partition(|n| reexports.contains(n));
        let before = names.len();
        names.extend(passed_on);
        if names.len() == before {
            return out;
        }
    }
}

struct Found<'a, 'b> {
    lower: Lower<'a, 'b>,
    file: Arc<str>,
    /// Where each line starts.
    lines: Vec<u32>,
    out: Vec<((u32, u32), Value)>,
}

impl<'a> Visit<'a> for Found<'a, '_> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if matches!(it.callee.get_inner_expression(), Expression::Identifier(_) | Expression::StaticMemberExpression(_)) && !it.arguments.is_empty() {
            let line = self.lines.partition_point(|&l| l <= it.span.start) as u32;
            let call: Expr = self.lower.called(it);
            self.out.push(((line, it.span.start), Value::new(call, &self.file)));
        }
        walk::walk_call_expression(self, it);
    }
}

fn calls_in(file: &str, text: &str) -> Vec<((u32, u32), Value)> {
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
