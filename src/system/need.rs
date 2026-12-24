//! When an answer needs the database links. Reading every migration and SQL test costs more than the rest of the graph,
//! and most questions about the app cannot see any of it, so the links are made only when one of these says so.
//!
//! What the links can change is narrow. They run from code into the database, inside the database, and from code or the
//! database to an entry point; an entry point runs its own file (those edges are always in the graph). So a new way from
//! one code declaration to another always goes through an entry point, and ends in code an entry point reaches: the code
//! "behind" the entries. A question about anything else has the same answer with and without the links.

use rustc_hash::FxHashSet as HashSet;

use crate::report::Report;

/// The code the entry points reach, over every edge.
fn behind(rep: &Report) -> HashSet<u32> {
    let mut stack: Vec<u32> = rep.built.system.iter().flat_map(|s| &s.entries).map(|e| e.node).collect();
    let mut seen: HashSet<u32> = stack.iter().copied().collect();
    while let Some(n) = stack.pop() {
        stack.extend(rep.engine.deps(n).map(|(to, _)| to).filter(|&to| seen.insert(to)));
    }
    seen
}

/// A target only the links can name: `db:NAME`, `entry:NAME` or a file of SQL.
pub fn by_name(target: &str) -> bool {
    target.starts_with("db:") || target.starts_with("entry:") || target.contains(".sql")
}

/// What reaches `starts` (`Engine::impact`), and what opens the screens among them.
pub fn impact(rep: &Report, starts: &[u32]) -> bool {
    let behind = behind(rep);
    if starts.iter().any(|n| behind.contains(n)) {
        return true;
    }
    let g = &rep.built.graph;
    let opened = |si: u32| g.screens[si as usize].nodes.iter().any(|n| starts.contains(n));
    g.links.iter().any(|(n, to)| behind.contains(n) && to.iter().any(|&si| opened(si)))
}

/// What `starts` save, themselves or in the functions they call: the screens that read the table show it
/// (`actions::results`).
pub fn saves(rep: &Report, starts: &[u32]) -> bool {
    let g = &rep.built.graph;
    let mut seen: HashSet<u32> = starts.iter().copied().collect();
    let mut todo = starts.to_vec();
    for _ in 0..=crate::actions::results::DEPTH {
        if todo.iter().any(|&n| rep.built.may_save(n)) {
            return true;
        }
        let function = |n: &u32| rep.built.reexports.contains(n) || g.node_name[*n as usize].starts_with(|c: char| c.is_ascii_lowercase());
        todo = todo.iter().flat_map(|&n| rep.engine.deps(n)).filter(|d| d.1 & waterline_core::TYPE_ONLY == 0).map(|d| d.0).filter(|n| function(n) && seen.insert(*n)).collect();
    }
    false
}

/// The popups, the moves between screens and popups, and where each is drawn (`surfaces`).
pub fn surfaces(rep: &Report) -> bool {
    let behind = behind(rep);
    let found = crate::surfaces::find(rep);
    let edges = crate::surfaces::edges::resolve(rep, &found);
    edges.list.iter().map(|e| e.owner).chain(found.list.iter().flat_map(|s| s.nodes.iter().copied())).any(|n| behind.contains(&n))
}

/// What a screen is made of (`Report::screen_text`): its own declarations call the database or an entry point, or it
/// draws a component from behind the entries (how many screens draw it decides its group).
pub fn screen(rep: &Report, si: u32) -> bool {
    let g = &rep.built.graph;
    let parts = rep.parts(si);
    if parts.own.iter().any(|&n| rep.built.crosses(n)) {
        return true;
    }
    let behind = behind(rep);
    parts.uses.iter().any(|n| behind.contains(n) && g.node_name[*n as usize].starts_with(|c: char| c.is_ascii_uppercase()))
        || impact(rep, &g.screens[si as usize].nodes)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use waterline_core::Engine;

    use super::*;
    use crate::config::Config;
    use crate::graph::{Built, build, build_app};

    fn report<'a>(cfg: &'a Config, built: &'a Built, engine: &'a Engine<'a>) -> Report<'a> {
        Report { cfg, built, engine, top: &crate::top_level::NONE, ms: 0, commit: String::new(), color: false }
    }

    /// Wherever the rules say the links are not needed, the graph without them gives the same answer as the whole one.
    #[test]
    fn an_answer_without_the_links_is_the_same() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/system");
        let mut cfg = Config::load(&root, None).unwrap();
        cfg.with_tests();
        let adapter = crate::routes::adapter(&cfg).unwrap();
        let app = build_app(&cfg, adapter.as_ref()).unwrap();
        let all = build(&cfg, adapter.as_ref()).unwrap();
        assert!(app.is_unlinked() && !all.is_unlinked());
        assert!(app.graph.node_name.len() < all.graph.node_name.len());
        // The code keeps its numbers, so the two graphs can be compared node by node.
        assert_eq!(app.graph.node_name, all.graph.node_name[..app.graph.node_name.len()]);
        let (app_engine, all_engine) = (Engine::new(&app.graph), Engine::new(&all.graph));
        let (app, all) = (report(&cfg, &app, &app_engine), report(&cfg, &all, &all_engine));

        let (mut same, mut needed) = (0, Vec::new());
        for n in 0..app.built.graph.node_name.len() as u32 {
            if impact(&app, &[n]) {
                needed.push(app.decl_id(n));
                continue;
            }
            assert_eq!(format!("{:?}", app.engine.impact(&[n])), format!("{:?}", all.engine.impact(&[n])), "{}", app.decl_id(n));
            same += 1;
        }
        assert!(same > 20, "{same}");
        // Code an edge function runs reaches the screens that invoke it: only the links know that.
        assert!(needed.contains(&"supabase/functions/_shared/db.ts:connection".to_string()), "{needed:?}");

        let (app_counts, all_counts) = (app.engine.node_counts(), all.engine.node_counts());
        for si in 0..app.built.graph.screens.len() as u32 {
            if !screen(&app, si) {
                assert_eq!(app.screen_text(si, &app_counts, false), all.screen_text(si, &all_counts, false));
            }
        }
    }
}
