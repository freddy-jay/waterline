//! Output: text grouped by section, stable JSON, `--top`, `--screen`, `--doctor` and the HTML map.

use std::collections::BTreeMap;
use rustc_hash::FxHashSet as HashSet;
use std::path::Path;

use anyhow::Result;
use waterline_core::{Engine, Hit, Impact, Tier, Timing};
use serde_json::{Value, json};

use crate::config::Config;
use crate::graph::Built;
use crate::texts::Apart;

/// The JSON format version. Fields are only ever added within one version.
pub const SCHEMA: u32 = 1;

/// What to set when no screen is found, for the adapter in use.
pub fn no_screens_hint(cfg: &Config) -> String {
    if crate::rust::is_all(cfg) {
        return crate::rust::hint(None);
    }
    let key = if cfg.adapter == "glob" { "screens (globs of the files that are screens)" } else { "routes (the routes directory)" };
    format!("no screens found: set `{key}` in {}, or run `waterline --doctor`", crate::config::CONFIG_FILE)
}
/// The waterline version and the commit it was built from, in every JSON output next to `schema`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD: &str = env!("WATERLINE_BUILD");

pub const RUNTIME_LINKS_NOTE: &str = "Links are found from string literals; a link built at runtime from parts (a variable path) is not found.";

pub struct Changed {
    pub file: String,
    /// None: the whole file.
    pub names: Option<Vec<String>>,
    pub note: Option<String>,
}

/// A changed file the graph does not hold, and why.
pub struct Skipped {
    pub file: String,
    pub reason: &'static str,
}

impl Skipped {
    pub fn of(file: String) -> Skipped {
        let ext = Path::new(&file).extension().and_then(|e| e.to_str()).unwrap_or("");
        let known = crate::resolve::CODE_EXT.contains(&ext) || crate::resolve::ASSET_EXT.contains(&ext);
        let reason = if known {
            "outside the sources, ignored, or not imported"
        } else {
            "not a code file"
        };
        Skipped { file, reason }
    }
}

/// The note of a changed file with no changed declaration.
pub const QUIET: &str = "imports, comments, types, local names or removed declarations only";

/// Sections that options add to an answer: `--tests`, `--lookalikes`.
#[derive(Default)]
pub struct Extras {
    pub tests: Option<crate::test_reach::Tests>,
    pub lookalikes: Option<crate::lookalikes::Lookalikes>,
    /// Declared `[[refresh]]` entries the change reaches; None when none are declared.
    pub refresh: Option<crate::refresh::Refresh>,
    /// Changed store actions and who calls them.
    pub actions: crate::actions::Actions,
    /// Moved code and re-exports that are no change of their own.
    pub same: crate::unchanged::Unchanged,
    /// The branch below this one, whose changes a review counts too.
    pub stacked: Option<crate::stacked::Stacked>,
    /// The newest part of a long change, and its files.
    pub recent: Option<(crate::recent::Recent, Vec<String>)>,
    /// The review of the Rust code beside the app; None when none of it changed.
    pub rust: Option<crate::rust::Review>,
    /// What React Compiler no longer compiles; None when that is nothing, or when it is not asked.
    pub compiler: Option<crate::compiler::review::Dropped>,
}

impl Extras {
    /// Add the sections to a JSON answer. `compact`: no chains.
    pub fn add_json(&self, rep: &Report, v: &mut Value, compact: bool) {
        if let Some(a) = self.actions.json(rep, compact) {
            v["actions"] = a;
        }
        if let Some(m) = self.same.moved.json() {
            v["moved"] = m;
        }
        if let Some(p) = self.same.passed.json() {
            v["reexports"] = p;
        }
        if let Some(t) = &self.tests {
            v["tests"] = t.json(rep, compact);
        }
        if let Some(l) = &self.lookalikes {
            v["lookalikes"] = l.json(rep);
        }
        if let Some(r) = &self.refresh {
            v["refresh"] = r.json(rep, compact);
        }
        if let Some(s) = &self.stacked {
            v["stacked"] = s.json();
        }
        if let Some((r, files)) = &self.recent {
            v["recent"] = r.json(files);
        }
        if let Some(c) = &self.compiler {
            v["compiler"] = c.json();
        }
        if let Some(r) = &self.rust {
            v["rust"] = r.json(compact);
        }
    }

    pub fn text(&self, rep: &Report, all: bool) {
        self.same.text(rep, all);
        self.actions.text(rep, all);
        if let Some(t) = &self.tests {
            t.text(rep, all);
        }
        if let Some(l) = &self.lookalikes {
            l.text(rep, all);
        }
        if let Some(r) = &self.refresh {
            r.text(rep, all);
        }
        if let Some(c) = &self.compiler {
            c.text(all);
        }
        if let Some(r) = &self.rust {
            println!();
            r.text(all);
        }
    }
}

/// The first four, and how many more: `/a, /b, /c, /d +8`.
pub fn first_urls(urls: &[&str]) -> String {
    let more = urls.len().saturating_sub(4);
    let shown = urls.iter().take(4).copied().collect::<Vec<_>>().join(", ");
    if more > 0 { format!("{shown} +{more}") } else { shown }
}

pub struct Report<'a> {
    pub cfg: &'a Config,
    pub built: &'a Built,
    pub engine: &'a Engine<'a>,
    /// The top-level code that the diff changes, when the report is on one.
    pub top: &'a crate::top_level::Tops,
    pub ms: u128,
    pub commit: String,
    pub color: bool,
}

/// See `Report::parts`.
pub(crate) struct Parts {
    /// The screen's own declarations.
    pub own: HashSet<u32>,
    /// What they use directly.
    pub uses: Vec<u32>,
}

impl Report<'_> {
    pub(crate) fn b(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[1m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    pub(crate) fn d(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[2m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }

    /// The text tag for a change that does not run while the screen draws.
    pub(crate) fn timing_tag(&self, t: Timing) -> String {
        match t {
            Timing::Render => String::new(),
            Timing::Later => self.d(" [on an event or effect]"),
            Timing::Unknown => self.d(" [maybe on an event]"),
        }
    }

    /// A file path for people: relative to the first source root when it is under it.
    pub(crate) fn short<'s>(&self, f: &'s str) -> &'s str {
        match self.cfg.sources.first() {
            Some(s) if s != "." => f
                .strip_prefix(s.as_str())
                .and_then(|r| r.strip_prefix('/'))
                .unwrap_or(f),
            _ => f,
        }
    }

    pub(crate) fn file(&self, i: u32) -> &str {
        &self.built.graph.files[i as usize]
    }

    pub(crate) fn hops_text(&self, chain: &[u32]) -> String {
        self.engine
            .hops(chain)
            .iter()
            .map(|(fi, names)| {
                let f = self.short(self.file(*fi));
                if names.is_empty() {
                    return f.to_string();
                }
                let at = |n: &String| self.line_in(*fi, n).map_or(n.clone(), |l| format!("{l} {n}"));
                format!("{f}:{}", names.iter().map(at).collect::<Vec<_>>().join(" > "))
            })
            .collect::<Vec<_>>()
            .join("  >  ")
    }

    pub(crate) fn hops_json(&self, chain: &[u32]) -> Value {
        Value::Array(
            self.engine
                .hops(chain)
                .iter()
                .map(|(f, names)| {
                    // A hop with no named declaration is the module's top-level code, as in the text.
                    let decls: Vec<Value> = if names.is_empty() {
                        vec![json!({ "id": self.file(*f), "name": "(top-level code)", "line": null })]
                    } else {
                        names.iter().map(|n| json!({ "id": format!("{}:{n}", self.file(*f)), "name": n, "line": self.line_in(*f, n) })).collect()
                    };
                    json!({ "file": self.file(*f), "declarations": decls })
                })
                .collect(),
        )
    }

    pub(crate) fn screen_label(&self, si: u32) -> String {
        let s = &self.built.graph.screens[si as usize];
        let twin = self
            .built
            .graph
            .screens
            .iter()
            .enumerate()
            .any(|(i, o)| i as u32 != si && o.url == s.url);
        let mut out = s.url.clone();
        if s.tabs.len() > 1 {
            out += &self.d(&format!(" (in {} tab stacks)", s.tabs.len()));
        } else if twin {
            out += &self.d(&format!(
                " ({})",
                if s.section.is_empty() {
                    "root"
                } else {
                    &s.section
                }
            ));
        }
        out
    }

    pub(crate) fn screen_json(&self, si: u32) -> Value {
        let s = &self.built.graph.screens[si as usize];
        json!({
            "id": s.id,
            "url": s.url,
            "section": s.section,
            "tabs": s.tabs,
            "files": s.files.iter().map(|&f| self.file(f)).collect::<Vec<_>>(),
        })
    }

    fn graph_json(&self) -> Value {
        let g = &self.built.graph;
        json!({
            "files": g.files.len(),
            "declarations": g.node_file.len(),
            "screens": g.screens.len(),
            "layouts": g.layouts.len(),
            "adapter": self.cfg.adapter,
            "commit": self.commit,
            "ms": self.ms,
        })
    }

    fn changed_label(&self, c: &Changed) -> String {
        let f = self.short(&c.file);
        let base = match &c.names {
            Some(n) if !n.is_empty() => {
                let mut shown: Vec<String> = n.iter().take(3).map(|x| if x == waterline_core::INIT { "top-level code".into() } else { x.clone() }).collect();
                if n.len() > 3 {
                    shown.push(format!("+{}", n.len() - 3));
                }
                format!("{f}:{}", shown.join(","))
            }
            _ => f.to_string(),
        };
        match &c.note {
            Some(n) => format!("{base}{}", self.d(&format!(" ({n})"))),
            None => base,
        }
    }

    pub fn text_impact(&self, changed: &[Changed], r: &Impact, all: bool) {
        let g = &self.built.graph;
        println!(
            "{}{}",
            self.b("Changed: "),
            {
                let mut shown: Vec<String> = changed.iter().take(12).map(|c| self.changed_label(c)).collect();
                if changed.len() > 12 {
                    shown.push(format!("+{} files", changed.len() - 12));
                }
                shown.join(", ")
            }
        );
        println!(
            "{}",
            self.d(&format!(
                "graph: {} files, {} declarations, {} screens ({}), built in {} ms{}",
                g.files.len(),
                g.node_file.len(),
                g.screens.len(),
                self.cfg.adapter,
                self.ms,
                if self.commit.is_empty() {
                    String::new()
                } else {
                    format!(" at {}", self.commit)
                }
            ))
        );
        println!();
        println!(
            "{}",
            self.b(&format!("Screens that draw this change: {}", r.draws.len()))
        );
        let mut by_section: BTreeMap<&str, Vec<&Hit>> = BTreeMap::new();
        for h in &r.draws {
            by_section
                .entry(&g.screens[h.screen as usize].section)
                .or_default()
                .push(h);
        }
        for (sec, mut list) in by_section {
            println!("  {}", if sec.is_empty() { "root" } else { sec });
            list.sort_by(|a, b| {
                g.screens[a.screen as usize]
                    .url
                    .cmp(&g.screens[b.screen as usize].url)
            });
            for h in list {
                let plat = h
                    .platform
                    .as_ref()
                    .map_or(String::new(), |p| format!(" [{p} only]"));
                let later = self.timing_tag(h.timing);
                println!("    {}{plat}{later}", self.screen_label(h.screen));
                if h.chain.len() > 1 {
                    println!(
                        "{}",
                        self.d(&format!("        {}", self.hops_text(&h.chain)))
                    );
                }
            }
        }
        for (tier, title) in [
            (Tier::Draws, "Layouts that draw it around other screens"),
            (
                Tier::Data,
                "Layouts that only run it (shared state or a side-effect import; nothing new is drawn)",
            ),
        ] {
            let list: Vec<_> = r.layouts.iter().filter(|l| l.tier == tier).collect();
            if list.is_empty() {
                continue;
            }
            println!();
            println!("{}", self.b(&format!("{title}: {}", list.len())));
            for l in list {
                let lay = &g.layouts[l.layout as usize];
                let plat = l.platform.as_ref().map_or(String::new(), |p| format!(" [{p} only]"));
                let later = self.timing_tag(l.timing);
                println!(
                    "    {}  wraps {} screens{plat}{later}",
                    self.short(self.file(lay.file)),
                    lay.wraps.len()
                );
                if l.chain.len() > 1 {
                    println!(
                        "{}",
                        self.d(&format!("        {}", self.hops_text(&l.chain)))
                    );
                }
            }
        }
        for lf in &r.linked_from {
            println!();
            println!(
                "{}{}",
                self.b(&format!(
                    "Screens that open {}: {}",
                    g.screens[lf.screen as usize].url,
                    lf.from.len()
                )),
                self.d("  (check them if its address or params change)")
            );
            for (s, chain) in &lf.from {
                println!(
                    "    {}{}",
                    self.screen_label(*s),
                    self.d(&format!("  {}", self.hops_text(&chain[chain.len() - 1..])))
                );
            }
            println!("{}", self.d(&format!("    {RUNTIME_LINKS_NOTE}")));
        }
        if !r.data.is_empty() {
            println!();
            println!(
                "{}{}",
                self.b(&format!(
                    "Screens that only get it as data or run it in the background: {}",
                    r.data.len()
                )),
                self.d("  (through shared state or a side-effect import; behaviour can change, nothing new is drawn)")
            );
            let mut hubs: BTreeMap<String, usize> = BTreeMap::new();
            for h in &r.data {
                if let Some(hub) = h.via {
                    *hubs
                        .entry(self.short(self.file(g.node_file[hub as usize])).to_string())
                        .or_default() += 1;
                }
            }
            let mut hubs: Vec<_> = hubs.into_iter().collect();
            hubs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            for (h, c) in hubs {
                println!("    {c} through {h}");
            }
            if all {
                for h in &r.data {
                    println!(
                        "{}",
                        self.d(&format!(
                            "      {}  {}",
                            self.screen_label(h.screen),
                            self.hops_text(&h.chain)
                        ))
                    );
                }
            }
        }
        if !r.types.is_empty() {
            println!();
            println!(
                "{}{}",
                self.b(&format!("Type-only users: {} screens", r.types.len())),
                self.d("  (run the typecheck; nothing they draw changes)")
            );
            if all {
                for h in &r.types {
                    println!(
                        "{}",
                        self.d(&format!("      {}", self.screen_label(h.screen)))
                    );
                }
            }
        }
    }

    /// Broad: a layout that draws it wraps every screen, or it draws on a quarter of them or more.
    pub fn is_broad_impact(&self, r: &Impact) -> bool {
        let g = &self.built.graph;
        let wraps_all = r.layouts.iter().any(|l| l.tier == Tier::Draws && g.layouts[l.layout as usize].wraps.len() == g.screens.len());
        wraps_all || r.draws.len() * 4 >= g.screens.len().max(4)
    }

    /// At most three lines for an agent: counts (and the base they are against, for a branch), the first screens,
    /// the layouts. Then the screen that shows the result of what only a layout starts, a line on changed texts, and one that names the setting for them. Nothing when no screen is
    /// reached and no text changed. Returns whether it said something.
    pub fn brief(&self, change: &Apart, base: Option<&str>) -> bool {
        let Some((text, _)) = self.brief_text(change, base) else { return false };
        println!("{text}");
        if let Some(h) = &change.hint {
            println!("{h}");
        }
        true
    }

    /// The brief, and whether the change is broad. `base`: what the changed files were read against, named on the
    /// first line, so a branch built on another one does not read the other's changes as its own.
    pub fn brief_text(&self, change: &Apart, base: Option<&str>) -> Option<(String, bool)> {
        let g = &self.built.graph;
        let r = &change.impact;
        let against = base.map(|b| format!(" · vs {b}")).unwrap_or_default();
        if r.draws.is_empty() && r.layouts.is_empty() && r.data.is_empty() {
            return change.texts.as_ref().map(|t| (format!("Waterline{against} · {t}"), false));
        }
        let mut out: Vec<String> = Vec::new();
        let mut urls: Vec<&str> = r.draws.iter().map(|h| g.screens[h.screen as usize].url.as_str()).collect();
        urls.sort_unstable();
        urls.dedup();
        let drawing: Vec<_> = r.layouts.iter().filter(|l| l.tier == Tier::Draws).collect();
        let broad = self.is_broad_impact(r);
        let files = change.files;
        let mut head = format!(
            "Waterline{}{against} · {files} {} changed · {} {} it",
            if broad { " ⚠" } else { "" },
            if files == 1 { "file" } else { "files" },
            r.draws.len(),
            if r.draws.len() == 1 { "screen draws" } else { "screens draw" }
        );
        if urls.len() != r.draws.len() {
            head += &format!(" ({} URLs)", urls.len());
        }
        if !r.data.is_empty() {
            head += &format!(" · {} get it as data", r.data.len());
        }
        if broad {
            head += " · broad: review regression coverage";
        }
        out.push(head);
        if !urls.is_empty() {
            out.push(first_urls(&urls));
        }
        if drawing.is_empty() {
            out.push("No shared layouts draw it.".into());
        } else {
            let list = drawing
                .iter()
                .map(|l| self.wraps_text(l.layout))
                .collect::<Vec<_>>()
                .join(", ");
            out.push(format!("Shared layouts draw it: {list}."));
        }
        out.extend(self.started_text(&change.code, r));
        out.extend(change.texts.clone());
        Some((out.join("\n"), broad))
    }

    /// `app/(tabs)/_layout.tsx (wraps 12)`
    pub fn wraps_text(&self, layout: u32) -> String {
        let lay = &self.built.graph.layouts[layout as usize];
        format!("{} (wraps {})", self.short(self.file(lay.file)), lay.wraps.len())
    }

    pub fn text_skipped(&self, skipped: &[Skipped]) {
        if skipped.is_empty() {
            return;
        }
        println!();
        println!(
            "{}{}",
            self.b(&format!("Changed files outside the graph: {}", skipped.len())),
            self.d("  (not checked)")
        );
        let mut by: BTreeMap<&str, usize> = BTreeMap::new();
        for s in skipped {
            *by.entry(s.reason).or_default() += 1;
        }
        for (reason, n) in by {
            println!("    {n} {reason}");
        }
    }

    pub fn impact_value(&self, changed: &[Changed], skipped: &[Skipped], r: &Impact) -> Value {
        let g = &self.built.graph;
        let hit = |h: &Hit| {
            let mut v = self.screen_json(h.screen);
            v["platform"] = json!(h.platform);
            if h.tier == Tier::Draws {
                v["timing"] = json!(h.timing);
            }
            v["chain"] = self.hops_json(&h.chain);
            if let Some(hub) = h.via {
                v["via"] = json!(self.file(g.node_file[hub as usize]));
            }
            v
        };
        let layouts = |tier: Tier| {
            r.layouts
                .iter()
                .filter(|l| l.tier == tier)
                .map(|l| {
                    let lay = &g.layouts[l.layout as usize];
                    json!({ "file": self.file(lay.file), "tier": if tier == Tier::Draws { "draw" } else { "run" }, "wraps": lay.wraps.len(), "platform": l.platform, "timing": l.timing, "chain": self.hops_json(&l.chain) })
                })
                .collect::<Vec<_>>()
        };
        let out = json!({
            "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
            "graph": self.graph_json(),
            "changed": changed.iter().map(|c| json!({
                "file": c.file,
                "declarations": c.names.as_ref().map(|ns| ns.iter().map(|n| match n.as_str() {
                    waterline_core::INIT | waterline_core::WHOLE => json!({ "id": c.file, "name": "(top-level code)" }),
                    _ => json!({ "id": format!("{}:{n}", c.file), "name": n }),
                }).collect::<Vec<_>>()),
                "note": c.note,
            })).collect::<Vec<_>>(),
            "draws": r.draws.iter().map(hit).collect::<Vec<_>>(),
            "layouts_draw": layouts(Tier::Draws),
            "layouts_run": layouts(Tier::Data),
            "data": r.data.iter().map(hit).collect::<Vec<_>>(),
            "types": r.types.iter().map(hit).collect::<Vec<_>>(),
            "opened_from": r.linked_from.iter().map(|lf| json!({
                "screen": self.screen_json(lf.screen),
                "from": lf.from.iter().map(|(s, chain)| {
                    let mut v = self.screen_json(*s);
                    v["chain"] = self.hops_json(chain);
                    v
                }).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "unresolved": self.built.unresolved,
            "skipped": skipped.iter().map(|s| json!({ "file": s.file, "reason": s.reason })).collect::<Vec<_>>(),
            "notes": [RUNTIME_LINKS_NOTE],
        });
        out
    }

    pub fn top(&self, n: usize, by_declaration: bool, as_json: bool) {
        let g = &self.built.graph;
        let screen_files: rustc_hash::FxHashSet<u32> = g
            .screens
            .iter()
            .flat_map(|s| s.files.iter().copied())
            .collect();
        let rows: Vec<(u32, String)> = if by_declaration {
            let counts = self.engine.node_counts();
            let mut rows: Vec<(u32, u32)> = counts
                .iter()
                .enumerate()
                .filter(|&(nd, &c)| {
                    c > 0
                        && !screen_files.contains(&g.node_file[nd])
                        && g.node_name[nd] != waterline_core::INIT
                        && !self.built.reexports.contains(&(nd as u32))
                })
                .map(|(nd, &c)| (c, nd as u32))
                .collect();
            rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            rows.into_iter()
                .take(n)
                .map(|(c, nd)| {
                    (
                        c,
                        format!(
                            "{}:{}",
                            self.file(g.node_file[nd as usize]),
                            g.node_name[nd as usize]
                        ),
                    )
                })
                .collect()
        } else {
            let (_, counts) = self.engine.closures();
            let mut rows: Vec<(u32, u32)> = counts
                .iter()
                .enumerate()
                .filter(|&(f, &c)| c > 0 && !screen_files.contains(&(f as u32)))
                .map(|(f, &c)| (c, f as u32))
                .collect();
            rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            rows.into_iter()
                .take(n)
                .map(|(c, f)| (c, self.file(f).to_string()))
                .collect()
        };
        if as_json {
            let v: Vec<Value> = rows.iter().map(|(c, k)| json!({ "draws": c, (if by_declaration { "declaration" } else { "file" }): k })).collect();
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &json!({ "schema": SCHEMA, "waterline": VERSION, "build": BUILD, "graph": self.graph_json(), "top": v })
                )
                .unwrap()
            );
            return;
        }
        let what = if by_declaration {
            "Declarations"
        } else {
            "Files"
        };
        println!(
            "{what} the most screens draw from (of {}; shared state not expanded):",
            g.screens.len()
        );
        for (c, k) in rows {
            let k = if by_declaration {
                k
            } else {
                self.short(&k).to_string()
            };
            println!(
                "  {c:>4}  {}",
                if by_declaration {
                    self.short(&k).to_string()
                } else {
                    k
                }
            );
        }
    }

    /// Returns false when no screen has that URL or id.
    /// The line a declaration starts on.
    pub(crate) fn line_of(&self, nd: u32) -> Option<u32> {
        let g = &self.built.graph;
        self.line_in(g.node_file[nd as usize], &g.node_name[nd as usize])
    }

    /// The line a declaration starts on, by file and name. For top-level code, the first statement that changed.
    pub(crate) fn line_in(&self, file: u32, name: &str) -> Option<u32> {
        if name == waterline_core::INIT
            && let Some(t) = self.top.get(self.file(file))
        {
            return t.now.first().map(|l| l.0);
        }
        self.built.ranges.get(self.file(file))?.iter().find(|(n, _, _)| n == name).map(|r| r.1)
    }

    /// What a screen is made of, one step out of its own files. Leaves out types, assets and styles.
    pub(crate) fn parts(&self, si: u32) -> Parts {
        let g = &self.built.graph;
        let s = &g.screens[si as usize];
        let mut own: HashSet<u32> = s.files.iter().copied().collect();
        // A route file that only re-exports its screen (`export { default } from '../screens/About'`): the screen's
        // file is the screen too.
        let declares = |f: &u32| {
            self.engine.file_nodes[*f as usize]
                .iter()
                .any(|n| !self.built.reexports.contains(n) && g.node_name[*n as usize] != waterline_core::INIT)
        };
        for &init in s.nodes.iter().filter(|_| !s.files.iter().any(declares)) {
            let deps: Vec<u32> = self
                .engine
                .deps(init)
                .filter(|d| d.1 & !waterline_core::PLATFORM_BITS == 0)
                .flat_map(|d| self.through(d.0))
                .collect();
            if !deps.is_empty() && deps.iter().all(|&d| !own.contains(&g.node_file[d as usize])) {
                own.extend(deps.iter().map(|&d| g.node_file[d as usize]));
            }
        }
        let mut seen = HashSet::default();
        let mut uses = Vec::new();
        let mut stack: Vec<u32> = s.nodes.clone();
        stack.extend(
            (0..g.node_file.len() as u32)
                .filter(|&n| own.contains(&g.node_file[n as usize]) && !s.files.contains(&g.node_file[n as usize])),
        );
        let mut inside: HashSet<u32> = stack.iter().copied().collect();
        while let Some(nd) = stack.pop() {
            for (to, flags) in self.engine.deps(nd).flat_map(|(to, f)| self.through(to).into_iter().map(move |t| (t, f))) {
                if flags & (waterline_core::TYPE_ONLY | waterline_core::SIDE_EFFECT) != 0 {
                    continue; // types and side-effect imports; handlers and effects stay
                }
                if own.contains(&g.node_file[to as usize]) {
                    if inside.insert(to) {
                        stack.push(to); // the screen's own declarations: look through them
                    }
                    continue;
                }
                let name = g.node_name[to as usize].as_str();
                let constant = name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
                if name == waterline_core::INIT || name == waterline_core::WHOLE || name == "styles" || constant || !seen.insert(to) {
                    continue;
                }
                let path = self.file(g.node_file[to as usize]);
                if path.contains("/theme/") || path.ends_with("tokens.ts") {
                    continue; // theme tokens are noise
                }
                uses.push(to);
            }
        }
        Parts { own: inside, uses }
    }

    /// What a screen draws directly (`parts`), sorted into groups. Shared UI is a component that a quarter of the
    /// screens or more draw.
    fn composition(&self, si: u32, counts: &[u32]) -> Vec<(&'static str, Vec<u32>)> {
        let g = &self.built.graph;
        let mut groups: Vec<(&'static str, Vec<u32>)> =
            ["Components", "Logic", "State", "Context", "Shared UI"].map(|k| (k, Vec::new())).into();
        for to in self.parts(si).uses {
            let pascal = g.node_name[to as usize].starts_with(|c: char| c.is_ascii_uppercase());
            let group = if self.engine.is_hub(to) {
                2
            } else if self.built.context.contains(&to) {
                3
            } else if pascal && counts[to as usize] * 4 >= g.screens.len() as u32 {
                4
            } else if pascal {
                0
            } else {
                1
            };
            groups[group].1.push(to);
        }
        for (_, list) in &mut groups {
            list.sort_by(|&a, &b| g.node_name[a as usize].cmp(&g.node_name[b as usize]));
        }
        groups
    }

    /// What a node stands for: a re-export node (a barrel's entry for a name) is looked through to the declarations it
    /// names, so a screen is shown as built from the implementation.
    pub(crate) fn through(&self, nd: u32) -> Vec<u32> {
        if !self.built.reexports.contains(&nd) {
            return vec![nd];
        }
        let (mut out, mut seen, mut stack) = (Vec::new(), HashSet::from_iter([nd]), vec![nd]);
        while let Some(x) = stack.pop() {
            let before = out.len();
            for (to, _) in self.engine.deps(x).filter(|d| d.1 & waterline_core::TYPE_ONLY == 0) {
                if !self.built.reexports.contains(&to) {
                    out.push(to);
                } else if seen.insert(to) {
                    stack.push(to);
                }
            }
            if out.len() == before && self.engine.deps(x).next().is_none() {
                out.push(x);
            }
        }
        out
    }

    /// The platform of each listed declaration's file: its suffix, or for a plain file with twins, what they leave.
    fn twin_platforms(&self, list: &[u32]) -> Vec<Option<String>> {
        let g = &self.built.graph;
        list.iter().map(|&n| self.engine.file_label(g.node_file[n as usize])).collect()
    }

    /// `<file>:<name>`: a target waterline takes, stable for one declaration. Top-level code has no name: its id is the
    /// file.
    pub(crate) fn decl_id(&self, nd: u32) -> String {
        let g = &self.built.graph;
        let f = self.file(g.node_file[nd as usize]);
        match g.node_name[nd as usize].as_str() {
            waterline_core::INIT | waterline_core::WHOLE => f.to_string(),
            n => format!("{f}:{n}"),
        }
    }

    fn located(&self, nd: u32, platform: Option<String>) -> Value {
        let g = &self.built.graph;
        json!({ "id": self.decl_id(nd), "name": g.node_name[nd as usize], "file": self.file(g.node_file[nd as usize]), "line": self.line_of(nd), "platform": platform })
    }

    fn layouts_of(&self, si: u32) -> Vec<u32> {
        let g = &self.built.graph;
        (0..g.layouts.len() as u32)
            .filter(|&l| g.layouts[l as usize].wraps.contains(&si))
            .collect()
    }

    /// Screens with a link that opens this one.
    pub(crate) fn openers_of(&self, si: u32) -> Vec<u32> {
        let r = self.engine.impact(&self.built.graph.screens[si as usize].nodes);
        let mut o: Vec<u32> = r.linked_from.iter().filter(|l| l.screen == si).flat_map(|l| l.from.iter().map(|(s, _)| *s)).collect();
        o.sort_unstable();
        o.dedup();
        o
    }

    fn built_from(&self, si: u32) -> Vec<&str> {
        let g = &self.built.graph;
        let mut files: Vec<&str> =
            self.engine.built_nodes(si).iter().map(|&n| self.file(g.node_file[n as usize])).collect();
        files.sort();
        files.dedup();
        files
    }

    /// The composition as text; `counts` from `Engine::node_counts`.
    pub fn screen_text(&self, si: u32, counts: &[u32], all: bool) -> String {
        use std::fmt::Write;
        let g = &self.built.graph;
        let s = &g.screens[si as usize];
        let mut o = String::new();
        let files = s.files.iter().map(|&f| self.short(self.file(f))).collect::<Vec<_>>().join(", ");
        writeln!(o, "{}{}", self.b(&s.url), self.d(&format!("  {files}"))).unwrap();
        for (k, list) in self.composition(si, counts) {
            if list.is_empty() {
                continue;
            }
            writeln!(o, "\n{k}").unwrap();
            let plats = self.twin_platforms(&list);
            for (n, plat) in list.into_iter().zip(plats) {
                let f = self.short(self.file(g.node_file[n as usize]));
                let mut at = self.line_of(n).map_or(f.to_string(), |l| format!("{f}:{l}"));
                if let Some(p) = plat {
                    at += &format!(" [{p}]");
                }
                writeln!(o, "  {}  {}", g.node_name[n as usize], self.d(&at)).unwrap();
            }
        }
        let layouts = self.layouts_of(si);
        if !layouts.is_empty() {
            writeln!(o, "\nLayouts").unwrap();
            for l in layouts {
                writeln!(o, "  {}", self.short(self.file(g.layouts[l as usize].file))).unwrap();
            }
        }
        let mut urls: Vec<&str> = self.openers_of(si).iter().map(|&s| g.screens[s as usize].url.as_str()).collect();
        urls.sort_unstable();
        urls.dedup();
        let more = urls.len().saturating_sub(12);
        writeln!(
            o,
            "\nOpened from {} screens{}{}",
            urls.len(),
            if urls.is_empty() { String::new() } else { format!(": {}", urls[..urls.len() - more].join(", ")) },
            if more > 0 { format!(" +{more}") } else { String::new() }
        )
        .unwrap();
        if all {
            let files = self.built_from(si);
            writeln!(o, "\nBuilt from {} files", files.len()).unwrap();
            for f in files {
                writeln!(o, "  {}", self.short(f)).unwrap();
            }
        } else {
            writeln!(o, "{}", self.d("Direct dependencies only; --all lists every file it is built from.")).unwrap();
        }
        o
    }

    /// The screen a route file belongs to, if it is one.
    pub fn screen_of_file(&self, file: &str) -> Option<u32> {
        let fi = *self.built.file_index.get(file)?;
        self.built.graph.screens.iter().position(|s| s.files.contains(&fi)).map(|i| i as u32)
    }

    /// The screens a URL or an id names.
    pub fn screens_at(&self, url: &str) -> Vec<u32> {
        let screens = &self.built.graph.screens;
        (0..screens.len() as u32).filter(|&i| screens[i as usize].url == url || screens[i as usize].id == url).collect()
    }

    pub fn screen(
        &self,
        url: &str,
        as_json: bool,
        all: bool,
        popups: Option<(&crate::surfaces::Surfaces, &crate::surfaces::edges::Edges)>,
    ) -> bool {
        let g = &self.built.graph;
        let matches = self.screens_at(url);
        if matches.is_empty() {
            return false;
        }
        let counts = self.engine.node_counts();
        if !as_json {
            for si in matches {
                print!("{}", self.screen_text(si, &counts, all));
                if let Some((p, e)) = popups {
                    print!("{}", p.screen_text(self, si, e));
                }
            }
            return true;
        }
        let mut out = Vec::new();
        for si in matches {
            let mut v = self.screen_json(si);
            for (k, list) in self.composition(si, &counts) {
                let plats = self.twin_platforms(&list);
                v[k.to_lowercase().replace(' ', "_")] =
                    list.iter().zip(plats).map(|(&n, p)| self.located(n, p)).collect();
            }
            v["layouts"] = self.layouts_of(si).iter().map(|&l| json!(self.file(g.layouts[l as usize].file))).collect();
            let mut urls: Vec<&str> = self.openers_of(si).iter().map(|&s| g.screens[s as usize].url.as_str()).collect();
            urls.sort_unstable();
            urls.dedup();
            v["opened_from"] = json!(urls);
            if let Some((p, e)) = popups {
                let (popups, opens, into) = p.screen_json(self, si, e);
                v["popups"] = popups;
                v["opens"] = opens;
                v["reached_from"] = into;
                v["control_not_found"] = json!(crate::surfaces::unfollowed::openers(self, p, si, e));
            }
            if all {
                v["built_from"] = json!(self.built_from(si));
            }
            out.push(v);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "schema": SCHEMA, "waterline": VERSION, "build": BUILD, "graph": self.graph_json(), "screens": out }))
                .unwrap()
        );
        true
    }

    /// Shared-state directories with how many files in each use a state library.
    fn hub_suggestions(&self) -> BTreeMap<&str, usize> {
        let mut dirs: BTreeMap<&str, usize> = BTreeMap::new();
        if self.cfg.hubs.is_empty() {
            for f in &self.built.state_files {
                *dirs
                    .entry(f.rsplit_once('/').map_or("", |(d, _)| d))
                    .or_default() += 1;
            }
        }
        dirs
    }

    pub fn doctor(&self, as_json: bool) {
        let c = self.cfg;
        let g = &self.built.graph;
        if as_json {
            let pairs = |v: &[(String, String)]| v.iter().map(|(a, t)| (a.clone(), json!(t))).collect::<serde_json::Map<_, _>>();
            let out = json!({
                "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
                "graph": self.graph_json(),
                "config": {
                    "adapter": c.adapter,
                    "app": if c.app.is_empty() { "." } else { c.app.as_str() },
                    "sources": c.sources,
                    "routes": if c.adapter == "glob" { None } else { Some(&c.routes) },
                    "screens": if c.adapter == "glob" { Some(&c.screens) } else { None },
                    "layouts": if c.adapter == "glob" {
                        c.layouts.iter().map(|l| json!({ "file": l.file, "screens": l.screens.as_ref().map(|(globs, _)| globs) })).collect()
                    } else {
                        Value::Null
                    },
                    "addresses": if c.adapter == "glob" { Some(c.addresses.iter().map(|r| (r.from.clone(), json!(r.to))).collect::<serde_json::Map<_, _>>()) } else { None },
                    "aliases": pairs(&c.aliases),
                    "packages": pairs(&c.packages),
                    "hubs": c.hubs,
                },
                "unresolved": self.built.unresolved,
                "parse_errors": self.built.parse_errors.iter().map(|(f, e)| json!({ "file": f, "error": e.lines().next().unwrap_or("") })).collect::<Vec<_>>(),
                "hub_suggestions": self.hub_suggestions().into_iter().map(|(d, n)| json!({ "dir": format!("{d}/"), "files": n })).collect::<Vec<_>>(),
                "screens": self.built.graph.screens.iter().map(|s| s.url.as_str()).collect::<Vec<_>>(),
                "warnings": self.built.graph.screens.is_empty().then(|| no_screens_hint(c)).into_iter().chain(crate::routes::glob::problems(&c.layouts, g)).chain(crate::routes::addresses::problems(&c.addresses, g)).chain(crate::actions::results::main_screens::problems(self)).chain(crate::data_view::named_queues::problems(self)).chain(crate::private::problems(self)).collect::<Vec<_>>(),
            });
            let mut out = out;
            if let Some(s) = crate::system::doctor_json(self) {
                out["system"] = s;
            }
            if !g.screens.is_empty() {
                let found = crate::surfaces::find(self);
                let edges = crate::surfaces::edges::resolve(self, &found);
                out["no_known_opener"] = crate::surfaces::unfollowed::find(self, &found, &edges).json();
            }
            if !c.surfaces.notices.is_empty() {
                out["notices"] = c
                    .surfaces
                    .notices
                    .iter()
                    .map(|spec| match crate::surfaces::notice(self, spec) {
                        Ok((n, _, keys)) => json!({ "spec": spec, "declaration": self.decl_id(n), "keys": keys.iter().map(|(k, _)| k).collect::<Vec<_>>() }),
                        Err(why) => json!({ "spec": spec, "problem": why }),
                    })
                    .collect();
            }
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
            return;
        }
        println!("{}", self.b("Config"));
        println!("  adapter    {}", c.adapter);
        println!(
            "  app        {}",
            if c.app.is_empty() { "." } else { &c.app }
        );
        println!("  sources    {}", c.sources.join(", "));
        if c.adapter == "glob" {
            let shown = if c.screens.is_empty() { "(defaults)".to_string() } else { c.screens.join(", ") };
            println!("  screens    {shown}");
            for l in &c.layouts {
                let globs = l.screens.as_ref().map_or("every screen".to_string(), |(globs, _)| globs.join(", "));
                println!("  layout     {} wraps {globs}", l.file);
            }
            for r in &c.addresses {
                println!("  address    {} -> {}", r.from, if r.to.is_empty() { "(none)".to_string() } else { r.to.join(", ") });
            }
        } else {
            println!("  routes     {}", c.routes);
        }
        println!(
            "  aliases    {}",
            c.aliases
                .iter()
                .map(|(a, t)| format!("{a} -> {t}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!(
            "  packages   {}",
            c.packages
                .iter()
                .map(|(a, t)| format!("{a} -> {t}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!(
            "  hubs       {}",
            if c.hubs.is_empty() {
                "(none)".to_string()
            } else {
                c.hubs.join(", ")
            }
        );
        println!(
            "  graph      {} files, {} declarations, {} screens, {} layouts, {} ms",
            g.files.len(),
            g.node_file.len(),
            g.screens.len(),
            g.layouts.len(),
            self.ms
        );
        println!();
        println!(
            "{}",
            self.b(&format!(
                "Unresolved local imports: {}",
                self.built.unresolved.len()
            ))
        );
        for u in &self.built.unresolved {
            println!("  {u}");
        }
        println!();
        println!(
            "{}",
            self.b(&format!(
                "Files that did not parse cleanly: {}",
                self.built.parse_errors.len()
            ))
        );
        for (f, e) in &self.built.parse_errors {
            println!("  {f}: {}", e.lines().next().unwrap_or(""));
        }
        let hubs = self.hub_suggestions();
        if !hubs.is_empty() {
            println!();
            println!("{}", self.b("Hub suggestions") + &self.d("  (shared-state files; add the ones that are stores to `hubs` in waterline.toml)"));
            for (d, n) in hubs {
                println!(
                    "  {d}/  ({n} {} a state library)",
                    if n == 1 { "file uses" } else { "files use" }
                );
            }
        }
        if g.screens.is_empty() {
            println!("\n{}", no_screens_hint(self.cfg));
        } else {
            let urls: Vec<&str> = g.screens.iter().map(|s| s.url.as_str()).collect();
            let more = urls.len().saturating_sub(12);
            println!("\n{} {}", self.b(&format!("Screens: {}", urls.len())), urls[..urls.len().min(12)].join(", "));
            if more > 0 {
                println!("  +{more} more (`--doctor --json` lists them all)");
            }
        }
        if !g.screens.is_empty() {
            let found = crate::surfaces::find(self);
            let edges = crate::surfaces::edges::resolve(self, &found);
            print!("{}", crate::surfaces::unfollowed::find(self, &found, &edges).text(self, &found));
        }
        for p in crate::routes::glob::problems(&c.layouts, g).into_iter().chain(crate::routes::addresses::problems(&c.addresses, g)).chain(crate::actions::results::main_screens::problems(self)).chain(crate::data_view::named_queues::problems(self)).chain(crate::private::problems(self)) {
            println!("\n{p}");
        }
        if !c.surfaces.notices.is_empty() {
            println!("\n{}", self.b("Notices"));
            for spec in &c.surfaces.notices {
                match crate::surfaces::notice(self, spec) {
                    Ok((_, _, keys)) => {
                        println!("  {spec}  {}", self.d(&format!("{} keys: {}", keys.len(), keys.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(", "))))
                    }
                    Err(why) => println!("  {spec}  matches nothing: {why}"),
                }
            }
        }
        crate::system::doctor_text(self);
    }

    pub fn html(&self, out: &Path) -> Result<()> {
        crate::html::write(self, out)
    }
}
