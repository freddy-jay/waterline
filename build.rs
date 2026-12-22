//! Records the commit waterline was built from, for the `build` field of its JSON output.

/// The commit a crates.io package was made from: it has no git of its own, and may be unpacked inside another repository.
fn packaged() -> Option<String> {
    let info = std::fs::read_to_string(".cargo_vcs_info.json").ok()?;
    let sha = info.split("\"sha1\"").nth(1)?.split('"').nth(1)?;
    Some(sha.get(..9)?.to_string())
}

fn main() {
    if std::path::Path::new(".cargo_vcs_info.json").exists() {
        println!("cargo:rustc-env=WATERLINE_BUILD={}", packaged().unwrap_or_else(|| "unknown".into()));
        println!("cargo:rerun-if-changed=.cargo_vcs_info.json");
        return;
    }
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
