/// Public in its file, but no other crate can name it.
pub fn salt(cents: i64) -> i64 {
    crate::prices::with_tax(cents) ^ 7
}
