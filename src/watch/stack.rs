//! From the lines of a JavaScript stack to the app's own code.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::is_test_file;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Frame {
    pub name: String,
    pub file: String,
    pub line: u32,
}

impl Frame {
    pub fn text(&self) -> String {
        format!("{}  {}:{}", if self.name.is_empty() { "(unnamed)" } else { &self.name }, self.file, self.line)
    }

    pub fn json(&self) -> Value {
        json!({ "name": self.name, "file": self.file, "line": self.line })
    }

    /// `at async load (file:///repo/src/a.ts:5:44)`, `at /repo/src/a.ts:5:44`, `at load (webpack-internal:///(rsc)/./src/a.ts:5:1)`.
    fn read(root: &Path, line: &str) -> Option<Frame> {
        let rest = line.trim().strip_prefix("at ")?;
        let (name, place) = match rest.strip_suffix(')').and_then(|r| r.split_once(" (")) {
            Some((name, place)) => (name.trim_start_matches("async ").trim_start_matches("new "), place),
            None => ("", rest.trim_start_matches("async ")),
        };
        let (place, _column) = place.rsplit_once(':')?;
        let (file, line) = place.rsplit_once(':')?;
        let file = file.split('?').next()?;
        let file = file.strip_prefix("file://").unwrap_or(file);
        let file = match file.strip_prefix(root.to_str()?) {
            Some(f) => f.trim_start_matches('/'),
            // A bundler's name for a file of the app.
            None => file.split_once("/./").map(|(_, f)| f)?,
        };
        if file.contains("node_modules/") || !root.join(file).is_file() {
            return None;
        }
        // `Server.<anonymous>` and `Object.load` say no more than their last part.
        let name = name.split(" [").next()?.rsplit('.').next()?;
        let name = if name.starts_with('<') { "" } else { name };
        Some(Frame { name: name.to_string(), file: file.to_string(), line: line.parse().ok()? })
    }
}

/// The functions of the app that led to an event, the nearest first. Empty when the stack names none. None when a test did
/// it itself: how a test is written is not what the app does.
pub fn app(root: &Path, stack: &[String]) -> Option<Vec<Frame>> {
    let mut frames = stack.iter().filter_map(|l| Frame::read(root, l)).peekable();
    if frames.peek().is_some_and(|f| in_tests(&f.file)) {
        return None;
    }
    let mut out: Vec<Frame> = frames.take_while(|f| !in_tests(&f.file)).collect();
    out.dedup_by(|b, a| a.name == b.name && a.file == b.file);
    Some(out)
}

/// Whether the stack names a file of this repo.
pub fn is_in(root: &Path, stack: &[String]) -> bool {
    stack.iter().any(|l| Frame::read(root, l).is_some())
}

fn in_tests(file: &str) -> bool {
    is_test_file(file) || file.split('/').rev().skip(1).any(|d| matches!(d, "test" | "tests" | "e2e"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_shapes_of_a_stack_line() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let read = |l: &str| Frame::read(root, l).map(|f| f.text());
        let at = root.join("src/main.rs");
        let at = at.display();
        assert_eq!(read(&format!("at async load (file://{at}:5:44)")).unwrap(), "load  src/main.rs:5");
        assert_eq!(read(&format!("at Object.load ({at}?v=1:5:44)")).unwrap(), "load  src/main.rs:5");
        assert_eq!(read(&format!("at {at}:7:1")).unwrap(), "(unnamed)  src/main.rs:7");
        assert_eq!(read(&format!("at Server.<anonymous> ({at}:7:1)")).unwrap(), "(unnamed)  src/main.rs:7");
        assert_eq!(read("at Page (webpack-internal:///(rsc)/./src/main.rs:9:2)").unwrap(), "Page  src/main.rs:9");
        assert_eq!(read("at process.processTicksAndRejections (node:internal/process/task_queues:103:5)"), None);
        assert_eq!(read("at async Promise.all (index 3)"), None);
    }
}
