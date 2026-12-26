//! What saves the data that a changed function returns, when that is other code: `fetchOrders` may be right and tested,
//! and its rows still be saved wrong. Followed by `actions::results::kept`.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use serde_json::{Value, json};

use super::{Form, How, Item};
use crate::actions::Actions;
use crate::actions::results::Results;
use crate::actions::results::kept::{Found, Kept, To};
use crate::report::Report;
use crate::system::sql::norm;

const FIRST: usize = 3;
/// What more places save is a helper such as one that makes ids: they are only counted.
const MANY: usize = 5;

pub(super) fn find(rep: &Report, items: &[Item]) -> Vec<Found> {
    let asked = |it: &Item| it.action.is_none() && it.form == Some(Form::Code) && rep.built.graph.node_name[it.node as usize].starts_with(|c: char| c.is_lowercase()) && !crate::actions::makes_store(rep, it.node);
    let nodes: Vec<u32> = items.iter().filter(|it| asked(it)).map(|it| it.node).collect();
    if nodes.is_empty() {
        return items.iter().map(|_| Found::default()).collect();
    }
    let (actions, files) = (Actions::default(), rep.built.graph.files.iter().cloned().collect());
    let mut found = Results::new(rep, &actions, &files).kept(&nodes).into_iter();
    items.iter().map(|it| if asked(it) { found.next().unwrap_or_default() } else { Found::default() }).collect()
}

/// One for each function: not test code, and not for a call to a database function that only reads.
pub(super) fn told(rep: &Report, mut found: Found, functions: &HashMap<String, bool>) -> Found {
    let test = |n: u32| super::in_tests(rep.file(rep.built.graph.node_file[n as usize]));
    found.stopped.retain(|&n| !test(n));
    let mut seen = HashSet::default();
    found.list.retain(|k| {
        let reads = matches!(&k.to, To::Call(How::Rpc(name)) if functions.get(&norm(name)) == Some(&false));
        !reads && !test(k.by) && !k.from.is_some_and(test) && seen.insert((k.by, k.action.clone()))
    });
    found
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

pub fn text(rep: &Report, found: &Found, all: bool) {
    let list = &found.list;
    let few = if all { usize::MAX } else { FIRST };
    let ids = list.iter().filter(|k| k.only_id).count();
    let own = list.len() - ids;
    if !all && (own > MANY || own == 0 && ids > MANY) {
        let places = match (own, ids) {
            (0, _) => format!("only an id of what this returns is saved in {ids} places"),
            (_, 0) => format!("what this returns is saved in {own} places"),
            _ => format!("what this returns is saved in {own} places, and only an id of it in {ids} more"),
        };
        println!("    {places}  {}", rep.d("--all lists them"));
        return stopped(rep, found, few);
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
        let what = if k.only_id { "only an id of what this returns" } else { "what this returns" };
        println!("    {what} is saved by {}{at}{from}  {}", id(rep, k), rep.d(&to));
    }
    if list.len() > few {
        println!("    {}", rep.d(&format!("+{} more that save what this returns (--all lists them)", list.len() - few)));
    }
    stopped(rep, found, few);
}

/// The code that the search did not reach. Only counted when a save was found nearer by, or when it is used by many.
fn stopped(rep: &Report, found: &Found, few: usize) {
    if found.stopped.is_empty() {
        return;
    }
    let n = found.stopped.len();
    if few != usize::MAX && (n > MANY || found.list.iter().any(|k| !k.only_id)) {
        let gets = if n == 1 { "function gets" } else { "functions get" };
        println!("    {}", rep.d(&format!("followed for three calls: {n} {gets} it after that (--all names them)")));
        return;
    }
    let at: Vec<String> = found.stopped.iter().map(|&n| rep.decl_id(n)).collect();
    println!("    what this returns is followed for three calls, so not into {}  {}", super::out::some(&at, few), rep.d("a save there is not named"));
}

pub fn json(rep: &Report, list: &[Kept]) -> Value {
    let g = &rep.built.graph;
    let one = |k: &Kept| {
        let store = if let To::Store(s) = k.to { Some(rep.decl_id(s)) } else { None };
        json!({ "id": id(rep, k), "file": rep.file(g.node_file[k.by as usize]), "line": line(rep, k), "to": word(&k.to), "only_id": k.only_id, "store": store, "called_from": k.from.map(|f| rep.decl_id(f)) })
    };
    list.iter().map(one).collect()
}
