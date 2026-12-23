use orders::Cart;
use pricing::{Line, Money};

fn quote(cents: i64, count: u32) -> Money {
    let mut cart = Cart::default();
    cart.add(Line::new(Money(cents), count));
    cart.total()
}

fn main() {
    println!("{}", quote(250, 3));
}
