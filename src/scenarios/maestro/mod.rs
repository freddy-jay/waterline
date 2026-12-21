//! `--scenarios --maestro DIR`: the phone and tablet visits as Maestro flows, written again on every run, and two flows
//! they call, written once and then the app's own: `waterline.open.yaml` opens a screen, `waterline.type.yaml` types.
//! A flow cannot pick its device or language, so each carries them as tags.

use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{Plan, Scenario, Window};
use crate::report::Report;

const OPEN: &str = include_str!("open.yaml");
const TYPE: &str = include_str!("type.yaml");

/// The app's id and link scheme: `[verify]`, else a static `app.json`. The id stays a parameter (`maestro test -e
/// APP_ID=...`) when it is not known, or when iOS and Android differ.
fn app(rep: &Report) -> (String, Option<String>) {
    let v = &rep.cfg.verify;
    let json: Value = std::fs::read_to_string(rep.cfg.root.join(&rep.cfg.app).join("app.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let expo = if json["expo"].is_object() { &json["expo"] } else { &json };
    let (ios, android) = (expo["ios"]["bundleIdentifier"].as_str(), expo["android"]["package"].as_str());
    let id = v.app_id.clone().or_else(|| match (ios, android) {
        (Some(a), Some(b)) if a != b => None,
        (a, b) => a.or(b).map(String::from),
    });
    let scheme = expo["scheme"].as_str().or_else(|| expo["scheme"][0].as_str());
    (id.unwrap_or_else(|| "${APP_ID}".into()), v.scheme.clone().or(scheme.map(String::from)))
}

/// A JSON string is a YAML one.
fn q(s: &str) -> String {
    json!(s).to_string()
}

fn flow(s: &Scenario, device: &str, id: &str, scheme: Option<&str>) -> String {
    let mut t = String::from("# Written by `waterline --scenarios --maestro`. Do not edit: the next run writes it again.\n");
    t += &format!("# Shows {}: {}.\n", s.covers.join(", "), s.why);
    for n in &s.needs {
        t += &format!("# Draws the change {} {}  ({}:{})\n", if n.holds { "when" } else { "unless" }, n.test.replace('\n', " "), n.file, n.line);
    }
    t += &format!("appId: {}\nname: {}\ntags:\n  - waterline\n  - {}\n", q(id), q(&s.id), q(device));
    for tag in s.platforms.iter().copied().chain(s.locale.as_deref()) {
        t += &format!("  - {}\n", q(tag));
    }
    let path = s.path.as_deref().unwrap_or("");
    let link = scheme.filter(|_| s.path.is_some()).map(|c| format!("{c}://{path}")).unwrap_or_default();
    t += "---\n- runFlow:\n    file: waterline.open.yaml\n    env:\n";
    for (k, v) in [("LINK", link.as_str()), ("SCREEN_PATH", path), ("ROLE", s.role.as_deref().unwrap_or("")), ("STATE", s.state.as_deref().unwrap_or(""))] {
        t += &format!("      {k}: {}\n", q(v));
    }
    t += &format!("- takeScreenshot: {}\n", q(&format!("{}-opened", s.id)));
    let named: Vec<(&str, &str)> = s.fields.iter().filter_map(|(f, v)| Some((f.name.as_deref()?, v.as_str()))).collect();
    for (name, value) in &named {
        t += &format!("- runFlow:\n    file: waterline.type.yaml\n    env:\n      FIELD: {}\n      VALUE: {}\n", q(name), q(value));
    }
    if !named.is_empty() {
        t += &format!("- takeScreenshot: {}\n", q(&format!("{}-extreme", s.id)));
    }
    t
}

/// Writes the flows and returns how many visits they hold, and the files written once now.
pub fn write(rep: &Report, plan: &Plan, dir: &Path) -> Result<(usize, Vec<&'static str>)> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // Flows of an earlier plan would run beside the new ones. Only files this command wrote are removed.
    for e in std::fs::read_dir(dir)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("waterline-") && name.ends_with(".yaml") {
            let ours = std::fs::read_to_string(e.path()).is_ok_and(|t| t.starts_with("# Written by `waterline --scenarios --maestro`"));
            if ours {
                std::fs::remove_file(e.path())?;
            }
        }
    }
    let put = |name: &str, text: &str| std::fs::write(dir.join(name), text).with_context(|| format!("writing {}", dir.join(name).display()));
    let (id, scheme) = app(rep);
    let mut n = 0;
    for s in &plan.scenarios {
        let Window::Device(device) = s.window else { continue };
        put(&format!("waterline-{}.yaml", s.id), &flow(s, device, &id, scheme.as_deref()))?;
        n += 1;
    }
    let mut once = Vec::new();
    for (name, text) in [("waterline.open.yaml", OPEN), ("waterline.type.yaml", TYPE)] {
        if n > 0 && !dir.join(name).exists() {
            put(name, &text.replace("appId: APP_ID", &format!("appId: {}", q(&id))))?;
            once.push(name);
        }
    }
    Ok((n, once))
}
