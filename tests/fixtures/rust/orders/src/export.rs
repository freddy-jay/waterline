use crate::Cart;

pub fn csv(carts: &[Cart]) -> String {
    carts.iter().map(|c| format!("{}\n", c.total())).collect()
}
