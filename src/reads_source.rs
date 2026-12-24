//! `--tests`, "reads source": test files that read a changed file as text (`readFileSync("src/ui/Field.tsx")`),
//! as source guards do. They have no import edge to the change, so the runtime walk in `test_reach` cannot see
//! them, yet a change to the file can make them fail. Kept apart from the import chains.
//!
//! A test counts when its code calls a filesystem reader and holds a string that is the changed file's exact path:
//! from the repo root, from the test's package, or relative to the test file. A bare file name never counts. When the
//! path is an argument of the reader call on the same line the read is certain; when the reader and the path are on
//! different lines (a list of paths read in a loop) it is a possible guard.

use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use crate::report::Report;

/// Calls that read a file's text.
const READERS: [&str; 4] = ["readFileSync(", "readFile(", "createReadStream(", "Bun.file("];

pub struct Read {
    /// The test file.
    pub file: u32,
    /// The changed file it reads, from the repo root.
    pub reads: String,
    /// 1-based line of the path in the test file.
    pub line: u32,
    /// The path as the test writes it.
    pub path: String,
    /// The path is an argument of the reader call; otherwise a possible guard.
    pub certain: bool,
}

/// A string literal in source: (1-based line, byte offset in that line, text). Comments are skipped, and so are
/// template literals that interpolate.
fn literals(src: &str) -> Vec<(u32, usize, String)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let (mut i, mut line, mut line_start) = (0, 1u32, 0);
    while i < b.len() {
        match b[i] {
            b'\n' => {
                line += 1;
                line_start = i + 1;
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    if b[i] == b'\n' {
                        line += 1;
                        line_start = i + 1;
                    }
                    i += 1;
                }
                i += 2;
            }
            q @ (b'"' | b'\'' | b'`') => {
                let (start_line, col) = (line, i - line_start);
                let mut text = Vec::new();
                let mut interpolates = false;
                i += 1;
                while i < b.len() && b[i] != q {
                    match b[i] {
                        b'\\' if i + 1 < b.len() => {
                            text.push(b[i + 1]);
                            i += 2;
                            continue;
                        }
                        b'\n' if q != b'`' => break,
                        b'\n' => {
                            line += 1;
                            line_start = i + 1;
                        }
                        b'$' if q == b'`' && b.get(i + 1) == Some(&b'{') => interpolates = true,
                        _ => {}
                    }
                    text.push(b[i]);
                    i += 1;
                }
                i += 1;
                if !interpolates && let Ok(s) = String::from_utf8(text) {
                    out.push((start_line, col, s));
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// `dir` joined with `rel`, with `.` and `..` resolved; None when it climbs above the root.
fn join(dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for p in rel.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

/// The directory of the nearest package.json above `file`, or "" for the root.
fn package_dir(root: &Path, file: &str) -> String {
    let mut dir = Path::new(file).parent();
    while let Some(d) = dir {
        if d.as_os_str().is_empty() {
            break;
        }
        if root.join(d).join("package.json").is_file() {
            return d.to_string_lossy().replace('\\', "/");
        }
        dir = d.parent();
    }
    String::new()
}

/// The changed file a path written in `test` names, if any.
fn names<'a>(path: &str, test: &str, pkg: &str, changed: &'a HashSet<String>) -> Option<&'a String> {
    // A bare file name is too weak a match: many files share one.
    if !path.contains('/') || path.contains("://") {
        return None;
    }
    let test_dir = test.rsplit_once('/').map_or("", |(d, _)| d);
    let rel = path.trim_start_matches('/');
    [join("", rel), join(pkg, rel), join(test_dir, path)]
        .into_iter()
        .flatten()
        .find_map(|p| changed.get(&p))
}

/// The reads of `changed` files (paths from the repo root) in the graph's test files.
pub fn find(rep: &Report, changed: &HashSet<String>) -> Vec<Read> {
    let mut out = Vec::new();
    if changed.is_empty() {
        return out;
    }
    for &t in &rep.built.tests {
        let test = rep.file(t);
        if changed.contains(test) {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(rep.cfg.root.join(test)) else { continue };
        if !READERS.iter().any(|r| src.contains(r)) {
            continue;
        }
        let lines: Vec<&str> = src.lines().collect();
        let pkg = package_dir(&rep.cfg.root, test);
        let mut seen = HashSet::default();
        for (line, col, path) in literals(&src) {
            let Some(target) = names(&path, test, &pkg, changed) else { continue };
            let text = lines.get(line as usize - 1).copied().unwrap_or("");
            let certain = READERS.iter().any(|r| text.find(r).is_some_and(|at| at < col));
            if seen.insert(target.clone()) {
                out.push(Read { file: t, reads: target.clone(), line, path, certain });
            } else if certain
                && let Some(r) = out.iter_mut().find(|r| r.file == t && &r.reads == target && !r.certain)
            {
                // A certain read of the same file wins over a possible one.
                *r = Read { file: t, reads: target.clone(), line, path, certain };
            }
        }
    }
    out.sort_by(|a, b| (!a.certain, rep.file(a.file), &a.reads).cmp(&(!b.certain, rep.file(b.file), &b.reads)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_skip_comments_and_interpolation() {
        let src = "// readFileSync('a/b.ts')\nconst p = \"src/x.ts\"\n/* 'c/d.ts' */ const q = `src/${n}.ts`, r = `src/y.ts`";
        let got: Vec<(u32, String)> = literals(src).into_iter().map(|(l, _, s)| (l, s)).collect();
        assert_eq!(got, [(2, "src/x.ts".to_string()), (3, "src/y.ts".to_string())]);
    }

    #[test]
    fn paths_match_exactly_never_by_name() {
        let changed: HashSet<String> = ["apps/app/src/ui/Field.tsx".to_string()].into_iter().collect();
        let hit = |p: &str, test: &str| names(p, test, "apps/app", &changed).is_some();
        assert!(hit("apps/app/src/ui/Field.tsx", "apps/app/test/key.test.ts"));
        assert!(hit("src/ui/Field.tsx", "apps/app/test/key.test.ts"));
        assert!(hit("./src/ui/Field.tsx", "apps/app/test/key.test.ts"));
        assert!(hit("../src/ui/Field.tsx", "apps/app/test/key.test.ts"));
        assert!(!hit("Field.tsx", "apps/app/src/ui/key.test.ts"));
        assert!(!hit("ui/Field.tsx", "apps/app/test/key.test.ts"));
        assert!(!hit("src/ui/Field.ts", "apps/app/test/key.test.ts"));
    }
}
