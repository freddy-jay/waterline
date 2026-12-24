//! The tables a declaration saves to, itself or through a database function, and the code that reads them.

use std::collections::BTreeMap;
use rustc_hash::FxHashSet as HashSet;

use crate::report::Report;
use crate::system::sql::{Kind, op};
use crate::system::{Role, SystemBuilt};

/// How many database functions may stand between the code and a table.
const DEPTH: u32 = 3;
/// Fewer tables than this are what one screen may show.
const MANY: usize = 12;

fn kind(s: &SystemBuilt, n: u32) -> Option<Kind> {
    s.info.get(&n).filter(|i| i.role == Role::Def).map(|i| i.kind)
}

/// The tables a declaration saves to, with what it does to each (`op::SAVE` bits). None when the app has no SQL to read,
/// or no answer needed it.
pub fn saved(rep: &Report, n: u32) -> BTreeMap<u32, u8> {
    walk(rep, n).0
}

/// The database functions a declaration calls, itself or through another one.
pub fn through(rep: &Report, n: u32) -> HashSet<u32> {
    walk(rep, n).1
}

fn walk(rep: &Report, n: u32) -> (BTreeMap<u32, u8>, HashSet<u32>) {
    let mut out: BTreeMap<u32, u8> = BTreeMap::new();
    let Some(s) = &rep.built.system else { return Default::default() };
    let (mut seen, mut todo) = (HashSet::from_iter([n]), vec![(n, 0)]);
    while let Some((n, depth)) = todo.pop() {
        for (to, _) in rep.engine.deps(n) {
            match kind(s, to) {
                Some(Kind::Table) => {
                    if let Some(a) = s.access.get(&(n, to)).map(|a| a & op::SAVE).filter(|&a| a != 0) {
                        *out.entry(to).or_default() |= a;
                    }
                }
                Some(Kind::Function) if depth < DEPTH && seen.insert(to) => todo.push((to, depth + 1)),
                _ => {}
            }
        }
    }
    (out, seen)
}

/// Whether a declaration reads a third of all tables, and at least `MANY`: an export or a backup. It shows no save.
pub fn reads_most(rep: &Report, n: u32) -> bool {
    let Some(s) = &rep.built.system else { return false };
    let (mut seen, mut todo, mut tables) = (HashSet::from_iter([n]), vec![n], 0);
    while let Some(n) = todo.pop() {
        for (to, _) in rep.engine.deps(n) {
            let read = || s.access.get(&(n, to)).is_none_or(|a| a & op::READ != 0);
            match kind(s, to) {
                Some(Kind::Table) if read() && seen.insert(to) => tables += 1,
                Some(Kind::Function | Kind::View) if read() && seen.insert(to) => todo.push(to),
                _ => {}
            }
        }
    }
    let all = || s.info.values().filter(|i| i.role == Role::Def && i.kind == Kind::Table).count();
    tables >= MANY && tables * 3 >= all()
}

/// The code that reads a table, itself or through a view or a database function. `users`: who uses each node.
pub fn readers(rep: &Report, table: u32, users: &[Vec<u32>]) -> Vec<u32> {
    let Some(s) = &rep.built.system else { return Vec::new() };
    let (mut seen, mut todo, mut out) = (HashSet::from_iter([table]), vec![table], Vec::new());
    while let Some(n) = todo.pop() {
        for &from in &users[n as usize] {
            // What only saves to it does not read it.
            if s.access.get(&(from, n)).is_some_and(|a| a & op::READ == 0) || !seen.insert(from) {
                continue;
            }
            match kind(s, from) {
                Some(Kind::Function | Kind::View) => todo.push(from),
                None if !s.info.contains_key(&from) => out.push(from),
                _ => {}
            }
        }
    }
    out
}
