//! The text of a review puts what to check first, and shortens a long "What could change" (#211).

use std::path::PathBuf;
use std::process::Command;

struct App(PathBuf);

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `n` components on `/a`, and one more on `/b`.
fn app(tag: &str, n: usize) -> App {
    let dir = std::env::temp_dir().join(format!("waterline-order-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = App(dir);
    let write = |f: &str, t: &str| {
        let p = app.0.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    };
    write("package.json", r#"{"name":"sample","dependencies":{"expo-router":"*","react-native":"*"}}"#);
    let mut a = String::new();
    for i in 0..n {
        write(&format!("parts/P{i}.tsx"), &format!("export function P{i}() {{ return <i /> }}\n"));
        a += &format!("import {{ P{i} }} from '../parts/P{i}'\n");
    }
    let uses: String = (0..n).map(|i| format!("<P{i} />")).collect();
    write("app/a.tsx", &format!("{a}export default function A() {{ return <>{uses}</> }}\n"));
    write("parts/Other.tsx", "export function Other() { return <i /> }\n");
    write("app/b.tsx", "import { Other } from '../parts/Other'\nexport default function B() { return <Other /> }\n");
    app
}

fn review(app: &App, n: usize, more: &[&str]) -> String {
    let targets = (0..n).map(|i| format!("parts/P{i}.tsx:P{i}")).chain(["parts/Other.tsx:Other".to_string()]);
    let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&app.0).arg("--review").args(targets).args(more).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn what_to_check_comes_first() {
    let t = review(&app("first", 2), 2, &[]);
    let at = |s: &str| t.find(s).unwrap_or_else(|| panic!("{s}: {t}"));
    assert!(at("What to check: 2 screens") < at("What could change\n"), "{t}");
    assert_eq!(t.matches("why: ").count(), 3, "{t}");
}

#[test]
fn a_long_change_is_grouped_by_reach() {
    let app = app("long", 12);
    let t = review(&app, 12, &[]);
    assert!(t.contains("What could change: 13 changes, grouped by reach (--all prints each, with why)\n"), "{t}");
    assert!(!t.contains("why: "), "{t}");
    // The same words, on another screen: a line of its own.
    let lines: Vec<&str> = t.lines().filter(|l| l.starts_with("  draws on 1 screen (1 URL): ")).collect();
    assert_eq!(lines.len(), 2, "{t}");
    assert!(lines[1].contains("P0 (parts/P0.tsx:1)") && lines[1].ends_with("+6 more"), "{t}");
    assert!(lines[0].ends_with(": Other (parts/Other.tsx:1)"), "{t}");
    let full = review(&app, 12, &["--all"]);
    assert_eq!(full.matches("why: ").count(), 13, "{full}");
}
