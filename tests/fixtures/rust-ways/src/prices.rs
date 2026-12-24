pub struct Price(pub u32);

pub mod tax {
    pub fn with(cents: u32) -> u32 {
        cents * 122 / 100
    }

    pub fn rounded(cents: u32) -> u32 {
        cents / 5 * 5
    }
}
