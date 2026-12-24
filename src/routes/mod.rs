//! Route conventions. Each framework is one `Adapter`: which files are screens and layouts, their URLs, and which link
//! literal opens which screen. Nothing outside this module knows URL syntax.

pub mod addresses;
pub mod expo;
pub mod glob;
pub mod next;
pub mod react_router;

use anyhow::{Result, bail};

use crate::config::Config;

/// The adapter named in the config (detected from package.json unless `waterline.toml` sets it).
pub fn adapter(cfg: &Config) -> Result<Box<dyn Adapter>> {
    Ok(match cfg.adapter.as_str() {
        "expo-router" => Box::new(expo::Expo {
            routes_dir: cfg.routes.clone(),
            platforms: cfg.platforms.clone(),
        }),
        "next" => {
            // `routes` names one directory; otherwise use every app/ and pages/ directory the app has.
            let base = |p: &str| {
                if cfg.app.is_empty() {
                    p.to_string()
                } else {
                    format!("{}/{p}", cfg.app)
                }
            };
            let dirs: Vec<String> = if cfg.routes_explicit {
                vec![cfg.routes.clone()]
            } else {
                ["src/app", "app", "src/pages", "pages"]
                    .iter()
                    .map(|d| base(d))
                    .filter(|d| cfg.root.join(d).is_dir())
                    .collect()
            };
            let (pages, app): (Vec<String>, Vec<String>) =
                dirs.into_iter().partition(|d| d.ends_with("pages"));
            Box::new(next::Next {
                app_dirs: app,
                pages_dirs: pages,
            })
        }
        "react-router" => Box::new(react_router::ReactRouter {
            app_dir: cfg.routes.clone(),
            root: cfg.root.clone(),
        }),
        "glob" => Box::new(glob::Globs::new(&cfg.screens, &cfg.layouts, &cfg.addresses)?),
        other => {
            bail!("unknown adapter {other:?} (expected expo-router, next, react-router or glob)")
        }
    })
}

#[derive(Debug, Clone)]
pub struct RouteScreen {
    pub id: String,
    pub url: String,
    pub section: String,
    pub tabs: Vec<String>,
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RouteLayout {
    pub file: String,
    /// The directory it wraps: every screen with a file under it.
    pub dir: String,
    /// The screens it wraps (indexes into `screens`), when that is not "every screen under `dir`".
    pub wraps: Option<Vec<usize>>,
}

#[derive(Debug, Clone, Default)]
pub struct RouteTable {
    pub screens: Vec<RouteScreen>,
    pub layouts: Vec<RouteLayout>,
    /// The layouts may import the screens they wrap (see `Graph::layouts_mount`).
    pub layouts_mount: bool,
}

impl RouteTable {
    /// Screens a layout wraps: those with a file under its directory.
    pub fn wraps(&self, layout: &RouteLayout) -> Vec<usize> {
        if let Some(w) = &layout.wraps {
            return w.clone();
        }
        let prefix = if layout.dir.is_empty() {
            String::new()
        } else {
            format!("{}/", layout.dir)
        };
        (0..self.screens.len())
            .filter(|&i| self.screens[i].files.iter().any(|f| f.starts_with(&prefix)))
            .collect()
    }
}

pub trait Adapter: Sync {
    /// Screens and layouts among `files` (repo-relative, sorted).
    fn routes(&self, files: &[String]) -> RouteTable;
    /// Does a link literal (with `*` for template holes) open the screen at `url`?
    fn opens(&self, link: &str, url: &str) -> bool;
}

/// Splits a path into segments, dropping empty ones and `(group)` segments.
pub fn segments(s: &str) -> Vec<&str> {
    each_segment(s).collect()
}

fn each_segment(s: &str) -> impl Iterator<Item = &str> {
    s.split('/').filter(|x| !x.is_empty() && !is_group(x))
}

pub fn is_group(seg: &str) -> bool {
    seg.len() >= 2 && seg.starts_with('(') && seg.ends_with(')')
}

/// How specific a route segment is: static 2, dynamic (`[id]`, `:id`) 1, catch-all 0.
pub fn rank(seg: &str) -> u8 {
    if seg == "*" || seg.starts_with("[...") || seg.starts_with("[[...") {
        0
    } else if (seg.starts_with('[') && seg.ends_with(']')) || seg.starts_with(':') {
        1
    } else {
        2
    }
}

/// The routes a link opens, of those it matches: the router takes the most specific, segment by segment (a static
/// segment before a dynamic one, a dynamic one before a catch-all), so `/track/new` opens `track/new` and not its
/// sibling `track/[id]`. A link written as a route's own pattern (`/track/[id]`) opens that route only. Any other link
/// that is not literal (a template hole `*`, or a bracket) may open any of them.
pub fn most_specific<T: Copy, S: AsRef<str>>(link: &str, matched: Vec<T>, url: impl Fn(T) -> S) -> Vec<T> {
    if matched.len() < 2 || link.contains('*') {
        return matched;
    }
    if link.contains('[') || link.contains(':') {
        let own = segments(link);
        let exact: Vec<T> = matched.iter().copied().filter(|&t| segments(url(t).as_ref()) == own).collect();
        return if exact.is_empty() { matched } else { exact };
    }
    let score = |t: T| -> Vec<u8> { segments(url(t).as_ref()).iter().map(|s| rank(s)).collect() };
    let best = matched.iter().map(|&t| score(t)).max().unwrap_or_default();
    matched.into_iter().filter(|&t| score(t) == best).collect()
}

/// Bracket-style matching shared by expo-router and Next.js: `[id]` matches one segment, `[...rest]` and
/// `[[...rest]]` match the rest; a `*` in the link (a template hole) matches any one segment. A link with no segments
/// (`/`, `/(tabs)`) is the home screen's.
pub fn bracket_match(link: &str, url: &str) -> bool {
    // Every link is held against every route: no list is made of either.
    let mut a = each_segment(link);
    let catch_all = |s: &str| s.starts_with("[...") || s.starts_with("[[...");
    let dynamic = |s: &str| s.starts_with('[') && s.ends_with(']');
    for seg in each_segment(url) {
        if catch_all(seg) {
            return a.next().is_some() || seg.starts_with("[[");
        }
        let Some(l) = a.next() else { return false };
        if !(l == seg || l.contains('*') || dynamic(seg) || dynamic(l)) {
            return false;
        }
    }
    a.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_literal_link_opens_the_most_specific_route() {
        let urls = ["/track/[id]", "/track/new", "/track/[...rest]", "/(tabs)/track/[id]"];
        let pick = |link: &str| {
            let all: Vec<usize> = (0..urls.len()).filter(|&i| bracket_match(link, urls[i])).collect();
            most_specific(link, all, |i| urls[i]).into_iter().map(|i| urls[i]).collect::<Vec<_>>()
        };
        assert_eq!(pick("/track/new"), ["/track/new"]);
        assert_eq!(pick("/track/42"), ["/track/[id]", "/(tabs)/track/[id]"]);
        assert_eq!(pick("/track/a/b"), ["/track/[...rest]"]);
        // Not literal: it may open any of them.
        assert_eq!(pick("/track/*").len(), 4);
    }

    #[test]
    fn a_link_to_the_root_opens_the_home_screen() {
        for link in ["/", "/(tabs)"] {
            assert!(bracket_match(link, "/"), "{link}");
            assert!(bracket_match(link, "/[[...rest]]"), "{link}");
            for url in ["/track", "/[id]", "/[...rest]", "/+not-found"] {
                assert!(!bracket_match(link, url), "{link} {url}");
            }
        }
        assert!(!bracket_match("/track", "/"));
        assert!(!bracket_match("/*", "/"));
    }

    #[test]
    fn a_link_naming_a_routes_own_pattern_opens_that_route() {
        let urls = ["/track/[id]", "/track/new", "/track/[...rest]", "/(tabs)/track/[id]"];
        let pick = |link: &str| {
            let all: Vec<usize> = (0..urls.len()).filter(|&i| bracket_match(link, urls[i])).collect();
            most_specific(link, all, |i| urls[i]).into_iter().map(|i| urls[i]).collect::<Vec<_>>()
        };
        assert_eq!(pick("/track/[id]"), ["/track/[id]", "/(tabs)/track/[id]"]);
        assert_eq!(pick("/(tabs)/track/[id]"), ["/track/[id]", "/(tabs)/track/[id]"]);
        assert_eq!(pick("/track/[...rest]"), ["/track/[...rest]"]);
        // No route has this pattern, so it may open any it matches.
        assert_eq!(pick("/track/[slug]").len(), 4);
    }
}
