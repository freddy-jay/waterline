mod common;

#[test]
fn an_invoice_is_the_sum() {
    assert_eq!(orders::invoice(&common::cart().lines), pricing::Money(1000));
}
