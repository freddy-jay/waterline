#![deny(warnings)]
#![forbid(unsafe_code)]

const MARK: &str = "!";

pub fn pick(word: &str) -> String {
    if word.len() > 5 { long(word) } else { short(word) }
}

fn long(word: &str) -> String {
    format!("{word}{MARK}")
}

fn short(word: &str) -> String {
    word.to_uppercase()
}

pub const fn twice(n: u32) -> u32 {
    n * 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_words() {
        assert_eq!(short("tea"), "TEA");
    }

    #[test]
    #[ignore]
    fn slow_words() {
        assert_eq!(short("rum"), "RUM");
    }

    #[test]
    fn doubles() {
        assert_eq!(twice(2), 4);
    }
}
