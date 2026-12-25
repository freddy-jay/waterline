//! What one change set does in Rust code, for `--conflicts`: the declarations it changes, and what they use, each with the
//! chain there. Sets meet on ids (`file:Cart::total`), which hold no line number.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use anyhow::Result;

use super::body::Sure;
use super::changes;
use super::data;
use super::graph::{self, Graph};
use super::read::What;
use crate::config::Config;

/// The notes a use can carry: why it sets no order.
pub const INFERRED: &str = "inferred";
pub const TYPES: &str = "types only";
pub const STORED: &str = "through a saved file or table";
pub const CHOICE: &str = "only through a choice of command or route";

pub struct Reader<'a> {
    cfg: &'a Config,
    g: Graph,
}

#[derive(Default)]
pub struct Work {
    pub changed: BTreeSet<String>,
    /// Those that list commands, flags or routes, and pick one: a `main` with a `match`, an enum of clap, a router. Two
    /// changes to one can each add an entry of their own.
    pub picks: BTreeSet<String>,
    pub removed: BTreeSet<String>,
    /// Code moved word for word: where it was and where it is.
    pub same: BTreeSet<String>,
    pub files: BTreeSet<String>,
    pub lines: HashMap<String, u32>,
    /// What the changed code uses: id, the chain to it from a changed declaration, and a note when the use is weak.
    pub uses: Vec<(String, Vec<String>, Option<&'static str>)>,
    /// The ids it uses directly, and the other files with code that uses it directly.
    pub direct: BTreeSet<String>,
    pub dependents: BTreeSet<String>,
}

/// What a search over the uses follows, the surest first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    /// What the source names.
    Named,
    /// Also what a changed choice of command or route already used.
    Picked,
    Rest,
}

impl Reader<'_> {
    /// None when the repo has no Cargo package.
    pub fn new(cfg: &Config) -> Result<Option<Reader<'_>>> {
        Ok(graph::build(cfg)?.map(|g| Reader { cfg, g }))
    }

    /// Files, declarations, files that did not parse, and the build time in ms.
    pub fn size(&self) -> [usize; 4] {
        [self.g.ws.files.len(), self.g.names.node_file.len(), self.g.errors.len(), self.g.ms as usize]
    }

    /// The changes since a commit. None: no Rust code changed.
    pub fn since(&self, commit: &str) -> Result<Option<Work>> {
        let c = changes::since(&self.cfg.root, &self.g, commit)?;
        if c.is_empty() && c.moved.is_empty() {
            return Ok(None);
        }
        let mut w = self.work(&c.nodes, Some(&c.was));
        // A trait that asks for one more function, or no longer has one, is another trait to every type that has it.
        let names = &self.g.names;
        let mut traits: BTreeSet<u32> = c.added.iter().filter(|&&n| names.decl(n).in_trait.is_some() && !names.decl(n).default).filter_map(|&n| names.trait_with(n)).collect();
        for (file, path) in &c.removed {
            let Some((owner, _)) = path.rsplit_once("::") else { continue };
            traits.extend((0..names.node_file.len() as u32).filter(|&n| names.decl(n).what == Some(What::Trait) && names.decl(n).path == owner && names.file(n) == file));
        }
        for t in traits {
            w.changed.insert(names.id(t));
            w.lines.entry(names.id(t)).or_insert(names.decl(t).first);
        }
        for (from, to) in c.moved {
            w.removed.insert(from.clone());
            w.same.extend([from, to]);
        }
        w.removed.extend(c.removed.into_iter().map(|(f, p)| format!("{f}:{p}")));
        w.files = c.files;
        Ok(Some(w))
    }

    /// A planned change to these targets.
    pub fn plan(&self, targets: &[String]) -> Result<Work> {
        Ok(self.work(&self.g.targets(targets)?, None))
    }

    /// `was`: the code that the starts had before. None for a plan.
    fn work(&self, starts: &[u32], was: Option<&BTreeMap<u32, String>>) -> Work {
        let g = &self.g;
        let picks: HashSet<u32> = {
            let arms: HashSet<u32> = g.arms.iter().filter(|a| !a.under.is_empty()).map(|a| a.from).collect();
            starts.iter().copied().filter(|n| arms.contains(n) || !g.names.decl(*n).typed.is_empty()).collect()
        };
        // What such code used before is there for its other entries. What it uses anew may be for the one that is added.
        let is_old = |n: u32, to: u32| picks.contains(&n) && was.is_none_or(|w| w.get(&n).is_some_and(|code| code.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == g.names.decl(to).name)));
        let id = |n: u32| g.names.id(n);
        let own: HashSet<u32> = starts.iter().copied().collect();
        let mut from: BTreeMap<u32, Option<u32>> = starts.iter().map(|&s| (s, None)).collect();
        // What an `impl` writes must match its trait. The rest of what the trait does is no use of it.
        let mut asked: BTreeMap<u32, u32> = BTreeMap::new();
        for &s in starts.iter().filter(|&&s| g.names.decl(s).in_impl.is_some()) {
            if let Some(t) = g.names.trait_with(s) {
                asked.entry(t).or_insert(s);
                asked.extend(g.names.member_of(t, &g.names.decl(s).name).map(|m| (m, s)));
            }
        }
        let mut weak: HashMap<u32, &'static str> = HashMap::default();
        let mut order: Vec<u32> = Vec::new();
        let mut now: VecDeque<u32> = starts.iter().copied().collect();
        // Code that names a type is not known to touch what the type holds, or what the types in it hold.
        let is_type = |n: u32| matches!(g.names.decl(n).what, Some(What::Struct | What::Enum | What::Alias | What::Trait)) && !own.contains(&n);
        // Over what the source names first, then over the rest, so that each gets its surest chain.
        for level in [Level::Named, Level::Picked, Level::Rest] {
            while let Some(n) = now.pop_front() {
                order.push(n);
                let named = |u: &super::body::Use| u.sure == Sure::Confirmed && !is_type(n);
                for u in g.uses_of(n).iter().filter(|u| match level {
                    Level::Named => named(u) && !is_old(n, u.to),
                    Level::Picked => named(u),
                    Level::Rest => true,
                }) {
                    if let std::collections::btree_map::Entry::Vacant(e) = from.entry(u.to) {
                        e.insert(Some(n));
                        if level != Level::Named {
                            let note = weak.get(&n).copied().unwrap_or(match level {
                                Level::Picked => CHOICE,
                                _ if u.sure == Sure::Confirmed && is_type(n) => TYPES,
                                _ => INFERRED,
                            });
                            weak.insert(u.to, note);
                        }
                        now.push_back(u.to);
                    }
                }
            }
            now = std::mem::take(&mut order).into();
        }
        for (t, s) in &asked {
            if !own.contains(t) && (!from.contains_key(t) || weak.remove(t).is_some()) {
                from.insert(*t, Some(*s));
            }
        }
        // Changed code that reads what other code saves.
        for (reader, saver) in data::met(g) {
            if own.contains(&reader) && !own.contains(&saver) && !from.contains_key(&saver) {
                from.insert(saver, Some(reader));
                weak.insert(saver, STORED);
            }
        }
        let mut w = Work { changed: starts.iter().map(|&n| id(n)).collect(), picks: picks.iter().map(|&n| id(n)).collect(), ..Work::default() };
        let mut best: HashMap<String, (Vec<String>, Option<&'static str>)> = HashMap::default();
        for (&n, _) in from.iter().filter(|(n, _)| !own.contains(n)) {
            let mut chain = vec![id(n)];
            let mut at = n;
            while let Some(Some(p)) = from.get(&at) {
                chain.push(id(*p));
                at = *p;
            }
            chain.reverse();
            let note = weak.get(&n).copied();
            // Two that `cfg` picks from share an id.
            let better = best.get(&chain[chain.len() - 1]).is_none_or(|(c, o)| (note.is_some(), chain.len()) < (o.is_some(), c.len()));
            if better {
                best.insert(chain[chain.len() - 1].clone(), (chain, note));
            }
        }
        for &n in from.keys() {
            w.lines.entry(id(n)).or_insert(g.names.decl(n).first);
        }
        w.uses = best.into_iter().map(|(k, (c, n))| (k, c, n)).collect();
        let sure = |u: &&super::body::Use| u.sure == Sure::Confirmed;
        w.direct.extend(asked.keys().filter(|t| !own.contains(t)).map(|&t| id(t)));
        let files: HashSet<&str> = starts.iter().map(|&n| g.names.file(n)).collect();
        for &s in starts {
            w.direct.extend(g.uses_of(s).iter().filter(sure).filter(|u| !own.contains(&u.to)).map(|u| id(u.to)));
            w.dependents.extend(g.users(s).filter(sure).map(|u| g.names.file(u.from)).filter(|f| !files.contains(f)).map(String::from));
        }
        w
    }
}
