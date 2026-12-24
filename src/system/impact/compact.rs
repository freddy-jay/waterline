//! `--impact --json --compact`: the direct answer on one line, for an agent's context. What the change reaches and
//! uses directly is listed in full, without chains; every bucket left out is a count, so none reads as empty.

use super::*;
use crate::system::Role;

/// How many unknown calls and shared modules are listed before `*_more` counts the rest.
const LISTED: usize = 10;

/// `changed` is as in the full answer; `skipped` is how many changed files are not in the graph.
pub fn json(rep: &Report, imp: &Impact, changed: Value, skipped: usize) -> Value {
    let none = HashSet::default();
    let inferred = rep.built.system.as_ref().map_or(&none, |s| &s.inferred);
    let g = Graph::new(rep, inferred);
    let hits = |s: Sure| imp.hits.iter().filter(|h| h.sure == s).count();
    let direct_hit = |h: &Hit| {
        // For a screen both would only repeat its URL.
        let (who, check) = match h.at {
            At::Screen(_) => (Value::Null, Value::Null),
            At::Entry(_) => (json!(who(rep, h.at, &callers(rep, &g, h.at))), json!(check(rep, h.at))),
        };
        json!({
            "target": hit_target(rep, h),
            "kind": kind_of(rep, h.at),
            "name": name_of(rep, h.at),
            "sure": h.sure.word(),
            "does": does_json(h.does),
            "roles": roles(rep, &h.chain),
            "who": who,
            "check": check,
        })
    };
    let info = |n: u32| rep.built.system.as_ref().and_then(|s| s.info.get(&n));
    let (shared, direct): (Vec<&Dep>, Vec<&Dep>) = imp.depends.iter().partition(|d| d.sure == Sure::Shared);
    // Grants, alters and other later statements about an object: counted, as in the text.
    let (statements, defs): (Vec<&Dep>, Vec<&Dep>) = direct.into_iter().partition(|d| info(d.node).is_some_and(|i| i.role == Role::Change));
    let direct_dep = |d: &&Dep| {
        json!({
            "target": dep_target(rep, d.node),
            "id": rep.decl_id(d.node),
            "kind": info(d.node).map_or("entry", |i| i.kind.word()),
            "sure": d.sure.word(),
        })
    };

    // The shared modules the indirect buckets go through: the targets to ask about next.
    let mut hubs: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
    let hub = |chain: &[u32]| chain.iter().copied().find(|&n| rep.engine.is_hub(n));
    for n in imp.hits.iter().filter(|h| h.sure == Sure::Shared).filter_map(|h| hub(&h.chain)) {
        hubs.entry(n).or_default().0 += 1;
    }
    for n in shared.iter().filter_map(|d| hub(&d.chain)) {
        hubs.entry(n).or_default().1 += 1;
    }
    let mut hubs: Vec<(u32, (usize, usize))> = hubs.into_iter().collect();
    hubs.sort_by_key(|&(n, (a, b))| (std::cmp::Reverse(a + b), n));

    let tests: Vec<&TestHit> = imp.tests.iter().filter(|t| t.sure <= Sure::Inferred).collect();
    let files: Vec<String> = tests.iter().map(|t| rep.file(rep.built.graph.node_file[t.node as usize]).to_string()).collect();
    let wanted = to_run(rep, imp, tests.iter().copied());
    let run = commands(rep, wanted.clone());
    let without = wanted.iter().filter(|f| !run.iter().any(|(_, files)| files.contains(f))).count();

    json!({
        "schema": crate::report::SCHEMA, "waterline": crate::report::VERSION, "build": crate::report::BUILD,
        "changed": changed,
        "skipped": skipped,
        "could_break": imp.hits.iter().filter(|h| h.sure <= Sure::Inferred).map(direct_hit).collect::<Vec<_>>(),
        "layouts": layouts::compact(rep, &imp.layouts),
        "refreshes": imp.refreshes.json(rep, true),
        "contexts": imp.contexts.json(rep, true),
        "fills": imp.fills.json(rep, true),
        "kept": imp.kept.json(rep, true),
        "passes": imp.passes.json(rep, true),
        "through_shared_state": hits(Sure::Shared),
        "types_only": hits(Sure::Types),
        "verify": {
            "test_files": imp.test_total,
            "tests": tests.iter().zip(&files).map(|(t, f)| json!({ "file": f, "sure": t.sure.word() })).collect::<Vec<_>>(),
            "tests_through_shared_state": imp.tests.len() - tests.len(),
            "mocked": imp.mocked.len(),
            "guards": imp.guards.json(rep),
            "playwright": imp.playwright.list.len(),
            "run": run.into_iter().map(|(command, _)| json!({ "command": command })).collect::<Vec<_>>(),
            "tests_without_command": without,
        },
        "depends_on": defs.iter().map(direct_dep).collect::<Vec<_>>(),
        "depends_on_statements": statements.len(),
        "depends_through_shared_state": shared.len(),
        "shared_state": hubs.iter().take(LISTED).map(|&(n, (up, down))| json!({
            "id": rep.decl_id(n), "could_break": up, "depends_on": down,
        })).collect::<Vec<_>>(),
        "shared_state_more": hubs.len().saturating_sub(LISTED),
        "unknown": imp.unknown.iter().take(LISTED).map(|(n, why)| json!({ "at": rep.decl_id(*n), "why": why })).collect::<Vec<_>>(),
        "unknown_more": imp.unknown.len().saturating_sub(LISTED),
    })
}

/// What `waterline --impact` takes to ask about an entry point: a screen's route file, or `entry:NAME`.
fn hit_target(rep: &Report, h: &Hit) -> String {
    match h.at {
        At::Screen(_) => rep.file(rep.built.graph.node_file[h.chain[0] as usize]).to_string(),
        At::Entry(_) => format!("entry:{}", name_of(rep, h.at)),
    }
}

/// The same for a dependency: `db:save_item` (every overload), `db:table profiles`, `db:profiles.name`, `entry:NAME`.
/// Its `id` names a declaration in a migration, which is not a target.
fn dep_target(rep: &Report, n: u32) -> String {
    let Some(s) = &rep.built.system else { return rep.decl_id(n) };
    match s.info.get(&n) {
        Some(i) => match i.kind {
            Kind::Function => format!("db:{}", i.key.rsplit_once('/').map_or(i.key.as_str(), |(name, _)| name)),
            Kind::Column => format!("db:{}", i.key),
            k => format!("db:{} {}", k.word(), i.key),
        },
        None => s.entries.iter().find(|e| e.node == n).map_or_else(|| rep.decl_id(n), |e| format!("entry:{}", e.name)),
    }
}
