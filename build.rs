//! Records the commit waterline was built from, for the `build` field of its JSON output.

fn main() {
    let sha = std::process::Command::new("git")
        .args(["rev-parse", "--short=9", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=WATERLINE_BUILD={sha}");
    // The files that change when HEAD moves, wherever git keeps them (a worktree's `.git` is a file).
    for what in ["HEAD", "refs/heads", "packed-refs"] {
        if let Some(p) = std::process::Command::new("git")
            .args(["rev-parse", "--git-path", what])
            .output()
            .ok()
            .filter(|o| o.status.success())
        {
            println!("cargo:rerun-if-changed={}", String::from_utf8_lossy(&p.stdout).trim());
        }
    }
}
