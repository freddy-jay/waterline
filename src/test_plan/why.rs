//! Why a database function returns without saving (`returns`), as far as the source says: it tells the caller, it was
//! done already, or there was nothing to do. What is left is worth a look first: the caller gets an answer that looks
//! as if it had worked.

use std::collections::{HashMap, HashSet};

use crate::system::sql::{Tok, Token, is_keyword, norm, op, save_at, tokens, word};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// Nothing says it.
    Unsaid,
    /// The answer says so: `false`, a reason.
    Told,
    /// What it saves is there already.
    Done,
    /// It was given nothing to save.
    Nothing,
}

impl Why {
    pub fn word(self) -> &'static str {
        match self {
            Why::Unsaid => "unsaid",
            Why::Told => "told",
            Why::Done => "done_already",
            Why::Nothing => "nothing_given",
        }
    }
}

/// One save in the body of a function.
#[derive(Default)]
pub struct Save {
    /// The token that names what it saves to.
    pub at: usize,
    /// None: another function saves, or `execute` does.
    table: Option<String>,
    /// It adds rows.
    adds: bool,
    /// Columns that it sets, with a text or a name that it sets them to.
    sets: Vec<(String, Option<String>)>,
    /// The names in the statement of one that adds rows.
    names: HashSet<String>,
}

/// A row that the function looked for.
#[derive(Clone)]
pub struct Row {
    table: String,
    /// The name that its `id` had to be equal to.
    id: Option<String>,
}

/// What the body of a function saves and looks up.
#[derive(Default)]
pub struct Facts {
    /// In the order they are written.
    pub saves: Vec<Save>,
    declared: HashSet<String>,
    /// Variables, by the row that they were read from so far.
    pub vars: HashMap<String, Row>,
    /// The row of the last query.
    pub looked: Option<Row>,
}

fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

fn is(t: &[Token], i: usize, c: char) -> bool {
    t.get(i).is_some_and(|x| x.tok == Tok::Punct(c))
}

/// The text or the name at `i`.
fn plain(t: &[Token], i: usize) -> Option<String> {
    match &t.get(i)?.tok {
        Tok::Str(s) | Tok::Ident(s) => Some(s.clone()),
        _ => None,
    }
}

/// The table of the first `from` in a query, and the id it asks for.
fn row(t: &[Token]) -> Option<Row> {
    let i = (0..t.len()).find(|&i| word(t, i) == "from")?;
    let table = Some(norm(word(t, i + 1))).filter(|n| !n.is_empty())?;
    let from = (i..t.len()).find(|&i| word(t, i) == "where").unwrap_or(t.len());
    let sure = !(from..t.len()).any(|i| matches!(word(t, i), "or" | "not"));
    let id = (from..t.len()).find(|&i| last(word(t, i)) == "id" && is(t, i + 1, '=') && !word(t, i + 2).is_empty());
    Some(Row { table, id: id.filter(|_| sure).map(|i| word(t, i + 2).to_string()) })
}

impl Save {
    /// `a = 1, b = now()`, up to the end of the list.
    fn assignments(&mut self, t: &[Token], mut i: usize) {
        while !word(t, i).is_empty() && is(t, i + 1, '=') {
            self.sets.push((last(word(t, i)).to_string(), plain(t, i + 2)));
            let mut depth = 0;
            i += 2;
            while i < t.len() && !(depth == 0 && (is(t, i, ',') || is(t, i, ';') || matches!(word(t, i), "where" | "from" | "returning"))) {
                depth += i32::from(is(t, i, '(')) - i32::from(is(t, i, ')'));
                i += 1;
            }
            if !is(t, i, ',') {
                return;
            }
            i += 1;
        }
    }

    /// Whether it adds rows to this table.
    fn adds_to(&self, table: &str) -> bool {
        self.adds && self.table.as_deref() == Some(table)
    }
}

impl Facts {
    /// `writes`: whether a function saves, by its name.
    pub fn of(t: &[Token], writes: &dyn Fn(&str) -> bool) -> Facts {
        let mut out = Facts::default();
        let (mut declares, mut adding) = (false, false);
        for i in 0..t.len() {
            match word(t, i) {
                "declare" => declares = true,
                "begin" => declares = false,
                "set" => {
                    if let Some(s) = out.saves.last_mut() {
                        s.assignments(t, i + 1);
                    }
                }
                w if declares && !w.is_empty() && (i == 0 || word(t, i - 1) == "declare" || is(t, i - 1, ';')) => {
                    out.declared.insert(w.to_string());
                }
                _ => {}
            }
            let Tok::Ident(n) = &t[i].tok else {
                adding &= !is(t, i, ';');
                continue;
            };
            if let Some(s) = out.saves.last_mut().filter(|_| adding) {
                s.names.insert(n.clone());
            }
            let what = if is_keyword(n) { None } else { save_at(t, i) };
            if let Some(what) = what {
                adding = what == op::INSERT;
                out.saves.push(Save { at: i, table: Some(norm(n)), adds: what == op::INSERT, ..Save::default() });
            } else if n == "execute" || is(t, i + 1, '(') && writes(n) {
                out.saves.push(Save { at: i, ..Save::default() });
            }
        }
        out
    }

    pub fn is_declared(&self, name: &str) -> bool {
        self.declared.contains(name)
    }

    /// Notes what a statement reads: `select id into v from orders`, `v := exists (select 1 from orders)`.
    pub fn reads(&mut self, t: &[Token]) {
        let to = if word(t, 0) == "select" { (0..t.len()).find(|&i| word(t, i) == "into").map(|i| if word(t, i + 1) == "strict" { i + 2 } else { i + 1 }) } else { None };
        let from = row(t);
        if word(t, 0) == "select" || word(t, 0) == "perform" {
            self.looked = from.clone();
        }
        // `a, b` after `into`
        let mut names = Vec::new();
        if let Some(mut i) = to {
            names.push(word(t, i));
            while is(t, i + 1, ',') {
                i += 2;
                names.push(word(t, i));
            }
        } else if is(t, 1, ':') || is(t, 1, '=') {
            names.push(word(t, 0));
        }
        for n in names.into_iter().filter(|n| !n.is_empty()) {
            match &from {
                Some(f) => self.vars.insert(n.to_string(), f.clone()),
                None => self.vars.remove(n),
            };
        }
    }

    /// Whether it explains not doing `save` that this row is there. It does for a save that adds such a row. When an
    /// insert gives a row the very id that was looked for, this call ran before, with all its saves.
    fn there(row: &Row, save: &Save, all: &[&Save]) -> bool {
        save.adds_to(&row.table) || row.id.as_ref().is_some_and(|id| all.iter().any(|s| s.adds_to(&row.table) && s.names.contains(id)))
    }

    /// Whether a variable, or a field of one, has such a row.
    fn has_row(&self, name: &str, save: &Save, all: &[&Save]) -> bool {
        self.vars.get(name.split('.').next().unwrap_or(name)).is_some_and(|r| Self::there(r, save, all))
    }

    /// What a condition says about not doing this save. All of its alternatives have to say something.
    /// `all`: the saves that run when it does not hold.
    fn condition(&self, t: &[Token], save: &Save, all: &[&Save]) -> Why {
        let mut out = Why::Unsaid;
        for one in split(t, "or") {
            let one = split(one, "and").into_iter().map(|p| self.part(p, save, all)).max().unwrap_or(Why::Unsaid);
            if one == Why::Unsaid {
                return one;
            }
            out = if out == Why::Unsaid { one } else { out.min(one) };
        }
        out
    }

    fn part(&self, t: &[Token], save: &Save, all: &[&Save]) -> Why {
        // `(a or b)`
        if is(t, 0, '(') && closes(t, 0) == t.len() - 1 {
            return self.condition(&t[1..t.len() - 1], save, all);
        }
        let name = word(t, 0);
        let column = last(name);
        let sets = |to: Option<String>| save.sets.iter().any(|(c, v)| c == column && to.as_ref().is_none_or(|to| v.as_ref() == Some(to)));
        let words: Vec<&str> = (0..t.len()).map(|i| word(t, i)).collect();
        let null = words.ends_with(&["is", "null"]);
        let zero = t.len() > 2 && matches!(&t[t.len() - 1].tok, Tok::Other) && (is(t, t.len() - 2, '=') || is(t, t.len() - 2, '<'));
        if name == "not" {
            return Why::Unsaid;
        }
        if words.iter().any(|w| w.contains("already")) || name == "unique_violation" {
            // It does not say what was done.
            let alone = all.iter().all(|s| s.table.is_some() && s.table == save.table);
            return if alone { Why::Done } else { Why::Unsaid };
        }
        if words.iter().any(|w| matches!(*w, "array_length" | "cardinality" | "jsonb_array_length" | "json_array_length")) && (null || zero) {
            return Why::Nothing;
        }
        if null && t.len() == 3 && !name.contains('.') && !self.declared.contains(name) {
            return Why::Nothing;
        }
        let done = match words.as_slice() {
            ["found"] => self.looked.as_ref().is_some_and(|r| Self::there(r, save, all)),
            ["exists", ..] => row(t).is_some_and(|r| Self::there(&r, save, all)),
            [_] => self.has_row(name, save, all) || sets(Some("true".into())),
            [_, "is", "not", "null"] => self.has_row(name, save, all) || name.contains('.') && save.sets.iter().any(|(c, v)| c == column && v.as_deref() != Some("null")),
            [_, "is", "not", "distinct", "from", _] => sets(plain(t, 5)),
            [_, "in", ..] => (3..t.len()).any(|i| matches!(t[i].tok, Tok::Str(_)) && sets(plain(t, i))),
            [_, _, _] if is(t, 1, '=') => plain(t, 2).is_some_and(|v| sets(Some(v))),
            // `v_count > 0`
            [_, _, _] if is(t, 1, '>') => self.has_row(name, save, all),
            _ => false,
        };
        if done { Why::Done } else { Why::Unsaid }
    }

    /// Why it returns. `when`: the conditions around the return, as written. `skips`: the saves that it keeps from
    /// running, by their place in `saves`. Each of them needs a reason: that the order was closed already says nothing
    /// about a new line for it.
    pub fn why(&self, when: &[String], skips: &[usize]) -> Why {
        // Nothing more is saved on its way: then all that the function saves.
        let all: Vec<&Save> = if skips.is_empty() { self.saves.iter().collect() } else { skips.iter().map(|&i| &self.saves[i]).collect() };
        let when: Vec<Vec<Token>> = when.iter().map(|w| tokens(w, 1)).collect();
        let of = |s: &&Save| when.iter().map(|w| self.condition(w, s, &all)).max().unwrap_or(Why::Unsaid);
        all.iter().map(of).min().unwrap_or(Why::Unsaid)
    }
}

/// Where the bracket at `i` closes.
fn closes(t: &[Token], i: usize) -> usize {
    let mut depth = 0;
    for k in i..t.len() {
        depth += i32::from(is(t, k, '(')) - i32::from(is(t, k, ')'));
        if depth == 0 {
            return k;
        }
    }
    t.len()
}

/// The parts between a word that stands outside brackets.
fn split<'t>(t: &'t [Token], at: &str) -> Vec<&'t [Token]> {
    let (mut out, mut from, mut depth) = (Vec::new(), 0, 0);
    for i in 0..t.len() {
        depth += i32::from(is(t, i, '(')) - i32::from(is(t, i, ')'));
        if depth == 0 && word(t, i) == at {
            out.push(&t[from..i]);
            from = i + 1;
        }
    }
    out.push(&t[from..]);
    out.retain(|p| !p.is_empty());
    out
}

/// Whether an answer says that nothing was saved: `false`, `0`, a text, an object with an error or a reason.
pub fn tells(t: &[Token]) -> bool {
    // Where a name stands in `jsonb_build_object('ok', false)`.
    let mut names: HashSet<usize> = HashSet::new();
    for i in 0..t.len() {
        if word(t, i).ends_with("build_object") && is(t, i + 1, '(') {
            let (mut depth, mut nth) = (0, 0);
            names.insert(i + 2);
            for k in i + 2..closes(t, i + 1) {
                depth += i32::from(is(t, k, '(')) - i32::from(is(t, k, ')'));
                if depth == 0 && is(t, k, ',') {
                    nth += 1;
                    if nth % 2 == 0 {
                        names.insert(k + 1);
                    }
                }
            }
        }
    }
    const SAYS: [&str; 8] = ["error", "reason", "message", "code", "skipped", "warning", "conflict", "already"];
    let says = |s: &str| SAYS.iter().any(|w| s.to_ascii_lowercase().contains(w));
    // `'{"ok": true}'::jsonb`
    let good = |s: &str| s.starts_with('{') && !says(s) && !s.contains("false") || matches!(s.to_ascii_lowercase().as_str(), "" | "{}" | "[]" | "ok" | "success" | "true" | "done");
    // `jsonb_build_object('ok', true, 'state', 'open')`
    let fine = (0..t.len()).any(|i| word(t, i) == "true");
    t.iter().enumerate().any(|(i, x)| match &x.tok {
        Tok::Str(s) if names.contains(&i) => says(s),
        Tok::Str(s) => !good(s) && !fine,
        Tok::Ident(w) => w == "false",
        Tok::Other => t.len() <= 3,
        _ => false,
    })
}
