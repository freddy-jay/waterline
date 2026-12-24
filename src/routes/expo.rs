//! expo-router: every file under the routes directory is a screen, except `_layout` (a layout) and `+` files
//! (`+not-found` is a screen). `(group)` segments are dropped from the URL, `index` is dropped, an `(a,b)` group is one
//! screen shown in several tab stacks, and platform files (`.web.tsx`) merge into one screen. The router copies an
//! `(a,b)` folder into `(a)` and into `(b)`, so its layout also wraps the screens in those, and theirs wrap its screens.

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashMap as HashMap;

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

/// The names in a group that lists several, as in `(a,b)`.
fn shared_names(seg: &str) -> Option<impl Iterator<Item = &str>> {
    (is_group(seg) && seg.contains(',')).then(|| seg[1..seg.len() - 1].split(',').map(str::trim))
}

/// The folder and each folder above it, up to the routes directory (``), as the router copies them: `(a,b)/item` is
/// `(a)/item` and `(b)/item`. The last of the lists holds the copies of the folder itself.
fn copies(dir: &str) -> Vec<Vec<String>> {
    let mut levels = vec![vec![String::new()]];
    for seg in dir.split('/').filter(|s| !s.is_empty()) {
        let names: Vec<String> = shared_names(seg).map_or_else(|| vec![seg.to_string()], |names| names.map(|n| format!("({n})")).collect());
        let above = &levels[levels.len() - 1];
        levels.push(above.iter().flat_map(|a| names.iter().map(move |n| format!("{a}/{n}"))).collect());
    }
    levels
}

/// The screens each layout wraps, in an app with shared groups: those in a copy of its folder.
fn wrap_copies(screens: &[RouteScreen], layouts: &mut [RouteLayout], prefix: &str) {
    // The screens of a folder share its copies.
    let mut folders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, s) in screens.iter().enumerate() {
        for f in &s.files {
            folders.entry(f[prefix.len()..].rsplit_once('/').map_or("", |(dir, _)| dir)).or_default().push(i);
        }
    }
    let mut under: HashMap<String, BTreeSet<usize>> = HashMap::default();
    for (dir, inside) in folders {
        for copy in copies(dir).into_iter().flatten() {
            under.entry(copy).or_default().extend(&inside);
        }
    }
    for l in layouts {
        let own = copies(l.dir.strip_prefix(prefix).unwrap_or("")).pop().unwrap_or_default();
        let wraps: BTreeSet<usize> = own.iter().filter_map(|c| under.get(c)).flatten().copied().collect();
        l.wraps = Some(wraps.into_iter().collect());
    }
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
        // Without a shared group, "every screen under `dir`" is right as it is.
        let shared = |f: &str| f.split('/').any(|s| shared_names(s).is_some());
        if screens.iter().flat_map(|s| &s.files).chain(layouts.iter().map(|l| &l.file)).any(|f| shared(&f[prefix.len()..])) {
            wrap_copies(&screens, &mut layouts, &prefix);
        }
        RouteTable { screens, layouts, ..Default::default() }
    }

    fn opens(&self, link: &str, url: &str) -> bool {
        bracket_match(link, url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The URLs each layout wraps, by the layout's folder.
    fn wraps(files: &[&str]) -> BTreeMap<String, Vec<String>> {
        let expo = Expo { routes_dir: "app".into(), platforms: vec!["web".into()] };
        let files: Vec<String> = files.iter().map(|f| format!("app/{f}.tsx")).collect();
        let t = expo.routes(&files);
        let urls = |l: &RouteLayout| {
            let mut urls: Vec<String> = t.wraps(l).into_iter().map(|i| t.screens[i].url.clone()).collect();
            urls.sort();
            urls
        };
        t.layouts.iter().map(|l| (l.dir.clone(), urls(l))).collect()
    }

    #[test]
    fn a_shared_group_layout_wraps_the_pages_of_each_of_its_groups() {
        let w = wraps(&[
            "_layout",
            "(tabs)/_layout",
            "(tabs)/(shop,orders)/_layout",
            "(tabs)/(shop,orders)/item",
            "(tabs)/(shop)/cart",
            "(tabs)/(orders)/orders",
            "(tabs)/(help)/help",
            "(tabs)/about",
            "(shop)/outside",
        ]);
        assert_eq!(w["app/(tabs)/(shop,orders)"], ["/cart", "/item", "/orders"]);
        assert_eq!(w["app/(tabs)"], ["/about", "/cart", "/help", "/item", "/orders"]);
        assert_eq!(w["app"].len(), 6);
    }

    #[test]
    fn a_single_group_layout_wraps_the_pages_of_the_shared_groups_it_is_in() {
        let w = wraps(&[
            "(shop)/_layout",
            "(shop)/cart",
            "(shop, orders)/item",
            "(orders,help)/ticket",
            "(orders)/orders",
            "(shop,help)/deals/_layout",
            "(shop,orders)/deals/today",
            "(orders)/deals/old",
            "shop/plain",
        ]);
        assert_eq!(w["app/(shop)"], ["/cart", "/deals/today", "/item"]);
        // Two shared groups with a tab in common, and the same folder in both.
        assert_eq!(w["app/(shop,help)/deals"], ["/deals/today"]);
    }

    #[test]
    fn groups_that_share_no_tab_stay_apart() {
        let w = wraps(&["(a,b)/_layout", "(a,b)/one", "(c)/_layout", "(c)/two", "(c,d)/three", "(ab)/four"]);
        assert_eq!(w["app/(a,b)"], ["/one"]);
        assert_eq!(w["app/(c)"], ["/three", "/two"]);
    }
}
