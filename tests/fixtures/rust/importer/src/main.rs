fn main() {
    let lines = vec![pricing::Line::new(pricing::Money(100), 1)];
    println!("{}", pricing::total(&lines));
}
