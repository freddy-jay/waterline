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
    /// Extreme values to type, by a word in the field's name: `quantity = "9999"`.
    #[serde(default)]
    pub values: BTreeMap<String, String>,
    /// The screens where people look at what a store holds: `"src/orders.ts:useOrders" = ["/orders"]`.
    #[serde(default)]
    pub shown_on: BTreeMap<String, Vec<String>>,
    /// Stores and keys on the device that hold what waits to be sent, when their names do not say so.
    #[serde(default)]
    pub queues: Vec<String>,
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
    /// Named app states to check it in, the usual one first: `["two-lines", "empty"]`.
    #[serde(default)]
    pub states: Vec<String>,
    /// Parts of a long web page that must each fit in the window: `{ each = ".preview", below = "header" }`.
    pub sections: Option<Sections>,
    /// CSS selectors of labels whose text must be readable in full, also where an ellipsis or a line clamp is meant.
    #[serde(default)]
    pub readable: Vec<String>,
}

/// Checked by the Playwright spec, one matching element at a time. Off unless a screen asks for it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sections {
    /// A CSS selector for the elements that must each be seen whole.
    pub each: String,
    /// A CSS selector for the bar that stays at the top and covers what is under it.
    pub below: Option<String>,
}

impl Sections {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({ "each": self.each, "below": self.below })
    }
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
            if s.sections.iter().any(|x| x.each.trim().is_empty() || x.below.as_ref().is_some_and(|b| b.trim().is_empty())) {
                bail!("verify.screen: an empty selector in the sections of {}", s.url);
            }
            if s.readable.iter().any(|r| r.trim().is_empty()) {
                bail!("verify.screen: an empty selector in readable of {}", s.url);
            }
        }
        Ok(self)
    }

    pub fn rule(&self, url: &str) -> Option<&ScreenRule> {
        self.screen.iter().find(|s| s.url == url)
    }

    /// The sections to check on a screen, on the platforms of a visit: only a browser has selectors.
    pub fn sections(&self, url: &str, platforms: &[&str]) -> Option<&Sections> {
        self.rule(url).and_then(|r| r.sections.as_ref()).filter(|_| platforms.contains(&"web"))
    }

    /// The labels that must be readable in full on a screen: for a browser, as `sections`.
    pub fn readable(&self, url: &str, platforms: &[&str]) -> &[String] {
        self.rule(url).filter(|_| platforms.contains(&"web")).map(|r| r.readable.as_slice()).unwrap_or_default()
    }
}
