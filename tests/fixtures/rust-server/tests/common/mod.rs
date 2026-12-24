use std::process::Command;

pub fn shop(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_shop")).args(args).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}
