//! What a migration defines and drops, by name: functions, views, policies, triggers, constraints, tables and columns.
//! Grants, comments and data are no act.

use rustc_hash::FxHashMap as HashMap;

use crate::system::sql::{Tok, Token, norm, tokens};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Function,
    View,
    Policy,
    Trigger,
    Constraint,
    Table,
    Column,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Function => "function",
            Kind::View => "view",
            Kind::Policy => "policy",
            Kind::Trigger => "trigger",
            Kind::Constraint => "constraint",
            Kind::Table => "table",
            Kind::Column => "column",
        }
    }

    /// A second definition does not replace the first: it fails.
    pub fn adds(self) -> bool {
        matches!(self, Kind::Table | Kind::Column)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Does {
    Define,
    Drop,
}

#[derive(Clone, Debug)]
pub struct Act {
    pub kind: Kind,
    pub does: Does,
    /// `save_order`, or `orders/its name` for what belongs to a table.
    name: String,
    /// A function's input types. `None` when a drop names none: it means every function of that name.
    args: Option<Vec<String>>,
    /// Written with `if not exists`.
    pub optional: bool,
    pub file: String,
    pub line: u32,
    /// The order of the acts in the file.
    nth: usize,
    pub text: String,
    /// The directory of the migrations it runs with.
    pub place: String,
    /// The name that the file gives the version before it, when this one goes on to use that: nothing of it is lost.
    pub wraps: Option<String>,
    /// The file drops the one before it first, so this one can look different.
    pub afresh: bool,
}

impl Act {
    pub fn same_object(&self, o: &Act) -> bool {
        self.kind == o.kind
            && self.name == o.name
            && match (&self.args, &o.args) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }

    /// `save_order()`, as the id of a declaration ends.
    pub fn id(&self) -> String {
        let name = match (self.kind, self.name.split_once('/')) {
            (Kind::Function, _) => format!("{}()", self.name),
            (Kind::Column, Some((t, n))) => format!("{t}.{n}"),
            (_, Some((t, n))) => format!("{n} on {t}"),
            _ => self.name.clone(),
        };
        format!("{}:{name}", self.file)
    }

    /// How many arguments a function takes, when its list is known.
    pub fn arity(&self) -> Option<usize> {
        self.args.as_ref().map(Vec::len)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The table a column or a policy belongs to.
    pub fn table(&self) -> Option<&str> {
        self.name.split_once('/').map(|n| n.0)
    }

    /// It runs before `o`: migrations run by name.
    pub fn before(&self, o: &Act) -> bool {
        (by_name(&self.file), self.nth) < (by_name(&o.file), o.nth)
    }

    pub fn bare_name(&self) -> &str {
        self.name.rsplit(['/', '.']).next().unwrap_or(&self.name)
    }

    pub fn shown(&self) -> String {
        match (self.kind, self.name.split_once('/')) {
            (Kind::Function, _) => format!("function {}({})", self.name, self.args.iter().flatten().cloned().collect::<Vec<_>>().join(", ")),
            (Kind::Column, Some((t, n))) => format!("column {t}.{n}"),
            (k, Some((t, n))) => format!("{} {n} on {t}", k.word()),
            (k, None) => format!("{} {}", k.word(), self.name),
        }
    }

    pub fn words(&self) -> Vec<String> {
        let all = words(&self.text).into_iter().map(|w| w.text).collect::<Vec<_>>();
        // `create function` and `create or replace function` define the same.
        let skip = if all.len() > 3 && all[0] == "create" && all[1] == "or" { 3 } else { usize::from(all.first().is_some_and(|w| w == "create")) };
        all[skip..].to_vec()
    }
}

/// What a function gives back: its type, or the name and type of each column. `None` when the text doesn't tell.
pub fn gives(a: &Act) -> Option<Vec<String>> {
    let w: Vec<String> = words(&a.text).into_iter().map(|w| w.text).collect();
    let mut depth = 0;
    let at = w.iter().take_while(|w| *w != "$$").position(|w| {
        depth += match w.as_str() {
            "(" => 1,
            ")" => -1,
            _ => 0,
        };
        depth == 0 && w == "returns"
    })?;
    let rest = &w[at + 1..];
    let (columns, rest) = if rest.first()? == "table" { (true, rest.get(2..)?) } else { (false, rest) };
    let (mut out, mut one, mut depth) = (Vec::new(), Vec::new(), 0);
    for w in rest {
        match w.as_str() {
            ")" if depth == 0 => break,
            "," if depth == 0 => {
                out.push(std::mem::take(&mut one));
                continue;
            }
            "as" | "language" | "security" | "stable" | "immutable" | "volatile" | "strict" | "cost" | "rows" | "parallel" | "set" | "called" | "leakproof" | "window" | "return" | "begin" | "$$"
                if !columns =>
            {
                break;
            }
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        one.push(w.clone());
    }
    out.push(one);
    // `returns null on null input` is no type, and the columns of a record are told elsewhere.
    if matches!(out[0].first().map(String::as_str), None | Some("null" | "record")) {
        return None;
    }
    Some(out.iter().map(|o| if columns && o.len() > 1 { format!("{} {}", o[0], short(&o[1..])) } else { short(o) }).collect())
}

/// A path as tools order migrations: `V2__a` before `V10__b`, `20260101_a` before `20260102_b`.
fn by_name(file: &str) -> Vec<(u8, u128, String)> {
    let mut out = Vec::new();
    let mut rest = file;
    while let Some(c) = rest.chars().next() {
        let digit = c.is_ascii_digit();
        let end = rest.find(|x: char| x.is_ascii_digit() != digit).unwrap_or(rest.len());
        let (part, next) = rest.split_at(end);
        out.push(if digit { (0, part.parse().unwrap_or(u128::MAX), part.to_string()) } else { (1, 0, part.to_string()) });
        rest = next;
    }
    out
}

/// A file that takes a migration back, or that is not run on the database of the app.
pub fn undoes(file: &str) -> bool {
    let low = file.to_ascii_lowercase();
    let (dirs, name) = low.rsplit_once('/').unwrap_or(("", &low));
    let stem = name.strip_suffix(".sql").unwrap_or(name);
    let part = |w: &str| stem.split(['.', '_', '-']).next_back() == Some(w);
    part("down") || part("undo") || part("rollback") || part("revert") || stem == "down"
        || dirs.split('/').any(|d| matches!(d, "down" | "rollback" | "rollbacks" | "revert" | "undo" | "test" | "tests" | "__tests__" | "fixtures" | "seeds" | "node_modules"))
}

/// The directory whose files run one after the other: the file's own, or the one above for `20260101_a/migration.sql`.
pub fn place(file: &str) -> String {
    let (dir, name) = file.rsplit_once('/').unwrap_or(("", file));
    let (above, last) = dir.rsplit_once('/').unwrap_or(("", dir));
    let one_each = matches!(name.to_ascii_lowercase().as_str(), "migration.sql" | "up.sql") || last.len() >= 8 && last.bytes().take(8).all(|b| b.is_ascii_digit());
    if one_each { above.to_string() } else { dir.to_string() }
}

/// What the file does, in order; a later act on the same object takes the place of an earlier one (`drop policy if
/// exists`, then `create policy`).
pub fn read(file: &str, text: &str) -> Vec<Act> {
    let text = forward(text);
    let all = tokens(text, 1);
    let mut r = Reader { file, text, place: place(file), out: Vec::new(), renames: Vec::new() };
    let mut from = 0;
    while from < all.len() {
        let len = all[from..].iter().position(|t| t.tok == Tok::Punct(';')).unwrap_or(all.len() - from);
        if len > 0 {
            // Up to the `;`, or to the end of the file.
            r.statement(&all[from..from + len], all[from].at, all.get(from + len).map_or(text.len(), |t| t.at));
        }
        from += len + 1;
    }
    // `alter function total(int) rename to total_before`, then a new `total` that calls it.
    for a in r.out.iter_mut().filter(|a| a.does == Does::Define) {
        let Some((_, new)) = r.renames.iter().rfind(|(o, _)| o.nth <= a.nth && o.same_object(a)) else { continue };
        if words(&a.text).iter().skip(1).any(|w| w.text == *new) {
            a.wraps = Some(new.clone());
        }
    }
    for i in 0..r.out.len() {
        let (earlier, rest) = r.out.split_at_mut(i);
        rest[0].afresh = earlier.iter().any(|o| o.does == Does::Drop && o.same_object(&rest[0]));
    }
    // From the last one back: what a later one covers is left out.
    let mut later: HashMap<(u8, String), Vec<Act>> = HashMap::default();
    for a in r.out.into_iter().rev() {
        let same = later.entry((a.kind as u8, a.name.clone())).or_default();
        if !same.iter().any(|o| o.same_object(&a)) {
            same.push(a);
        }
    }
    let mut out: Vec<Act> = later.into_values().flatten().collect();
    out.sort_by_key(|a| a.nth);
    out
}

/// The part that applies the migration, in a file that also holds the way back (goose, dbmate, sql-migrate).
fn forward(text: &str) -> &str {
    let mut at = 0;
    for l in text.split_inclusive('\n') {
        if let Some(c) = l.trim_start().strip_prefix("--") {
            let c = c.trim().to_ascii_lowercase();
            if matches!(c.as_str(), "+goose down" | "+migrate down" | "migrate:down") || c.starts_with("migrate:down ") || c.starts_with("+migrate down ") {
                return &text[..at];
            }
        }
        at += l.len();
    }
    text
}

struct Reader<'a> {
    file: &'a str,
    text: &'a str,
    place: String,
    out: Vec<Act>,
    /// Functions and views that got another name: what they were (by kind, name and input types), and the new name.
    renames: Vec<(Act, String)>,
}

fn word(t: &[Token], i: usize) -> &str {
    match t.get(i).map(|t| &t.tok) {
        Some(Tok::Ident(s)) => s,
        _ => "",
    }
}

/// The index after `if exists` or `if not exists`, and whether it was there.
fn past_if(t: &[Token], i: usize) -> (usize, bool) {
    if word(t, i) != "if" {
        return (i, false);
    }
    (i + if word(t, i + 1) == "not" { 3 } else { 2 }, true)
}

/// A table in `... on orders ...`, from token `i` on.
fn on(t: &[Token], i: usize) -> Option<String> {
    let p = (i..t.len()).find(|&k| word(t, k) == "on")?;
    let p = if word(t, p + 1) == "only" { p + 1 } else { p };
    Some(norm(word(t, p + 1))).filter(|n| !n.is_empty())
}

/// The items at depth 0 from `i`, split at commas, as ranges of tokens.
fn items(t: &[Token], i: usize) -> Vec<(usize, usize)> {
    let (mut depth, mut from, mut out) = (0i32, i, Vec::new());
    for (k, x) in t.iter().enumerate().skip(i) {
        match x.tok {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => depth -= 1,
            Tok::Punct(',') if depth == 0 => {
                out.push((from, k));
                from = k + 1;
            }
            _ => {}
        }
    }
    out.push((from, t.len()));
    out.retain(|(a, z)| a < z);
    out
}

impl Reader<'_> {
    fn push(&mut self, kind: Kind, does: Does, name: String, args: Option<Vec<String>>, optional: bool, line: u32, text: (usize, usize)) {
        if name.is_empty() || name.ends_with('/') {
            return;
        }
        let text = self.text[text.0..text.1].trim_end().to_string();
        let (file, nth) = (self.file.to_string(), self.out.len());
        self.out.push(Act { kind, does, name, args, optional, file, line, nth, text, place: self.place.clone(), wraps: None, afresh: false });
    }

    fn statement(&mut self, t: &[Token], from: usize, to: usize) {
        let line = t[0].line;
        let all = (from, to);
        match word(t, 0) {
            "create" => {
                let mut i = 1;
                while matches!(word(t, i), "or" | "replace" | "temp" | "temporary" | "unlogged" | "materialized" | "constraint" | "recursive") {
                    i += 1;
                }
                // Gone at the end of the session.
                if t[1..i].iter().any(|x| matches!(&x.tok, Tok::Ident(w) if w == "temp" || w == "temporary")) {
                    return;
                }
                let (at, optional) = past_if(t, i + 1);
                let name = norm(word(t, at));
                match word(t, i) {
                    "function" | "procedure" => {
                        let args = self.args(t, at + 1, true);
                        self.push(Kind::Function, Does::Define, name, args, false, line, all);
                    }
                    "view" => self.push(Kind::View, Does::Define, name, None, optional, line, all),
                    "table" => self.push(Kind::Table, Does::Define, name, None, optional, line, all),
                    k @ ("policy" | "trigger") => {
                        let kind = if k == "policy" { Kind::Policy } else { Kind::Trigger };
                        if let Some(table) = on(t, at + 1) {
                            self.push(kind, Does::Define, format!("{table}/{}", word(t, at)), None, false, line, all);
                        }
                    }
                    _ => {}
                }
            }
            "drop" => {
                let what = if word(t, 1) == "materialized" { 2 } else { 1 };
                let (at, _) = past_if(t, what + 1);
                match word(t, what) {
                    k @ ("function" | "procedure" | "view" | "table") => {
                        for (a, _) in items(t, at) {
                            let args = if k == "view" || k == "table" { None } else { self.args(t, a + 1, false) };
                            let kind = match k {
                                "view" => Kind::View,
                                "table" => Kind::Table,
                                _ => Kind::Function,
                            };
                            self.push(kind, Does::Drop, norm(word(t, a)), args, false, t[a].line, all);
                        }
                    }
                    k @ ("policy" | "trigger") => {
                        let kind = if k == "policy" { Kind::Policy } else { Kind::Trigger };
                        if let Some(table) = on(t, at + 1) {
                            self.push(kind, Does::Drop, format!("{table}/{}", word(t, at)), None, false, line, all);
                        }
                    }
                    _ => {}
                }
            }
            "alter" if matches!(word(t, 1), "function" | "procedure" | "view" | "materialized") => {
                let what = if word(t, 1) == "materialized" { 2 } else { 1 };
                let (at, _) = past_if(t, what + 1);
                let Some(to_name) = (at..t.len()).find(|&i| word(t, i) == "rename" && word(t, i + 1) == "to") else { return };
                let (kind, args) = if word(t, what) == "view" { (Kind::View, None) } else { (Kind::Function, self.args(t, at + 1, false)) };
                let new = norm(word(t, to_name + 2));
                // It is no act of its own: what has the old name from here on is what counts.
                let n = self.out.len();
                self.push(kind, Does::Drop, norm(word(t, at)), args, false, line, all);
                self.renames.extend(self.out.drain(n..).map(|a| (a, new.clone())));
            }
            "alter" if word(t, 1) == "table" => {
                let (mut at, _) = past_if(t, 2);
                if word(t, at) == "only" {
                    at += 1;
                }
                let table = norm(word(t, at));
                for (a, z) in items(t, at + 1) {
                    let does = match word(t, a) {
                        "add" => Does::Define,
                        "drop" => Does::Drop,
                        _ => continue,
                    };
                    let (kind, n) = match word(t, a + 1) {
                        "constraint" => (Kind::Constraint, a + 2),
                        "column" => (Kind::Column, a + 2),
                        // A constraint without a name.
                        "primary" | "unique" | "foreign" | "check" | "exclude" | "index" | "key" | "fulltext" | "partition" => continue,
                        _ => (Kind::Column, a + 1),
                    };
                    let (n, optional) = past_if(t, n);
                    let end = if z < t.len() { t[z].at } else { to };
                    self.push(kind, does, format!("{table}/{}", word(t, n)), None, optional, t[a].line, (t[a].at, end));
                }
            }
            _ => {}
        }
    }

    /// The input types of the parameter list that opens at or after token `i`. `named`: it is a definition, whose
    /// parameters can have a name.
    fn args(&self, t: &[Token], i: usize, named: bool) -> Option<Vec<String>> {
        if t.get(i)?.tok != Tok::Punct('(') {
            return None;
        }
        let mut depth = 0;
        let close = (i..t.len()).find(|&k| {
            depth += match t[k].tok {
                Tok::Punct('(') => 1,
                Tok::Punct(')') => -1,
                _ => 0,
            };
            depth == 0
        })?;
        let inside = &t[i + 1..close];
        let mut out = Vec::new();
        for (a, z) in items(inside, 0) {
            let end = if z < inside.len() { inside[z].at } else { t[close].at };
            let mut w: Vec<String> = words(&self.text[inside[a].at..end]).into_iter().map(|w| w.text).collect();
            if let Some(d) = w.iter().position(|w| w == "default" || w == "=" || w == ":=") {
                w.truncate(d);
            }
            match w.first().map(String::as_str) {
                Some("out") => continue,
                Some("in" | "inout" | "variadic") => drop(w.remove(0)),
                _ => {}
            }
            // `p_id uuid`; `uuid`; `double precision`; `numeric(10, 2)`. A drop can name its parameters too.
            let two = w.len() > 1 && !matches!(w[1].as_str(), "(" | "[" | ".") && !STARTS.contains(&w[0].as_str());
            if two && (named || w.len() > 1) {
                w.remove(0);
            }
            out.push(short(&w));
        }
        Some(out)
    }
}

/// Words that start a type of more than one word.
const STARTS: [&str; 8] = ["double", "character", "timestamp", "time", "bit", "interval", "national", "setof"];

/// A type by one name: a length is no part of a function's signature.
fn short(w: &[String]) -> String {
    let many = w.iter().any(|w| w == "[");
    let plain: Vec<&str> = w.iter().take_while(|w| *w != "(" && *w != "[").map(String::as_str).collect();
    let name = plain.join(" ");
    let name = match name.trim_start_matches("public.").trim_start_matches("pg_catalog.") {
        "integer" | "int4" => "int",
        "int8" => "bigint",
        "int2" => "smallint",
        "boolean" => "bool",
        "character varying" => "varchar",
        "decimal" => "numeric",
        "double precision" | "float" => "float8",
        "timestamp with time zone" => "timestamptz",
        "timestamp without time zone" => "timestamp",
        n => n,
    }
    .to_string();
    if many { name + "[]" } else { name }
}

/// A word of SQL and the line it is on, from 0.
#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    pub line: u32,
}

/// The words of a text: comments and layout left out, names in lower case, a body in `$$` read as code.
pub fn words(text: &str) -> Vec<Word> {
    let b = text.as_bytes();
    let part = |c: u8| c == b'_' || c == b'$' || c.is_ascii_alphanumeric() || c >= 0x80;
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 0);
    while i < b.len() {
        let from = i;
        match b[i] {
            c if c.is_ascii_whitespace() => i += 1,
            b'-' if b.get(i + 1) == Some(&b'-') => i = text[i..].find('\n').map_or(b.len(), |n| i + n),
            b'/' if b.get(i + 1) == Some(&b'*') => i = text[i + 2..].find("*/").map_or(b.len(), |n| i + n + 4),
            b'\'' => {
                i = text[i + 1..].find('\'').map_or(b.len(), |n| i + n + 2);
                out.push(Word { text: text[from..i].to_string(), line });
            }
            c if c == b'"' || part(c) => {
                // `"public"."orders"`, `public.orders` and `orders` are one name.
                let mut name = String::new();
                loop {
                    if b.get(i) == Some(&b'"') {
                        let end = text[i + 1..].find('"').map_or(b.len(), |n| i + n + 1);
                        name.push_str(&text[i + 1..end]);
                        i = (end + 1).min(b.len());
                    } else {
                        let end = b[i..].iter().position(|&c| !part(c)).map_or(b.len(), |n| i + n);
                        name.push_str(&text[i..end].to_ascii_lowercase());
                        i = end;
                    }
                    if b.get(i) != Some(&b'.') || !b.get(i + 1).is_some_and(|&c| c == b'"' || part(c)) {
                        break;
                    }
                    name.push('.');
                    i += 1;
                }
                // The tag of a body is no part of it.
                let tag = name.len() > 1 && name.starts_with('$') && name.ends_with('$');
                let name = if tag { "$$".to_string() } else { name.strip_prefix("public.").map(String::from).unwrap_or(name) };
                out.push(Word { text: name, line });
            }
            _ => {
                i += 1;
                out.push(Word { text: text[from..i].to_string(), line });
            }
        }
        line += b[from..i].iter().filter(|&&c| c == b'\n').count() as u32;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(sql: &str) -> Vec<String> {
        read("db/migrations/1_a.sql", sql).iter().map(|a| format!("{:?} {}", a.does, a.shown())).collect()
    }

    #[test]
    fn acts_of_a_file() {
        assert_eq!(
            shown(
                "create or replace function public.save_order(p_id uuid, p_n integer default 1, out ok bool) returns bool as $$ begin; end $$;
                 drop policy if exists \"own rows\" on orders; create policy \"own rows\" on public.orders using (true);
                 alter table orders add column if not exists note text, drop constraint c, add constraint c check (a in (1, 2));
                 drop function old_total(numeric(10, 2), int[]); grant select on orders to app; comment on table orders is 'x';
                 create temp table t (a int); create trigger tr after insert on orders execute function f();"
            ),
            [
                "Define function save_order(uuid, int)",
                "Define policy own rows on orders",
                "Define column orders.note",
                "Define constraint c on orders",
                "Drop function old_total(numeric, int[])",
                "Define trigger tr on orders",
            ]
        );
    }

    #[test]
    fn the_way_back_is_not_read() {
        assert_eq!(shown("-- +goose Up\ncreate table a (b int);\n-- +goose Down\ndrop table a;"), ["Define table a"]);
        assert!(undoes("m/1_a.down.sql") && undoes("m/1/down.sql") && !undoes("m/1_a.up.sql") && !undoes("m/2_countdown.sql"));
    }

    #[test]
    fn one_name_written_in_many_ways() {
        let all = |t: &str| words(t).into_iter().map(|w| w.text).collect::<Vec<_>>().join(" ");
        assert_eq!(all("FROM \"public\".\"orders\" -- all\n WHERE a = 'It' AND n > 1.5"), all("from orders where a='It' and n>1.5"));
        assert_ne!(all("'a'"), all("'A'"));
        assert_eq!(all("$body$ x $body$"), "$$ x $$");
    }

    #[test]
    fn files_run_by_number() {
        let at = |f: &str| read(f, "create view v as select 1").remove(0);
        assert!(at("m/V2__a.sql").before(&at("m/V10__b.sql")));
        assert!(at("m/20260101_z.sql").before(&at("m/20260102_a.sql")));
        assert_eq!(place("prisma/migrations/20260101_a/migration.sql"), "prisma/migrations");
        assert_eq!(place("supabase/migrations/20260101_a.sql"), "supabase/migrations");
    }
}
