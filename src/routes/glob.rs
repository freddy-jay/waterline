//! The fallback for apps without file-based routing (React Navigation, a custom router): screens are the files that
//! match `screens` globs in `waterline.toml`, named by the address `[addresses]` gives them, else by their path. Links can
//! only be matched to an address. `[[layout]]` names the files that wrap them.

use rustc_hash::FxHashMap as HashMap;

use anyhow::{Context, Result, bail};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Deserialize;
use waterline_core::Graph;

use super::addresses::{self, Rule};
use super::{Adapter, RouteLayout, RouteScreen, RouteTable, bracket_match};

pub const DEFAULT_SCREENS: [&str; 4] = [
    "**/screens/**/*.{tsx,jsx,ts,js}",
    "**/*Screen.{tsx,jsx,ts,js}",
    "**/pages/**/*.{tsx,jsx,ts,js}",
    "**/*-page.{tsx,jsx,ts,js}",
];

/// One `[[layout]]` table as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutFile {
    /// The file that wraps the screens.
    pub file: String,
    /// Globs of the screen files it wraps. A path that ends in `/` is a directory. Every screen when left out.
    pub screens: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct LayoutRule {
    pub file: String,
    /// The globs, as written and compiled. None wraps every screen.
    pub screens: Option<(Vec<String>, GlobSet)>,
}

pub fn from_file(list: Option<Vec<LayoutFile>>, adapter: &str) -> Result<Vec<LayoutRule>> {
    let list = list.unwrap_or_default();
    if !list.is_empty() && adapter != "glob" {
        bail!("layout: {adapter} finds layouts by their file names; [[layout]] is only for adapter = \"glob\"");
    }
    let clean = |p: &str| p.trim().trim_start_matches("./").to_string();
    let mut out: Vec<LayoutRule> = Vec::new();
    for l in list {
        let file = clean(&l.file);
        if file.is_empty() {
            bail!("layout: every entry needs a file");
        }
        if out.iter().any(|o| o.file == file) {
            bail!("layout: two entries for {file}");
        }
        let screens = match l.screens {
            None => None,
            Some(globs) if globs.is_empty() || globs.iter().any(|g| g.trim().is_empty()) => {
                bail!("layout {file}: screens needs at least one entry, and no empty ones (leave it out to wrap every screen)")
            }
            Some(globs) => {
                let mut set = GlobSetBuilder::new();
                for g in &globs {
                    let g = clean(g);
                    let g = if g.ends_with('/') { format!("{g}**") } else { g };
                    set.add(Glob::new(&g).with_context(|| format!("layout {file}: screens"))?);
                }
                Some((globs, set.build()?))
            }
        };
        out.push(LayoutRule { file, screens });
    }
    Ok(out)
}

/// The entries that do nothing, and why.
pub fn problems(rules: &[LayoutRule], g: &Graph) -> Vec<String> {
    rules
        .iter()
        .filter_map(|r| match g.layouts.iter().find(|l| g.files[l.file as usize] == r.file) {
            None => Some(format!("layout {}: no such source file (paths are from the repository root)", r.file)),
            Some(l) if l.wraps.is_empty() && !g.screens.is_empty() => Some(format!("layout {}: `screens` matches no screen", r.file)),
            Some(_) => None,
        })
        .collect()
}

pub struct Globs {
    set: GlobSet,
    layouts: Vec<LayoutRule>,
    addresses: Vec<Rule>,
}

impl Globs {
    pub fn new(patterns: &[String], layouts: &[LayoutRule], addresses: &[Rule]) -> Result<Self> {
        let mut b = GlobSetBuilder::new();
        if patterns.is_empty() {
            for p in DEFAULT_SCREENS {
                b.add(Glob::new(p)?);
            }
        }
        for p in patterns {
            b.add(Glob::new(p)?);
        }
        Ok(Globs { set: b.build()?, layouts: layouts.to_vec(), addresses: addresses.to_vec() })
    }
}

impl Adapter for Globs {
    fn routes(&self, files: &[String]) -> RouteTable {
        let is_layout = |f: &str| self.layouts.iter().any(|l| l.file == f);
        let mut screens: Vec<RouteScreen> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::default();
        for f in files.iter().filter(|f| self.set.is_match(f.as_str()) && !is_layout(f)) {
            let mut urls = addresses::of(&self.addresses, f);
            if urls.is_empty() {
                urls.push(f.rsplit_once('.').map_or(f.as_str(), |(s, _)| s).to_string());
            }
            for url in urls {
                // Files served at one address are one screen.
                if url.starts_with('/')
                    && let Some(&i) = at.get(&url)
                {
                    screens[i].files.push(f.clone());
                    continue;
                }
                at.insert(url.clone(), screens.len());
                screens.push(RouteScreen { id: url.clone(), url, section: String::new(), tabs: Vec::new(), files: vec![f.clone()] });
            }
        }
        let layouts = self
            .layouts
            .iter()
            .filter(|l| files.contains(&l.file))
            .map(|l| RouteLayout {
                file: l.file.clone(),
                dir: String::new(),
                wraps: l.screens.as_ref().map(|(_, set)| {
                    (0..screens.len()).filter(|&i| screens[i].files.iter().any(|f| set.is_match(f))).collect()
                }),
            })
            .collect();
        RouteTable { screens, layouts, layouts_mount: true }
    }

    fn opens(&self, link: &str, url: &str) -> bool {
        // A screen without an address is named by its path, which no link opens.
        url.starts_with('/') && bracket_match(link, url)
    }
}
