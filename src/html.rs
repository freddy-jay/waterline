//! The interactive HTML map: one offline file. It holds the graph and the engine compiled to WASM
//! (`assets/waterline_core.wasm`, built by `scripts/build-wasm.sh`), so the page and the CLI give the same answers.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde_json::json;

use crate::report::Report;

const TEMPLATE: &str = include_str!("../assets/map.html");
const WASM: &[u8] = include_bytes!("../assets/waterline_core.wasm");

pub fn write(r: &Report, out: &Path) -> Result<()> {
    let g = &r.built.graph;
    let (built_from, counts) = r.engine.closures();
    let prefix = match r.cfg.sources.first() {
        Some(s) if s != "." => s.as_str(),
        _ => "",
    };
    let built = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let extra = json!({
        "prefix": prefix,
        "commit": r.commit,
        "built": built,
        "counts": counts,
        "built_from": built_from,
    });
    let title = r
        .cfg
        .root
        .canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "App".into());
    let page = fill(
        TEMPLATE,
        &[
            ("__TITLE__", escape_html(&title)),
            ("__GRAPH__", script_json(&serde_json::to_string(g)?)),
            ("__EXTRA__", script_json(&extra.to_string())),
            ("__WASM__", base64(WASM)),
        ],
    );
    std::fs::write(out, page).with_context(|| format!("writing {}", out.display()))?;
    println!(
        "Wrote {} ({} screens, {} KB). Open it in a browser; it works offline.",
        out.display(),
        g.screens.len(),
        std::fs::metadata(out).map(|m| m.len() / 1024).unwrap_or(0)
    );
    Ok(())
}

/// Replace each marker in the template. Values are not searched again, so data can never be read as a marker.
fn fill(template: &str, values: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len() + values.iter().map(|v| v.1.len()).sum::<usize>());
    let mut rest = template;
    while let Some((at, (marker, value))) = values
        .iter()
        .filter_map(|v| rest.find(v.0).map(|at| (at, v)))
        .min_by_key(|x| x.0)
    {
        out.push_str(&rest[..at]);
        out.push_str(value);
        rest = &rest[at + marker.len()..];
    }
    out.push_str(rest);
    out
}

/// JSON inside a `<script>` element: `<` only occurs in strings, where `\u003c` means the same.
fn script_json(s: &str) -> String {
    s.replace('<', "\\u003c")
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() {
                A[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn fill_does_not_read_markers_inside_values() {
        let t = "a __X__ b __Y__";
        let out = fill(t, &[("__X__", "__Y__".into()), ("__Y__", "y".into())]);
        assert_eq!(out, "a __Y__ b y");
    }
}
