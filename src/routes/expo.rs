//! expo-router: every file under the routes directory is a screen, except `_layout` (a layout) and `+` files
//! (`+not-found` is a screen). `(group)` segments are dropped from the URL, `index` is dropped, an `(a,b)` group is one
//! screen shown in several tab stacks, and platform files (`.web.tsx`) merge into one screen.

use std::collections::BTreeMap;

use super::{Adapter, RouteLayout, RouteScreen, RouteTable, bracket_match, is_group};

pub struct Expo {
    pub routes_dir: String,
    pub platforms: Vec<String>,
}

fn url_of(segs: &[&str]) -> String {
    let kept: Vec<&str> = segs
        .iter()
        .copied()
        .filter(|s| !is_group(s) && *s != "index")
        .collect();
    format!("/{}", kept.join("/"))
}

impl Adapter for Expo {
    fn routes(&self, files: &[String]) -> RouteTable {
        let prefix = format!("{}/", self.routes_dir);
        let mut screens: BTreeMap<String, RouteScreen> = BTreeMap::new();
        let mut layouts = Vec::new();
        for f in files.iter().filter(|f| f.starts_with(&prefix)) {
            let rel = &f[prefix.len()..];
            let mut stem = rel.rsplit_once('.').map_or(rel, |(s, _)| s);
            for p in &self.platforms {
                if let Some(s) = stem.strip_suffix(&format!(".{p}")) {
                    stem = s;
                    break;
                }
            }
            let segs: Vec<&str> = stem.split('/').collect();
            let last = *segs.last().unwrap();
            if last == "_layout" {
                let dir = segs[..segs.len() - 1].join("/");
                let dir = if dir.is_empty() {
                    self.routes_dir.clone()
                } else {
                    format!("{}/{dir}", self.routes_dir)
                };
                layouts.push(RouteLayout {
                    file: f.clone(),
                    dir,
                    wraps: None,
                });
                continue;
            }
            if last.starts_with('+') && last != "+not-found" {
                continue;
            }
            let url = url_of(&segs);
            let stack = segs
                .iter()
                .rev()
                .find(|s| is_group(s))
                .map(|s| &s[1..s.len() - 1]);
            let id = stack.map_or(url.clone(), |g| format!("({g}) {url}"));
            let s = screens.entry(id.clone()).or_insert_with(|| RouteScreen {
                id,
                url,
                section: stack.unwrap_or("").to_string(),
                tabs: stack
                    .map(|g| g.split(',').map(String::from).collect())
                    .unwrap_or_default(),
                files: Vec::new(),
            });
            s.files.push(f.clone());
        }
        let mut screens: Vec<RouteScreen> = screens.into_values().collect();
        screens.sort_by(|a, b| {
            a.section
                .cmp(&b.section)
                .then(a.url.cmp(&b.url))
                .then(a.id.cmp(&b.id))
        });
        RouteTable { screens, layouts, ..Default::default() }
    }

    fn opens(&self, link: &str, url: &str) -> bool {
        bracket_match(link, url)
    }
}
