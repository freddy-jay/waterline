//! Types that are gone when the code runs. A type alias or an interface has no runtime value, so an import that takes
//! a whole module (`import * as ui`, `await import('./ui')`) uses the module's values and never its types.

use rustc_hash::FxHashSet as HashSet;

use waterline_core::TYPE_ONLY;

use crate::graph::Deps;

/// Adds to `types` the re-exports that pass on nothing but types, and marks every edge into `types` type-only.
/// `inits`: the top-level code nodes. A re-export points at that of its own file, which is not what it passes on.
pub fn mark(deps: &mut Deps, reexports: &HashSet<u32>, inits: &HashSet<u32>, node_file: &[u32], types: &mut HashSet<u32>) {
    let mut left: Vec<u32> = reexports.iter().copied().filter(|n| !types.contains(n)).collect();
    // A barrel of barrels takes one round per level.
    loop {
        let before = left.len();
        left.retain(|&n| {
            let mut passes = deps
                .get(n as usize)
                .into_iter()
                .flatten()
                .filter(|&(to, _)| !(inits.contains(to) && node_file[*to as usize] == node_file[n as usize]))
                .peekable();
            let erased = passes.peek().is_some() && passes.all(|(to, flags)| flags & TYPE_ONLY != 0 || types.contains(to));
            if erased {
                types.insert(n);
            }
            !erased
        });
        if left.len() == before {
            break;
        }
    }
    for (to, flags) in deps.iter_mut().flatten() {
        if types.contains(to) {
            *flags |= TYPE_ONLY;
        }
    }
}
