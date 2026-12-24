//! A reader for SQL migrations: which functions, tables, columns, policies, triggers, views and scheduled jobs they
//! define, what each one uses, and which statements change something defined earlier.
//!
//! It is not a SQL parser. It splits a file into statements (quotes, dollar quotes and comments respected), reads the
//! statement kinds a schema is made of, and finds references by name. Migrations are read in file name order, so
//! the latest definition of a function wins, as it does on the database.

use super::cascade::{self, Cascades};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use rayon::prelude::*;

/// One lexical token, with the line it starts on.
#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    /// A name, lower case, with its dotted parts joined (`public.save_order`). A quoted name keeps its case.
    Ident(String),
    /// A single-quoted string's contents.
    Str(String),
    /// A dollar-quoted string's contents (`$$ ... $$`, `$body$ ... $body$`).
    Dollar(String),
    Punct(char),
    Other,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
    /// Where it starts in the text, in bytes.
    pub at: usize,
}

impl Token {
    /// It is this name or word.
    fn is(&self, word: &str) -> bool {
        matches!(&self.tok, Tok::Ident(n) if n == word)
    }
}

/// Splits SQL text into tokens. `first_line` is the line the text starts on.
pub fn tokens(text: &str, first_line: u32) -> Vec<Token> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = first_line;
    let count = |s: &[u8]| s.iter().filter(|&&c| c == b'\n').count() as u32;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
        } else if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'-' && b.get(i + 1) == Some(&b'-') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let start = i;
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            line += count(&b[start..i]);
        } else if c == b'\'' || ((c == b'e' || c == b'E') && b.get(i + 1) == Some(&b'\'')) {
            let (start_line, at) = (line, i);
            if c != b'\'' {
                i += 1;
            }
            i += 1;
            let mut s = Vec::new();
            while i < b.len() {
                if b[i] == b'\'' {
                    if b.get(i + 1) == Some(&b'\'') {
                        s.push(b'\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                if b[i] == b'\n' {
                    line += 1;
                }
                s.push(b[i]);
                i += 1;
            }
            out.push(Token { tok: Tok::Str(String::from_utf8_lossy(&s).into_owned()), line: start_line, at });
        } else if c == b'$' && let Some(tag_end) = dollar_tag(b, i) {
            let tag = &b[i..=tag_end];
            let (start_line, at) = (line, i);
            let body_start = tag_end + 1;
            let mut j = body_start;
            let end = loop {
                if j + tag.len() > b.len() {
                    break None;
                }
                if &b[j..j + tag.len()] == tag {
                    break Some(j);
                }
                j += 1;
            };
            let body_end = end.unwrap_or(b.len());
            let body = String::from_utf8_lossy(&b[body_start..body_end]).into_owned();
            line += count(&b[i..body_end]);
            i = end.map_or(b.len(), |e| e + tag.len());
            out.push(Token { tok: Tok::Dollar(body), line: start_line, at });
        } else if c == b'"' {
            let start = i + 1;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            let name = String::from_utf8_lossy(&b[start..i.min(b.len())]).into_owned();
            i = (i + 1).min(b.len());
            push_name(&mut out, name, line, start - 1);
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            push_name(&mut out, String::from_utf8_lossy(&b[start..i]).to_ascii_lowercase(), line, start);
        } else if c.is_ascii_digit() {
            let at = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.') {
                i += 1;
            }
            out.push(Token { tok: Tok::Other, line, at });
        } else if c == b'.' {
            // `a.b`: joined when the parts touch the dot (`push_name` does the join).
            out.push(Token { tok: Tok::Punct('.'), line, at: i });
            i += 1;
        } else {
            out.push(Token { tok: Tok::Punct(c as char), line, at: i });
            i += 1;
        }
    }
    out
}

/// A name after a `.` that follows a name joins it: `public` `.` `x` is `public.x`.
fn push_name(out: &mut Vec<Token>, name: String, line: u32, at: usize) {
    let n = out.len();
    if n >= 2
        && out[n - 1].tok == Tok::Punct('.')
        && let Tok::Ident(prev) = &out[n - 2].tok
    {
        let joined = format!("{prev}.{name}");
        let at = out[n - 2].at;
        out.truncate(n - 2);
        out.push(Token { tok: Tok::Ident(joined), line, at });
        return;
    }
    out.push(Token { tok: Tok::Ident(name), line, at });
}

/// The end of a dollar-quote tag starting at `i` (`$$`, `$tag$`), or None for `$1` and the like.
fn dollar_tag(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
        if j == i + 1 && b[j].is_ascii_digit() {
            return None;
        }
        j += 1;
    }
    (j < b.len() && b[j] == b'$').then_some(j)
}

/// The statements of a file: (first line, last line, tokens). Split at `;` outside quotes.
pub fn statements(text: &str) -> Vec<(u32, u32, Vec<Token>)> {
    let mut out = Vec::new();
    let mut cur: Vec<Token> = Vec::new();
    for t in tokens(text, 1) {
        if t.tok == Tok::Punct(';') {
            if !cur.is_empty() {
                let (a, z) = (cur[0].line, t.line);
                out.push((a, z, std::mem::take(&mut cur)));
            }
            continue;
        }
        cur.push(t);
    }
    if !cur.is_empty() {
        let (a, z) = (cur[0].line, cur.last().unwrap().line);
        out.push((a, z, cur));
    }
    out
}

/// A name without the default schema: `public.x` is `x`; `private.x` stays.
pub fn norm(name: &str) -> String {
    name.strip_prefix("public.").unwrap_or(name).to_string()
}

/// What a statement or a call does with a table, as bits: a select, or the kinds of save a trigger can wait for.
pub mod op {
    pub const READ: u8 = 1;
    pub const INSERT: u8 = 2;
    pub const UPDATE: u8 = 4;
    pub const DELETE: u8 = 8;
    pub const SAVE: u8 = INSERT | UPDATE | DELETE;
    /// Each save and its word.
    pub const SAVES: [(u8, &str); 3] = [(INSERT, "insert"), (UPDATE, "update"), (DELETE, "delete")];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Function,
    Table,
    Column,
    Policy,
    Trigger,
    View,
    Job,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Function => "function",
            Kind::Table => "table",
            Kind::Column => "column",
            Kind::Policy => "policy",
            Kind::Trigger => "trigger",
            Kind::View => "view",
            Kind::Job => "job",
        }
    }
}

/// What a definition or a change uses, found by name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Use {
    /// `f(...)`: a function by name (None: any schema); resolved against the final schema.
    Call(String),
    /// A table or view it reads, by name.
    Table(String),
    /// A table it saves to, with the saves (`op`). Two at once (`on conflict do update`): the first is sure, the other
    /// may happen. None: it only names the table, as in `orders%rowtype`.
    Save(String, u8),
    /// A column name (for every table the same body uses).
    Column(String),
    /// An HTTP call to an edge function by name (`/functions/v1/NAME`).
    Endpoint(String),
}

#[derive(Debug, Clone)]
pub struct Def {
    pub kind: Kind,
    /// The key: `save_order`, `profiles`, `profiles.name`, `profiles/policy name`, `job purge`.
    pub key: String,
    pub file: String,
    pub lines: (u32, u32),
    /// (use, inferred). Inferred: found in dynamic SQL, or a column matched by name only.
    pub uses: Vec<(Use, bool)>,
    /// For a policy or a trigger: its table. For a column: its table.
    pub table: Option<String>,
    /// For a policy or a trigger: what it runs on (`op`).
    pub ops: u8,
    /// For a trigger: it runs on some of those only (`update of total`, `when (...)`).
    pub sometimes: bool,
    /// For a job: its schedule.
    pub schedule: Option<String>,
    /// For a job: the command it runs, as written.
    pub command: Option<String>,
    /// For a policy: the roles it is for (`authenticated`, `anon`), empty for all.
    pub roles: Vec<String>,
    /// What the reader could not follow (`runs dynamic SQL`), for the unknowns of a report.
    pub unknown: Vec<String>,
    /// For a function: its input parameters, in order (OUT parameters left out).
    pub params: Vec<Param>,
    /// For a function: its body and the line it starts on, until `Schema::read` finds what it uses.
    body: Option<(String, u32)>,
}

/// An input parameter of a function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    /// The name, when the definition gives one (`p_id uuid`); None for `uuid` alone.
    pub name: Option<String>,
    /// It has a default, so a call may leave it out.
    pub default: bool,
}

/// A statement that changes something defined elsewhere: `alter table`, `grant`, `insert into`, a drop.
#[derive(Debug, Clone)]
pub struct Change {
    pub file: String,
    pub lines: (u32, u32),
    /// What it changes: (kind, key).
    pub target: (Kind, String),
    /// A short label: `alter table`, `grant`, `insert into`, `drop column`.
    pub verb: String,
    pub uses: Vec<(Use, bool)>,
}

#[derive(Debug, Default)]
pub struct Schema {
    /// Live definitions, by (kind, key).
    pub defs: BTreeMap<(Kind, String), Def>,
    /// Definitions a later migration replaced or dropped: kept so a diff on them names something, with no edges. What
    /// such a function used is not read.
    pub replaced: Vec<(Def, &'static str)>,
    pub changes: Vec<Change>,
    /// Column names per table key.
    pub columns: HashMap<String, Vec<String>>,
    /// Foreign keys that pass a delete on to their table.
    pub cascades: Cascades,
}

const TABLE_WORDS: [&str; 5] = ["from", "join", "table", "only", "exists"];

impl Schema {
    /// Reads migration files, in the order given (file name order: the order they apply in).
    pub fn read(files: &[(String, String)]) -> Schema {
        let mut s = Schema::default();
        // Each file splits on its own; only the order the statements apply in matters.
        let split: Vec<Vec<(u32, u32, Vec<Token>)>> = files.par_iter().map(|(_, text)| statements(text)).collect();
        for ((file, _), list) in files.iter().zip(split) {
            for (a, z, toks) in list {
                s.statement(file, (a, z), &toks);
            }
        }
        // A function is often defined again and again: only the bodies that stay are read.
        s.defs.values_mut().filter(|d| d.body.is_some()).collect::<Vec<_>>().into_par_iter().for_each(|d| {
            if let Some((text, line)) = d.body.take() {
                body_uses(&tokens(&text, line), &mut d.uses, &mut d.unknown, false);
            }
        });
        s.columns.clear();
        for d in s.defs.values() {
            if d.kind == Kind::Column {
                let (t, c) = d.key.rsplit_once('.').unwrap_or(("", &d.key));
                s.columns.entry(t.to_string()).or_default().push(c.to_string());
            }
        }
        s
    }

    /// The keys (`name/arity`) of a function's live overloads: the one with `arity`, or all of them.
    pub fn overloads(&self, name: &str, arity: Option<usize>) -> Vec<String> {
        match arity {
            Some(a) => vec![format!("{name}/{a}")],
            // `name/` sorts before every `name/arity`, so a range finds the overloads without reading every definition.
            None => self
                .defs
                .range((Kind::Function, format!("{name}/"))..)
                .take_while(|((k, key), _)| *k == Kind::Function && key.strip_prefix(name).is_some_and(|r| r.starts_with('/')))
                .map(|((_, key), _)| key.clone())
                .filter(|key| key.rsplit_once('/').is_some_and(|(n, _)| n == name))
                .collect(),
        }
    }

    fn define(&mut self, d: Def) {
        if let Some(old) = self.defs.insert((d.kind, d.key.clone()), d) {
            self.replaced.push((old, "replaced later"));
        }
    }

    fn drop_def(&mut self, kind: Kind, key: &str) {
        if let Some(old) = self.defs.remove(&(kind, key.to_string())) {
            self.replaced.push((old, "dropped later"));
        }
    }

    fn change(&mut self, file: &str, lines: (u32, u32), kind: Kind, key: &str, verb: &str, uses: Vec<(Use, bool)>) {
        self.changes.push(Change { file: file.to_string(), lines, target: (kind, key.to_string()), verb: verb.to_string(), uses });
    }

    fn statement(&mut self, file: &str, lines: (u32, u32), t: &[Token]) {
        let w = |i: usize| -> &str {
            match t.get(i).map(|x| &x.tok) {
                Some(Tok::Ident(s)) => s.as_str(),
                _ => "",
            }
        };
        // Jobs are scheduled anywhere, often inside a `do $$ ... $$` block.
        self.jobs(file, lines, t);
        let mut i = 0;
        let verb = w(0);
        match verb {
            "create" => {
                i += 1;
                if w(i) == "or" && w(i + 1) == "replace" {
                    i += 2;
                }
                while matches!(w(i), "temp" | "temporary" | "unlogged" | "materialized" | "constraint" | "recursive") {
                    i += 1;
                }
                match w(i) {
                    "function" | "procedure" => self.function(file, lines, t, i + 1),
                    "table" => self.table(file, lines, t, i + 1),
                    "view" => self.view(file, lines, t, i + 1),
                    "policy" => self.policy(file, lines, t, i + 1),
                    "trigger" => self.trigger(file, lines, t, i + 1),
                    "index" | "unique" => {
                        if let Some(tb) = after(t, "on") {
                            self.change(file, lines, Kind::Table, &tb, "create index", Vec::new());
                        }
                    }
                    _ => {}
                }
            }
            "alter" => match w(1) {
                "table" => self.alter_table(file, lines, t),
                "function" | "procedure" => {
                    let Some((name, arity)) = func_refs(t, 2).into_iter().next() else { return };
                    let keys = self.overloads(&name, arity);
                    if let Some(p) = t.iter().position(|x| x.is("rename"))
                        && let (Some(Tok::Ident(to)), Some(Tok::Ident(new))) = (t.get(p + 1).map(|x| &x.tok), t.get(p + 2).map(|x| &x.tok))
                        && to == "to"
                    {
                        let new = norm(new);
                        for k in keys {
                            let n = k.rsplit_once('/').map_or(String::new(), |(_, a)| a.to_string());
                            let nk = format!("{new}/{n}");
                            if let Some(mut d) = self.defs.remove(&(Kind::Function, k)) {
                                d.key = nk.clone();
                                self.define(d);
                            }
                            self.change(file, lines, Kind::Function, &nk, "rename function", Vec::new());
                        }
                    } else {
                        for k in keys {
                            self.change(file, lines, Kind::Function, &k, "alter function", Vec::new());
                        }
                    }
                }
                "policy" => {
                    if let (Some(name), Some(tb)) = (name_at(t, 2), after(t, "on")) {
                        let key = format!("{tb}/{name}");
                        let uses = uses_of(t, 3);
                        self.change(file, lines, Kind::Policy, &key, "alter policy", uses);
                    }
                }
                "view" | "materialized" => {
                    let at = if w(1) == "materialized" { 3 } else { 2 };
                    self.change(file, lines, Kind::View, &norm(w(at)), "alter view", Vec::new());
                }
                _ => {}
            },
            "drop" => {
                let mut j = 2;
                if w(j) == "if" && w(j + 1) == "exists" {
                    j += 2;
                }
                match w(1) {
                    "function" | "procedure" => {
                        // `drop function a(int), b(text)`: every name at depth 0; no argument list drops every overload.
                        for (n, arity) in func_refs(t, j) {
                            for k in self.overloads(&n, arity) {
                                self.drop_def(Kind::Function, &k);
                            }
                        }
                    }
                    "table" => {
                        for n in names_at_depth0(t, j) {
                            let key = norm(&n);
                            self.drop_def(Kind::Table, &key);
                            self.cascades.drop_table(&key);
                            let cols: Vec<String> = self.defs.keys().filter(|(k, c)| *k == Kind::Column && c.starts_with(&format!("{key}."))).map(|(_, c)| c.clone()).collect();
                            for c in cols {
                                self.drop_def(Kind::Column, &c);
                            }
                        }
                    }
                    "view" => {
                        for n in names_at_depth0(t, j) {
                            self.drop_def(Kind::View, &norm(&n));
                        }
                    }
                    "materialized" => {
                        for n in names_at_depth0(t, j + 1) {
                            self.drop_def(Kind::View, &norm(&n));
                        }
                    }
                    "policy" => {
                        if let (Some(name), Some(tb)) = (name_at(t, j), after(t, "on")) {
                            self.drop_def(Kind::Policy, &format!("{tb}/{name}"));
                            self.change(file, lines, Kind::Table, &tb, "drop policy", Vec::new());
                        }
                    }
                    "trigger" => {
                        if let (Some(name), Some(tb)) = (name_at(t, j), after(t, "on")) {
                            self.drop_def(Kind::Trigger, &format!("{tb}/{name}"));
                            self.change(file, lines, Kind::Table, &tb, "drop trigger", Vec::new());
                        }
                    }
                    _ => {}
                }
            }
            "grant" | "revoke" => {
                // grant execute on function a(..), b(..) to role; grant select on t1, t2 to role
                let Some(on) = t.iter().position(|x| x.is("on")) else { return };
                let fun = matches!(w(on + 1), "function" | "functions" | "procedure");
                let tbl = w(on + 1) == "table";
                let start = if fun || tbl { on + 2 } else { on + 1 };
                if matches!(w(on + 1), "all" | "schema" | "sequence" | "sequences" | "type" | "domain" | "database" | "large" | "tablespace") {
                    return;
                }
                if fun {
                    for (n, arity) in func_refs(t, start) {
                        for k in self.overloads(&n, arity) {
                            self.change(file, lines, Kind::Function, &k, verb, Vec::new());
                        }
                    }
                    return;
                }
                for n in names_at_depth0(t, start) {
                    let key = norm(&n);
                    let kind = if self.defs.contains_key(&(Kind::View, key.clone())) { Kind::View } else { Kind::Table };
                    self.change(file, lines, kind, &key, verb, Vec::new());
                }
            }
            "insert" | "update" | "delete" | "truncate" => {
                let tb = match verb {
                    "insert" => after(t, "into"),
                    "update" => name_at(t, if w(1) == "only" { 2 } else { 1 }).map(|n| norm(&n)),
                    "delete" => after(t, "from"),
                    _ => name_at(t, if w(1) == "table" { 2 } else { 1 }).map(|n| norm(&n)),
                };
                if let Some(tb) = tb {
                    let v = match verb {
                        "insert" => "insert into",
                        "delete" => "delete from",
                        v => v,
                    };
                    self.change(file, lines, Kind::Table, &tb, v, uses_of(t, 1));
                }
            }
            "comment" => {
                // comment on function f(..) is ...: documentation, not behaviour.
            }
            _ => {}
        }
    }

    fn function(&mut self, file: &str, lines: (u32, u32), t: &[Token], at: usize) {
        let Some((name, arity)) = func_refs(t, at).into_iter().next() else { return };
        let name = format!("{name}/{}", arity.unwrap_or(0));
        let params = t.iter().skip(at).position(|x| x.tok == Tok::Punct('(')).map(|k| params_at(t, at + k)).unwrap_or_default();
        let mut uses = Vec::new();
        let mut unknown = Vec::new();
        let body = quoted_body(&t[at..]);
        if body.is_none() {
            body_uses(&t[at + 1..], &mut uses, &mut unknown, false);
        }
        let key = name;
        self.define(Def {
            body,
            params,
            kind: Kind::Function,
            key,
            file: file.to_string(),
            lines,
            uses,
            table: None,
            ops: 0,
            sometimes: false,
            schedule: None,
            command: None,
            roles: Vec::new(),
            unknown,
        });
    }

    fn table(&mut self, file: &str, lines: (u32, u32), t: &[Token], mut at: usize) {
        let w = |i: usize| match t.get(i).map(|x| &x.tok) {
            Some(Tok::Ident(s)) => s.as_str(),
            _ => "",
        };
        if w(at) == "if" && w(at + 1) == "not" && w(at + 2) == "exists" {
            at += 3;
        }
        let Some(name) = name_at(t, at) else { return };
        let key = norm(&name);
        let mut uses = Vec::new();
        // Columns: each item at depth 1 of the first parenthesis, unless it is a constraint.
        if t.get(at + 1).map(|x| &x.tok) == Some(&Tok::Punct('(')) {
            let mut depth = 0;
            let mut item_start = true;
            for x in &t[at + 1..] {
                match &x.tok {
                    Tok::Punct('(') => {
                        depth += 1;
                        continue;
                    }
                    Tok::Punct(')') => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    Tok::Punct(',') if depth == 1 => {
                        item_start = true;
                        continue;
                    }
                    _ => {}
                }
                if depth == 1 && item_start {
                    item_start = false;
                    if let Tok::Ident(c) = &x.tok
                        && !matches!(c.as_str(), "constraint" | "primary" | "unique" | "foreign" | "check" | "exclude" | "like")
                    {
                        self.column(file, (x.line, x.line), &key, c);
                    }
                }
            }
        }
        if let Some(list) = t.get(at + 1..).filter(|l| l.first().is_some_and(|x| x.tok == Tok::Punct('('))) {
            let mut depth = 0;
            let end = list.iter().position(|x| {
                depth += i32::from(x.tok == Tok::Punct('(')) - i32::from(x.tok == Tok::Punct(')'));
                depth == 0
            });
            for item in cascade::items(&list[1..end.unwrap_or(list.len())]) {
                self.cascades.add(cascade::read(&key, item));
            }
        }
        if t.iter().any(|x| x.is("partition"))
            && let Some(p) = after(t, "of")
        {
            uses.push((Use::Table(p), false));
        }
        self.define(Def {
            body: None,
            params: Vec::new(),
            kind: Kind::Table,
            key,
            file: file.to_string(),
            lines,
            uses,
            table: None,
            ops: 0,
            sometimes: false,
            schedule: None,
            command: None,
            roles: Vec::new(),
            unknown: Vec::new(),
        });
    }

    fn column(&mut self, file: &str, lines: (u32, u32), table: &str, col: &str) {
        let key = format!("{table}.{col}");
        if self.defs.contains_key(&(Kind::Column, key.clone())) {
            self.change(file, lines, Kind::Column, &key, "add column", Vec::new());
            return;
        }
        self.define(Def {
            body: None,
            params: Vec::new(),
            kind: Kind::Column,
            key,
            file: file.to_string(),
            lines,
            uses: Vec::new(),
            table: Some(table.to_string()),
            ops: 0,
            sometimes: false,
            schedule: None,
            command: None,
            roles: Vec::new(),
            unknown: Vec::new(),
        });
    }

    fn view(&mut self, file: &str, lines: (u32, u32), t: &[Token], mut at: usize) {
        if t.get(at).map(|x| &x.tok) == Some(&Tok::Ident("if".into())) {
            at += 3;
        }
        let Some(name) = name_at(t, at) else { return };
        let mut uses = Vec::new();
        let mut unknown = Vec::new();
        body_uses(&t[at + 1..], &mut uses, &mut unknown, false);
        self.define(Def {
            body: None,
            params: Vec::new(),
            kind: Kind::View,
            key: norm(&name),
            file: file.to_string(),
            lines,
            uses,
            table: None,
            ops: 0,
            sometimes: false,
            schedule: None,
            command: None,
            roles: Vec::new(),
            unknown,
        });
    }

    fn policy(&mut self, file: &str, lines: (u32, u32), t: &[Token], at: usize) {
        let (Some(name), Some(tb)) = (name_at(t, at), after(t, "on")) else { return };
        let mut uses = Vec::new();
        let mut unknown = Vec::new();
        let on = t.iter().position(|x| x.is("on")).unwrap_or(at);
        body_uses(&t[on + 2..], &mut uses, &mut unknown, false);
        // The columns a policy names are columns of its own table, whatever else it reads.
        uses.push((Use::Table(tb.clone()), false));
        let roles = match t.iter().position(|x| x.is("to")) {
            Some(p) => names_at_depth0(t, p + 1)
                .into_iter()
                .take_while(|n| !matches!(n.as_str(), "using" | "with"))
                .collect(),
            None => Vec::new(),
        };
        // `for select` and so on; without it the policy is for all of them.
        let ops = match (word(t, on + 2), word(t, on + 3)) {
            ("as", _) => ops_at(t, on + 5),
            ("for", _) => ops_at(t, on + 3),
            _ => 0,
        };
        let ops = if ops == 0 { op::READ | op::SAVE } else { ops };
        self.define(Def {
            body: None,
            params: Vec::new(),
            kind: Kind::Policy,
            key: format!("{tb}/{name}"),
            file: file.to_string(),
            lines,
            uses,
            table: Some(tb),
            schedule: None,
            command: None,
            ops,
            sometimes: false,
            roles,
            unknown,
        });
    }

    fn trigger(&mut self, file: &str, lines: (u32, u32), t: &[Token], at: usize) {
        let (Some(name), Some(tb)) = (name_at(t, at), after(t, "on")) else { return };
        let mut uses = Vec::new();
        if let Some(p) = t.iter().position(|x| x.is("execute"))
            && let Some(f) = name_at(t, p + 2)
        {
            uses.push((Use::Call(norm(&f)), false));
        }
        // `after insert or update of total on orders for each row when (...)`
        let on = t.iter().position(|x| x.is("on")).unwrap_or(at);
        let ops = (at + 1..on).fold(0, |ops, k| ops | ops_at(t, k));
        let sometimes = (at + 1..t.len()).any(|k| word(t, k) == "when" || (k < on && word(t, k) == "of" && word(t, k - 1) == "update"));
        self.define(Def {
            body: None,
            params: Vec::new(),
            kind: Kind::Trigger,
            key: format!("{tb}/{name}"),
            file: file.to_string(),
            lines,
            uses,
            table: Some(tb),
            ops: if ops == 0 { op::SAVE } else { ops },
            sometimes,
            schedule: None,
            command: None,
            roles: Vec::new(),
            unknown: Vec::new(),
        });
    }

    fn alter_table(&mut self, file: &str, lines: (u32, u32), t: &[Token]) {
        let mut j = 2;
        let w = |i: usize| match t.get(i).map(|x| &x.tok) {
            Some(Tok::Ident(s)) => s.as_str(),
            _ => "",
        };
        if w(j) == "if" && w(j + 1) == "exists" {
            j += 2;
        }
        if w(j) == "only" {
            j += 1;
        }
        let Some(name) = name_at(t, j) else { return };
        let tb = norm(&name);
        // Actions, split at depth-0 commas.
        let mut actions: Vec<&[Token]> = Vec::new();
        let mut depth = 0;
        let mut start = j + 1;
        for (k, x) in t.iter().enumerate().skip(j + 1) {
            match x.tok {
                Tok::Punct('(') => depth += 1,
                Tok::Punct(')') => depth -= 1,
                Tok::Punct(',') if depth == 0 => {
                    actions.push(&t[start..k]);
                    start = k + 1;
                }
                _ => {}
            }
        }
        actions.push(&t[start..]);
        let mut table_changed = false;
        for a in actions {
            let aw = |i: usize| match a.get(i).map(|x| &x.tok) {
                Some(Tok::Ident(s)) => s.as_str(),
                _ => "",
            };
            let line = a.first().map_or(lines.0, |x| x.line);
            let skip_ine = |mut i: usize| {
                if aw(i) == "if" {
                    i += if aw(i + 1) == "not" { 3 } else { 2 };
                }
                i
            };
            match aw(0) {
                "add" if !matches!(aw(1), "constraint" | "primary" | "unique" | "foreign" | "check" | "exclude") => {
                    let i = skip_ine(if aw(1) == "column" { 2 } else { 1 });
                    if let Some(c) = name_at(a, i) {
                        self.column(file, (line, lines.1), &tb, &c);
                        self.cascades.add(cascade::read(&tb, &a[i..]));
                    }
                }
                "drop" if aw(1) == "column" || !matches!(aw(1), "constraint" | "") => {
                    let i = skip_ine(if aw(1) == "column" { 2 } else { 1 });
                    if let Some(c) = name_at(a, i) {
                        let key = format!("{tb}.{c}");
                        self.change(file, lines, Kind::Column, &key, "drop column", Vec::new());
                        self.drop_def(Kind::Column, &key);
                        self.cascades.drop_column(&tb, &c);
                    }
                }
                "alter" => {
                    let i = if aw(1) == "column" { 2 } else { 1 };
                    if let Some(c) = name_at(a, i) {
                        self.change(file, lines, Kind::Column, &format!("{tb}.{c}"), "alter column", uses_of(a, i + 1));
                    }
                }
                "rename" if aw(1) == "to" => {
                    if let Some(new) = name_at(a, 2) {
                        let new = norm(&new);
                        if let Some(mut d) = self.defs.remove(&(Kind::Table, tb.clone())) {
                            d.key = new.clone();
                            self.define(d);
                        }
                        self.cascades.rename(&tb, &new);
                        let cols: Vec<(Kind, String)> = self.defs.keys().filter(|(k, c)| *k == Kind::Column && c.starts_with(&format!("{tb}."))).cloned().collect();
                        for k in cols {
                            if let Some(mut d) = self.defs.remove(&k) {
                                d.key = format!("{new}.{}", &k.1[tb.len() + 1..]);
                                d.table = Some(new.clone());
                                self.defs.insert((Kind::Column, d.key.clone()), d);
                            }
                        }
                        self.change(file, lines, Kind::Table, &new, "rename table", Vec::new());
                    }
                }
                "rename" => {
                    let i = if aw(1) == "column" { 2 } else { 1 };
                    if let (Some(old), Some(new)) = (name_at(a, i), name_at(a, i + 2)) {
                        let (ok, nk) = (format!("{tb}.{old}"), format!("{tb}.{new}"));
                        if let Some(mut d) = self.defs.remove(&(Kind::Column, ok)) {
                            d.key = nk.clone();
                            self.defs.insert((Kind::Column, nk.clone()), d);
                        }
                        self.change(file, lines, Kind::Column, &nk, "rename column", Vec::new());
                    }
                }
                "add" => {
                    self.cascades.add(cascade::read(&tb, &a[1..]));
                    table_changed = true;
                }
                "drop" => {
                    if let Some(c) = name_at(a, skip_ine(2)) {
                        self.cascades.drop_name(&tb, &c);
                    }
                    table_changed = true;
                }
                _ => table_changed = true,
            }
        }
        if table_changed {
            self.change(file, lines, Kind::Table, &tb, "alter table", Vec::new());
        }
    }

    /// `cron.schedule('name', 'schedule', 'command')` (or without the name) anywhere in a statement, nested dollar
    /// quotes included; `cron.unschedule('name')` removes one.
    fn jobs(&mut self, file: &str, lines: (u32, u32), t: &[Token]) {
        for (k, x) in t.iter().enumerate() {
            match &x.tok {
                Tok::Dollar(body) | Tok::Str(body) if body.contains("cron.") => {
                    let inner = tokens(body, x.line);
                    self.jobs(file, lines, &inner);
                }
                Tok::Ident(n) if n == "cron.schedule" && t.get(k + 1).map(|y| &y.tok) == Some(&Tok::Punct('(')) => {
                    let args: Vec<(String, u32)> = t[k + 2..]
                        .iter()
                        .take_while(|y| y.tok != Tok::Punct(')'))
                        .filter_map(|y| match &y.tok {
                            Tok::Str(s) | Tok::Dollar(s) => Some((s.clone(), y.line)),
                            _ => None,
                        })
                        .collect();
                    let (name, sched, cmd) = match args.as_slice() {
                        [n, s, c, ..] => (n.0.clone(), s.0.clone(), c.clone()),
                        [s, c] => (format!("{}:{}", file.rsplit('/').next().unwrap_or(file), x.line), s.0.clone(), c.clone()),
                        _ => continue,
                    };
                    let mut uses = Vec::new();
                    let mut unknown = Vec::new();
                    body_uses(&tokens(&cmd.0, cmd.1), &mut uses, &mut unknown, false);
                    self.define(Def {
                        body: None,
                        params: Vec::new(),
                        kind: Kind::Job,
                        key: name,
                        file: file.to_string(),
                        lines: (x.line, x.line),
                        uses,
                        table: None,
                        ops: 0,
                        sometimes: false,
                        schedule: Some(sched),
                        command: Some(cmd.0.trim().to_string()),
                        roles: Vec::new(),
                        unknown,
                    });
                }
                Tok::Ident(n) if n == "cron.unschedule" => {
                    if let Some(Tok::Str(name)) = t.get(k + 2).map(|y| &y.tok) {
                        self.drop_def(Kind::Job, name);
                    }
                }
                _ => {}
            }
        }
        let _ = lines;
    }
}

/// Function names at depth 0 from `i`, each with its number of arguments when an argument list follows (`f(uuid,
/// jsonb)` is 2, OUT parameters left out): `drop function a(int), b`, `grant execute on function f(uuid) to x`.
fn func_refs(t: &[Token], i: usize) -> Vec<(String, Option<usize>)> {
    let mut out = Vec::new();
    let mut k = i;
    while k < t.len() && matches!(&t[k].tok, Tok::Ident(w) if w == "if" || w == "exists" || w == "not") {
        k += 1;
    }
    while k < t.len() {
        match &t[k].tok {
            Tok::Ident(n) => {
                if matches!(n.as_str(), "to" | "from" | "cascade" | "restrict" | "returns" | "rename" | "owner" | "set" | "security") {
                    break;
                }
                let name = norm(n);
                if t.get(k + 1).map(|x| &x.tok) == Some(&Tok::Punct('(')) {
                    let (arity, end) = arity_at(t, k + 1);
                    out.push((name, Some(arity)));
                    k = end + 1;
                } else {
                    out.push((name, None));
                    k += 1;
                }
                // Next item after a comma, else done.
                if t.get(k).map(|x| &x.tok) == Some(&Tok::Punct(',')) {
                    k += 1;
                    continue;
                }
                break;
            }
            _ => break,
        }
    }
    out
}

/// The number of call arguments of the parenthesised list at `open` (OUT parameters left out), and the index of its
/// closing parenthesis.
fn arity_at(t: &[Token], open: usize) -> (usize, usize) {
    let mut depth = 0;
    let mut count = 0;
    let mut item_has = false;
    let mut item_out = false;
    let mut item_first = true;
    let mut end = t.len().saturating_sub(1);
    for (k, x) in t.iter().enumerate().skip(open) {
        match &x.tok {
            Tok::Punct('(') => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            Tok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    end = k;
                    break;
                }
            }
            Tok::Punct(',') if depth == 1 => {
                if item_has && !item_out {
                    count += 1;
                }
                item_has = false;
                item_out = false;
                item_first = true;
                continue;
            }
            _ => {}
        }
        if depth >= 1 {
            if item_first {
                item_out = matches!(&x.tok, Tok::Ident(w) if w == "out");
                item_first = false;
            }
            item_has = true;
        }
    }
    if item_has && !item_out {
        count += 1;
    }
    (count, end)
}

/// Words that start a type, so an item that starts with one has no parameter name: `double precision`,
/// `character varying(20)`, `timestamp with time zone`.
const TYPE_STARTS: [&str; 8] = ["double", "character", "timestamp", "time", "bit", "interval", "national", "setof"];

/// The input parameters of the list at `open`: `(p_id uuid, inout p_n int, p_day date default null, out ok bool)`
/// is p_id, p_n and p_day (with a default). A parameter's name is its first word when a type follows it.
fn params_at(t: &[Token], open: usize) -> Vec<Param> {
    let mut out = Vec::new();
    let mut item: Vec<&Tok> = Vec::new();
    let mut default = false;
    let mut depth = 0;
    let mut push = |item: &mut Vec<&Tok>, default: &mut bool| {
        let mut words = item.as_slice();
        let mode = match words.first() {
            Some(Tok::Ident(w)) if matches!(w.as_str(), "in" | "out" | "inout" | "variadic") => Some(w.as_str()),
            _ => None,
        };
        if mode.is_some() {
            words = &words[1..];
        }
        if mode != Some("out") && !words.is_empty() {
            let name = match words {
                [Tok::Ident(n), _, ..] if !TYPE_STARTS.contains(&n.as_str()) => Some(n.clone()),
                _ => None,
            };
            out.push(Param { name, default: *default });
        }
        item.clear();
        *default = false;
    };
    for x in t.iter().skip(open) {
        match &x.tok {
            Tok::Punct('(') => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            Tok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            Tok::Punct(',') if depth == 1 => {
                push(&mut item, &mut default);
                continue;
            }
            Tok::Ident(w) if depth == 1 && w == "default" => default = true,
            Tok::Punct('=') if depth == 1 => default = true,
            _ => {}
        }
        if depth >= 1 && !default {
            item.push(&x.tok);
        }
    }
    if !item.is_empty() {
        push(&mut item, &mut default);
    }
    out
}

/// Whether a call with exactly these named arguments can run this function: every key is a parameter, and every
/// parameter without a default is given. None when the function has an unnamed parameter, so it cannot tell.
pub fn takes(params: &[Param], keys: &[String]) -> Option<bool> {
    if params.iter().any(|p| p.name.is_none()) {
        return None;
    }
    let named = |k: &String| params.iter().any(|p| p.name.as_ref() == Some(k));
    let given = |p: &Param| p.default || keys.iter().any(|k| p.name.as_ref() == Some(k));
    Some(keys.iter().all(named) && params.iter().all(given))
}

/// The word at token `i`, or nothing.
pub fn word(t: &[Token], i: usize) -> &str {
    match t.get(i).map(|x| &x.tok) {
        Some(Tok::Ident(s)) => s,
        _ => "",
    }
}

/// The body of a function and the line it starts on: the dollar-quoted (or quoted) string after `as`. None for one
/// written as `begin atomic ... end` or `return`.
pub fn quoted_body(t: &[Token]) -> Option<(String, u32)> {
    t.windows(2).find_map(|w| match (&w[0].tok, &w[1].tok) {
        (Tok::Ident(a), Tok::Dollar(s) | Tok::Str(s)) if a == "as" => Some((s.clone(), w[1].line)),
        _ => None,
    })
}

/// The `op` that the word at token `i` names.
fn ops_at(t: &[Token], i: usize) -> u8 {
    match word(t, i) {
        "select" => op::READ,
        "insert" => op::INSERT,
        "update" => op::UPDATE,
        "delete" | "truncate" => op::DELETE,
        _ => 0,
    }
}

/// What the words before the table name at token `k` do with it (`insert into`, `delete from`). None: they do not
/// save, or no table stands here.
pub fn save_at(t: &[Token], k: usize) -> Option<u8> {
    let back = |n: usize| if k >= n { word(t, k - n) } else { "" };
    if back(1) == "only" && k > 0 {
        return save_at(t, k - 1);
    }
    match (back(2), back(1)) {
        ("insert", "into") => Some(op::INSERT),
        ("merge", "into") => Some(op::SAVE),
        ("delete", "from") | ("truncate", "table") | (_, "truncate") => Some(op::DELETE),
        // `for update of t`, `for no key update` and `on conflict do update set` name no table.
        ("for" | "do" | "key" | "or" | "before" | "after", "update") => None,
        (_, "update") => Some(op::UPDATE),
        _ => None,
    }
}

/// The name at token `i` (skipping `if not exists`, `if exists`, `only`), if it is a name.
pub fn name_at(t: &[Token], mut i: usize) -> Option<String> {
    let w = |i: usize| match t.get(i).map(|x| &x.tok) {
        Some(Tok::Ident(s)) => Some(s.as_str()),
        _ => None,
    };
    if w(i) == Some("if") {
        i += if w(i + 1) == Some("not") { 3 } else { 2 };
    }
    if w(i) == Some("only") {
        i += 1;
    }
    w(i).map(String::from)
}

/// The normalised name after the first `word`.
fn after(t: &[Token], word: &str) -> Option<String> {
    let p = t.iter().position(|x| x.is(word))?;
    name_at(t, p + 1).map(|n| norm(&n))
}

/// Names at parenthesis depth 0 from `i`, up to a keyword that ends the list.
fn names_at_depth0(t: &[Token], i: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut expect = true;
    for x in t.iter().skip(i) {
        match &x.tok {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => depth -= 1,
            Tok::Punct(',') if depth == 0 => expect = true,
            Tok::Ident(n) if depth == 0 => {
                if matches!(n.as_str(), "to" | "from" | "cascade" | "restrict" | "using" | "with" | "for" | "as") {
                    break;
                }
                if expect {
                    out.push(n.clone());
                    expect = false;
                }
            }
            _ => {}
        }
    }
    out
}

fn uses_of(t: &[Token], from: usize) -> Vec<(Use, bool)> {
    let mut uses = Vec::new();
    let mut unknown = Vec::new();
    if from < t.len() {
        body_uses(&t[from..], &mut uses, &mut unknown, false);
    }
    uses
}

/// What a body uses: calls (`name(`), tables it reads (after `from`, `join`, ... or schema-qualified) and saves to,
/// column-like names (every other name, matched against columns later), edge function URLs, and what it cannot
/// follow (dynamic SQL, a URL read at runtime). `inferred` marks every use found (dynamic SQL text).
pub fn body_uses(t: &[Token], uses: &mut Vec<(Use, bool)>, unknown: &mut Vec<String>, inferred: bool) {
    let mut seen: HashSet<(Use, bool)> = uses.iter().cloned().collect();
    let mut push = |u: Use, inf: bool, uses: &mut Vec<(Use, bool)>| {
        let u = (u, inf);
        if !seen.contains(&u) {
            seen.insert(u.clone());
            uses.push(u);
        }
    };
    // The table of the last `insert into`, for its `on conflict`.
    let mut inserted: Option<String> = None;
    let mut posts = false;
    let mut url_literal = false;
    let mut secrets: Vec<String> = Vec::new();
    for (k, x) in t.iter().enumerate() {
        match &x.tok {
            Tok::Ident(n) => {
                let next = t.get(k + 1).map(|y| &y.tok);
                let prev = k.checked_sub(1).and_then(|p| t.get(p)).map(|y| &y.tok);
                if n == "net.http_post" || n == "net.http_get" || n == "http_post" {
                    posts = true;
                }
                if n == "execute" {
                    match next {
                        Some(Tok::Str(s)) | Some(Tok::Dollar(s)) => {
                            let inner = tokens(s, x.line);
                            body_uses(&inner, uses, unknown, true);
                        }
                        Some(Tok::Ident(f)) if f == "format" => {
                            // `execute format('... %I ...', ...)`: the template's names, inferred.
                            if let Some(Tok::Str(s)) = t.get(k + 3).map(|y| &y.tok) {
                                body_uses(&tokens(s, x.line), uses, unknown, true);
                            }
                            unknown.push("runs SQL it builds at runtime (execute format)".into());
                        }
                        Some(Tok::Ident(f)) if f == "function" || f == "procedure" => {}
                        _ => unknown.push("runs SQL it builds at runtime (execute)".into()),
                    }
                    continue;
                }
                if let Some(ops) = save_at(t, k).filter(|_| !is_keyword(n)) {
                    // `insert into orders (total)`: the list is the table's columns, not a call's arguments.
                    push(Use::Save(norm(n), ops), inferred, uses);
                    inserted = (ops == op::INSERT).then(|| norm(n));
                    continue;
                }
                if n == "conflict" && let Some(tb) = &inserted && updates_on_conflict(t, k) {
                    push(Use::Save(tb.clone(), op::INSERT | op::UPDATE), inferred, uses);
                }
                if next == Some(&Tok::Punct('(')) {
                    // `as o (id, total)` names columns.
                    let alias = matches!(prev, Some(Tok::Ident(p)) if p == "as");
                    if !is_keyword(n) && !alias {
                        push(Use::Call(norm(n)), inferred, uses);
                    }
                    continue;
                }
                let after_table_word = matches!(prev, Some(Tok::Ident(p)) if TABLE_WORDS.contains(&p.as_str()));
                if next == Some(&Tok::Punct('%')) {
                    push(Use::Save(norm(n), 0), inferred, uses);
                } else if after_table_word || n.contains('.') {
                    push(Use::Table(norm(n)), inferred, uses);
                }
                let last = n.rsplit('.').next().unwrap_or(n);
                if !is_keyword(last) {
                    push(Use::Column(last.to_string()), true, uses);
                }
            }
            Tok::Str(s) | Tok::Dollar(s) => {
                if let Some(name) = endpoint_in(s) {
                    url_literal = true;
                    push(Use::Endpoint(name), true, uses);
                }
                if matches!(x.tok, Tok::Dollar(_)) && s.len() > 2 {
                    // A nested dollar body (`execute $q$ ... $q$`) is SQL: read it as such.
                    let inner = tokens(s, x.line);
                    body_uses(&inner, uses, unknown, inferred);
                }
                if s.ends_with("_url") && !s.contains(' ') {
                    secrets.push(s.clone());
                }
            }
            _ => {}
        }
    }
    if posts && !url_literal {
        let from = if secrets.is_empty() { String::new() } else { format!(" ({})", secrets.join(", ")) };
        unknown.push(format!("calls an HTTP URL it reads at runtime{from}"));
    }
}

/// `on conflict (id) do update`, from the word `conflict` at `k`: its `do` comes before the statement ends.
fn updates_on_conflict(t: &[Token], k: usize) -> bool {
    (k + 1..t.len()).take_while(|&i| t[i].tok != Tok::Punct(';')).find(|&i| word(t, i) == "do").is_some_and(|i| word(t, i + 1) == "update")
}

/// The edge function a URL names: `.../functions/v1/NAME`.
pub fn endpoint_in(s: &str) -> Option<String> {
    const PATH: &str = "/functions/v1/";
    // Most strings of a migration are shorter than that.
    if s.len() <= PATH.len() {
        return None;
    }
    let i = s.find(PATH)?;
    let rest = &s[i + PATH.len()..];
    let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    (!name.is_empty()).then_some(name)
}

/// SQL words and common built-ins that are never a user's function, table or column.
pub fn is_keyword(n: &str) -> bool {
    static WORDS: LazyLock<HashSet<&str>> = LazyLock::new(|| HashSet::from([
        "select", "from", "where", "and", "or", "not", "in", "is", "null", "as", "on", "join", "left", "right", "inner",
        "outer", "full", "cross", "lateral", "using", "group", "by", "order", "having", "limit", "offset", "union", "all",
        "distinct", "case", "when", "then", "else", "end", "begin", "declare", "return", "returns", "returning", "if",
        "elsif", "loop", "for", "foreach", "while", "exit", "continue", "perform", "raise", "exception", "notice", "into",
        "insert", "update", "delete", "set", "values", "default", "true", "false", "exists", "with", "recursive", "language",
        "plpgsql", "sql", "security", "definer", "invoker", "stable", "immutable", "volatile", "strict", "table", "create",
        "replace", "function", "trigger", "new", "old", "found", "array", "cast", "coalesce", "nullif", "greatest", "least",
        "count", "sum", "min", "max", "avg", "now", "jsonb_build_object", "json_build_object", "jsonb_agg", "json_agg",
        "array_agg", "string_agg", "row_number", "over", "partition", "filter", "within", "asc", "desc", "nulls", "first",
        "last", "like", "ilike", "between", "any", "some", "interval", "timestamptz", "timestamp", "date", "time", "text",
        "int", "integer", "bigint", "smallint", "numeric", "boolean", "bool", "uuid", "jsonb", "json", "real", "double",
        "precision", "varchar", "char", "character", "varying", "serial", "bigserial", "record", "setof", "void", "type",
        "do", "execute", "format", "conflict", "nothing", "excluded", "only", "row", "rows", "level", "each", "statement",
        "after", "before", "instead", "of", "references", "primary", "key", "unique", "check", "constraint", "foreign",
        "cascade", "restrict", "grant", "revoke", "to", "public", "authenticated", "anon", "service_role", "auth.uid",
        "auth.role", "auth.jwt", "current_user", "session_user", "extract", "epoch", "generate_series", "unnest", "upper",
        "lower", "length", "trim", "substring", "position", "replace", "concat", "split_part", "regexp_replace", "abs",
        "round", "floor", "ceil", "to_char", "to_jsonb", "jsonb_array_elements", "jsonb_array_elements_text",
        "jsonb_typeof", "jsonb_set", "jsonb_object_keys", "jsonb_each", "array_length", "cardinality", "pg_catalog",
        "strict", "parallel", "safe", "cost", "search_path", "get", "diagnostics", "row_count", "sqlstate", "sqlerrm",
        "errcode", "message", "detail", "hint", "using", "assert", "lock", "share", "nowait", "skip", "locked", "no",
        "action", "deferrable", "initially", "deferred", "immediate", "generated", "always", "identity", "stored",
        "current_date", "current_timestamp", "localtimestamp", "date_trunc", "make_interval", "age", "least", "zone",
        "at", "similar", "escape", "collate", "inout", "out", "variadic", "elseif", "otherwise", "returns", "query",
        "next", "open", "fetch", "close", "move", "cursor", "call", "commit", "rollback", "savepoint",
    ]));
    WORDS.contains(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(files: &[(&str, &str)]) -> Schema {
        Schema::read(&files.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>())
    }

    #[test]
    fn statements_respect_quotes_and_dollar_bodies() {
        let st = statements("create function f() returns int as $$ select 1; select 2; $$ language sql;\n-- a ; comment\nselect 'a;b';");
        assert_eq!(st.len(), 2, "{st:?}");
    }

    #[test]
    fn latest_definition_wins_and_rename_keeps_the_body() {
        let s = read(&[
            ("m/1.sql", "create table public.t (id uuid primary key, name text);\ncreate function public.f() returns int language sql as $$ select count(*) from public.t $$;"),
            ("m/2.sql", "alter function public.f() rename to f_before;\ncreate function public.f() returns int language sql as $$ select public.f_before() + 1 $$;"),
        ]);
        let f = &s.defs[&(Kind::Function, "f/0".into())];
        assert_eq!(f.file, "m/2.sql");
        assert!(f.uses.contains(&(Use::Call("f_before".into()), false)), "{:?}", f.uses);
        let before = &s.defs[&(Kind::Function, "f_before/0".into())];
        assert_eq!(before.file, "m/1.sql");
        assert!(before.uses.contains(&(Use::Table("t".into()), false)), "{:?}", before.uses);
        assert!(s.defs.contains_key(&(Kind::Column, "t.name".into())));
    }

    #[test]
    fn policies_triggers_jobs_and_changes() {
        let s = read(&[(
            "m/1.sql",
            "create table t (id int, owner uuid);\n\
             create policy \"own rows\" on public.t for select to authenticated using (owner = auth.uid() and private.may(owner));\n\
             create trigger t_touch after insert on public.t for each row execute function public.touch();\n\
             do $$ begin perform cron.schedule('purge', '17 3 * * *', 'select public.purge()'); end $$;\n\
             alter table public.t add column note text, enable row level security;\n\
             grant execute on function public.touch() to service_role;\n\
             create function g() returns void language plpgsql as $$ begin execute format('delete from %I', 'x'); \
             perform net.http_post(url := v_url); end $$;",
        )]);
        let p = &s.defs[&(Kind::Policy, "t/own rows".into())];
        assert_eq!(p.roles, vec!["authenticated".to_string()]);
        assert!(p.uses.contains(&(Use::Call("private.may".into()), false)), "{:?}", p.uses);
        let tr = &s.defs[&(Kind::Trigger, "t/t_touch".into())];
        assert_eq!(tr.uses, vec![(Use::Call("touch".into()), false)]);
        let j = &s.defs[&(Kind::Job, "purge".into())];
        assert_eq!(j.schedule.as_deref(), Some("17 3 * * *"));
        assert!(j.uses.contains(&(Use::Call("purge".into()), false)));
        assert!(s.defs.contains_key(&(Kind::Column, "t.note".into())));
        assert!(s.changes.iter().any(|c| c.verb == "alter table" && c.target.1 == "t"));
        assert!(s.changes.iter().any(|c| c.verb == "grant" && c.target == (Kind::Function, "touch/0".into())));
        let g = &s.defs[&(Kind::Function, "g/0".into())];
        assert_eq!(g.unknown.len(), 2, "{:?}", g.unknown);
    }

    #[test]
    fn reads_and_saves_are_told_apart() {
        let uses = |body: &str| {
            let (mut uses, mut unknown) = (Vec::new(), Vec::new());
            body_uses(&tokens(body, 1), &mut uses, &mut unknown, false);
            uses.into_iter().map(|(u, _)| u).filter(|u| matches!(u, Use::Table(_) | Use::Save(..) | Use::Call(_))).collect::<Vec<_>>()
        };
        let read = |t: &str| Use::Table(t.into());
        let save = |t: &str, ops: u8| Use::Save(t.into(), ops);
        assert_eq!(uses("insert into public.orders(total) values (1);"), [save("orders", op::INSERT)]);
        assert_eq!(uses("insert into orders (total) select total from carts;"), [save("orders", op::INSERT), read("carts")]);
        assert_eq!(uses("insert into orders as o (id) values (1) on conflict (id) do update set id = 1;"), [save("orders", op::INSERT), save("orders", op::INSERT | op::UPDATE)]);
        assert_eq!(uses("insert into orders (id) values (1) on conflict do nothing; update carts set n = 1;"), [save("orders", op::INSERT), save("carts", op::UPDATE)]);
        assert_eq!(uses("update only orders o set total = 1 from carts c where c.id = o.id;")[..1], [save("orders", op::UPDATE)]);
        assert_eq!(uses("delete from orders where id = 1;"), [save("orders", op::DELETE)]);
        assert_eq!(uses("truncate table orders;"), [save("orders", op::DELETE)]);
        // Reads: a lock is no save, and `into` after a select names a variable.
        assert_eq!(uses("select total into v_total from orders for update;"), [read("orders")]);
        assert_eq!(uses("select 1 from orders for no key update skip locked;"), [read("orders")]);
    }

    #[test]
    fn policies_and_triggers_run_on_what_they_name() {
        let s = read(&[(
            "m/1.sql",
            "create table t (id int);\n\
             create policy a on t for select using (true);\n\
             create policy b on t as restrictive for insert with check (true);\n\
             create policy c on t using (true);\n\
             create trigger d after insert or delete on t for each row execute function f();\n\
             create trigger e before update of id on t for each row execute function f();\n\
             create trigger f after update on t for each row when (new.id > 1) execute function f();",
        )]);
        let of = |k: Kind, n: &str| {
            let d = &s.defs[&(k, format!("t/{n}"))];
            (d.ops, d.sometimes)
        };
        assert_eq!(of(Kind::Policy, "a"), (op::READ, false));
        assert_eq!(of(Kind::Policy, "b"), (op::INSERT, false));
        assert_eq!(of(Kind::Policy, "c"), (op::READ | op::SAVE, false));
        assert_eq!(of(Kind::Trigger, "d"), (op::INSERT | op::DELETE, false));
        assert_eq!(of(Kind::Trigger, "e"), (op::UPDATE, true));
        assert_eq!(of(Kind::Trigger, "f"), (op::UPDATE, true));
    }

    #[test]
    fn drops_move_definitions_out() {
        let s = read(&[
            ("m/1.sql", "create function f() returns int language sql as $$ select 1 $$;\nselect cron.schedule('j', '* * * * *', 'select f()');"),
            ("m/2.sql", "drop function if exists public.f();\nselect cron.unschedule('j');"),
        ]);
        assert!(!s.defs.contains_key(&(Kind::Function, "f/0".into())));
        assert!(!s.defs.contains_key(&(Kind::Job, "j".into())));
        assert_eq!(s.replaced.len(), 2);
    }

    #[test]
    fn overloads_live_side_by_side() {
        let s = read(&[
            ("m/1.sql", "create function public.save(p_id uuid, p_body jsonb, p_day date default null, out ok bool) language sql as $$ select public.touch() $$;"),
            ("m/2.sql", "create function public.save(p_id uuid, p_body jsonb) returns uuid language sql as $$ select public.save(p_id, p_body, null) $$;\n\
              grant execute on function public.save(uuid, jsonb) to authenticated;\n\
              drop function if exists public.gone(int), public.gone2;"),
        ]);
        assert!(s.defs.contains_key(&(Kind::Function, "save/3".into())), "{:?}", s.defs.keys());
        let two = &s.defs[&(Kind::Function, "save/2".into())];
        assert!(two.uses.contains(&(Use::Call("save".into()), false)));
        assert_eq!(s.overloads("save", None).len(), 2);
        assert!(s.changes.iter().any(|c| c.verb == "grant" && c.target.1 == "save/2"));
    }

    #[test]
    fn endpoint_urls() {
        assert_eq!(endpoint_in("https://x.supabase.co/functions/v1/push-message?x=1").as_deref(), Some("push-message"));
        assert_eq!(endpoint_in("/rest/v1/x"), None);
    }

    #[test]
    fn parameters_name_the_overload_a_call_runs() {
        let s = read(&[(
            "m/1.sql",
            "create function f(p_id uuid, inout p_n int, p_day date default null, out ok bool) returns record language sql as $$ select 1 $$;\n\
             create function g(uuid, double precision) returns int language sql as $$ select 1 $$;\n\
             create function h(p_at timestamp with time zone = now(), variadic p_tags text[] default '{}') returns int language sql as $$ select 1 $$;",
        )]);
        let p = |k: &str| s.defs[&(Kind::Function, k.to_string())].params.clone();
        let named = |n: &str, default: bool| Param { name: Some(n.into()), default };
        assert_eq!(p("f/3"), vec![named("p_id", false), named("p_n", false), named("p_day", true)]);
        assert_eq!(p("g/2"), vec![Param { name: None, default: false }, Param { name: None, default: false }]);
        assert_eq!(p("h/2"), vec![named("p_at", true), named("p_tags", true)]);
        let k = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(takes(&p("f/3"), &k(&["p_id", "p_n"])), Some(true));
        assert_eq!(takes(&p("f/3"), &k(&["p_id"])), Some(false), "p_n has no default");
        assert_eq!(takes(&p("f/3"), &k(&["p_id", "p_n", "x"])), Some(false), "x is no parameter");
        assert_eq!(takes(&p("g/2"), &k(&["a"])), None, "unnamed parameters cannot tell");
        assert_eq!(takes(&p("h/2"), &[]), Some(true));
    }
}