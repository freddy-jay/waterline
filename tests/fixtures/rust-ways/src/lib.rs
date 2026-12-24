//! Ways to a function that are not a plain path or a method on a value with a written type.

pub mod dates;
pub mod prices;

use serde::Serialize;

#[derive(Default)]
pub struct Bag {
    pub grams: u32,
}

impl Bag {
    fn add(self, other: Bag) -> Bag {
        Bag { grams: self.grams + other.grams }
    }

    fn label(&self) -> String {
        format!("{} g", self.grams)
    }
}

impl prices::Price {
    fn add(self, other: prices::Price) -> prices::Price {
        prices::Price(self.0 + other.0)
    }

    fn label(&self) -> String {
        format!("{} cents", self.0)
    }
}

#[derive(Serialize)]
pub struct Order {
    #[serde(with = "dates")]
    pub day: u32,
}

pub fn in_a_function(cents: u32) -> u32 {
    use crate::prices;
    use prices::tax::{self, rounded};
    tax::with(rounded(cents))
}

pub fn from_a_start(bags: Vec<Bag>) -> Bag {
    bags.into_iter().fold(Bag::default(), |all, bag| all.add(bag))
}

pub fn from_one_branch(empty: bool) -> String {
    let bag = if empty { Default::default() } else { heavy() };
    bag.label()
}

fn heavy() -> Bag {
    Bag { grams: 5000 }
}

pub fn json(order: &Order) -> String {
    serde_json::to_string(order).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_import() {
        assert_eq!(in_a_function(100), 122);
    }

    #[test]
    fn all_bags() {
        assert_eq!(from_a_start(vec![Bag { grams: 1 }, Bag { grams: 2 }]).grams, 3);
    }

    #[test]
    fn one_branch() {
        assert_eq!(from_one_branch(false), "5000 g");
    }

    #[test]
    fn a_day_as_text() {
        assert_eq!(json(&Order { day: 3 }), r#"{"day":"day 3"}"#);
    }
}
