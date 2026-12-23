//! The key of a cached query, as far as the source tells it, and which queries a refresh of a key reaches.

use crate::values::{Expr, Text, Value, Values, each};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub parts: Vec<Text>,
    /// More parts may follow that the source does not tell.
    pub open: bool,
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let mut parts: Vec<String> = self.parts.iter().map(Text::to_string).collect();
        if self.open {
            parts.push("...".into());
        }
        write!(f, "[{}]", parts.join(", "))
    }
}

impl Key {
    /// The keys an expression can be; None for each that cannot be read. `['orders', id]`, or one text (`'orders'`).
    /// A key whose first part is not known would match every query, so it counts as not read.
    pub fn read(values: &Values, v: &Value) -> Vec<Option<Key>> {
        let mut out = Vec::new();
        for v in values.follow(v) {
            let keys = match &v.expr {
                Expr::Nothing => continue,
                Expr::List(_) => Key::list(values, vec![Key { parts: Vec::new(), open: false }], &v, 0),
                Expr::Text(_) | Expr::Join(_) => values.texts(&v).into_iter().map(|t| Key { parts: vec![t], open: false }).collect(),
                _ => Vec::new(),
            };
            let known = |k: &Key| k.parts.first().is_some_and(|p| !p.is_any());
            if keys.is_empty() {
                out.push(None);
            }
            out.extend(keys.into_iter().map(|k| known(&k).then_some(k)));
        }
        out
    }

    /// `so_far`, each with the items of a list after it.
    fn list(values: &Values, mut so_far: Vec<Key>, list: &Value, depth: u8) -> Vec<Key> {
        for (spread, item) in list.items().unwrap_or_default() {
            if !spread {
                let add = |mut k: Key, t| {
                    k.parts.push(t);
                    k
                };
                so_far = each(so_far, &values.texts(&item), add, Text::any);
                continue;
            }
            match values.follow(&item).as_slice() {
                [one] if depth < 4 && one.items().is_some() => so_far = Key::list(values, so_far, one, depth + 1),
                _ => so_far.iter_mut().for_each(|k| k.open = true),
            }
            if so_far.iter().any(|k| k.open) {
                break;
            }
        }
        so_far
    }

    /// Whether a refresh of this key reaches the query `of`: its key starts with this one, or is this one when `exact`.
    /// Some(true) when the source tells it, Some(false) when it can.
    pub fn reaches(&self, of: &Key, exact: bool) -> Option<bool> {
        if exact && !self.open && !of.open && self.parts.len() != of.parts.len() {
            return None;
        }
        let mut sure = !self.open;
        for (i, p) in self.parts.iter().enumerate() {
            match of.parts.get(i) {
                Some(q) => sure &= p.same(q)?,
                None if of.open => return Some(false),
                None => return None,
            }
        }
        Some(sure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(parts: &[&str], open: bool) -> Key {
        Key { parts: parts.iter().map(|p| if *p == "*" { Text::any() } else { Text::of(p) }).collect(), open }
    }

    #[test]
    fn a_refresh_reaches_the_keys_it_starts() {
        let orders = key(&["orders"], false);
        assert_eq!(orders.reaches(&key(&["orders"], false), false), Some(true));
        assert_eq!(orders.reaches(&key(&["orders", "*"], false), false), Some(true));
        assert_eq!(orders.reaches(&key(&["notes"], false), false), None);
        assert_eq!(orders.reaches(&key(&["orders", "*"], false), true), None);
        assert_eq!(key(&["orders", "*"], false).reaches(&orders, false), None);
        assert_eq!(key(&["orders", "a"], false).reaches(&key(&["orders", "*"], false), false), Some(false));
        assert_eq!(key(&["orders", "a"], false).reaches(&key(&["orders"], true), false), Some(false));
        assert_eq!(key(&["orders"], true).reaches(&key(&["orders", "a"], false), true), Some(false));
        assert_eq!(key(&["orders", "a"], false).to_string(), "['orders', 'a']");
    }
}
