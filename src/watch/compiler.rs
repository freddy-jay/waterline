//! React Compiler: whether what ran was compiled by it, and whether the project uses it. It skips most redraws that change
//! nothing, so counts of code that was not compiled say little about an app that ships compiled.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use super::stack::Frame;

/// The components of the app that drew, and whether each ran compiled, not compiled, or both.
#[derive(Default)]
pub struct Seen(BTreeMap<(String, Frame), (bool, bool)>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Compiled,
    NotCompiled,
    /// The same component ran both ways: in tests and in a page.
    Both,
    Unknown,
}

pub struct Compiler {
    state: State,
    compiled: usize,
    components: usize,
    /// The file of the project that names React Compiler.
    used_in: Option<String>,
}

impl Seen {
    pub fn add(&mut self, name: &str, place: &Frame, compiled: Option<bool>) {
        if let Some(c) = compiled {
            let e = self.0.entry((name.to_string(), place.clone())).or_default();
            *if c { &mut e.0 } else { &mut e.1 } = true;
        }
    }

    pub fn judge(&self, root: &Path) -> Compiler {
        let compiled = self.0.values().filter(|e| e.0).count();
        let state = match compiled {
            _ if self.0.is_empty() => State::Unknown,
            0 => State::NotCompiled,
            _ if self.0.values().any(|e| *e == (true, true)) => State::Both,
            _ => State::Compiled,
        };
        Compiler { state, compiled, components: self.0.len(), used_in: used_in(root) }
    }
}

impl Compiler {
    /// Others were compiled, so a component that was not is one the compiler left out.
    pub fn ran(&self) -> bool {
        self.state == State::Compiled
    }

    pub fn json(&self) -> Value {
        let state = match self.state {
            State::Compiled => "compiled",
            State::NotCompiled => "not_compiled",
            State::Both => "both",
            State::Unknown => "unknown",
        };
        json!({ "state": state, "compiled": self.compiled, "components": self.components, "used_in": self.used_in })
    }

    pub fn text(&self) -> String {
        let n = super::count(self.components, "component");
        match (self.state, &self.used_in) {
            (State::NotCompiled, Some(f)) => format!(
                "Careful: these are not the redraws of the shipped app. {f} names React Compiler, but it compiled none of the {n} of the app seen here.\nIt skips most redraws that change nothing: watch a compiled build before you act on the lists below."
            ),
            (State::NotCompiled, None) => format!("React Compiler compiled none of the {n} of the app seen here."),
            (State::Compiled, _) => format!("React Compiler compiled {} of the {n} of the app seen here.", self.compiled),
            (State::Both, _) => "Careful: the same components ran both with and without React Compiler, and are counted together. Watch the compiled build alone.".to_string(),
            (State::Unknown, Some(f)) => format!("Careful: {f} names React Compiler, and it is not known whether it compiled what ran here. If it did not, the shipped app redraws less."),
            (State::Unknown, None) => "It is not known whether React Compiler compiled what ran here.".to_string(),
        }
    }
}

/// The first config file that names React Compiler. It can still be off for one build, so only what ran is proof.
fn used_in(root: &Path) -> Option<String> {
    let names = ["package.json", "app.json", "app.config.*", "babel.config.*", ".babelrc*", "next.config.*", "vite.config.*", "rsbuild.config.*", "webpack.config.*"];
    let specs: Vec<String> = names.iter().map(|n| format!(":(glob)**/{n}")).collect();
    let mut args = vec!["-c", "core.quotePath=false", "ls-files", "--cached", "--others", "--exclude-standard", "--"];
    args.extend(specs.iter().map(String::as_str));
    let files = crate::diff::git(root, &args).ok()?;
    files.lines().filter(|f| !f.contains("node_modules/")).find(|f| std::fs::read_to_string(root.join(f)).is_ok_and(|t| names_it(&t))).map(str::to_string)
}

fn names_it(text: &str) -> bool {
    text.lines().map(str::trim).any(|l| {
        let l = l.replace("eslint-plugin-react-compiler", "").replace([' ', '"', '\''], "");
        !l.starts_with("//") && !l.starts_with('*') && !l.contains("reactCompiler:false") && (l.contains("reactCompiler") || l.contains("react-compiler"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_names_the_compiler() {
        assert!(names_it(r#"{ "experiments": { "reactCompiler": true } }"#));
        assert!(names_it("plugins: [['babel-plugin-react-compiler', {}]]"));
        assert!(!names_it(r#""reactCompiler": false"#));
        assert!(!names_it("  // reactCompiler: true"));
        assert!(!names_it(r#""eslint-plugin-react-compiler": "1.0.0""#));
    }

    #[test]
    fn what_ran_decides() {
        let at = |line| Frame { name: String::new(), file: "a.tsx".into(), line };
        let state = |all: &[(u32, Option<bool>)]| {
            let mut s = Seen::default();
            all.iter().for_each(|(l, c)| s.add("A", &at(*l), *c));
            s.judge(Path::new("/")).state
        };
        assert_eq!(state(&[(1, None)]), State::Unknown);
        assert_eq!(state(&[(1, Some(false)), (2, None)]), State::NotCompiled);
        assert_eq!(state(&[(1, Some(false)), (2, Some(true))]), State::Compiled);
        assert_eq!(state(&[(1, Some(false)), (1, Some(true))]), State::Both);
    }
}
