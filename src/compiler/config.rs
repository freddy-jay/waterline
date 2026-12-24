//! Whether the project uses React Compiler.

use std::path::Path;

/// The first config file that names React Compiler. It can still be off for one build, so only what ran is proof.
pub fn used_in(root: &Path) -> Option<String> {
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
}
