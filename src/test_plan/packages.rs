//! Packages that tests of a change mock (`vi.mock('@acme/db')`). A test that runs the change with its database client
//! mocked looks as if it covers the call, and does not.
//!
//! Only a package the change uses counts, itself or through the repo's own code near it: an app's tests mock its router
//! and its storage nearly everywhere, which says nothing about most changes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use serde_json::{Value, json};
use waterline_core::{INIT, TYPE_ONLY};

use super::Item;
use crate::graph::{PackageMock, PackageUse};
use crate::report::Report;
use crate::test_reach::Kind;

/// How many declarations of the repo may stand between the change and the package: `saveOrder` calls `db` of
/// `lib/client.ts`, which calls the package.
const DEPTH: u32 = 2;

/// What the tests of a React app run in: replaced nearly everywhere, and no dependency of one change.
pub fn is_framework(spec: &str) -> bool {
    let name = spec.split('/').next().unwrap_or(spec);
    matches!(name, "react" | "react-dom" | "react-native" | "react-native-web" | "expo-router" | "next" | "react-router" | "react-router-dom")
}

/// A package the change uses, that at least one test of it mocks.
pub struct Package {
    pub spec: String,
    /// The declarations that use the package itself: a changed one, or one it uses.
    pub used_by: BTreeSet<u32>,
    /// Among the tests looked at that run it: the test files that mock what is used, and those that do not.
    pub mocked: BTreeSet<u32>,
    pub unmocked: BTreeSet<u32>,
    /// Those of `mocked` where a setup file or the test config does it.
    pub setup: BTreeSet<u32>,
}

impl Package {
    /// For one that no test looked at leaves real.
    fn text(&self, rep: &Report, changed: &HashSet<u32>) -> String {
        let through: Vec<String> = self.used_by.iter().filter(|n| !changed.contains(n)).map(|&n| rep.decl_id(n)).collect();
        // Used by the change itself: what else uses it adds nothing.
        let through = if through.len() < self.used_by.len() { String::new() } else { format!("used through {}, ", super::out::some(&through, 2)) };
        let files: Vec<&str> = self.mocked.iter().map(|&f| rep.file(f)).collect();
        let tests = if files.len() == 1 { "the 1 test".to_string() } else { format!("all {} tests", files.len()) };
        let how = rep.b(&format!("mocked by {tests} looked at: {}", super::out::some(&files, 2)));
        format!("{}  {}{how}", self.spec, rep.d(&through))
    }

    pub fn json(&self, rep: &Report) -> Value {
        let files = |l: &BTreeSet<u32>| l.iter().map(|&f| json!(rep.file(f))).collect::<Vec<_>>();
        json!({
            "package": self.spec,
            "used_by": self.used_by.iter().map(|&n| rep.decl_id(n)).collect::<Vec<_>>(),
            "mocked": files(&self.mocked),
            "unmocked": files(&self.unmocked),
            "in_setup": files(&self.setup),
        })
    }
}

/// The mock in effect in a test file for what is used of a package.
pub fn mock_of<'r>(rep: &'r Report, test: u32, used: &PackageUse) -> Option<&'r PackageMock> {
    let list = rep.built.package_mocks.get(&test).into_iter().flatten();
    list.filter(|m| m.spec == used.spec).find(|m| m.names.as_ref().is_none_or(|l| l.contains(&used.imported)))
}

/// Whether the test file mocks what is used of a package. A factory that keeps the rest of the package real replaces only
/// the names it gives, and what `import * as db` uses is not known, so that is not called mocked.
fn mocks(rep: &Report, test: u32, used: &PackageUse) -> bool {
    mock_of(rep, test, used).is_some()
}

/// The packages `node` uses itself that the test file mocks.
pub fn mocked_in<'r>(rep: &'r Report, node: u32, test: u32) -> BTreeSet<&'r str> {
    let uses = rep.built.package_uses.get(&node).into_iter().flatten();
    uses.filter(|u| !is_framework(&u.spec) && mocks(rep, test, u)).map(|u| u.spec.as_str()).collect()
}

/// The declarations at most `depth` steps from `node` that use a package. `said`: only what these words of `node` name.
/// `blocked`: modules a test mocks, which it does not run.
pub fn near(rep: &Report, node: u32, said: Option<&HashSet<String>>, blocked: &HashSet<u32>, depth: u32) -> Vec<(u32, PackageUse)> {
    let g = &rep.built.graph;
    let says = |from: u32, name: &str| from != node || said.is_none_or(|w| w.contains(name));
    let (mut seen, mut queue, mut out) = (HashSet::from_iter([node]), VecDeque::from([(node, 0)]), Vec::new());
    while let Some((n, far)) = queue.pop_front() {
        let uses = rep.built.package_uses.get(&n).into_iter().flatten();
        out.extend(uses.filter(|u| says(n, &u.local)).map(|u| (n, u.clone())));
        for (to, flags) in rep.engine.deps(n) {
            let name = &g.node_name[to as usize];
            // The top-level code of a file runs on import, whatever the change does.
            if flags & TYPE_ONLY != 0 || name == INIT || blocked.contains(&to) || !says(n, name) {
                continue;
            }
            // A re-export is no step of its own.
            let next = far + u32::from(!rep.built.reexports.contains(&to));
            if next <= depth && seen.insert(to) {
                queue.push_back((to, next));
            }
        }
    }
    out
}

/// `said`: per item, for an action of a store, the words in its lines.
pub fn find(rep: &Report, items: &[Item], said: &[Option<HashSet<String>>]) -> Vec<Package> {
    let mut out: BTreeMap<String, Package> = BTreeMap::new();
    for (it, said) in items.iter().zip(said) {
        let tests: Vec<u32> = it.tests.iter().filter(|t| t.kind != Kind::Mocked).map(|t| t.file).collect();
        if !tests.iter().any(|t| rep.built.package_mocks.contains_key(t)) {
            continue;
        }
        // Tests that mock the same modules run the same code.
        let mut read: HashMap<Vec<u32>, Vec<(u32, PackageUse)>> = HashMap::default();
        for t in tests {
            let mut blocked: Vec<u32> = rep.built.replaced_in(t).into_iter().collect();
            blocked.sort_unstable();
            let uses = read.entry(blocked).or_insert_with_key(|b| near(rep, it.node, said.as_ref(), &b.iter().copied().collect(), DEPTH));
            for (n, u) in uses.iter().filter(|(_, u)| !is_framework(&u.spec)) {
                let p = out.entry(u.spec.clone()).or_insert_with(|| Package {
                    spec: u.spec.clone(),
                    used_by: BTreeSet::new(),
                    mocked: BTreeSet::new(),
                    unmocked: BTreeSet::new(),
                    setup: BTreeSet::new(),
                });
                p.used_by.insert(*n);
                match mock_of(rep, t, u) {
                    Some(m) => {
                        p.mocked.insert(t);
                        if m.setup {
                            p.setup.insert(t);
                        }
                    }
                    None => {
                        p.unmocked.insert(t);
                    }
                }
            }
        }
    }
    let mut out: Vec<Package> = out.into_values().filter(|p| !p.mocked.is_empty()).collect();
    // One use of it is mocked: the test does not run the package as the app does.
    out.iter_mut().for_each(|p| p.unmocked = p.unmocked.difference(&p.mocked).copied().collect());
    // First what no test leaves real.
    out.sort_by_key(|p| (!p.unmocked.is_empty(), std::cmp::Reverse(p.mocked.len())));
    out
}

pub fn text(rep: &Report, list: &[Package], items: &[Item], few: usize) {
    if list.is_empty() {
        return;
    }
    let changed: HashSet<u32> = items.iter().map(|i| i.node).collect();
    println!("  Mocked packages");
    let (every, part): (Vec<&Package>, Vec<&Package>) = list.iter().partition(|p| p.unmocked.is_empty());
    // Replaced for every test alike: one line says it for all such packages.
    let (setup, every): (Vec<&Package>, Vec<&Package>) = every.into_iter().partition(|p| p.setup.len() == p.mocked.len());
    for p in every.iter().take(few) {
        println!("    {}", p.text(rep, &changed));
    }
    if every.len() > few {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", every.len() - few)));
    }
    if !setup.is_empty() {
        let names: Vec<&str> = setup.iter().map(|p| p.spec.as_str()).collect();
        println!("    {}{}", rep.d("replaced in the test setup, so no test looked at runs them: "), super::out::some(&names, few));
    }
    if !part.is_empty() {
        let names: Vec<String> = part.iter().map(|p| format!("{} ({} of {})", p.spec, p.mocked.len(), p.mocked.len() + p.unmocked.len())).collect();
        println!("    {}{}", rep.d("mocked by some of the tests looked at: "), super::out::some(&names, few));
        println!("    {}", rep.d("The others may still not run it: a replacement that the test setup computes is not seen."));
    }
}
