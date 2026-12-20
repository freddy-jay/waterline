//! `waterline init`: set waterline up in a repo in one step, for a person or an agent. It never asks and is safe to run
//! again: an existing config is kept, and the hook is replaced, not added twice.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::json;

use crate::config::{CONFIG_FILE, Config};
use crate::{graph, hook, report::{BUILD, SCHEMA, VERSION}, routes};

/// Directories whose name says they hold shared state.
const STATE_DIRS: [&str; 4] = ["store", "stores", "state", "atoms"];

pub fn run(root: &Path, explicit: Option<&Path>, as_json: bool, add_hook: bool) -> Result<()> {
    let path: PathBuf = explicit.map_or_else(|| root.join(CONFIG_FILE), Path::to_path_buf);
    let created = explicit.is_none() && !path.exists();
    let mut hubs_set = Vec::new();
    if created {
        let cfg = Config::load(root, None)?;
        let built = graph::build(&cfg, routes::adapter(&cfg)?.as_ref())?;
        let mut dirs: BTreeMap<String, usize> = BTreeMap::new();
        for f in &built.state_files {
            *dirs.entry(f.rsplit_once('/').map_or("", |(d, _)| d).to_string() + "/").or_default() += 1;
        }
        let (hubs, others): (Vec<_>, Vec<_>) = dirs.into_iter().partition(|(d, _)| {
            d.trim_end_matches('/').rsplit('/').next().is_some_and(|n| STATE_DIRS.contains(&n))
        });
        hubs_set = hubs.iter().map(|(d, _)| d.clone()).collect();
        let mut text = String::from(
            "# waterline config, written by `waterline init`. Every key is optional: what is not set is detected.\n",
        );
        let app = if cfg.app.is_empty() { "." } else { cfg.app.as_str() };
        let place = if cfg.adapter == "glob" {
            "screens = the default globs (set `screens` to the files that are screens)".to_string()
        } else {
            format!("routes = {}", toml::Value::from(cfg.routes.as_str()))
        };
        text += &format!(
            "# Detected: adapter = {}, app = {}, {place}. Run `waterline --doctor` to see all of it.\n\n",
            toml::Value::from(cfg.adapter.as_str()),
            toml::Value::from(app),
        );
        text += "# Shared state: a screen reached only through these gets a change as data, not drawn.\n";
        text += &format!("hubs = {}\n", toml::Value::from(hubs_set.clone()));
        if !others.is_empty() {
            text += "# Other directories with files that import a state library:\n";
            for (d, n) in &others {
                text += &format!("#   {} ({n} {})\n", toml::Value::from(d.as_str()), if *n == 1 { "file" } else { "files" });
            }
        }
        std::fs::write(&path, text)?;
    }
    let cfg = Config::load(root, explicit)?;
    let built = graph::build(&cfg, routes::adapter(&cfg)?.as_ref())?;
    let g = &built.graph;
    if g.screens.is_empty() {
        let wrote = if created { format!("wrote {CONFIG_FILE}, ") } else { String::new() };
        let hook = if add_hook { "did not add the hook: " } else { "" };
        anyhow::bail!("{wrote}{hook}{}", crate::report::no_screens_hint(&cfg));
    }
    if add_hook {
        hook::configure(root, true, explicit, false)?;
    }
    let hook_json = add_hook.then(|| json!({ "file": root.join(hook::SETTINGS).display().to_string(), "codex": root.join(hook::CODEX).display().to_string(), "added": hook::ENTRIES }));
    if as_json {
        let v = json!({
            "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
            "config": path.display().to_string(),
            "created": created,
            "hubs": cfg.hubs,
            "adapter": cfg.adapter,
            "screens": g.screens.len(),
            "files": g.files.len(),
            "unresolved": built.unresolved.len(),
            "parse_errors": built.parse_errors.len(),
            "hook": hook_json,
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    if created {
        println!("Wrote {} (hubs: {}).", CONFIG_FILE, if hubs_set.is_empty() { "none found".into() } else { hubs_set.join(", ") });
    } else {
        println!("Using {}.", path.display());
    }
    println!(
        "Found {} screens in {} files ({}).{}",
        g.screens.len(),
        g.files.len(),
        cfg.adapter,
        match (built.unresolved.len(), built.parse_errors.len()) {
            (0, 0) => String::new(),
            (u, p) => format!(" {u} unresolved imports, {p} files that did not parse: see `waterline --doctor`."),
        }
    );
    if add_hook {
        println!("Added the agent hook to {} and {} (local to this machine; not for committing):", hook::SETTINGS, hook::CODEX);
        for e in hook::ENTRIES {
            println!("  {e}");
        }
        println!("Codex runs it only after you trust it (/hooks in Codex). `waterline hook uninstall` removes it.");
    }
    Ok(())
}
