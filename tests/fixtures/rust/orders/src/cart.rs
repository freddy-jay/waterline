use std::collections::HashMap;

use pricing::discount::{Discount, Flat, apply};
use pricing::{Line, Money, total as price_of};

#[derive(Default)]
pub struct Cart {
    pub lines: Vec<Line>,
    rules: Vec<Box<dyn Discount>>,
}

impl Cart {
    pub fn add(&mut self, l: Line) -> &mut Self {
        self.lines.push(l);
        self
    }

    pub fn less(&mut self, m: Money) {
        self.rules.push(Box::new(Flat(m)));
    }

    pub fn total(&self) -> Money {
        apply(price_of(&self.lines), &self.rules)
    }
}

pub struct Carts {
    open: HashMap<u32, Cart>,
}

impl Carts {
    pub fn due(&self, id: u32) -> Option<Money> {
        self.open.get(&id).map(|c| c.total())
    }

    pub fn largest(&self) -> Option<Money> {
        self.open.values().map(Cart::total).max_by_key(|m| m.0)
    }
}
