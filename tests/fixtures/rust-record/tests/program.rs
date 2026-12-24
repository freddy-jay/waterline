use std::process::Command;

fn words(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_words")).args(args).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn a_long_word() {
    assert_eq!(words(&["coffee"]), "coffee!");
}

#[test]
fn a_short_word() {
    assert_eq!(words(&["tea"]), "TEA");
}

#[test]
fn needs_a_file_git_does_not_have() {
    assert_eq!(words(&[std::fs::read_to_string("local.txt").unwrap().trim()]), "");
}

#[test]
fn nothing_to_show() {
    assert!(std::path::Path::new("Cargo.toml").exists());
}

#[test]
fn no_word() {
    assert_eq!(words(&[]), "no word");
}
