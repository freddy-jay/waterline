//! A key written in a table: `const TABS = { cart: { labelKey: 'tabs.cart', href: '/cart' } }`. Code that uses the
//! table for another field (`TABS[id].href`) shows no text of it, so only the declarations that read the key's own
//! field (`TABS[id].labelKey`) are followed to a screen. When none is found, as when a whole entry is passed on, every
//! user of the table is.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashSet as HashSet;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use rayon::prelude::*;

use super::{Call, line_starts, nodes_at};
use crate::report::Report;

/// The places that read one of `fields`: (position, field).
struct Reads<'s> {
    fields: &'s BTreeSet<String>,
    out: Vec<(u32, String)>,
}

impl Reads<'_> {
    fn add(&mut self, at: u32, name: &str) {
        if self.fields.contains(name) {
            self.out.push((at, name.to_string()));
        }
    }
}

impl<'a> Visit<'a> for Reads<'_> {
    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        self.add(it.property.span.start, &it.property.name);
        walk::walk_static_member_expression(self, it);
    }

    fn visit_computed_member_expression(&mut self, it: &ComputedMemberExpression<'a>) {
        if let Expression::StringLiteral(s) = &it.expression {
            self.add(s.span.start, &crate::parse::js_text(s.value));
        }
        walk::walk_computed_member_expression(self, it);
    }

    // `const { labelKey } = TABS[id]`, `({ labelKey }) => ...`
    fn visit_binding_property(&mut self, it: &BindingProperty<'a>) {
        if let Some(name) = it.key.static_name().as_ref().and_then(|n| n.as_str()) {
            self.add(it.key.span().start, name);
        }
        walk::walk_binding_property(self, it);
    }
}

/// The declarations that use each of `tables`, also through a file that only re-exports it.
fn users(rep: &Report, tables: &BTreeSet<u32>) -> BTreeMap<u32, BTreeSet<u32>> {
    let mut out: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    // What stands for a table: itself, then the re-exports of it.
    let mut stands: BTreeMap<u32, BTreeSet<u32>> = tables.iter().map(|&t| (t, BTreeSet::from([t]))).collect();
    let mut passed: HashSet<(u32, u32)> = HashSet::default();
    loop {
        let mut next: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for n in 0..rep.built.graph.node_file.len() as u32 {
            for of in rep.engine.deps(n).filter_map(|(to, _)| stands.get(&to)) {
                for &table in of {
                    if !rep.built.reexports.contains(&n) {
                        out.entry(table).or_default().insert(n);
                    } else if passed.insert((n, table)) {
                        next.entry(n).or_default().insert(table);
                    }
                }
            }
        }
        if next.is_empty() {
            return out;
        }
        stands = next;
    }
}

/// Replaces each key written in a table by one entry per declaration that reads its field.
pub fn follow(rep: &Report, calls: Vec<Call>) -> Vec<Call> {
    let fields: BTreeSet<String> = calls.iter().filter_map(|c| c.asked.field.clone()).collect();
    if fields.is_empty() {
        return calls;
    }
    let users = users(rep, &calls.iter().filter(|c| c.asked.field.is_some()).map(|c| c.node).collect());
    let files: BTreeSet<u32> = users.values().flatten().map(|&n| rep.built.graph.node_file[n as usize]).collect();
    let read = |f: u32| -> Vec<(String, u32)> {
        let path = rep.file(f);
        let src = std::fs::read_to_string(rep.cfg.root.join(path)).unwrap_or_default();
        if !fields.iter().any(|f| src.contains(f.as_str())) || !rep.built.ranges.contains_key(path) {
            return Vec::new();
        }
        let alloc = Allocator::default();
        let ret = Parser::new(&alloc, &src, SourceType::from_path(path).unwrap_or_default()).parse();
        let mut v = Reads { fields: &fields, out: Vec::new() };
        v.visit_program(&ret.program);
        let starts = line_starts(&src);
        let nodes = |at| nodes_at(rep, path, starts.partition_point(|&s| s <= at) as u32);
        v.out.into_iter().flat_map(|(at, field)| nodes(at).into_iter().map(move |n| (field.clone(), n))).collect()
    };
    // (field, declaration that reads it)
    let reads: BTreeSet<(String, u32)> = files.into_par_iter().flat_map_iter(read).collect();
    calls
        .into_iter()
        .flat_map(|c| {
            let read = |f: &String| users.get(&c.node).into_iter().flatten().filter(|&&n| reads.contains(&(f.clone(), n))).copied().collect();
            let readers: Vec<u32> = c.asked.field.as_ref().map(read).unwrap_or_default();
            if readers.is_empty() { vec![c] } else { readers.into_iter().map(|start| Call { start, ..c.clone() }).collect() }
        })
        .collect()
}
