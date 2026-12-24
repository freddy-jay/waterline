//! A made-up program that runs one part or another by what is typed.

use clap::Parser;

#[derive(Parser)]
struct Cli {
    files: Vec<String>,
    #[arg(long)]
    list: bool,
    #[arg(long)]
    out: Option<String>,
    #[arg(long)]
    brief: bool,
}

fn is_table(file: &str) -> bool {
    file.ends_with(".csv") || (file.contains(':') && !file.contains(['/', '.']))
}

fn only_files(cli: &Cli) -> bool {
    let other = cli.list || cli.out.is_some();
    !cli.files.is_empty() && !other
}

fn main() {
    let cli = Cli::parse();
    if only_files(&cli) && cli.files.iter().all(|f| is_table(f)) {
        return tables(&cli.files);
    }
    if cli.list {
        names(&cli.files);
        return;
    }
    let tables_only = if cli.files.is_empty() { false } else { cli.files.iter().all(|f| is_table(f)) };
    if let Some(out) = &cli.out {
        if tables_only {
            joined(out);
        }
    } else {
        texts(&cli.files);
    }
}

fn tables(files: &[String]) {
    println!("tables {}", files.len());
}

fn names(files: &[String]) {
    println!("names {}", files.join(" "));
}

fn joined(out: &str) {
    println!("joined {out}");
}

fn texts(files: &[String]) {
    println!("texts {}", files.len());
}
