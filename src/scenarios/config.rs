//! `[verify]` in `waterline.toml`: what the source cannot say about checking a screen. Every key is optional.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::Deserialize;

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verify {
    /// What the app ships on (`web`, `ios`, `android`), in place of what its package.json says.
    pub platforms: Option<Vec<String>>,
    /// Window widths where the layout switches, in place of the ones read from the source.
    pub widths: Option<Vec<u32>>,
    /// Languages the app ships, the default first, in place of the ones found from its locale files.
    pub locales: Option<Vec<String>>,
    /// The language with the longest text, in place of the one with the largest locale file.
    pub longest_locale: Option<String>,
    /// Kinds of user, the usual one first.
    #[serde(default)]
    pub roles: Vec<String>,
    /// Extreme values to type, by a word in the field's name: `weight = "1002.5"`.
    #[serde(default)]
    pub values: BTreeMap<String, String>,
    /// For Maestro flows: the app's id and its link scheme, in place of the ones in `app.json`.
    pub app_id: Option<String>,
    pub scheme: Option<String>,
    /// Per screen: a path to open, and the roles and states that matter there.
    #[serde(default)]
    pub screen: Vec<ScreenRule>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenRule {
    /// The screen's URL as `--review` prints it: `/post/:id`.
    pub url: String,
    /// The path to open for it: `/post/1`.
    pub path: Option<String>,
    pub roles: Option<Vec<String>>,
    /// Named app states to check it in, the usual one first: `["mid-workout", "empty"]`.
    #[serde(default)]
    pub states: Vec<String>,
}

impl Verify {
    pub fn check(self) -> Result<Verify> {
        if let Some(w) = self.widths.iter().flatten().find(|w| !(1..=10_000).contains(*w)) {
            bail!("verify.widths: {w} is not a window width");
        }
        if let Some(p) = self.platforms.iter().flatten().find(|p| !["web", "ios", "android"].contains(&p.as_str())) {
            bail!("verify.platforms: {p} is not web, ios or android");
        }
        for (i, s) in self.screen.iter().enumerate() {
            if self.screen[..i].iter().any(|o| o.url == s.url) {
                bail!("verify.screen: two entries for {}", s.url);
            }
        }
        Ok(self)
    }

    pub fn rule(&self, url: &str) -> Option<&ScreenRule> {
        self.screen.iter().find(|s| s.url == url)
    }
}
