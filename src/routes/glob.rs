//! The fallback for apps without file-based routing (React Navigation, a custom router): screens are the files that
//! match `screens` globs in `waterline.toml`, named by their path. Links cannot be matched to them.

use globset::{Glob, GlobSet, GlobSetBuilder};

use super::{Adapter, RouteScreen, RouteTable};

pub const DEFAULT_SCREENS: [&str; 4] = [
    "**/screens/**/*.{tsx,jsx,ts,js}",
    "**/*Screen.{tsx,jsx,ts,js}",
    "**/pages/**/*.{tsx,jsx,ts,js}",
    "**/*-page.{tsx,jsx,ts,js}",
];

pub struct Globs {
    set: GlobSet,
}

impl Globs {
    pub fn new(patterns: &[String]) -> anyhow::Result<Self> {
        let mut b = GlobSetBuilder::new();
        if patterns.is_empty() {
            for p in DEFAULT_SCREENS {
                b.add(Glob::new(p)?);
            }
        }
        for p in patterns {
            b.add(Glob::new(p)?);
        }
        Ok(Globs { set: b.build()? })
    }
}

impl Adapter for Globs {
    fn routes(&self, files: &[String]) -> RouteTable {
        let screens = files
            .iter()
            .filter(|f| self.set.is_match(f.as_str()))
            .map(|f| {
                let name = f
                    .rsplit_once('.')
                    .map_or(f.as_str(), |(s, _)| s)
                    .to_string();
                RouteScreen {
                    id: name.clone(),
                    url: name,
                    section: String::new(),
                    tabs: Vec::new(),
                    files: vec![f.clone()],
                }
            })
            .collect();
        RouteTable {
            screens,
            layouts: Vec::new(),
        }
    }

    fn opens(&self, _link: &str, _url: &str) -> bool {
        false
    }
}
