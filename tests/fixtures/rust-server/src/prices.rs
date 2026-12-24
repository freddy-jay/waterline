use std::path::Path;

pub fn version() -> &'static str {
    include_str!("../data/version.txt")
}

pub fn with_tax(cents: i64) -> i64 {
    cents + cents / 5
}

/// One price per line.
pub fn read(file: &Path) -> std::io::Result<Vec<i64>> {
    Ok(std::fs::read_to_string(file)?.lines().filter_map(|l| l.parse().ok()).collect())
}
