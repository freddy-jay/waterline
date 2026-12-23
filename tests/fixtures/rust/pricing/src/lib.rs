//! What things cost. A made-up shop: each file holds a shape of Rust code that waterline must follow.

mod money;
pub mod discount;

pub use money::Money;

/// A price list line.
pub struct Line {
    pub price: Money,
    pub count: u32,
}

impl Line {
    pub fn new(price: Money, count: u32) -> Self {
        Self { price, count }
    }

    pub fn total(&self) -> Money {
        Money(self.price.0 * i64::from(self.count))
    }
}

pub fn total(lines: &[Line]) -> Money {
    lines.iter().map(|l| l.total()).fold(Money(0), |a, b| a + b)
}

/// Used by nothing.
pub fn unused() -> u32 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<Line> {
        vec![Line::new(Money(150), 2), Line::new(Money(99), 1)]
    }

    #[test]
    fn adds_every_line() {
        assert_eq!(total(&lines()), Money(399));
    }

    #[test]
    fn unused_is_one() {
        assert_eq!(unused(), 1);
    }
}
