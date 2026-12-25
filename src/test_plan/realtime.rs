//! A new column that can grow, in a table whose changes the app gets over Supabase Realtime. A change over 1 MB comes
//! without its larger values, so a list that works in every test can be missing once it is long.

use rayon::prelude::*;
use serde_json::{Value, json};

use super::Item;
use crate::report::Report;
use crate::system::Role;
use crate::system::sql::Kind;

/// A new column, and where the app listens to its table.
pub struct Grows {
    pub node: u32,
    /// `orders.removed`.
    column: String,
    /// As written: `jsonb`, `text[]`.
    kind: String,
    /// File and line.
    heard: Vec<(u32, u32)>,
}

/// The type of a column that holds as much as is put in it: a list or a document. A `text` could too, but is mostly a
/// name or a state.
fn growing(line: &str, column: &str) -> Option<String> {
    let mut words = line.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')')).filter(|w| !w.is_empty());
    words.find(|w| w.trim_matches('"').eq_ignore_ascii_case(column))?;
    let kind = words.next()?.to_ascii_lowercase();
    let list = kind.ends_with(']') || words.next().is_some_and(|w| w.eq_ignore_ascii_case("array"));
    match kind.as_str() {
        "json" | "jsonb" | "bytea" | "hstore" => Some(kind),
        _ if kind.ends_with(']') => Some(kind),
        _ if list => Some(format!("{kind}[]")),
        _ => None,
    }
}

/// The tables whose rows a file gets as they change, with the line: `.on('postgres_changes', { table: 'orders' }, ...)`.
/// `*` for a whole schema. A deletion alone brings no values.
fn heard(text: &str) -> Vec<(String, u32)> {
    let value = |options: &str, key: &str| -> Option<String> {
        let (_, rest) = options.split_once(&format!("{key}:"))?;
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"' | '`'))?;
        Some(rest[1..].split(quote).next()?.to_string())
    };
    let mut out = Vec::new();
    for (at, _) in text.match_indices("postgres_changes") {
        let Some(options) = text[at..].split_once('{').filter(|(before, _)| !before.contains([')', ';'])).map(|o| o.1) else { continue };
        let mut depth = 1;
        let end = options.char_indices().find(|(_, c)| {
            depth += match c { '{' => 1, '}' => -1, _ => 0 };
            depth == 0
        });
        let options = &options[..end.map_or(options.len(), |e| e.0)];
        if value(options, "event").as_deref() == Some("DELETE") {
            continue;
        }
        let table = match value(options, "table") {
            Some(t) => t,
            // A name that is computed is not known.
            None if options.contains("table") => continue,
            None => "*".to_string(),
        };
        let schema = value(options, "schema").filter(|s| s != "public" && s != "*");
        let line = text[..at].matches('\n').count() as u32 + 1;
        out.push((schema.map_or(table.clone(), |s| format!("{s}.{table}")), line));
    }
    out
}

/// The type of a column that can grow, by its node.
fn kind_of(rep: &Report, n: u32, key: &str) -> Option<String> {
    let g = &rep.built.graph;
    let file = rep.file(g.node_file[n as usize]);
    let &(_, a, b) = rep.built.ranges.get(file)?.iter().find(|r| r.0 == g.node_name[n as usize])?;
    let text = std::fs::read_to_string(rep.cfg.root.join(file)).ok()?;
    let lines: Vec<&str> = text.lines().skip(a as usize - 1).take((b - a) as usize + 1).map(|l| l.split("--").next().unwrap_or_default()).collect();
    growing(&lines.join(" "), key.rsplit('.').next().unwrap_or(key))
}

/// Whether a column holds a list or a document.
pub(super) fn grows(rep: &Report, table: &str, column: &str) -> bool {
    let key = format!("{table}.{column}");
    let info = rep.built.system.iter().flat_map(|s| &s.info);
    info.filter(|(_, i)| i.kind == Kind::Column && i.role == Role::Def && i.key == key).any(|(&n, i)| kind_of(rep, n, &i.key).is_some())
}

pub(super) fn find(rep: &Report, items: &[Item]) -> Vec<Grows> {
    let g = &rep.built.graph;
    let Some(sys) = &rep.built.system else { return Vec::new() };
    let mut out: Vec<Grows> = Vec::new();
    // In a table that is new too, the column is one of many: nothing worked before it.
    for n in items.iter().filter(|it| it.parts_only).flat_map(|it| it.parts.iter().copied()) {
        let Some(i) = sys.info.get(&n).filter(|i| i.kind == Kind::Column && i.role == Role::Def) else { continue };
        if let Some(kind) = kind_of(rep, n, &i.key) {
            out.push(Grows { node: n, column: i.key.clone(), kind, heard: Vec::new() });
        }
    }
    if out.is_empty() {
        return out;
    }
    let all: Vec<(u32, Vec<(String, u32)>)> = (0..g.files.len() as u32)
        .into_par_iter()
        .filter(|&f| !rep.file(f).ends_with(".sql") && !super::in_tests(rep.file(f)))
        .map(|f| (f, std::fs::read_to_string(rep.cfg.root.join(rep.file(f))).map(|t| heard(&t)).unwrap_or_default()))
        .collect();
    for c in &mut out {
        let table = c.column.rsplit_once('.').map_or("", |t| t.0);
        let table = table.strip_prefix("public.").unwrap_or(table);
        let every = table.rsplit_once('.').map_or("*".to_string(), |(s, _)| format!("{s}.*"));
        c.heard = all.iter().flat_map(|(f, l)| l.iter().filter(|(t, _)| *t == table || *t == every).map(|(_, line)| (*f, *line))).collect();
    }
    out.retain(|c| !c.heard.is_empty());
    out
}

pub fn text(rep: &Report, list: &[Grows], few: usize) {
    if list.is_empty() {
        return;
    }
    println!("  Sent in a realtime message");
    for c in list.iter().take(few) {
        let heard: Vec<String> = c.heard.iter().map(|(f, l)| format!("{}:{l}", rep.short(rep.file(*f)))).collect();
        println!("    {} ({})  heard at {}", rep.b(&c.column), c.kind, super::out::some(&heard, 3));
    }
    if list.len() > few {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", list.len() - few)));
    }
    println!("    Is it right when the value is large? Over 1 MB, Supabase leaves every value above 64 bytes out of the message");
}

pub fn json(rep: &Report, list: &[Grows]) -> Value {
    list.iter().map(|c| json!({ "id": rep.decl_id(c.node), "column": c.column, "type": c.kind, "heard": c.heard.iter().map(|(f, l)| json!({ "file": rep.file(*f), "line": l })).collect::<Vec<_>>() })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_that_grow() {
        let kind = |l| growing(l, "removed");
        assert_eq!(kind("alter table public.orders add column if not exists removed jsonb not null default '[]';").as_deref(), Some("jsonb"));
        assert_eq!(kind("add column \"removed\" text[] default '{}'").as_deref(), Some("text[]"));
        assert_eq!(kind("add column removed uuid array;").as_deref(), Some("uuid[]"));
        assert_eq!(kind("add column removed boolean default false;"), None);
        assert_eq!(kind("add column removed text;"), None);
    }

    #[test]
    fn tables_that_are_heard() {
        let t = "a\nc.on('postgres_changes', { event: '*', schema: 'public', filter: `id=eq.${id}`, table: 'orders' }, f)\n .on('postgres_changes', { event: 'DELETE', schema: 'public', table: 'days' }, f)\n .on(\"postgres_changes\", { event: 'INSERT', schema: 'shop' }, f).on('postgres_changes', { event: '*', table: TABLE }, f)";
        assert_eq!(heard(t), [("orders".to_string(), 2), ("shop.*".to_string(), 4)]);
        assert!(heard("// postgres_changes; { table: 'orders' }").is_empty());
    }
}
