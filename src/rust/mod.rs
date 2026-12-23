//! Rust code: the Cargo packages of a repo, and who uses a declaration across them. It stands beside the app's graph,
//! which holds JavaScript and TypeScript, and shares only the way changes are asked for.

mod body;
mod callers;
// Which builds hold a use is read, and nothing asks for it yet.
#[allow(dead_code)]
mod cfg;
mod graph;
#[allow(dead_code)]
mod names;
mod outside;
#[allow(dead_code)]
mod read;
mod types;
#[allow(dead_code)]
mod workspace;

pub use callers::run as callers;

/// Whether every target is Rust code: a `.rs` file, `file.rs:name`, or a path as code writes it (`shop::cart::total`).
pub fn is_target(t: &str) -> bool {
    t.ends_with(".rs") || t.contains(".rs:") || (t.contains("::") && !t.contains(['/', '.']))
}
