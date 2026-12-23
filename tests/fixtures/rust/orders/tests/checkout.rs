mod common;

use pricing::Money;

#[test]
fn a_cart_costs_its_lines() {
    assert_eq!(common::cart().total(), Money(1000));
}

#[test]
fn a_discount_comes_off() {
    let mut c = common::cart();
    c.less(Money(100));
    assert_eq!(c.total(), Money(900));
}
