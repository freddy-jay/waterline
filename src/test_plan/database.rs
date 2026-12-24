//! Database objects and data files in a test plan. The paths of SQL are not read, so an item says that, and names the
//! level that can test it. A table with its columns, policies, triggers, grants and later changes is one item: a
//! migration writes them apart, but a database test sees one table.

use std::collections::BTreeSet;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::paths::Form;
use super::{Ask, Item, Test};
use crate::report::Report;
use crate::system::Role;
use crate::system::sql::Kind;
use crate::test_reach;

/// The form of a node whose paths are not in any code. None for code.
pub fn form(rep: &Report, node: u32) -> Option<Form> {
    if rep.built.system.as_ref().is_some_and(|s| s.info.contains_key(&node)) {
        return Some(Form::Sql);
    }
    rep.file(rep.built.graph.node_file[node as usize]).ends_with(".json").then_some(Form::Data)
}

/// Fold each part of a database object into the item of that object, which is added when only a part changed.
pub fn fold(rep: &Report, asks: Vec<Ask>) -> Vec<Ask> {
    let Some(sys) = &rep.built.system else { return asks };
    let live: HashMap<(Kind, &str), u32> = sys.info.iter().filter(|(_, i)| i.role == Role::Def).map(|(&n, i)| ((i.kind, i.key.as_str()), n)).collect();
    let owner = |n: u32| -> Option<u32> {
        let i = sys.info.get(&n)?;
        let table = match i.kind {
            Kind::Column => i.key.rsplit_once('.').map(|(t, _)| t),
            Kind::Policy | Kind::Trigger => i.key.split_once('/').map(|(t, _)| t),
            _ if i.role == Role::Def => None,
            _ => return live.get(&(i.kind, i.key.as_str())).copied(),
        }?;
        live.get(&(Kind::Table, table)).or_else(|| live.get(&(Kind::View, table))).copied()
    };
    let mut out: Vec<Ask> = Vec::new();
    let mut at: HashMap<u32, usize> = HashMap::default();
    for a in asks {
        let head = owner(a.node);
        match (head.unwrap_or(a.node), head.is_some()) {
            (h, true) => {
                let i = *at.entry(h).or_insert_with(|| {
                    out.push(Ask { parts_only: true, ..super::ask(rep, h) });
                    out.len() - 1
                });
                out[i].parts.push(a.node);
            }
            // Its parts came first.
            (h, false) if at.contains_key(&h) => out[at[&h]].parts_only = false,
            (h, false) => {
                if sys.info.contains_key(&h) {
                    at.insert(h, out.len());
                }
                out.push(a);
            }
        }
    }
    out
}

/// What the parts add to their object's item: what they meet, and the database tests of all of them.
pub fn complete(rep: &Report, it: &mut Item, users: &[Vec<u32>]) {
    let group: HashSet<u32> = it.parts.iter().copied().chain([it.node]).collect();
    for &p in &it.parts {
        it.meets.extend(super::meets(rep, p, None, &it.tests, users));
    }
    let mut seen = HashSet::default();
    it.meets.retain(|m| !group.contains(&m.node) && seen.insert(m.node));
    let known: HashSet<u32> = it.tests.iter().map(|t| t.file).collect();
    let files: BTreeSet<u32> = group.iter().flat_map(|&n| super::own_tests(rep, n, users)).filter(|f| !known.contains(f)).collect();
    let direct = |file| Test { file, kind: test_reach::Kind::Direct, via: None, mock: None, needs: Vec::new(), cases: None };
    it.tests.splice(0..0, files.into_iter().map(direct));
    it.beside.retain(|f| !it.tests.iter().any(|t| t.file == *f && t.kind == test_reach::Kind::Direct));
}
