//! Whether a value (`read::Ex`) has a field, and under which keys.

use std::collections::BTreeSet;

use rustc_hash::FxHashSet as HashSet;

use super::Field;
use super::read::{Ex, Read};

/// The keys that lead to the field: none when the value is the field itself.
pub type Way = Vec<String>;

/// Longer ways, and more of them, say nothing new: a list in itself has no end.
const DEEP: usize = 6;
const MANY: usize = 24;

/// What a value has of a field.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Has {
    pub ways: BTreeSet<Way>,
    /// A part of it could not be followed.
    pub unknown: bool,
}

impl Has {
    fn join(&mut self, o: Has) {
        self.unknown |= o.unknown;
        for w in o.ways {
            if self.ways.len() < MANY {
                self.ways.insert(w);
            }
        }
    }

    fn itself() -> Has {
        Has { ways: BTreeSet::from([Vec::new()]), unknown: false }
    }

    fn under(self, key: &str) -> Has {
        let ways = self.ways.into_iter().filter(|w| w.len() < DEEP).map(|w| std::iter::once(key.to_string()).chain(w).collect()).collect();
        // The object is known, what stands under the key is not.
        Has { ways, unknown: false }
    }

    fn without(mut self, is_gone: impl Fn(&str) -> bool) -> Has {
        self.ways.retain(|w| !w.first().is_some_and(|k| is_gone(k)));
        self
    }
}

pub struct Flow<'r> {
    read: &'r Read,
    field: &'r Field,
    /// The names that are being followed: one that is made of itself has nothing new.
    open: HashSet<usize>,
}

impl<'r> Flow<'r> {
    pub fn new(read: &'r Read, field: &'r Field) -> Self {
        Flow { read, field, open: HashSet::default() }
    }

    pub fn has(&mut self, e: &Ex) -> Has {
        match e {
            Ex::No => Has::default(),
            Ex::Unknown => Has { unknown: true, ..Default::default() },
            &Ex::Local(i) => {
                if !self.open.insert(i) {
                    return Has::default();
                }
                let read = self.read;
                let l = &read.locals[i];
                let found = self.has(&l.from);
                self.open.remove(&i);
                self.named(&l.name, found)
            }
            Ex::Member(of, k) => {
                // `user.birthday` says it, whatever `user` is.
                if self.field.is(k) {
                    return Has::itself();
                }
                let of = self.has(of);
                let mut out = Has { unknown: of.unknown, ..Default::default() };
                for w in of.ways {
                    match w.first() {
                        Some(first) if first == k => drop(out.ways.insert(w[1..].to_vec())),
                        // A part of the field. `length` is none.
                        None if k != "length" => drop(out.ways.insert(w)),
                        _ => {}
                    }
                }
                out
            }
            Ex::Object(list) => {
                let mut out = Has::default();
                for (k, v) in list {
                    let v = self.has(v);
                    match k {
                        None => out.join(v),
                        Some(k) => {
                            // What comes later takes its place.
                            out = out.without(|x| x == k);
                            out.join(if self.field.is(k) { self.named(k, v).under(k) } else { v.under(k) });
                        }
                    }
                }
                out
            }
            Ex::Any(list) => {
                let mut out = Has::default();
                list.iter().for_each(|e| out.join(self.has(e)));
                out
            }
            Ex::Without(of, keys) => self.has(of).without(|k| keys.iter().any(|x| x == k)),
            Ex::Only(of, keys) => self.has(of).without(|k| !keys.iter().any(|x| x == k)),
            Ex::Text(of) => {
                let of = self.has(of);
                Has { unknown: of.unknown, ways: of.ways.into_iter().filter(|w| w.is_empty()).collect() }
            }
        }
    }

    /// A value that has the name of the field is the field, unless it is known to be something else: `{ email: true }`.
    fn named(&self, name: &str, found: Has) -> Has {
        if self.field.is(name) && (found.unknown || !found.ways.is_empty()) { Has::itself() } else { found }
    }
}
