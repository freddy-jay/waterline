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

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! taxed {
        ($name:ident, $cents:expr, $out:expr) => {
            #[test]
            fn $name() {
                assert_eq!(with_tax($cents), $out);
            }
        };
    }

    taxed!(nothing, 0, 0);

    #[test]
    #[ignore]
    fn a_big_price() {
        assert_eq!(with_tax(1_000_000), 1_200_000);
    }
}
