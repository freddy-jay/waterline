fn main() {
    match std::env::args().nth(1) {
        Some(word) => println!("{}", words::pick(&word)),
        None => println!("no word"),
    }
}
