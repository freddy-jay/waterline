use pricing as money;
use pricing::{Line, Money};

pub mod cart;
#[cfg(feature = "export")]
pub mod export;
#[cfg(windows)]
pub mod receipts;

pub use cart::Cart;

macro_rules! sum {
    ($lines:expr) => {
        money::total($lines)
    };
}

pub fn invoice(lines: &[Line]) -> Money {
    sum!(lines)
}
