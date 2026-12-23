//! Foreign keys that pass a delete on: `references profiles (id) on delete cascade` deletes the rows here with the
//! profile, and `on delete set null` updates them. Both run the triggers of this table, which no statement names.

use super::sql::{Tok, Token, name_at, norm, op};

/// A foreign key of the table `from` that acts when a row of `to` is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cascade {
    pub from: String,
    pub to: String,
    /// What happens to the rows of `from`: `op::DELETE`, or `op::UPDATE` for `set null`.
    pub op: u8,
    /// The name of the constraint, as Postgres makes it when none is given.
    name: String,
    columns: Vec<String>,
}

/// The parts of a list at its top level: `a, f(b, c)` is `a` and `f(b, c)`.
pub fn items(t: &[Token]) -> Vec<&[Token]> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0, 0);
    for (k, x) in t.iter().enumerate() {
        match x.tok {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => depth -= 1,
            Tok::Punct(',') if depth == 0 => {
                out.push(&t[start..k]);
                start = k + 1;
            }
            _ => {}
        }
    }
    out.push(&t[start..]);
    out
}

/// The foreign key in one part of a table: a column (`owner uuid references ...`) or a constraint.
pub fn read(table: &str, t: &[Token]) -> Option<Cascade> {
    let w = |i: usize| if let Some(Tok::Ident(s)) = t.get(i).map(|x| &x.tok) { s.as_str() } else { "" };
    let find = |from: usize, words: &[&str]| (from..t.len()).find(|&i| words.iter().enumerate().all(|(k, x)| w(i + k) == *x));
    let at = find(0, &["references"])?;
    let acts = find(at, &["on", "delete"])?;
    let op = match (w(acts + 2), w(acts + 3)) {
        ("cascade", _) => op::DELETE,
        ("set", "null" | "default") => op::UPDATE,
        _ => return None,
    };
    let columns = match find(0, &["foreign", "key"]).filter(|&k| k < at) {
        Some(k) => (k + 2..at).map(w).filter(|c| !c.is_empty()).map(String::from).collect(),
        None => vec![w(0).to_string()],
    };
    let short = table.rsplit('.').next().unwrap_or(table);
    let name = find(0, &["constraint"]).filter(|&k| k < at).map_or_else(|| format!("{short}_{}_fkey", columns.join("_")), |k| w(k + 1).to_string());
    Some(Cascade { from: table.to_string(), to: norm(&name_at(t, at + 1)?), op, name, columns })
}

/// The foreign keys as the migrations leave them.
#[derive(Debug, Default)]
pub struct Cascades(Vec<Cascade>);

impl Cascades {
    pub fn iter(&self) -> impl Iterator<Item = &Cascade> {
        self.0.iter()
    }

    pub fn add(&mut self, c: Option<Cascade>) {
        let Some(c) = c else { return };
        self.drop_name(&c.from, &c.name);
        self.0.push(c);
    }

    pub fn drop_name(&mut self, table: &str, name: &str) {
        self.0.retain(|c| c.from != table || c.name != name);
    }

    pub fn drop_column(&mut self, table: &str, column: &str) {
        self.0.retain(|c| c.from != table || !c.columns.iter().any(|x| x == column));
    }

    pub fn drop_table(&mut self, table: &str) {
        self.0.retain(|c| c.from != table && c.to != table);
    }

    pub fn rename(&mut self, old: &str, new: &str) {
        for t in self.0.iter_mut().flat_map(|c| [&mut c.from, &mut c.to]).filter(|t| *t == old) {
            *t = new.to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::op;
    use crate::system::sql::Schema;

    fn left(sql: &str) -> Vec<(String, String, u8)> {
        let s = Schema::read(&[("1.sql".to_string(), sql.to_string())]);
        s.cascades.iter().map(|c| (c.from.clone(), c.to.clone(), c.op)).collect()
    }

    #[test]
    fn foreign_keys_that_act_on_a_delete() {
        let one = |sql: &str, op: u8| assert_eq!(left(sql), [("photos".to_string(), "profiles".to_string(), op)], "{sql}");
        one("create table photos (id uuid, owner uuid not null references public.profiles (id) on delete cascade, n int);", op::DELETE);
        one("create table photos (id uuid, owner uuid references profiles on update cascade on delete set null);", op::UPDATE);
        one("create table photos (a int, b int, constraint p foreign key (a, b) references profiles (a, b) on delete cascade);", op::DELETE);
        one("create table photos (a int); alter table public.photos add column owner uuid references profiles (id) on delete cascade;", op::DELETE);
        one("create table photos (a int); alter table photos add constraint p foreign key (a) references profiles (id) on delete cascade not valid;", op::DELETE);
        one("create table pics (a int references people (id) on delete cascade); alter table pics rename to photos; alter table people rename to profiles;", op::DELETE);
        // The last one of a name counts.
        one("create table photos (a int references profiles (id)); alter table photos drop constraint photos_a_fkey, add constraint photos_a_fkey foreign key (a) references profiles (id) on delete set null;", op::UPDATE);
    }

    #[test]
    fn ones_that_do_not_or_no_longer() {
        for sql in [
            "create table photos (owner uuid references profiles (id));",
            "create table photos (owner uuid references profiles (id) on delete restrict);",
            "create table photos (owner uuid references profiles (id) on update cascade);",
            "create table photos (owner uuid references profiles (id) on delete cascade); alter table photos drop constraint if exists photos_owner_fkey;",
            "create table photos (owner uuid references profiles (id) on delete cascade); alter table photos drop column owner;",
            "create table photos (owner uuid references profiles (id) on delete cascade); drop table photos;",
        ] {
            assert_eq!(left(sql), [], "{sql}");
        }
    }
}
