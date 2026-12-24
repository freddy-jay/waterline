mod common;

use common::shop;

#[test]
fn a_price_has_tax() {
    assert_eq!(shop(&["price", "100"]), "120\n");
}

#[test]
fn a_dry_run_prints_the_heading() {
    assert_eq!(shop(&["report", "may", "--dry-run"]), "Sales of may\n");
}

#[test]
fn the_version_is_a_flag() {
    assert_eq!(shop(&["--price-version"]).trim(), "7");
}
