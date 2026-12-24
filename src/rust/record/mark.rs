//! Marks every function of a copy of the repo, so that it says when it runs. The mark is written after the opening brace,
//! on the same line, so line numbers stay what they were.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

use crate::config::Config;
use crate::rust::graph;
use crate::rust::read::{self, Body};
use crate::rust::workspace::Workspace;

/// The variable that names the test, which programs a test starts inherit.
pub const TEST: &str = "WATERLINE_RECORD";
/// Where a function writes that runs without it.
pub const LOST: &str = "lost";

pub struct Marked {
    root: PathBuf,
    pub ws: Workspace,
    /// The ids of the marked functions. A mark writes its index.
    pub functions: Vec<String>,
    /// By file: its text and the marks that go in it.
    files: BTreeMap<String, (String, Vec<Mark>)>,
    /// Functions whose marks were taken out again, by index.
    pub without: BTreeSet<usize>,
}

/// Where a function's mark goes, its index, and the lines the function takes.
struct Mark {
    at: usize,
    of: usize,
    lines: (usize, usize),
}

/// Marks the code under `root`, which must be a copy. Each function that runs writes to `hits`.
pub fn mark(root: &Path, hits: &Path) -> Result<Marked> {
    let g = graph::build(&Config::load(root, None)?)?.ok_or_else(|| anyhow!("no Cargo package found"))?;
    let files: Vec<String> = g.names.files.iter().zip(&g.names.of_file).filter(|(_, m)| !m.is_empty()).map(|(f, _)| f.clone()).collect();
    let texts = files.iter().map(|f| std::fs::read_to_string(root.join(f)).with_context(|| format!("reading {f}"))).collect::<Result<Vec<_>>>()?;
    // Deeply nested code needs a deep stack.
    let (functions, marks) = std::thread::scope(|s| {
        std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, || {
            let mut functions = Vec::new();
            let marks: Vec<Vec<Mark>> = files.iter().zip(&texts).map(|(f, t)| marks(f, t, &mut functions)).collect();
            (functions, marks)
        }).map(|t| t.join())
    })?.map_err(|_| anyhow!("reading the Rust files stopped early"))?;
    let roots: BTreeSet<&str> = g.ws.packages.iter().flat_map(|p| &p.targets).map(|t| t.root.as_str()).collect();
    let writer = writer(functions.len(), hits);
    let texts = files.iter().zip(texts).map(|(f, t)| if roots.contains(f.as_str()) { t + &writer } else { t });
    let files: BTreeMap<String, (String, Vec<Mark>)> = files.iter().cloned().zip(texts.zip(marks)).collect();
    for (f, (text, marks)) in &files {
        std::fs::write(root.join(f), with(text, marks))?;
    }
    Ok(Marked { root: root.to_path_buf(), ws: g.ws, functions, files, without: BTreeSet::new() })
}

impl Marked {
    /// Takes out the mark of the function at a line, or all of the file when no function is there. False when there is
    /// none to take out.
    pub fn unmark(&mut self, file: &str, line: usize) -> Result<bool> {
        let Some((text, marks)) = self.files.get_mut(file) else { return Ok(false) };
        let here = |m: &Mark| (m.lines.0..=m.lines.1).contains(&line);
        let any = marks.iter().any(here);
        let (out, left): (Vec<Mark>, Vec<Mark>) = std::mem::take(marks).into_iter().partition(|m| !any || here(m));
        *marks = left;
        std::fs::write(self.root.join(file), with(text, marks))?;
        self.without.extend(out.iter().map(|m| m.of));
        Ok(!out.is_empty())
    }
}

/// Where the marks of a file go, first to last.
fn marks(file: &str, text: &str, functions: &mut Vec<String>) -> Vec<Mark> {
    let Ok((src, bodies)) = read::read(text, false) else { return Vec::new() };
    let mut out = Vec::new();
    for (i, b) in &bodies {
        let Body::Fn(sig, Some(block)) = b else { continue };
        let d = &src.decls[*i];
        // The allocator runs inside the mark itself. A `const fn` can run while the code is built.
        let allocator = d.in_impl.and_then(|i| src.impls[i].for_trait.as_ref()?.last()).is_some_and(|t| t == "GlobalAlloc");
        if sig.constness.is_some() || allocator {
            continue;
        }
        let open = block.brace_token.span.open().byte_range();
        // A file with a byte order mark or a `#!` line is counted from after it.
        if text.get(open.clone()) != Some("{") || has_inner(&text[open.end..]) {
            continue;
        }
        out.push(Mark { at: open.end, of: functions.len(), lines: (d.first as usize, block.brace_token.span.close().end().line) });
        functions.push(format!("{file}:{}", d.path));
    }
    out.sort_unstable_by_key(|m| m.at);
    out
}

/// Whether a body starts with `#![allow(..)]` or `//!`, which must stay first.
fn has_inner(mut body: &str) -> bool {
    loop {
        body = body.trim_start();
        if ["#!", "//!", "/*!"].iter().any(|p| body.starts_with(p)) {
            return true;
        }
        let end = if body.starts_with("//") { "\n" } else if body.starts_with("/*") { "*/" } else { return false };
        let Some((_, rest)) = body.split_once(end) else { return false };
        body = rest;
    }
}

fn with(text: &str, marks: &[Mark]) -> String {
    let mut out = String::with_capacity(text.len() + marks.len() * 32);
    let mut from = 0;
    for m in marks {
        out.push_str(&text[from..m.at]);
        out.push_str(&format!(" crate::__waterline::ran({});", m.of));
        from = m.at;
    }
    out + &text[from..]
}

/// The module that the marks call, in every crate. It must build in any edition, with or without the standard library,
/// and must not run itself again through what it calls.
fn writer(size: usize, hits: &Path) -> String {
    let size = size.max(1);
    format!(
        r#"
#[doc(hidden)]
#[allow(warnings, clippy::all)]
mod __waterline {{
    extern crate std as own;
    use self::own::{{cell::Cell, fs::{{File, OpenOptions}}, io::Write, option::Option, path::Path, sync::{{OnceLock, atomic::{{AtomicBool, Ordering}}}}}};
    const NOT: AtomicBool = AtomicBool::new(false);
    static SEEN: [AtomicBool; {size}] = [NOT; {size}];
    static OUT: OnceLock<Option<File>> = OnceLock::new();
    own::thread_local! {{ static BUSY: Cell<bool> = const {{ Cell::new(false) }}; }}
    #[inline]
    pub(crate) fn ran(n: usize) {{
        if !SEEN[n].load(Ordering::Relaxed) {{
            first(n);
        }}
    }}
    #[cold]
    fn first(n: usize) {{
        if BUSY.try_with(|b| b.replace(true)).unwrap_or(true) {{
            return;
        }}
        let out = OUT.get_or_init(|| {{
            let name = own::env::var_os("{TEST}").unwrap_or_else(|| "{LOST}".into());
            OpenOptions::new().append(true).create(true).open(Path::new({hits:?}).join(name)).ok()
        }});
        if let Option::Some(mut f) = out.as_ref() {{
            let _ = f.write_all(&(n as u32).to_le_bytes());
        }}
        SEEN[n].store(true, Ordering::Relaxed);
        let _ = BUSY.try_with(|b| b.set(false));
    }}
}}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(text: &str) -> (String, Vec<String>) {
        let mut f = Vec::new();
        let m = marks("a.rs", text, &mut f);
        (with(text, &m), f)
    }

    #[test]
    fn a_mark_goes_after_the_brace_on_the_same_line() {
        let (text, f) = marked("impl Cart {\n    fn total(&self) -> u32 { // é\n        1\n    }\n}\nasync fn load() {}\n");
        assert_eq!(text, "impl Cart {\n    fn total(&self) -> u32 { crate::__waterline::ran(0); // é\n        1\n    }\n}\nasync fn load() { crate::__waterline::ran(1);}\n");
        assert_eq!(f, ["a.rs:Cart::total", "a.rs:load"]);
    }

    #[test]
    fn what_cannot_hold_a_mark_is_left_alone() {
        let text = "const fn one() -> u32 { 1 }\nfn two() {\n    // Old.\n    #![allow(unused)]\n}\nunsafe impl GlobalAlloc for A { unsafe fn alloc(&self) {} }\ntrait T { fn three(); }\n";
        assert_eq!(marked(text), (text.to_string(), Vec::new()));
    }

    #[test]
    fn a_mark_that_does_not_build_goes_with_its_function_alone() {
        let root = std::env::temp_dir().join(format!("waterline-unmark-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let text = "fn one() {\n}\n#[odd]\nfn two() {\n}\n";
        let mut functions = Vec::new();
        let files = BTreeMap::from([("a.rs".to_string(), (text.to_string(), marks("a.rs", text, &mut functions)))]);
        let mut m = Marked { root: root.clone(), ws: Workspace::default(), functions, files, without: BTreeSet::new() };
        assert!(m.unmark("a.rs", 3).unwrap());
        assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "fn one() { crate::__waterline::ran(0);\n}\n#[odd]\nfn two() {\n}\n");
        assert_eq!(m.without, BTreeSet::from([1]));
        assert!(m.unmark("a.rs", 99).unwrap());
        assert!(!m.unmark("a.rs", 1).unwrap());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
