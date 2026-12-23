use crate::Money;

/// A rule that takes money off.
pub trait Discount {
    fn off(&self, m: Money) -> Money;

    fn label(&self) -> String {
        "discount".to_string()
    }
}

pub struct Percent(pub i64);

impl Discount for Percent {
    fn off(&self, m: Money) -> Money {
        round(Money(m.0 * self.0 / 100))
    }
}

pub struct Flat(pub Money);

impl Discount for Flat {
    fn off(&self, _: Money) -> Money {
        self.0
    }
}

/// Any rule may run.
pub fn apply(m: Money, rules: &[Box<dyn Discount>]) -> Money {
    rules.iter().fold(m, |m, r| Money(m.0 - r.off(m).0))
}

fn round(m: Money) -> Money {
    Money(m.0 / 5 * 5)
}
