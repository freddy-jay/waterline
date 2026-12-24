//! What a request does to the database, read from the migrations: an app on PostgREST (Supabase) reads and saves with
//! `POST /rpc/NAME`, and only the function says which. So a read by a function counts as one, and a save explains only
//! the reads of what it saved.

use std::collections::BTreeSet;
use std::path::Path;

use rustc_hash::FxHashMap;

use crate::config::Config;
use crate::system::sql::{Def, Kind, Schema, Use, op};
use crate::system::{self, detect};

/// The tables a request reads and saves. None in its place: it can touch anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Touches {
    pub reads: BTreeSet<String>,
    pub saves: BTreeSet<String>,
}

pub struct Database {
    schema: Schema,
    functions: FxHashMap<String, Option<Touches>>,
}

/// Whether a path is one this can say something of, so that nobody else pays for reading the migrations.
pub fn is_asked(path: &str) -> bool {
    function_of(path).is_some() || table_of(path).is_some()
}

fn function_of(path: &str) -> Option<&str> {
    path.rsplit_once("/rpc/").map(|(_, f)| f).filter(|f| !f.contains('/'))
}

fn table_of(path: &str) -> Option<&str> {
    path.rsplit_once("/rest/v1/").map(|(_, t)| t).filter(|t| !t.is_empty() && !t.contains('/'))
}

impl Database {
    /// None when the repo has no migrations that waterline knows.
    pub fn read(root: &Path, config: Option<&Path>) -> Option<Database> {
        let mut cfg = Config::load(root, config).ok()?;
        detect::apply(&mut cfg);
        let sys = cfg.system.filter(|s| !s.migrations.is_empty())?;
        Some(Database { schema: system::schema(root, &sys), functions: FxHashMap::default() })
    }

    /// `embeds`: the tables a read names in `select=*,lines(*)`.
    pub fn touches(&mut self, method: &str, path: &str, embeds: &[String]) -> Option<Touches> {
        if let Some(f) = function_of(path) {
            if let Some(known) = self.functions.get(f) {
                return known.clone();
            }
            let found = Walk::new(&self.schema).function(f);
            self.functions.insert(f.to_string(), found.clone());
            return found;
        }
        let table = table_of(path)?;
        let mut w = Walk::new(&self.schema);
        for t in std::iter::once(table).chain(embeds.iter().map(String::as_str)) {
            // An embed can also be named by its key: then what it reads is not known.
            if !w.is_table(t) {
                return None;
            }
            w.read(t);
        }
        match method {
            "GET" | "HEAD" => {}
            "POST" => w.save(table, op::INSERT | op::UPDATE),
            "PATCH" | "PUT" => w.save(table, op::UPDATE | op::INSERT),
            "DELETE" => w.save(table, op::DELETE),
            _ => return None,
        }
        w.done()
    }
}

/// Follows what a definition uses, through the functions it calls, the triggers it sets off, the policies of what it
/// reads and the deletes that pass on.
struct Walk<'a> {
    schema: &'a Schema,
    out: Touches,
    seen: BTreeSet<(Kind, String)>,
    saved: BTreeSet<(String, u8)>,
    /// It runs something that cannot be followed.
    open: bool,
}

impl<'a> Walk<'a> {
    fn new(schema: &'a Schema) -> Self {
        Walk { schema, out: Touches::default(), seen: BTreeSet::new(), saved: BTreeSet::new(), open: false }
    }

    fn done(self) -> Option<Touches> {
        (!self.open).then_some(self.out)
    }

    fn function(mut self, name: &str) -> Option<Touches> {
        let all = self.schema.overloads(name, None);
        if all.is_empty() {
            return None;
        }
        all.into_iter().for_each(|key| self.definition(Kind::Function, key));
        self.done()
    }

    fn is_table(&self, name: &str) -> bool {
        [Kind::Table, Kind::View].iter().any(|k| self.schema.defs.contains_key(&(*k, name.to_string())))
    }

    fn definition(&mut self, kind: Kind, key: String) {
        let id = (kind, key);
        let Some(d) = self.schema.defs.get(&id) else { return };
        if self.seen.insert(id) {
            self.uses(d);
        }
    }

    fn uses(&mut self, d: &Def) {
        self.open |= !d.unknown.is_empty();
        for (u, _) in &d.uses {
            match u {
                Use::Call(f) => self.schema.overloads(f, None).into_iter().for_each(|key| self.definition(Kind::Function, key)),
                Use::Table(t) => self.read(t),
                Use::Save(t, op) => self.save(t, *op),
                // What an edge function does is not followed.
                Use::Endpoint(_) => self.open = true,
                Use::Column(_) => {}
            }
        }
    }

    fn on(&mut self, kind: Kind, table: &str, ops: u8) {
        let hit = self.schema.defs.values().filter(|d| d.kind == kind && d.table.as_deref() == Some(table) && (ops == 0 || d.ops & ops != 0));
        hit.map(|d| d.key.clone()).collect::<Vec<_>>().into_iter().for_each(|key| self.definition(kind, key));
    }

    fn read(&mut self, table: &str) {
        if self.out.reads.insert(table.to_string()) {
            self.definition(Kind::View, table.to_string());
            self.on(Kind::Policy, table, 0);
        }
    }

    fn save(&mut self, table: &str, ops: u8) {
        if ops == 0 || !self.saved.insert((table.to_string(), ops)) {
            return;
        }
        self.out.saves.insert(table.to_string());
        self.on(Kind::Trigger, table, ops);
        if ops & op::DELETE != 0 {
            let passed: Vec<(String, u8)> = self.schema.cascades.iter().filter(|c| c.to == table).map(|c| (c.from.clone(), c.op)).collect();
            passed.into_iter().for_each(|(t, op)| self.save(&t, op));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touches(method: &str, path: &str, embeds: &[&str]) -> Option<(String, String)> {
        let sql = "
            create table orders (id int primary key, total int);
            create table lines (id int, order_id int references orders (id) on delete cascade);
            create table log (n int);
            create table people (id int);
            create view totals as select sum(total) from orders;
            create policy own on lines for select using (exists (select 1 from people));
            create function note() returns trigger language plpgsql as $$ begin insert into log values (1); return new; end $$;
            create trigger noted after delete on lines for each row execute function note();
            create function total() returns int language sql as $$ select sum(total) from orders $$;
            create function both() returns int language sql as $$ select total(); update people set id = 1; $$;
            create function any_table(t text) returns void language plpgsql as $$ begin execute t; end $$;";
        let mut db = Database { schema: Schema::read(&[("1.sql".into(), sql.into())]), functions: FxHashMap::default() };
        let embeds: Vec<String> = embeds.iter().map(|e| e.to_string()).collect();
        let list = |s: BTreeSet<String>| s.into_iter().collect::<Vec<_>>().join(" ");
        db.touches(method, path, &embeds).map(|t| (list(t.reads), list(t.saves)))
    }

    #[test]
    fn what_a_request_reads_and_saves() {
        let is = |method: &str, path: &str, embeds: &[&str], reads: &str, saves: &str| {
            assert_eq!(touches(method, path, embeds), Some((reads.to_string(), saves.to_string())), "{method} {path}");
        };
        is("POST", "/rest/v1/rpc/total", &[], "orders", "");
        is("POST", "/rest/v1/rpc/both", &[], "orders", "people");
        is("GET", "/rest/v1/totals", &[], "orders totals", "");
        // The policy of `lines` reads `people`.
        is("GET", "/rest/v1/orders", &["lines"], "lines orders people", "");
        // The lines go with the order, and their trigger writes the log.
        is("DELETE", "/rest/v1/orders", &[], "orders", "lines log orders");
    }

    #[test]
    fn what_cannot_be_followed_is_not_known() {
        for (path, embeds) in [("/rest/v1/rpc/any_table", &[][..]), ("/rest/v1/rpc/other", &[]), ("/rest/v1/other", &[]), ("/rest/v1/orders", &["orders_id_fkey"]), ("/api/orders", &[])] {
            assert_eq!(touches("GET", path, embeds), None, "{path}");
        }
    }
}
