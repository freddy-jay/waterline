use orders::Cart;
use pricing::{Line, Money};

pub fn cart() -> Cart {
    let mut c = Cart::default();
    c.add(Line::new(Money(500), 2));
    c
}
