use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, Result};

use crate::db;

pub fn heading(month: &str) -> String {
    format!("Sales of {month}")
}

fn line(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

pub fn sales(c: &Connection, month: &str) -> Result<String> {
    let mut out = String::new();
    for cents in db::orders(c, month)? {
        out.push_str(&line(cents));
    }
    Ok(out)
}

fn file(month: &str) -> PathBuf {
    Path::new("out").join(format!("sales-{month}.txt"))
}

/// Written under another name first, so that nobody reads half a report.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

pub fn save(month: &str, text: &str) -> std::io::Result<()> {
    let mut last = File::create("out/last.txt")?;
    writeln!(last, "{}", heading(month))?;
    write(&file(month), text)
}

pub fn load(month: &str) -> std::io::Result<String> {
    fs::read_to_string(file(month))
}
