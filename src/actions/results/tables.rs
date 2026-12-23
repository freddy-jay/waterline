//! The tables a declaration saves to, itself or through a database function, and the code that reads them.

use std::collections::{BTreeSet, HashSet};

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

/// The tables a declaration saves to. None when the app has no SQL to read, or no answer needed it.
pub fn saved(rep: &Report, n: u32) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    let Some(s) = &rep.built.system else { return out };
    let (mut seen, mut todo) = (HashSet::from([n]), vec![(n, 0)]);
    while let Some((n, depth)) = todo.pop() {
        for (to, _) in rep.engine.deps(n) {
            match kind(s, to) {
                Some(Kind::Table) if s.access.get(&(n, to)).is_some_and(|a| a & op::SAVE != 0) => drop(out.insert(to)),
                Some(Kind::Function) if depth < DEPTH && seen.insert(to) => todo.push((to, depth + 1)),
                _ => {}
            }
        }
    }
    out
}

/// Whether a declaration reads a third of all tables, and at least `MANY`: an export or a backup. It shows no save.
pub fn reads_most(rep: &Report, n: u32) -> bool {
    let Some(s) = &rep.built.system else { return false };
    let (mut seen, mut todo, mut tables) = (HashSet::from([n]), vec![n], 0);
    while let Some(n) = todo.pop() {
        for (to, _) in rep.engine.deps(n) {
            let read = s.access.get(&(n, to)).is_none_or(|a| a & op::READ != 0);
            match kind(s, to) {
                Some(Kind::Table) if read && seen.insert(to) => tables += 1,
                Some(Kind::Function | Kind::View) if read && seen.insert(to) => todo.push(to),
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
    let (mut seen, mut todo, mut out) = (HashSet::from([table]), vec![table], Vec::new());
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
