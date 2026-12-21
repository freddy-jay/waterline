//! `--lookalikes`: components that may be their own version of a changed component. A candidate's name ends in the
//! component's name (`StepButton` for `Button`, or `Card` in another file), and it neither uses the component nor is
//! used by it. Its screens say how much a move to the shared component would reach. A name is a hint, not proof: a
//! copy with another name is missed, and a candidate can be a different thing that shares a name.

use std::collections::{BTreeSet, HashSet};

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
    let mut seen = HashSet::new();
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
    let mut done = HashSet::new();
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
                    && !users.contains(&n)
                    && !used.contains(&n)
            })
            .collect();
        // One that uses another candidate (`VariantChip` around a local `Chip`) builds on that one: only the inner one
        // is listed.
        let set: HashSet<u32> = names.iter().copied().collect();
        let mut candidates: Vec<Candidate> = names
            .iter()
            .copied()
            .filter(|&n| reach(rep, &[n], None).iter().all(|m| *m == n || !set.contains(m)))
            .map(|n| {
                let impact = rep.engine.impact(&[n]);
                let urls: BTreeSet<String> = impact.draws.iter().map(|h| g.screens[h.screen as usize].url.clone()).collect();
                Candidate {
                    node: n,
                    screens: impact.draws.len(),
                    urls: urls.into_iter().collect(),
                    shares: parts(rep, n).intersection(&own).cloned().collect(),
                }
            })
            .collect();
        // Built from the same parts first (a name alone is often a wrapper of something else), then the most screens.
        let key = |c: &Candidate| (c.shares.is_empty(), std::cmp::Reverse(c.screens), rep.decl_id(c.node));
        candidates.sort_by_key(key);
        groups.push(Group { of: s, candidates });
    }
    Lookalikes { groups }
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
                let screens = match c.screens {
                    0 => "no screen".to_string(),
                    1 => "1 screen".to_string(),
                    k => format!("{k} screens"),
                };
                println!("  {n}  {}  {screens}", rep.d(&at));
                println!("    {}", rep.d(&Self::reason(rep, grp.of, c)));
            }
            if grp.candidates.len() > limit {
                println!("  {}", rep.d(&format!("+{} more (--all lists them)", grp.candidates.len() - limit)));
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
                    })
                })
                .collect(),
        )
    }
}
