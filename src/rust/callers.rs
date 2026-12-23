//! `waterline FILE.rs:name`: who uses a Rust declaration, directly and through others, across the crates of the repo.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::body::Sure;
use super::graph::{self, Graph, Reach};
use crate::config::Config;
use crate::report::{BUILD, SCHEMA, VERSION};

/// How many rows a list of the text report shows without `--all`.
const SHOWN: usize = 20;

pub fn run(cfg: &Config, targets: &[String], as_json: bool, all: bool) -> Result<()> {
    let Some(g) = graph::build(cfg)? else { bail!("no Cargo package found under {}", cfg.root.display()) };
    let mut starts = Vec::new();
    for t in targets {
        let found = g.find(t);
        if found.is_empty() {
            let file = t.find(".rs").map_or(t.as_str(), |i| &t[..i + 3]);
            if let Some((_, why)) = g.errors.iter().find(|(f, _)| f == file) {
                bail!("{file} did not parse: {why}");
            }
            bail!("{t}: no such Rust declaration. Write path/file.rs, path/file.rs:name, path/file.rs:Type::name or crate::module::name");
        }
        starts.extend(found);
    }
    starts.sort_unstable();
    starts.dedup();
    let r = g.reach(&starts);
    if as_json {
        println!("{}", serde_json::to_string_pretty(&json_of(&g, &starts, &r))?);
    } else {
        text(&g, &starts, &r, all);
    }
    Ok(())
}

/// The calls on a value of unknown type that could be a call of one of `starts`.
fn unsure<'g>(g: &'g Graph, starts: &[u32]) -> Vec<&'g super::body::Unsure> {
    let names: BTreeSet<&str> = starts.iter().map(|&n| g.names.decl(n)).filter(|d| d.has_self).map(|d| d.name.as_str()).collect();
    g.unsure.iter().filter(|u| names.contains(u.name.as_str())).collect()
}

pub fn krate(g: &Graph, nd: u32) -> &str {
    let n = &g.names;
    n.of_file[n.node_file[nd as usize] as usize].first().map_or("", |&m| &g.ws.packages[n.crates[n.modules[m].krate].package].name)
}

/// The way from a declaration that was reached down to the start: each step with the line where it uses the next.
fn chain(g: &Graph, r: &Reach, from: u32) -> Vec<Value> {
    let mut out = Vec::new();
    let mut at = Some(from);
    while let Some(nd) = at {
        let step = r.steps[&nd];
        out.push(json!({ "id": g.names.id(nd), "line": step.map(|s| g.uses[s.by as usize].line) }));
        at = step.map(|s| s.from);
    }
    out
}

fn json_of(g: &Graph, starts: &[u32], r: &Reach) -> Value {
    let row = |nd: u32| json!({ "id": g.names.id(nd), "path": g.full(nd), "kind": g.what(nd), "line": g.names.decl(nd).first, "package": krate(g, nd) });
    let users: Vec<Value> = r.order.iter().filter(|n| r.far[n] > 0).map(|&nd| {
        let mut v = row(nd);
        v["test"] = json!(g.names.decl(nd).test);
        v["distance"] = json!(r.far[&nd]);
        v["sure"] = json!(r.sure[&nd].word());
        v["chain"] = json!(chain(g, r, nd));
        v
    }).collect();
    json!({
        "schema": SCHEMA,
        "waterline": VERSION,
        "build": BUILD,
        "rust": { "packages": g.ws.packages.len(), "files": g.ws.files.len(), "declarations": g.names.node_file.len(), "ms": g.ms as u64 },
        "changed": starts.iter().map(|&n| row(n)).collect::<Vec<_>>(),
        "users": users,
        "unsure": unsure(g, starts).iter().map(|u| json!({ "id": g.names.id(u.from), "line": u.line, "name": u.name })).collect::<Vec<_>>(),
        "parse_errors": g.errors.iter().map(|(f, e)| json!({ "file": f, "error": e })).collect::<Vec<_>>(),
    })
}

fn text(g: &Graph, starts: &[u32], r: &Reach, all: bool) {
    for &s in starts.iter().take(if all { usize::MAX } else { SHOWN }) {
        println!("{}  {}  {}:{}", g.full(s), g.what(s), g.names.file(s), g.names.decl(s).first);
    }
    if starts.len() > SHOWN && !all {
        println!("+{} more declarations (--all lists them)", starts.len() - SHOWN);
    }
    let (direct, far): (Vec<u32>, Vec<u32>) = r.order.iter().copied().filter(|n| r.far[n] > 0).partition(|n| r.far[n] == 1);
    if direct.is_empty() {
        println!("\nNothing in this repo uses it.");
    }
    let limit = if all { usize::MAX } else { SHOWN };
    let more = |n: usize| {
        if n > limit {
            println!("    +{} more (--all lists them)", n - limit);
        }
    };
    let tail = |n: u32| if r.sure[&n] == Sure::Inferred { "  inferred" } else { "" };
    if !direct.is_empty() {
        println!("\nUsed directly by {}", direct.len());
        for &n in direct.iter().take(limit) {
            let at = g.uses[r.steps[&n].unwrap().by as usize].line;
            println!("    {}  {}:{at}{}", g.full(n), g.names.file(n), tail(n));
        }
        more(direct.len());
    }
    if !far.is_empty() {
        let mut by: BTreeMap<&str, usize> = BTreeMap::new();
        far.iter().for_each(|&n| *by.entry(krate(g, n)).or_default() += 1);
        let by = by.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ");
        println!("\nThrough them, {} more ({by})", far.len());
        for &n in far.iter().take(limit) {
            println!("    {}  via {}{}", g.full(n), g.full(r.steps[&n].unwrap().from), tail(n));
        }
        more(far.len());
    }
    let maybe = unsure(g, starts);
    if !maybe.is_empty() {
        println!("\nNot known: {} calls with this name, on a value whose type is not clear from the source", maybe.len());
        for u in maybe.iter().take(limit) {
            println!("    {}  {}:{}  .{}()", g.full(u.from), g.names.file(u.from), u.line, u.name);
        }
        more(maybe.len());
    }
    if !g.errors.is_empty() {
        println!("\nDid not parse: {}", g.errors.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", "));
    }
}
