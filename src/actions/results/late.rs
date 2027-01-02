//! Answers that come too late: a function asks for something with a value of a store, waits, and puts the answer into the
//! same store, while other code may have changed or cleared that value. For `--test-plan`.
//!
//! What a function does is read by `actions::late`. Here it is kept only when some other code changes the value, and
//! when the action that saves the answer does not look at the value itself.

use std::collections::{BTreeMap, BTreeSet};

use rayon::prelude::*;
use rustc_hash::FxHashMap as HashMap;
use serde_json::{Value, json};

use super::Results;
use crate::actions::late::{self, Ask, Save};
use crate::actions::read::{self, Keys, with_file};
use crate::actions::state::StateKeys;
use crate::report::Report;

/// Code that changes the value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Changer {
    /// It sets it to nothing, or to what it was at the start: that comes first.
    keeps: bool,
    node: u32,
    action: Option<String>,
    line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Late {
    store: u32,
    /// The values that are asked with.
    asks: BTreeSet<String>,
    read: u32,
    wait: u32,
    save: u32,
    writes: StateKeys,
    by: Vec<Changer>,
    /// The lines of the function.
    pub around: (u32, u32),
}

/// An action of a store.
#[derive(Clone)]
struct Act {
    /// The store or the part of it that holds it.
    node: u32,
    path: Keys,
    line: u32,
    about: late::About,
}

/// A declaration, or one action of a store.
pub type Of = (u32, Option<String>);

/// A name for the one thing of many that the app is at: an answer about another one doesn't belong there.
fn is_choice(key: &str) -> bool {
    let n = key.to_ascii_lowercase();
    key.ends_with("Id") || n == "id" || ["current", "active", "selected"].iter().any(|w| n.starts_with(w)) || ["user", "session", "account", "token"].iter().any(|w| n.ends_with(w))
}

/// Something typed in or waiting to be sent: it is cleared because it went out.
fn is_draft(key: &str) -> bool {
    let n = key.to_ascii_lowercase();
    ["draft", "pending", "input", "form", "queue"].iter().any(|w| n.contains(w))
}

/// What only says how it went.
fn is_notice(key: &str) -> bool {
    let n = key.to_ascii_lowercase();
    ["error", "toast", "loading", "warning"].iter().any(|w| n.contains(w)) || n.ends_with("log")
}

/// How something is asked for, not what: an answer is as good after it changed.
fn is_setting(key: &str) -> bool {
    let n = key.to_ascii_lowercase();
    ["setting", "config", "option", "preference", "theme", "locale", "language"].iter().any(|w| n.contains(w))
}

impl Results<'_> {
    /// For each of `of`, the answers in it that may come too late. The stores that they use are best read before
    /// (`read_stores_of`).
    pub fn late(&mut self, of: &[Of]) -> Vec<Vec<Late>> {
        let mut asked: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for (n, _) in of {
            let file = self.rep.built.graph.node_file[*n as usize];
            // Of the other declarations in the file, only what the change uses.
            let used = self.fd.uses(*n).into_iter().filter(|u| self.fd.stores.contains(u)).chain(self.fd.stores_of(*n));
            asked.entry(file).or_default().extend(used);
        }
        asked.retain(|_, s| !s.is_empty());
        let fd = &self.fd;
        let raw: Vec<(u32, Vec<(u32, late::Late)>)> = asked
            .into_par_iter()
            .filter_map(|(file, stores)| {
                let path = self.rep.file(file);
                let text = fd.text(path)?;
                let here = |s: u32| std::iter::once(s).chain(fd.parts(s)).any(|p| fd.file(p) == path);
                if !(text.contains("await ") || text.contains(".then(")) || !(text.contains("getState") || stores.iter().any(|&s| here(s))) {
                    return None;
                }
                let found = with_file(path, &text, |f| {
                    let one = |s: u32| {
                        let holders: Vec<u32> = std::iter::once(s).chain(fd.parts(s)).collect();
                        let actions: Vec<Keys> = holders.iter().filter_map(|&p| fd.def(p)).flat_map(|d| d.actions().map(|m| m.path.clone()).collect::<Vec<_>>()).collect();
                        let (names, _) = fd.names(s);
                        let import = |spec: &str, imported: &str| !read::imported_as(&names, imported, || fd.resolver.resolve(path, spec)).is_empty();
                        let parts: Vec<String> = holders.iter().filter(|&&p| fd.file(p) == path).map(|&p| fd.name(p).to_string()).collect();
                        let own = (fd.file(s) == path).then(|| fd.name(s));
                        late::read(f, &Ask { own, import: &import, parts: &parts, actions: &actions }).into_iter().map(move |l| (s, l)).collect::<Vec<_>>()
                    };
                    stores.iter().flat_map(|&s| one(s)).collect::<Vec<_>>()
                })?;
                Some((file, found))
            })
            .collect();
        let mut acts = HashMap::default();
        of.iter()
            .map(|(n, action)| {
                let file = self.rep.built.graph.node_file[*n as usize];
                let found = raw.iter().filter(|r| r.0 == file).flat_map(|r| &r.1).filter(|l| l.1.decl == self.fd.name(*n));
                let def = if self.fd.stores_of(*n).is_empty() { None } else { self.fd.def(*n) };
                let own = |l: &late::Late| def.as_ref().and_then(|d| d.at(l.pos)).map(|m| m.path.join("."));
                let mine: Vec<(u32, late::Late, Option<String>)> = found.map(|(s, l)| (*s, l.clone(), own(l))).filter(|l| action.is_none() || *action == l.2).collect();
                self.told(*n, mine, &mut acts)
            })
            .collect()
    }

    fn told(&mut self, n: u32, found: Vec<(u32, late::Late, Option<String>)>, acts: &mut HashMap<(u32, String), Vec<Act>>) -> Vec<Late> {
        let mut out: Vec<Late> = Vec::new();
        // A part that several stores are made of: once, for the store that components use.
        let store_of = |l: &late::Late| found.iter().filter(|o| (o.1.pos, o.1.wait, o.1.save) == (l.pos, l.wait, l.save)).map(|o| o.0).min_by_key(|&s| (!self.fd.name(s).starts_with("use"), s));
        let found: Vec<_> = found.iter().filter(|(s, l, _)| store_of(l) == Some(*s)).cloned().collect();
        for (store, l, own) in found {
            let (writes, by) = match &l.by {
                Save::Own(keys) => (keys.clone(), None),
                Save::Action(path) => (self.fd.action_keys(store, path), Some(path)),
            };
            // `setRows(id, rows)` keeps the answer with what it was asked for. A value that is saved again itself is back.
            if writes.is_empty() || l.names && !writes.named.contains(&l.key) || is_draft(&l.key) || is_setting(&l.key) || is_notice(&l.key) || !writes.any && writes.named.iter().all(|k| is_notice(k)) {
                continue;
            }
            let acts = acts.entry((store, l.key.clone())).or_insert_with(|| self.about(store, &l.key)).clone();
            // The action that saves the answer looks at the value first.
            if by.is_some_and(|p| acts.iter().any(|a| a.path == *p && a.about.reads)) {
                continue;
            }
            let changers = self.changers(store, &l.key, n, own.as_deref(), by, &acts);
            // A setting that changes is no reason to throw the answer away.
            if changers.iter().all(|c| c.keeps) && (changers.is_empty() || !is_choice(&l.key)) {
                continue;
            }
            match out.iter_mut().find(|o| o.store == store && o.around == l.around && (o.wait == l.wait || o.asks.contains(&l.key))) {
                Some(o) => {
                    if o.wait == l.wait {
                        o.asks.insert(l.key);
                    }
                    o.writes.add(&writes);
                    o.by.extend(changers);
                    o.by.sort();
                    o.by.dedup();
                }
                None => out.push(Late { store, asks: [l.key].into(), read: l.read, wait: l.wait, save: l.save, writes, by: changers, around: l.around }),
            }
        }
        out
    }

    /// What each action of a store does with `key`, and where it is written.
    fn about(&self, store: u32, key: &str) -> Vec<Act> {
        let fd = &self.fd;
        let of = |p: u32| {
            let def = fd.def(p)?;
            let actions: Vec<_> = def.actions().collect();
            let file = fd.file(p);
            let said = with_file(file, &fd.text(file)?, |f| late::about(f, fd.name(p), &actions, key))?;
            Some(actions.iter().zip(said).map(|(m, about)| Act { node: p, path: m.path.clone(), line: m.line, about }).collect::<Vec<_>>())
        };
        let parts: Vec<u32> = std::iter::once(store).chain(fd.parts(store)).collect();
        parts.into_par_iter().filter_map(of).collect::<Vec<_>>().concat()
    }

    /// The other code that changes `key`: not the function itself (`n`, or its action `own`), nor the action it saves with.
    fn changers(&mut self, store: u32, key: &str, n: u32, own: Option<&str>, by: Option<&Keys>, acts: &[Act]) -> Vec<Changer> {
        let uses = self.uses(store);
        let mut out = Vec::new();
        for a in acts {
            let keys = self.fd.action_keys(store, &a.path);
            let name = a.path.join(".");
            if own != Some(name.as_str()) && by != Some(&a.path) && (keys.named.contains(key) || keys.any && a.about.clears) {
                out.push(Changer { keeps: !a.about.clears, node: a.node, action: Some(name), line: Some(a.line) });
            }
        }
        for &node in uses.writes.iter().filter(|w| *w.0 != n && w.1.named.contains(key)).map(|w| w.0) {
            let through = uses.runs.get(&node).into_iter().flatten().any(|a| self.fd.action_keys(store, &a.split('.').map(String::from).collect()).named.contains(key));
            if !through {
                let file = self.fd.file(node);
                let clears = self.fd.text(file).and_then(|t| with_file(file, &t, |f| late::clears_in(f, self.fd.name(node), key))).unwrap_or(false);
                out.push(Changer { keeps: !clears, node, action: None, line: self.rep.line_of(node) });
            }
        }
        out.sort();
        out
    }
}

fn list(keys: &BTreeSet<String>) -> String {
    crate::test_plan::some(&keys.iter().collect::<Vec<_>>(), 4)
}

impl Changer {
    fn id(&self, rep: &Report) -> String {
        format!("{}{}", rep.decl_id(self.node), self.action.as_ref().map_or(String::new(), |a| format!(".{a}")))
    }

    /// `close (src/store/cart.ts:7)`
    fn text(&self, rep: &Report) -> String {
        let g = &rep.built.graph;
        let name = self.action.as_ref().unwrap_or(&g.node_name[self.node as usize]);
        format!("{name} ({}{})", rep.file(g.node_file[self.node as usize]), self.line.map_or(String::new(), |l| format!(":{l}")))
    }
}

pub fn text(rep: &Report, lates: &[Late], all: bool) {
    if lates.is_empty() {
        return;
    }
    let few = if all { usize::MAX } else { 4 };
    println!("  {}", rep.b("Waits between reading and writing"));
    for l in lates.iter().take(few) {
        let (asks, store) = (list(&l.asks), &rep.built.graph.node_name[l.store as usize]);
        let writes = if l.writes.named.is_empty() { store.clone() } else { format!("{} of {store}", list(&l.writes.named)) };
        let (is, it) = if l.asks.len() > 1 { ("are", "them") } else { ("is", "it") };
        println!("    {}  reads {asks} of {store}, :{} waits, :{} writes {writes}; {asks} {is} not read again after the wait", rep.d(&format!(":{}", l.read)), l.wait, l.save);
        let by = &l.by[0];
        println!("      {}", rep.d(&format!("test: let {} {} {it} while the answer is out", by.text(rep), if by.keeps { "change" } else { "clear" })));
    }
    if lates.len() > few {
        println!("    {}", rep.d(&format!("+{} more (--all lists them)", lates.len() - few)));
    }
}

pub fn json(rep: &Report, lates: &[Late]) -> Value {
    let one = |l: &Late| {
        json!({
            "store": rep.decl_id(l.store),
            "asks_with": l.asks,
            "writes": l.writes.named,
            "read": l.read,
            "wait": l.wait,
            "write": l.save,
            "changed_by": l.by.iter().map(|c| json!({ "id": c.id(rep), "line": c.line, "clears": !c.keeps })).collect::<Vec<_>>(),
        })
    };
    lates.iter().map(one).collect()
}
