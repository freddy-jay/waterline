use std::process::Command;

const CASES: [&str; 2] = ["b.csv", "c.csv"];

fn tidy(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_tidy")).args(args).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn listed(file: &str) -> String {
    tidy(&["--list", file])
}

#[test]
fn a_table() {
    assert_eq!(tidy(&["a.csv", "--brief"]), "tables 1\n");
}

#[test]
fn a_table_from_a_constant() {
    for c in CASES {
        assert_eq!(tidy(&[c]), "tables 1\n");
    }
}

#[test]
fn a_table_in_a_variable() {
    let mut args = vec!["--brief"];
    args.push("a.csv");
    assert_eq!(tidy(&args), "tables 1\n");
}

#[test]
fn a_text() {
    assert_eq!(tidy(&["a.txt"]), "texts 1\n");
}

#[test]
fn a_text_then_a_table_without_the_helper() {
    assert_eq!(tidy(&["a.txt"]), "texts 1\n");
    let out = Command::new(env!("CARGO_BIN_EXE_tidy")).arg("a.csv").output().unwrap();
    assert_eq!(out.stdout, b"tables 1\n");
}

#[test]
fn a_list() {
    assert_eq!(listed("a.csv"), "names a.csv\n");
}

#[test]
fn joined_tables() {
    assert_eq!(tidy(&["--out", "all.csv", "a.csv"]), "joined all.csv\n");
}
