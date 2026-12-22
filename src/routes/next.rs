//! Next.js: the App Router (`app/`) and the Pages Router (`pages/`), in one app or both.
//!
//! App Router: `page.*` is a screen; `layout.*`, `template.*`, `loading.*` and `error.*` wrap every page under their
//! folder; `not-found.*` at the root is a screen. `(group)` and `@slot` folders are dropped from the URL, `_private`
//! folders and intercepting routes (`(.)x`) are skipped, `route.*` (API) is skipped.
//! Pages Router: every file is a screen (`index` dropped), `_app` and `_document` wrap every page, `api/` is skipped.

use std::collections::BTreeMap;

use super::{Adapter, RouteLayout, RouteScreen, RouteTable, bracket_match, is_group};

pub struct Next {
    /// `app/` directories (repo-relative), usually one.
    pub app_dirs: Vec<String>,
    pub pages_dirs: Vec<String>,
}

const LAYOUT_FILES: [&str; 4] = ["layout", "template", "loading", "error"];

fn stem_of(rel: &str) -> &str {
    rel.rsplit_once('.').map_or(rel, |(s, _)| s)
}

fn url(segs: &[&str]) -> String {
    let kept: Vec<&str> = segs
        .iter()
        .copied()
        .filter(|s| !is_group(s) && !s.starts_with('@'))
        .collect();
    format!("/{}", kept.join("/"))
}

impl Next {
    fn app_router(
        &self,
        dir: &str,
        files: &[String],
        screens: &mut BTreeMap<String, RouteScreen>,
        layouts: &mut Vec<RouteLayout>,
    ) {
        let prefix = format!("{dir}/");
        for f in files.iter().filter(|f| f.starts_with(&prefix)) {
            let segs: Vec<&str> = stem_of(&f[prefix.len()..]).split('/').collect();
            let (last, folders) = segs.split_last().unwrap();
            if folders
                .iter()
                .any(|s| s.starts_with('_') || s.starts_with("(.") || s.starts_with("(.."))
            {
                continue;
            }
            if LAYOUT_FILES.contains(last) {
                let d = folders.join("/");
                layouts.push(RouteLayout {
                    file: f.clone(),
                    dir: if d.is_empty() {
                        dir.to_string()
                    } else {
                        format!("{dir}/{d}")
                    },
                    wraps: None,
                });
            } else if *last == "page" || (*last == "not-found" && folders.is_empty()) {
                let u = if *last == "page" {
                    url(folders)
                } else {
                    "/_not-found".to_string()
                };
                let section = folders
                    .iter()
                    .find(|s| is_group(s))
                    .map(|s| s[1..s.len() - 1].to_string())
                    .unwrap_or_default();
                screens
                    .entry(u.clone())
                    .or_insert_with(|| RouteScreen {
                        id: u.clone(),
                        url: u,
                        section,
                        tabs: Vec::new(),
                        files: Vec::new(),
                    })
                    .files
                    .push(f.clone());
            }
        }
    }

    fn pages_router(
        &self,
        dir: &str,
        files: &[String],
        screens: &mut BTreeMap<String, RouteScreen>,
        layouts: &mut Vec<RouteLayout>,
    ) {
        let prefix = format!("{dir}/");
        for f in files.iter().filter(|f| f.starts_with(&prefix)) {
            let stem = stem_of(&f[prefix.len()..]);
            if stem == "api" || stem.starts_with("api/") {
                continue;
            }
            if stem == "_app" || stem == "_document" {
                layouts.push(RouteLayout {
                    file: f.clone(),
                    dir: dir.to_string(),
                    wraps: None,
                });
                continue;
            }
            let segs: Vec<&str> = stem.split('/').filter(|s| *s != "index").collect();
            let u = format!("/{}", segs.join("/"));
            screens
                .entry(u.clone())
                .or_insert_with(|| RouteScreen {
                    id: u.clone(),
                    url: u,
                    section: String::new(),
                    tabs: Vec::new(),
                    files: Vec::new(),
                })
                .files
                .push(f.clone());
        }
    }
}

impl Adapter for Next {
    fn routes(&self, files: &[String]) -> RouteTable {
        let mut screens = BTreeMap::new();
        let mut layouts = Vec::new();
        for d in &self.app_dirs {
            self.app_router(d, files, &mut screens, &mut layouts);
        }
        for d in &self.pages_dirs {
            self.pages_router(d, files, &mut screens, &mut layouts);
        }
        let mut screens: Vec<RouteScreen> = screens.into_values().collect();
        screens.sort_by(|a, b| a.section.cmp(&b.section).then(a.url.cmp(&b.url)));
        RouteTable { screens, layouts, ..Default::default() }
    }

    fn opens(&self, link: &str, url: &str) -> bool {
        bracket_match(link, url)
    }
}
