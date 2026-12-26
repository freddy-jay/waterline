//! Rust code: the Cargo packages of a repo, and who uses a declaration across them. It stands beside the app's graph,
//! which holds JavaScript and TypeScript, and shares only the way changes are asked for.

mod ask;
mod body;
mod builds;
mod callers;
mod changes;
mod cfg;
mod data;
mod entries;
mod graph;
mod inputs;
mod names;
mod outside;
mod proof;
mod read;
mod record;
mod review;
mod spread;
mod types;
mod work;
mod workspace;
mod writers;

pub use callers::run as callers;
pub use changes::{is_app, is_touched};
pub use record::{Asked as Recording, guard as record_guard, one_binary as record_one, run as record};
pub use work::{CHOICE, INFERRED, Reader, STORED, Work};
pub use review::{Review, find as review};

/// What to ask instead, when a report about an app is asked of Rust code.
pub fn hint(target: Option<&str>) -> String {
    let (what, target) = target.map_or(("this repository is Rust alone".to_string(), String::new()), |t| (format!("{t} is Rust code"), format!(" {t}")));
    format!("{what}, and this report is about the screens of an app. `waterline --review{target}` says what a change to Rust code reaches and which tests run it.")
}

/// Whether every target is Rust code: a `.rs` file, `file.rs:name`, or a path as code writes it (`shop::cart::total`).
pub fn is_target(t: &str) -> bool {
    t.ends_with(".rs") || t.contains(".rs:") || (t.contains("::") && !t.contains(['/', '.']))
}

/// Whether a target is a file that Rust code can read (`data/prices.csv`), in a repo that is Rust alone.
pub fn is_data_target(cfg: &crate::config::Config, t: &str) -> bool {
    is_all(cfg) && !is_app(t) && !t.contains(".rs") && !t.contains("::") && !t.contains(':')
}

/// Whether the repo is a Cargo package or workspace and nothing says that an app is in it too.
pub fn is_all(cfg: &crate::config::Config) -> bool {
    let app = !cfg.app.is_empty() || cfg.adapter != "glob" || !cfg.screens.is_empty() || cfg.routes_explicit;
    !app && cfg.root.join("Cargo.toml").is_file() && !cfg.root.join("package.json").is_file()
}
