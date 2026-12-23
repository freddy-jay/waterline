use pricing::Money;
use pricing::discount::{Discount, Percent};

#[test]
fn ten_percent() {
    assert_eq!(Percent(10).off(Money(1000)), Money(100));
}
