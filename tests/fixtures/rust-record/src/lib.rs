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

pub fn unused() -> u32 {
    twice(3)
}

pub const fn twice(n: u32) -> u32 {
    n * 2
}

#[derive(Default)]
pub struct Tally(u32);

impl Tally {
    fn and(self, n: u32) -> Tally {
        Tally(self.0 + n)
    }
}

fn each<T>(start: T, words: &[&str], step: impl Fn(T, u32) -> T) -> T {
    words.iter().fold(start, |t, w| step(t, w.len() as u32))
}

/// The type of `t` comes from another argument, and types of the standard library have an `and` too.
pub fn letters(words: &[&str]) -> u32 {
    each(Tally::default(), words, |t, n| t.and(n)).0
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

    #[test]
    fn counts_letters() {
        assert_eq!(letters(&["tea", "rum"]), 6);
    }
}
