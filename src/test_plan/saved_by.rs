//! What saves the data that a changed function returns, when that is other code: `fetchOrders` may be right and tested,
//! and its rows still be saved wrong. Followed by `actions::results::kept`.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use serde_json::{Value, json};

use super::{Form, How, Item};
use crate::actions::Actions;
use crate::actions::results::Results;
use crate::actions::results::kept::{Kept, To};
use crate::report::Report;
use crate::system::sql::norm;

const FIRST: usize = 3;
/// What more places save is a helper such as one that makes ids: they are only counted.
const MANY: usize = 5;

pub(super) fn find(rep: &Report, items: &[Item]) -> Vec<Vec<Kept>> {
    let asked = |it: &Item| it.action.is_none() && it.form == Some(Form::Code) && rep.built.graph.node_name[it.node as usize].starts_with(|c: char| c.is_lowercase()) && !crate::actions::makes_store(rep, it.node);
    let nodes: Vec<u32> = items.iter().filter(|it| asked(it)).map(|it| it.node).collect();
    if nodes.is_empty() {
        return items.iter().map(|_| Vec::new()).collect();
    }
    let (actions, files) = (Actions::default(), rep.built.graph.files.iter().cloned().collect());
    let mut found = Results::new(rep, &actions, &files).kept(&nodes).into_iter();
    items.iter().map(|it| if asked(it) { found.next().unwrap_or_default() } else { Vec::new() }).collect()
}

/// One for each function: not test code, and not for a call to a database function that only reads.
pub(super) fn told(rep: &Report, mut list: Vec<Kept>, functions: &HashMap<String, bool>) -> Vec<Kept> {
    let mut seen = HashSet::default();
    list.retain(|k| {
        let reads = matches!(&k.to, To::Call(How::Rpc(name)) if functions.get(&norm(name)) == Some(&false));
        let test = |n: u32| super::in_tests(rep.file(rep.built.graph.node_file[n as usize]));
        !reads && !test(k.by) && !k.from.is_some_and(test) && seen.insert((k.by, k.action.clone()))
    });
    list
}

fn word(to: &To) -> &'static str {
    match to {
        To::Store(_) => "store",
        To::Call(How::Database | How::Rpc(_)) => "database",
        To::Call(How::Device) => "device",
        To::Call(How::Send | How::Invoke(_)) => "request",
    }
}

fn line(rep: &Report, k: &Kept) -> Option<u32> {
    k.line.or_else(|| super::ask(rep, k.by).line)
}

fn id(rep: &Report, k: &Kept) -> String {
    format!("{}{}", rep.decl_id(k.by), k.action.as_ref().map_or(String::new(), |a| format!(".{a}")))
}

pub fn text(rep: &Report, list: &[Kept], all: bool) {
    let few = if all { usize::MAX } else { FIRST };
    if !all && list.len() > MANY {
        println!("    what this returns is saved in {} places  {}", list.len(), rep.d("--all lists them"));
        return;
    }
    for k in list.iter().take(few) {
        let to = match &k.to {
            To::Store(s) if *s == k.by => "to the store".to_string(),
            To::Store(s) => format!("to {}", rep.built.graph.node_name[*s as usize]),
            To::Call(How::Database) => "to the database".to_string(),
            To::Call(How::Rpc(n) | How::Invoke(n)) if !n.is_empty() => format!("through {n}"),
            To::Call(How::Rpc(_)) => "through a database function".to_string(),
            To::Call(How::Device) => "on the device".to_string(),
            To::Call(How::Send | How::Invoke(_)) => "with a request".to_string(),
        };
        let at = line(rep, k).map_or(String::new(), |l| format!(":{l}"));
        let from = k.from.map_or(String::new(), |f| format!(", called from {}", rep.decl_id(f)));
        println!("    what this returns is saved by {}{at}{from}  {}", id(rep, k), rep.d(&to));
    }
    if list.len() > few {
        println!("    {}", rep.d(&format!("+{} more that save what this returns (--all lists them)", list.len() - few)));
    }
}

pub fn json(rep: &Report, list: &[Kept]) -> Value {
    let g = &rep.built.graph;
    let one = |k: &Kept| {
        let store = if let To::Store(s) = k.to { Some(rep.decl_id(s)) } else { None };
        json!({ "id": id(rep, k), "file": rep.file(g.node_file[k.by as usize]), "line": line(rep, k), "to": word(&k.to), "store": store, "called_from": k.from.map(|f| rep.decl_id(f)) })
    };
    list.iter().map(one).collect()
}
