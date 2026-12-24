use rusqlite::{Connection, Result, params};

use crate::prices::with_tax;

const RECENT: &str = "select cents from orders where month = ?1";

pub fn open() -> Result<Connection> {
    Connection::open("shop.db")
}

pub fn add_order(c: &Connection, cents: i64) -> Result<usize> {
    let total = with_tax(cents);
    log(c, "order")?;
    c.execute("INSERT INTO orders (cents) VALUES (?1)", params![total])
}

pub fn orders(c: &Connection, month: &str) -> Result<Vec<i64>> {
    let mut q = c.prepare(RECENT)?;
    q.query_map([month], |r| r.get(0))?.collect()
}

/// Says nothing of the order itself.
fn log(c: &Connection, what: &str) -> Result<usize> {
    c.execute("INSERT INTO visits (what) VALUES (?1)", [what])
}

pub fn visits(c: &Connection) -> Result<i64> {
    c.query_row("SELECT count(*) FROM visits", [], |r| r.get(0))
}
