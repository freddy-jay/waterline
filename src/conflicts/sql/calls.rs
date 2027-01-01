//! One branch changes a database function, and another branch writes SQL that calls it: each was tried with the other's
//! old version. An object that one drops and the other still uses is a clash in any order.

use anyhow::Result;

use super::super::relies::{At, Found};
use super::super::{ANY_ORDER, Conflict, Repo};
use super::acts::{Act, Does, Kind, Word, words};
use super::{All, Older, Side, before, last, restates};

/// What `set` writes that uses what `on` changes.
pub fn find(repo: &Repo, older: &Older, on: &Side, set: &Side, all: &mut All) -> Result<()> {
    let (Some(s), Some(o)) = (set.set, on.set) else { return Ok(()) };
    let (mine, theirs) = (last(set, on), last(on, set));
    let mine: Vec<(&Act, Vec<Word>)> = mine.into_iter().filter(|a| a.does == Does::Define).map(|a| (a, words(&a.text))).collect();
    let mut hits: Vec<(&Act, &Act)> = Vec::new();
    for &y in &theirs {
        // A new table or column is no change for code that was written without it.
        if y.does == Does::Define && y.kind != Kind::Function {
            continue;
        }
        // Both define it: that is a finding of its own.
        if mine.iter().any(|(x, _)| x.same_object(y)) {
            continue;
        }
        let Some((x, words)) = mine.iter().find(|(x, w)| x.place == y.place && uses(w, y)) else { continue };
        // `drop function total(int)`, then a `total` that takes more: the call finds that one.
        if y.does == Does::Drop && theirs.iter().any(|n| n.does == Does::Define && n.kind == y.kind && n.name() == y.name() && uses(words, n)) {
            continue;
        }
        if restates(repo, older, on, y)? || restates(repo, older, set, x)? {
            continue;
        }
        let was = before(repo, older, &on.from, y)?;
        // The same text again, or one that only says where it looks for names.
        if was.is_some_and(|w| y.does == Does::Define && behaviour(&w) == behaviour(y)) {
            continue;
        }
        if y.does == Does::Drop {
            let at = |a: &Act| At(a.file.clone(), a.line);
            all.conflicts.push(Conflict::Relies(Box::new(Found::dropped(s, o, y.bare_name(), (y.shown(), at(y)), (x.shown(), at(x))))));
            continue;
        }
        hits.push((x, y));
    }
    let Some(&(x, y)) = hits.first() else { return Ok(()) };
    let (used, user) = (y.id(), x.id());
    all.lines.push((o, used.clone(), y.line));
    all.lines.push((s, user.clone(), x.line));
    // In the other branch the used one is known by its name alone: its file is not there.
    let short = used.rsplit_once(':').map_or(used.clone(), |n| n.1.to_string());
    all.conflicts.push(Conflict::BuildsOn { set: s, on: o, id: used, chain: vec![user, short], note: Some(ANY_ORDER), more: hits.len() - 1 });
    Ok(())
}

/// What to do about it, from the id of the caller and the name of what it calls.
pub fn advice(user: &str, used: &str) -> String {
    format!("no merge order helps: test {} with the new {used}", user.rsplit_once(':').map_or(user, |n| n.1))
}

/// Whether the text calls the function `y`, or names the table, view or column.
fn uses(text: &[Word], y: &Act) -> bool {
    let name = y.name();
    let is = |w: &Word, n: &str| w.text == n || w.text.strip_suffix(n).is_some_and(|q| q.ends_with('.'));
    match y.kind {
        // The first is the name of the definition itself.
        Kind::Function => text.iter().enumerate().skip(1).any(|(i, w)| {
            w.text == name && text.get(i + 1).is_some_and(|n| n.text == "(") && y.arity().is_none_or(|most| arguments(&text[i + 1..]) <= most)
        }),
        Kind::Table | Kind::View => text.iter().skip(1).any(|w| w.text == name),
        Kind::Column => {
            let Some(table) = y.table() else { return false };
            text.iter().any(|w| w.text == table) && text.iter().any(|w| is(w, y.bare_name()))
        }
        Kind::Policy | Kind::Trigger | Kind::Constraint => false,
    }
}

/// How many arguments the list that starts at the first word has.
fn arguments(t: &[Word]) -> usize {
    let (mut depth, mut commas, mut some) = (0, 0, false);
    for w in t {
        match w.text.as_str() {
            "(" | "[" => depth += 1,
            ")" | "]" => depth -= 1,
            "," if depth == 1 => commas += 1,
            _ => some = true,
        }
        if depth == 0 {
            break;
        }
    }
    if some { commas + 1 } else { 0 }
}

/// The words of a function without the clauses that change no answer: where names are looked for, and its cost. Whose
/// rights it runs with can change the rows it sees.
fn behaviour(a: &Act) -> Vec<String> {
    let all = a.words();
    let body = all.iter().position(|w| w == "$$").unwrap_or(all.len());
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let w = all[i].as_str();
        if i < body || all[i..].iter().filter(|w| *w == "$$").count() == 0 {
            match w {
                "parallel" | "cost" => {
                    i += 2;
                    continue;
                }
                "set" if all.get(i + 1).is_some_and(|w| w == "search_path") => {
                    i += 3;
                    while i < all.len() && !matches!(all[i].as_str(), "$$" | "as" | "language" | "security" | "returns") {
                        i += 1;
                    }
                    continue;
                }
                _ => {}
            }
        }
        out.push(all[i].clone());
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::acts::read;
    use super::*;

    fn one(sql: &str) -> Act {
        read("m/1.sql", sql).remove(0)
    }

    #[test]
    fn a_call_is_told_from_a_name() {
        let y = one("create function total(p int) returns int as $$ select 1 $$");
        let calls = |body: &str| uses(&words(&format!("create function f() as $$ select {body} $$")), &y);
        assert!(calls("total(1)") && calls("public.total((select a, b from c))") && calls("total()"));
        assert!(!calls("total") && !calls("x.total") && !calls("total(1, 2)") && !calls("sub_total(1)"));
    }

    #[test]
    fn a_column_that_is_dropped() {
        let y = one("alter table orders drop column note");
        let names = |sql: &str| uses(&words(sql), &y);
        assert!(names("create view v as select o.note from orders o"));
        assert!(!names("create view v as select note from lines") && !names("create view v as select id from orders"));
    }

    #[test]
    fn a_search_path_is_no_behaviour() {
        let a = one("create function t() returns int language sql as $$ select 1 $$");
        let b = one("create or replace function t() returns int language sql parallel safe set search_path = '' as $$ select 1 $$");
        assert_eq!(behaviour(&a), behaviour(&b));
        assert_ne!(behaviour(&a), behaviour(&one("create function t() returns int language sql as $$ select 2 $$")));
    }
}
