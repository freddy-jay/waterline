//! `--set` on its own: how far each step of a plan reaches. Per set, the screens its targets draw on together, which
//! target is the wide one, and the screens that one target alone brings: what the step would lose without it.
//! `--conflicts` takes the same sets and compares them with each other.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use waterline_core::Tier;

use crate::report::Report;

/// A plan kept in a file, `{ "orders": ["ui/OrderList.tsx"], "shop": "ui/ProductRow.tsx:ProductRow" }`, as `--set` arguments.
pub fn load(path: &Path) -> Result<Vec<String>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let v: Value = serde_json::from_str(&text).with_context(|| format!("in {}", path.display()))?;
    let wrong = || format!("in {}: write {{ \"NAME\": [\"FILE[:SYMBOL]\", ...] }}", path.display());
    let mut out = Vec::new();
    for (name, targets) in v.as_object().with_context(wrong)? {
        let targets = match targets {
            Value::Array(a) => a.iter().collect(),
            one => vec![one],
        };
        // `--set` splits at the first `=`.
        if name.is_empty() || name.contains('=') || targets.is_empty() {
            bail!("{}: {name:?} needs a name without `=` and at least one target", path.display());
        }
        for t in targets {
            out.push(format!("{name}={}", t.as_str().with_context(wrong)?));
        }
    }
    Ok(out)
}

/// The planned sets, each with its targets. One target per `--set`, split at the first `=` only: paths may hold commas.
pub fn planned(sets: &[String]) -> Result<Vec<(String, Vec<String>)>> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for d in sets {
        let Some((name, target)) = d.split_once('=').filter(|(n, t)| !n.is_empty() && !t.is_empty()) else {
            bail!("--set {d}: write NAME=FILE[:SYMBOL], one target per --set");
        };
        match out.iter_mut().find(|(n, _)| n == name) {
            Some((_, ts)) => ts.push(target.to_string()),
            None => out.push((name.to_string(), vec![target.to_string()])),
        }
    }
    Ok(out)
}

/// What some declarations reach.
struct Reach {
    draws: BTreeSet<u32>,
    /// Screens that get it as data only.
    data: BTreeSet<u32>,
    /// Layouts that draw it around the screens they wrap.
    layouts: BTreeSet<u32>,
}

impl Reach {
    fn of(rep: &Report, starts: &[u32]) -> Reach {
        let i = rep.engine.impact(starts);
        Reach {
            draws: i.draws.iter().map(|h| h.screen).collect(),
            data: i.data.iter().map(|h| h.screen).collect(),
            layouts: i.layouts.iter().filter(|l| l.tier == Tier::Draws).map(|l| l.layout).collect(),
        }
    }
}

struct Target {
    /// As written.
    name: String,
    reach: Reach,
    /// The screens no other target of the set draws on.
    only: BTreeSet<u32>,
}

pub struct Set {
    name: String,
    /// The one that draws on the most screens first.
    targets: Vec<Target>,
    reach: Reach,
}

/// `starts` gives the declarations a target names.
pub fn find(rep: &Report, sets: &[(String, Vec<String>)], starts: impl Fn(&str) -> Result<Vec<u32>>) -> Result<Vec<Set>> {
    let mut out = Vec::new();
    for (name, names) in sets {
        let mut all = Vec::new();
        let mut targets: Vec<Target> = Vec::new();
        for t in names {
            if targets.iter().any(|x| x.name == *t) {
                continue;
            }
            let s = starts(t).with_context(|| format!("set {name}"))?;
            targets.push(Target { name: t.clone(), reach: Reach::of(rep, &s), only: BTreeSet::new() });
            all.extend(s);
        }
        let mut count: BTreeMap<u32, usize> = BTreeMap::new();
        for s in targets.iter().flat_map(|t| &t.reach.draws) {
            *count.entry(*s).or_default() += 1;
        }
        for t in &mut targets {
            t.only = t.reach.draws.iter().copied().filter(|s| count[s] == 1).collect();
        }
        targets.sort_by_key(|t| std::cmp::Reverse((t.reach.draws.len(), t.only.len())));
        out.push(Set { name: name.clone(), targets, reach: Reach::of(rep, &all) });
    }
    Ok(out)
}

fn urls<'r>(rep: &'r Report, screens: &BTreeSet<u32>) -> Vec<&'r str> {
    let set: BTreeSet<&str> = screens.iter().map(|&s| rep.built.graph.screens[s as usize].url.as_str()).collect();
    set.into_iter().collect()
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// How many names a line of text shows without `--all`.
const SHOWN: usize = 3;

fn list(items: &[&str], all: bool) -> String {
    let n = if all { items.len() } else { items.len().min(SHOWN) };
    let more = if items.len() > n { format!(" +{}", items.len() - n) } else { String::new() };
    format!("{}{more}", items[..n].join(", "))
}

pub fn text(rep: &Report, sets: &[Set], all: bool) {
    let g = &rep.built.graph;
    let w = sets.iter().map(|s| s.name.chars().count()).max().unwrap_or(0);
    for s in sets {
        let data = if s.reach.data.is_empty() { String::new() } else { format!(", {} more only as data", s.reach.data.len()) };
        println!(
            "{}  {}, draws on {}{data}",
            rep.b(&format!("{:w$}", s.name)),
            plural(s.targets.len(), "target"),
            plural(s.reach.draws.len(), "screen")
        );
        for &l in &s.reach.layouts {
            let lay = &g.layouts[l as usize];
            let by: Vec<&str> = s.targets.iter().filter(|t| t.reach.layouts.contains(&l)).map(|t| t.name.as_str()).collect();
            println!("  layout {} wraps {}  {}", rep.short(rep.file(lay.file)), plural(lay.wraps.len(), "screen"), rep.d(&format!("from {}", list(&by, all))));
        }
        if s.targets.len() > 1 && !s.reach.draws.is_empty() {
            let wide: Vec<String> = s.targets.iter().map(|t| format!("{} {}", t.name, t.reach.draws.len())).collect();
            let shown = if all { wide.len() } else { wide.len().min(SHOWN) };
            let more = if wide.len() > shown { format!(" +{}", wide.len() - shown) } else { String::new() };
            println!("  widest: {}{more}", wide[..shown].join(" · "));
            let mut alone: Vec<&Target> = s.targets.iter().filter(|t| !t.only.is_empty()).collect();
            alone.sort_by_key(|t| std::cmp::Reverse(t.only.len()));
            for t in alone.iter().take(if all { alone.len() } else { SHOWN }) {
                println!("  only {} brings {}: {}", t.name, t.only.len(), rep.d(&list(&urls(rep, &t.only), all)));
            }
        }
        if !s.reach.draws.is_empty() && (all || s.targets.len() == 1) {
            println!("  screens: {}", rep.d(&list(&urls(rep, &s.reach.draws), all)));
        }
    }
}

pub fn json(rep: &Report, sets: &[Set]) -> Value {
    let g = &rep.built.graph;
    let reach = |r: &Reach| {
        json!({
            "screens": r.draws.len(),
            "urls": urls(rep, &r.draws),
            "data_urls": urls(rep, &r.data),
            "layouts": r.layouts.iter().map(|&l| {
                let lay = &g.layouts[l as usize];
                json!({ "file": rep.file(lay.file), "wraps": lay.wraps.len() })
            }).collect::<Vec<_>>(),
        })
    };
    let sets: Vec<Value> = sets
        .iter()
        .map(|s| {
            let mut v = json!({ "name": s.name });
            let more = |v: &mut Value, r: &Reach| v.as_object_mut().unwrap().extend(reach(r).as_object().unwrap().clone());
            more(&mut v, &s.reach);
            v["targets"] = s
                .targets
                .iter()
                .map(|t| {
                    let mut x = json!({ "target": t.name });
                    more(&mut x, &t.reach);
                    x["only"] = json!(urls(rep, &t.only));
                    x
                })
                .collect();
            v
        })
        .collect();
    json!({ "schema": crate::report::SCHEMA, "waterline": crate::report::VERSION, "sets": sets })
}
