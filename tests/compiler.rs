//! `waterline compiler`: what it says without a compiler to run. The list itself is checked on `examples/shop`, which has one.

mod common;

use std::process::Command;

use common::*;

#[test]
fn it_needs_the_projects_own_compiler() {
    let mut c = Command::new(env!("CARGO_BIN_EXE_waterline"));
    let out = c.args(["compiler", "--repo"]).arg(fixture("watch")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(text.contains("babel-plugin-react-compiler is not installed"), "{text}");
}
