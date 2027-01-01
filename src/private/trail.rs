//! Code that names a private field and was not seen to send it: where the trail stops. A report that said only "nothing was
//! found" would read as safe.

use rayon::prelude::*;
use rustc_hash::FxHashSet as HashSet;

use super::flow::{Flow, Known, World};
use super::{Field, Found};

/// A declaration that names the field.
pub struct Trail {
    pub node: u32,
    /// The first line with the name.
    pub line: u32,
    /// It gives the field back, so what uses it has it.
    pub gives: bool,
    /// What uses it and was not seen to send the field either.
    pub by: Vec<u32>,
}

pub fn find(w: &World, found: &Found, removed_by: &[String], near: &HashSet<u32>, cache: &Known, texts: &[(u32, String)]) -> Vec<Trail> {
    let rep = w.rep();
    let g = &rep.built.graph;
    let field = &found.field;
    // What is on a way that was followed.
    let mut sends: HashSet<u32> = found.list.iter().flat_map(|l| std::iter::once(l.node).chain(l.through.iter().copied())).collect();
    sends.extend(found.clean.iter().flat_map(|c| std::iter::once(c.node).chain(c.through.iter().copied()).chain(c.by.iter().copied())));
    let mut known = sends.clone();
    let mut last: Vec<u32> = sends.iter().copied().collect();
    for _ in 0..3 {
        last = last.into_iter().flat_map(|n| rep.engine.deps(n).map(|d| d.0).collect::<Vec<_>>()).filter(|&n| known.insert(n)).collect();
    }
    let is_type = |n: u32| rep.built.types.contains(&n);
    let of_type = |n: u32| field.types.is_empty() || rep.engine.deps(n).any(|d| field.types.iter().any(|t| t.0 == g.node_name[d.0 as usize]));
    let one = |(f, text): &(u32, String)| -> Vec<Trail> {
        if !field.in_text(text) {
            return Vec::new();
        }
        let lines: Vec<&str> = text.lines().collect();
        let ranges = rep.built.ranges.get(w.path(*f)).map_or(&[][..], Vec::as_slice);
        let mut flow = Flow::new(w, field, removed_by, near, cache);
        let named = ranges.iter().filter_map(|(name, a, b)| {
            let line = (*a..=*b).find(|&l| lines.get(l.saturating_sub(1) as usize).is_some_and(|t| names(field, t)))?;
            let node = w.node(*f, name).filter(|&n| !is_type(n) && !sends.contains(&n) && of_type(n))?;
            // One that is sent in one place may go on in others, when it gives the field back.
            let sent = known.contains(&node);
            let gives = flow.makes(*f, name);
            if sent && !gives {
                return None;
            }
            let mut by: Vec<u32> = w.users[node as usize].iter().copied().filter(|&u| u != node && !(sent && known.contains(&u)) && !is_type(u) && !rep.built.reexports.contains(&u) && super::is_code(w.path(g.node_file[u as usize]))).collect();
            by.sort_by_cached_key(|&n| rep.decl_id(n));
            by.dedup();
            (!sent || !by.is_empty()).then_some(Trail { node, line, gives, by })
        });
        named.collect()
    };
    let mut out: Vec<Trail> = texts.par_iter().flat_map_iter(one).collect();
    out.sort_by_cached_key(|t| (!t.gives, rep.file(g.node_file[t.node as usize]).to_string(), t.line, t.node));
    out.dedup_by_key(|t| t.node);
    out
}

/// Whether a line of code has the name as a word. Comments don't count.
fn names(field: &Field, line: &str) -> bool {
    let code = line.trim_start();
    if ["//", "/*", "*"].iter().any(|c| code.starts_with(c)) {
        return false;
    }
    let code = code.split(" // ").next().unwrap_or(code);
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
    field.words().any(|w| code.match_indices(w).any(|(i, _)| !word(code[..i].chars().next_back()) && !word(code[i + w.len()..].chars().next())))
}
