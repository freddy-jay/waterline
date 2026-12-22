//! `--scenarios --playwright DIR`: the web visits as a Playwright spec. Three files: the spec and its checks, written
//! again on every run, and `waterline.open.ts`, which signs in and seeds data, written once and then the app's own.

use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{Plan, Window, config::Verify};

const SPEC: &str = include_str!("spec.ts");
const CHECKS: &str = include_str!("checks.ts");
const OPEN: &str = include_str!("open.ts");
const SLOT: &str = "const scenarios: Scenario[] = [];";

/// Writes the files and returns the names of those written, with the number of visits.
pub fn write(plan: &Plan, verify: &Verify, dir: &Path) -> Result<(Vec<&'static str>, usize)> {
    let list: Vec<Value> = plan
        .scenarios
        .iter()
        .filter_map(|s| {
            let Window::Size(width, height) = s.window else { return None };
            Some(json!({
                "id": s.id,
                "url": s.url,
                "path": s.path,
                "viewport": { "width": width, "height": height },
                // Browsers take `pt-BR`; a locale file can be `pt_BR.json`.
                "locale": s.locale.as_ref().map(|l| l.replace('_', "-")),
                "role": s.role,
                "state": s.state,
                "needs": s.needs.iter().map(|n| json!({ "test": n.test, "holds": n.holds, "at": format!("{}:{}", n.file, n.line) })).collect::<Vec<_>>(),
                "fields": s.fields.iter().map(|(f, v)| json!({ "name": f.name, "numeric": f.numeric, "value": v })).collect::<Vec<_>>(),
                "sections": verify.sections(&s.url, &s.platforms).map(|x| x.json()),
                "readable": verify.readable(&s.url, &s.platforms),
                "covers": s.covers,
                "why": s.why,
            }))
        })
        .collect();
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let put = |name: &str, text: &str| std::fs::write(dir.join(name), text).with_context(|| format!("writing {}", dir.join(name).display()));
    let filled = format!("const scenarios: Scenario[] = {};", serde_json::to_string_pretty(&list)?);
    put("waterline.spec.ts", &SPEC.replace(SLOT, &filled))?;
    put("waterline.checks.ts", CHECKS)?;
    let mut wrote = vec!["waterline.spec.ts", "waterline.checks.ts"];
    if !dir.join("waterline.open.ts").exists() {
        put("waterline.open.ts", OPEN)?;
        wrote.push("waterline.open.ts");
    }
    Ok((wrote, list.len()))
}
