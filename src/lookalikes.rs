//! `--lookalikes`: components that may be their own version of a changed component. A candidate's name ends in the
//! component's name (`StepButton` for `Button`, or `Card` in another file), and it neither uses the component nor is
//! used by it. Its screens say how much a move to the shared component would reach. A name is a hint, not proof: a
//! copy with another name is missed, and a candidate can be a different thing that shares a name. A type alias or an
//! interface (`type Input`, `interface ContactInput`) is never a candidate: it draws nothing.
//!
//! A platform version of the component (`Picker.ios.tsx` next to `Picker.tsx`, same export) is not a lookalike: it is
//! the same component on another platform. Those are listed apart, to check for parity, and left out of the count.

use std::collections::BTreeSet;
use rustc_hash::FxHashSet as HashSet;

use serde_json::{Value, json};
use waterline_core::{INIT, TYPE_ONLY};

use crate::report::Report;

pub struct Candidate {
    pub node: u32,
    /// Screens that draw it, and their URLs.
    pub screens: usize,
    pub urls: Vec<String>,
    /// Names of what both it and the component use directly (`Pressable`, `Icon`).
    pub shares: Vec<String>,
}

pub struct Group {
    pub of: u32,
    pub candidates: Vec<Candidate>,
    /// The same component in a file for another platform: same directory, stem and export.
    pub variants: Vec<Candidate>,
}

pub struct Lookalikes {
    pub groups: Vec<Group>,
}

fn is_component(name: &str) -> bool {
    name != INIT && name.starts_with(|c: char| c.is_ascii_uppercase()) && name.chars().any(|c| c.is_ascii_lowercase())
}

/// `useTheme`: `use` and a capital.
fn is_hook(name: &str) -> bool {
    name.strip_prefix("use").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// `ui/Picker` and its platform (`ios`), or none: `ui/Picker.ios.tsx`, `ui/Picker.tsx`.
fn platform_stem(f: &str) -> (&str, Option<&'static str>) {
    let stem = f.rsplit_once('.').map_or(f, |(s, _)| s);
    match waterline_core::platform_of(f) {
        Some(p) => (&stem[..stem.len() - p.len() - 1], Some(p)),
        None => (stem, None),
    }
}

/// True when two files are one module for different platforms: `ui/Picker.tsx` and `ui/Picker.ios.tsx`, or
/// `Picker.ios.tsx` and `Picker.android.tsx`.
fn platform_twins(a: &str, b: &str) -> bool {
    let ((sa, pa), (sb, pb)) = (platform_stem(a), platform_stem(b));
    sa == sb && pa != pb
}

fn component_file(f: &str) -> bool {
    f.ends_with(".tsx") || f.ends_with(".jsx") || f.ends_with(".js")
}

/// Nodes reached from `starts` over runtime edges, forward (what they use) or backward (what uses them).
fn reach(rep: &Report, starts: &[u32], rev: Option<&[Vec<u32>]>) -> HashSet<u32> {
    let mut seen: HashSet<u32> = starts.iter().copied().collect();
    let mut stack = starts.to_vec();
    while let Some(n) = stack.pop() {
        let next: Vec<u32> = match rev {
            Some(r) => r[n as usize].clone(),
            None => rep.engine.deps(n).filter(|(_, f)| f & TYPE_ONLY == 0).map(|(t, _)| t).collect(),
        };
        for m in next {
            if seen.insert(m) {
                stack.push(m);
            }
        }
    }
    seen
}

/// The names a node uses directly at runtime, through barrel entries.
fn parts(rep: &Report, n: u32) -> BTreeSet<String> {
    let g = &rep.built.graph;
    let mut out = BTreeSet::new();
    let mut stack: Vec<u32> = rep.engine.deps(n).filter(|(_, f)| f & TYPE_ONLY == 0).map(|(t, _)| t).collect();
    let mut seen = HashSet::default();
    while let Some(t) = stack.pop() {
        if !seen.insert(t) {
            continue;
        }
        if rep.built.reexports.contains(&t) {
            stack.extend(rep.engine.deps(t).map(|(x, _)| x));
        } else if is_component(&g.node_name[t as usize]) || is_hook(&g.node_name[t as usize]) {
            out.insert(g.node_name[t as usize].clone());
        }
    }
    out
}

pub fn find(rep: &Report, starts: &[u32]) -> Lookalikes {
    let g = &rep.built.graph;
    let mut rev: Vec<Vec<u32>> = vec![Vec::new(); g.node_file.len()];
    for from in 0..g.node_file.len() as u32 {
        for (to, flags) in rep.engine.deps(from) {
            if flags & TYPE_ONLY == 0 {
                rev[to as usize].push(from);
            }
        }
    }
    let file_of = |n: u32| rep.file(g.node_file[n as usize]);
    let mut groups = Vec::new();
    let mut done = HashSet::default();
    for &s in starts {
        let name = &g.node_name[s as usize];
        if !is_component(name) || rep.built.reexports.contains(&s) || !component_file(file_of(s)) {
            continue;
        }
        if !done.insert(s) {
            continue;
        }
        let users = reach(rep, &[s], Some(&rev));
        let used = reach(rep, &[s], None);
        let own = parts(rep, s);
        let names: Vec<u32> = (0..g.node_name.len() as u32)
            .filter(|&n| {
                let f = file_of(n);
                g.node_name[n as usize].ends_with(name.as_str())
                    && is_component(&g.node_name[n as usize])
                    && g.node_file[n as usize] != g.node_file[s as usize]
                    && component_file(f)
                    && !crate::config::is_test_file(f)
                    && !rep.built.reexports.contains(&n)
                    // A type alias or interface has nothing to draw, so nothing to move to the component.
                    && !rep.built.types.contains(&n)
                    && !users.contains(&n)
                    && !used.contains(&n)
            })
            .collect();
        // The same export in a platform file of the same module is the component itself on another platform.
        let (variants, names): (Vec<u32>, Vec<u32>) =
            names.into_iter().partition(|&n| g.node_name[n as usize] == *name && platform_twins(file_of(n), file_of(s)));
        let candidate = |n: u32| {
            let impact = rep.engine.impact(&[n]);
            let urls: BTreeSet<String> = impact.draws.iter().map(|h| g.screens[h.screen as usize].url.clone()).collect();
            Candidate {
                node: n,
                screens: impact.draws.len(),
                urls: urls.into_iter().collect(),
                shares: parts(rep, n).intersection(&own).cloned().collect(),
            }
        };
        // One that uses another candidate (`VariantChip` around a local `Chip`) builds on that one: only the inner one
        // is listed.
        let set: HashSet<u32> = names.iter().copied().collect();
        let mut candidates: Vec<Candidate> = names
            .iter()
            .copied()
            .filter(|&n| reach(rep, &[n], None).iter().all(|m| *m == n || !set.contains(m)))
            .map(candidate)
            .collect();
        let variants: Vec<Candidate> = variants.into_iter().map(candidate).collect();
        // Built from the same parts first (a name alone is often a wrapper of something else), then the most screens.
        let key = |c: &Candidate| (c.shares.is_empty(), std::cmp::Reverse(c.screens), rep.decl_id(c.node));
        candidates.sort_by_key(key);
        groups.push(Group { of: s, candidates, variants });
    }
    Lookalikes { groups }
}

fn screens_text(n: usize) -> String {
    match n {
        0 => "no screen".to_string(),
        1 => "1 screen".to_string(),
        k => format!("{k} screens"),
    }
}

impl Lookalikes {
    fn reason(rep: &Report, of: u32, c: &Candidate) -> String {
        let name = &rep.built.graph.node_name[of as usize];
        let mut r = format!("name ends in {name}; does not use {name}");
        if !c.shares.is_empty() {
            r += &format!("; uses {} as {name} does", c.shares.join(", "));
        }
        r
    }

    pub fn text(&self, rep: &Report, all: bool) {
        for grp in &self.groups {
            let name = &rep.built.graph.node_name[grp.of as usize];
            println!(
                "\n{}",
                rep.b(&format!("Lookalikes of {name}: {} (a name ending in {name}, and no use of it: candidates, not proof)", grp.candidates.len()))
            );
            let limit = if all { usize::MAX } else { 20 };
            let mut name_only = false;
            for c in grp.candidates.iter().take(limit) {
                if c.shares.is_empty() && !name_only {
                    name_only = true;
                    println!("  {}", rep.d("Name only, no shared parts (weaker; often a wrapper of something else):"));
                }
                let n = &rep.built.graph.node_name[c.node as usize];
                let at = format!("{}:{}", rep.file(rep.built.graph.node_file[c.node as usize]), rep.line_of(c.node).unwrap_or(1));
                println!("  {n}  {}  {}", rep.d(&at), screens_text(c.screens));
                println!("    {}", rep.d(&Self::reason(rep, grp.of, c)));
            }
            if grp.candidates.len() > limit {
                println!("  {}", rep.d(&format!("+{} more (--all lists them)", grp.candidates.len() - limit)));
            }
            if !grp.variants.is_empty() {
                println!(
                    "\n{}",
                    rep.b(&format!("Platform versions of {name}: {} (the same component for another platform: check parity, not a duplicate)", grp.variants.len()))
                );
                for c in &grp.variants {
                    let f = rep.file(rep.built.graph.node_file[c.node as usize]);
                    let on = waterline_core::platform_of(f).unwrap_or("other platforms");
                    println!("  {name}  {}  {on}, {}", rep.d(&format!("{f}:{}", rep.line_of(c.node).unwrap_or(1))), screens_text(c.screens));
                }
            }
        }
        if self.groups.is_empty() {
            println!("\n{}", rep.b("Lookalikes: no changed component (a capitalised declaration in a .tsx, .jsx or .js file)"));
        }
    }

    pub fn json(&self, rep: &Report) -> Value {
        Value::Array(
            self.groups
                .iter()
                .map(|grp| {
                    json!({
                        "of": rep.decl_id(grp.of),
                        "candidates": grp.candidates.iter().map(|c| json!({
                            "id": rep.decl_id(c.node),
                            "name": rep.built.graph.node_name[c.node as usize],
                            "file": rep.file(rep.built.graph.node_file[c.node as usize]),
                            "line": rep.line_of(c.node),
                            "screens": c.screens,
                            "url_count": c.urls.len(),
                            "urls": c.urls.iter().take(10).collect::<Vec<_>>(),
                            "shares": c.shares,
                            "strength": if c.shares.is_empty() { "name" } else { "parts" },
                            "reason": Self::reason(rep, grp.of, c),
                        })).collect::<Vec<_>>(),
                        "platform_variants": grp.variants.iter().map(|c| {
                            let f = rep.file(rep.built.graph.node_file[c.node as usize]);
                            json!({
                                "id": rep.decl_id(c.node),
                                "file": f,
                                "line": rep.line_of(c.node),
                                "platform": waterline_core::platform_of(f),
                                "screens": c.screens,
                                "url_count": c.urls.len(),
                                "urls": c.urls.iter().take(10).collect::<Vec<_>>(),
                            })
                        }).collect::<Vec<_>>(),
                    })
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_twins_need_one_module_and_another_platform() {
        assert!(platform_twins("ui/Picker.tsx", "ui/Picker.ios.tsx"));
        assert!(platform_twins("ui/Picker.ios.tsx", "ui/Picker.tsx"));
        assert!(platform_twins("ui/Picker.ios.tsx", "ui/Picker.android.tsx"));
        assert!(!platform_twins("ui/Picker.tsx", "local/Picker.tsx"));
        assert!(!platform_twins("ui/Picker.tsx", "ui/Picker.tsx"));
        assert!(!platform_twins("ui/Picker.tsx", "ui/StepPicker.ios.tsx"));
    }
}
