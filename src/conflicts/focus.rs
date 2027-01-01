//! `--conflicts --focus NAME`: one planned set (`--set NAME=...`) against the other sets, before its first edit. Only
//! what involves the plan is shown and ordered; the rest is counted.

use std::collections::BTreeSet;

use super::{Conflict, Run};

/// Where the other sets land around the focused one. Only what sets an order: a weak use or a shared screen does not.
#[derive(Default)]
struct Around {
    before: BTreeSet<usize>,
    with: BTreeSet<usize>,
    after: BTreeSet<usize>,
}

impl Around {
    fn of(focus: usize, conflicts: &[Conflict]) -> Around {
        let mut out = Around::default();
        for c in conflicts {
            match *c {
                Conflict::Same { picks: true, .. } => {}
                Conflict::Same { a, b, .. } => {
                    out.with.insert(if a == focus { b } else { a });
                }
                Conflict::BuildsOn { set, on, note: None, .. } if set == focus => {
                    out.before.insert(on);
                }
                Conflict::BuildsOn { set, note: None, .. } => {
                    out.after.insert(set);
                }
                Conflict::Stacked { upper, lower } if upper == focus => {
                    out.before.insert(lower);
                }
                Conflict::Stacked { upper, .. } => {
                    out.after.insert(upper);
                }
                // The last two are never found around a plan: it has no text yet.
                Conflict::BuildsOn { .. } | Conflict::Screen { .. } | Conflict::Merge { .. } | Conflict::Sql(_) | Conflict::Relies(_) | Conflict::Shared { .. } => {}
            }
        }
        // Each builds on the other: neither lands first.
        let both: Vec<usize> = out.before.intersection(&out.after).copied().collect();
        out.with.extend(both);
        out.before.retain(|x| !out.with.contains(x));
        out.after.retain(|x| !out.with.contains(x));
        out
    }
}

impl Run {
    /// The order around the focused set. The other sets are not compared with each other, so it says nothing of them.
    pub(super) fn focus_order(&self, focus: usize) -> Option<String> {
        let around = Around::of(focus, &self.conflicts);
        let name = &self.sets[focus].name;
        let list = |xs: &BTreeSet<usize>| self.names(&xs.iter().copied().collect::<Vec<_>>());
        let mut parts = Vec::new();
        if !around.before.is_empty() {
            parts.push(format!("land {} before it", list(&around.before)));
        }
        if !around.with.is_empty() {
            parts.push(format!("coordinate with {} (same declaration, or each builds on the other)", list(&around.with)));
        }
        if !around.after.is_empty() {
            parts.push(format!("land {} after it", list(&around.after)));
        }
        (!parts.is_empty())
            .then(|| format!("Suggested order for {name}: {} (advisory: a chain proves use, not that landing first is safe)", parts.join("; ")))
    }

    /// Keeps in the order only the focused set and the sets it has an order with.
    pub(super) fn focus_layers(&mut self, focus: usize) {
        let around = Around::of(focus, &self.conflicts);
        let keep = |x: &usize| {
            *x == focus || around.before.contains(x) || around.with.contains(x) || around.after.contains(x)
        };
        for layers in [&mut self.order, &mut self.after] {
            for l in layers.iter_mut() {
                l.retain(keep);
            }
            layers.retain(|l| !l.is_empty());
        }
    }

    /// The focused set and every set in a finding with it.
    pub(super) fn focus_sets(&self, focus: usize) -> BTreeSet<usize> {
        let mut out = BTreeSet::from([focus]);
        for c in &self.conflicts {
            let (a, b) = match *c {
                Conflict::Same { a, b, .. }
                | Conflict::Shared { a, b, .. }
                | Conflict::Screen { a, b, .. } | Conflict::Merge { a, b, .. } => (a, b),
                // Never found around a plan.
                Conflict::Sql(_) | Conflict::Relies(_) => continue,
                Conflict::BuildsOn { set, on, .. } => (set, on),
                Conflict::Stacked { upper, lower } => (upper, lower),
            };
            out.extend([a, b]);
        }
        out
    }

    /// The head of the text report: the plan, the sets it meets, and counts for the rest.
    pub(super) fn focus_head(&self, focus: usize) {
        let near = self.focus_sets(focus);
        let others = self.sets.len() - 1;
        println!("base {}, {} compared with {others} other change sets", self.base, self.sets[focus].name);
        let w = near.iter().map(|&i| self.sets[i].name.len()).max().unwrap_or(0);
        for &i in &near {
            self.set_line(i, w);
        }
        let rest = self.sets.len() - near.len();
        if rest > 0 {
            println!("  ({rest} others with no finding)");
        }
        self.left_out();
        if !self.outside.is_empty() {
            println!("  ({} worktrees with changes only outside the graph left out)", self.outside.len());
        }
        if let Some(own) = &self.own {
            println!("  (this worktree, {own}, is where the plan starts: left out; --worktree {own} compares it)");
        }
        for (p, why) in &self.skipped {
            println!("  skipped {p}: {why}");
        }
        let uncertain = self.uncertain();
        for (i, why) in uncertain.iter().filter(|(i, _)| near.contains(i)) {
            println!("  uncertain {}: {why}", self.sets[*i].name);
        }
        // A set with no finding can still meet the plan through what its graph does not see.
        let hidden: BTreeSet<usize> = uncertain.iter().map(|(i, _)| *i).filter(|i| !near.contains(i)).collect();
        if !hidden.is_empty() {
            println!(
                "  uncertain: {} of the others have unresolved imports or files that failed to parse (--json names them)",
                hidden.len()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builds(set: usize, on: usize, note: Option<&'static str>) -> Conflict {
        Conflict::BuildsOn { set, on, id: String::new(), chain: Vec::new(), note, more: 0 }
    }

    #[test]
    fn sets_land_around_the_focused_one() {
        // 4 is the plan: it builds on 0, 1 builds on it, 2 and it build on each other, 3 only uses it weakly.
        let found =
            [builds(4, 0, None), builds(1, 4, None), builds(4, 2, None), builds(2, 4, None), builds(3, 4, Some("types only"))];
        let a = Around::of(4, &found);
        assert_eq!(a.before, BTreeSet::from([0]));
        assert_eq!(a.with, BTreeSet::from([2]));
        assert_eq!(a.after, BTreeSet::from([1]));
    }
}
