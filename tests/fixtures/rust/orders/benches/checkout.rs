use orders::Cart;

fn main() {
    let cart = Cart::default();
    std::hint::black_box(cart.total());
}
