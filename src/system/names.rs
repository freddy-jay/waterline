//! The names of tables, database functions and edge functions that the code does not write as a string where it calls
//! them. `.from(ORDERS)` and `.rpc(FN.save)` are followed to their constants. In `call = (name) => db.rpc(name)` the
//! name comes from whoever calls it, so `call('list_orders')` counts as a call of `list_orders` where it is written,
//! and `call` itself reaches nothing. A select kept in a constant is followed too. A name that is still
//! not known stays None, and `link` lists it.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use rustc_hash::FxHashMap;
use rayon::prelude::*;
use waterline_core::{Graph, TYPE_ONLY};

use super::Crossing;
use super::calls::Call;
use super::joins;
use crate::config::Config;
use crate::graph::Deps;
use crate::passed_text::{self, DEPTH, PassedText, Ranges};
use crate::values::{Value, Values};

/// Whether the links add something to `node`: it calls the database, or a function that takes the name to call.
pub fn crosses(node: u32, deps: &Deps, code: &[Crossing]) -> bool {
    if code.iter().any(|c| c.node == node) {
        return true;
    }
    let takes: HashSet<u32> = code.iter().filter(|c| c.calls.iter().any(|c| c.name.is_none())).map(|c| c.node).collect();
    let mut seen = HashSet::from_iter([node]);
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
    let direct = |names: &HashSet<u32>| {
        let uses = |d: &FxHashMap<u32, u32>| names.iter().any(|n| d.get(n).is_some_and(|f| f & TYPE_ONLY == 0));
        (0..deps.len() as u32).filter(|&n| uses(&deps[n as usize])).collect()
    };
    // Each may read and parse the file of a constant.
    code.par_iter_mut().flat_map_iter(|x| x.calls.iter_mut().map(|c| (x.node, c))).for_each(|(node, c)| {
        let Some(e) = c.select_say.take() else { return };
        for t in values.texts(&Value::new(e, file(node))) {
            c.select = std::mem::take(&mut c.select).with(joins::read(&t.head)).with(joins::read(&t.tail));
        }
    });
    let mut callers = PassedText::new(cfg, g, ranges, |n| passed_text::users(n, reexports, direct));
    let mut made: Vec<(u32, Call)> = Vec::new();
    for x in code.iter_mut() {
        x.calls.retain(|c| {
            let Some(e) = &c.say else { return true };
            for s in callers.texts(&values, x.node, (c.line, 0), Value::new(e.clone(), file(x.node)), |t| t.whole) {
                // Two names or more: one of them, not known which.
                let inferred = c.inferred || s.choice;
                let name = s.text.whole.then_some(s.text.head);
                made.push((s.node, Call { name, say: None, inferred, line: s.at.0, whole: c.whole && s.node == x.node, ..c.clone() }));
            }
            false
        });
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
