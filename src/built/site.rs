//! One built folder: its files, a hash of each one's bytes, and what a URL written in a page points at.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ignore::WalkBuilder;
use rayon::prelude::*;

use super::html;

pub struct Site {
    pub root: PathBuf,
    /// Every file but the pages, by its path from the root.
    pub files: BTreeMap<String, u64>,
    pub pages: Vec<String>,
}

pub enum Target {
    File { path: String, hash: u64, fragment: String },
    Other,
}

fn is_page(path: &str) -> bool {
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    ["html", "htm", "xhtml"].iter().any(|e| ext.eq_ignore_ascii_case(e))
}

/// `%20` and the like as the file name has them.
fn unescape(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(c) => {
                out.push(c);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Site {
    pub fn read(root: &Path) -> Result<Site> {
        if !root.is_dir() {
            bail!("no folder {}: --built takes two folders a build wrote", root.display());
        }
        let mut pages = Vec::new();
        let mut rest = Vec::new();
        for e in WalkBuilder::new(root).standard_filters(false).build() {
            let e = e?;
            if !e.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let rel = e.path().strip_prefix(root)?.to_string_lossy().replace('\\', "/");
            if is_page(&rel) { pages.push(rel) } else { rest.push(rel) }
        }
        if pages.is_empty() {
            bail!("no .html file in {}: pass the folder the build writes its pages to", root.display());
        }
        pages.sort();
        let files = rest
            .into_par_iter()
            .map(|f| {
                let bytes = std::fs::read(root.join(&f)).with_context(|| format!("cannot read {f}"))?;
                let mut h = DefaultHasher::new();
                h.write(&bytes);
                Ok((f, h.finish()))
            })
            .collect::<Result<_>>()?;
        Ok(Site { root: root.to_path_buf(), files, pages })
    }

    pub fn page(&self, rel: &str) -> Result<html::Page> {
        let bytes = std::fs::read(self.root.join(rel)).with_context(|| format!("cannot read {rel}"))?;
        let dir = rel.rsplit_once('/').map_or("", |(d, _)| d);
        Ok(html::read(&String::from_utf8_lossy(&bytes), dir, self))
    }

    /// The file of the build a URL points at. `host` is the site's own.
    pub fn resolve(&self, dir: &str, url: &str, host: Option<&str>) -> Target {
        let (no_fragment, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
        let path = no_fragment.split('?').next().unwrap_or("");
        let path = match html::host_of(path) {
            Some(h) if Some(h) == host => path.split_once("//").and_then(|(_, r)| r.split_once('/')).map_or("/", |(_, p)| p).to_string(),
            Some(_) => return Target::Other,
            None => match path.strip_prefix('/') {
                Some(p) => p.to_string(),
                None if path.is_empty() || path.starts_with("data:") => return Target::Other,
                None => format!("{dir}/{path}"),
            },
        };
        let mut parts: Vec<&str> = Vec::new();
        for p in path.split('/') {
            match p {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                p => parts.push(p),
            }
        }
        // A site served under a folder (`/docs/app.js`) is built without it.
        for from in 0..parts.len().min(2) {
            let path = unescape(&parts[from..].join("/"));
            if let Some(&hash) = self.files.get(&path) {
                return Target::File { path, hash, fragment: fragment.to_string() };
            }
        }
        Target::Other
    }
}
