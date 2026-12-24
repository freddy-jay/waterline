//! A save in several steps: the steps in the order they run, and what stays saved when a later one fails. It counts the
//! saves the function makes itself (`read`), and the ones of functions it calls, at most two calls away.

mod after;
mod keys;
mod out;
mod pages;
mod read;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use waterline_core::{INIT, TYPE_ONLY};

use super::Item;
use super::paths::{Form, Lines};
use super::returns::Return;
use super::risk::{self, Source};
use super::saves::How;
use after::{Back, Fails};
use crate::diff::Touched;
use crate::report::Report;
use crate::system::sql;
pub use out::{run_twice, run_twice_json};
use read::{Act, Function, Write};

/// How many calls may stand between the function and the save.
const DEPTH: usize = 2;

/// A save, where it is made.
#[derive(Clone)]
pub struct Save {
    write: Write,
    file: u32,
    line: u32,
    /// False when the source does not say whether the call saves.
    sure: bool,
    /// Where the database function it calls returns without saving.
    returns: Arc<[Return]>,
    /// The columns by which a second run finds what the first one saved, when they come from outside: `id`.
    key: Option<String>,
}

pub struct Step {
    pub line: u32,
    /// The function that is called for it, when the declaration does not save itself.
    pub through: Option<String>,
    /// More than one when that function makes several, or for a transaction.
    pub saves: Vec<Save>,
    /// Steps (indexes) that stay when this one fails, and whether each one always ran by then.
    pub stays: Vec<(usize, bool)>,
    /// Once per item of a loop: the ones before a failure stay.
    pub looped: bool,
    /// The loop then goes on with the later items.
    pub goes_on: Option<after::GoesOn>,
    /// Steps that start at the same time.
    pub together: Vec<usize>,
    pub transaction: bool,
    /// It runs only after another step failed.
    pub after_failure: bool,
    /// Steps that run when this one fails, and save to a place where one of `stays` did.
    pub undone_by: Vec<usize>,
}

/// One function that saves in several steps.
pub struct Sequence {
    /// None for the declaration itself.
    pub name: Option<String>,
    pub line: u32,
    pub nested: bool,
    pub steps: Vec<Step>,
}

/// What a declaration saves.
#[derive(Default)]
pub struct Saves {
    pub sequences: Vec<Sequence>,
    /// One of its saves goes over the network, where the answer can be lost, and has no `key`.
    pub network: bool,
    /// The saves over the network that have one.
    pub keyed: Vec<Save>,
    /// Downloads that keep nothing until the last page.
    pub downloads: Vec<Download>,
}

pub struct Download {
    /// The function it is in. None for the declaration itself, or one without a name.
    pub function: Option<String>,
    /// Of the loop.
    pub line: u32,
    /// Where the pages are first used.
    pub kept: u32,
}

type File = Rc<Vec<Function>>;

/// What a call of a function saves.
#[derive(Default)]
struct Through {
    saves: Vec<Save>,
    /// What the caller sees when one of them fails.
    fails: Fails,
    /// The function returns a value.
    gives: bool,
}

/// How a save itself fails.
fn fails(w: &Write) -> Fails {
    let returns = w.gives_error.then_some(Back { line: None, handed: true, by: None });
    Fails { throws: returns.is_none(), returns, unknown: false }
}

struct Finder<'a, 'r> {
    src: &'a mut Source<'r>,
    rep: &'r Report<'r>,
    files: HashMap<u32, File>,
    /// The files that may have a save with a key, and what was read of such keys and the calls that bring them.
    upserts: HashSet<u32>,
    keys: HashMap<u32, Rc<keys::Keys>>,
}

impl Finder<'_, '_> {
    fn file(&mut self, file: u32) -> File {
        if let Some(f) = self.files.get(&file) {
            return f.clone();
        }
        let rep = self.rep;
        let g = &rep.built.graph;
        let uses = rep.engine.file_nodes[file as usize].iter().flat_map(|&n| rep.engine.deps(n));
        let known: HashSet<String> = uses.filter(|(_, f)| f & TYPE_ONLY == 0).map(|(to, _)| g.node_name[super::named(rep, to) as usize].clone()).filter(|n| n != INIT && risk::is_function(n)).collect();
        let path = rep.file(file);
        let text = std::fs::read_to_string(rep.cfg.root.join(path)).unwrap_or_default();
        if keys::may_have(&text) {
            self.upserts.insert(file);
        }
        let out = Rc::new(read::read(path, &text, &known));
        self.files.insert(file, out.clone());
        out
    }

    fn keys(&mut self, file: u32) -> Rc<keys::Keys> {
        let rep = self.rep;
        let path = rep.file(file);
        self.keys.entry(file).or_insert_with(|| Rc::new(keys::read(path, &std::fs::read_to_string(rep.cfg.root.join(path)).unwrap_or_default()))).clone()
    }

    /// The save as the plan shows it. None when it only reads.
    fn save(&mut self, w: &Write, file: u32, s: &read::Step) -> Option<Save> {
        let sure = match &w.how {
            How::Rpc(name) => match self.src.writes(&sql::norm(name)) {
                Some(writes) => writes.then_some(true)?,
                None if risk::reads(name) => return None,
                None => false,
            },
            How::Invoke(name) if risk::reads(name) => return None,
            How::Invoke(_) => false,
            _ => true,
        };
        let returns = match &w.how {
            How::Rpc(name) if sure => self.src.returns(&sql::norm(name)),
            _ => Arc::default(),
        };
        let key = if w.network && w.how == How::Database && self.upserts.contains(&file) { self.keys(file).saves.get(&s.at).cloned() } else { None };
        Some(Save { write: w.clone(), file, line: s.line, sure, returns, key })
    }

    /// The function `name` that code of `node` calls: one inside the declaration, or another declaration.
    fn callee(&mut self, node: u32, file: u32, ranges: &[Lines], name: &str) -> Option<(u32, u32, Vec<Lines>, usize)> {
        let rep = self.rep;
        let functions = self.file(file);
        let inside = functions.iter().position(|f| f.name.as_deref() == Some(name) && f.nested && within(f.lines, ranges));
        if let Some(i) = inside {
            return Some((node, file, ranges.to_vec(), i));
        }
        let g = &rep.built.graph;
        let to = rep.engine.deps(node).filter(|(_, f)| f & TYPE_ONLY == 0).map(|(to, _)| super::named(rep, to)).find(|&n| g.node_name[n as usize] == name)?;
        if rep.built.system.as_ref().is_some_and(|s| s.info.contains_key(&to)) {
            return None;
        }
        let file = g.node_file[to as usize];
        let ranges = super::ask(rep, to).ranges;
        let i = self.file(file).iter().position(|f| !f.nested && within(f.lines, &ranges))?;
        Some((to, file, ranges, i))
    }

    /// The same as `through`, for the call at `at`: a key that this call makes is new in a second run.
    fn called(&mut self, node: u32, file: u32, ranges: &[Lines], name: &str, at: u32, depth: usize) -> Through {
        let mut t = self.through(node, file, ranges, name, depth);
        if t.saves.iter().any(|s| s.key.is_some()) && !self.keys(file).given.contains(&at) {
            t.saves.iter_mut().for_each(|s| s.key = None);
        }
        t
    }

    /// What a call of `name` saves when all goes well.
    fn through(&mut self, node: u32, file: u32, ranges: &[Lines], name: &str, depth: usize) -> Through {
        if depth == 0 {
            return Through::default();
        }
        let Some((node, file, ranges, i)) = self.callee(node, file, ranges, name) else { return Through::default() };
        let functions = self.file(file);
        let flow = &functions[i].flow;
        let mut steps = functions[i].steps.clone();
        let found: Vec<Through> = steps
            .iter()
            .map(|s| match &s.act {
                // What a helper keeps on the device is mostly a cache or a log.
                Act::Save(w) if w.how == How::Device => Through::default(),
                Act::Save(w) => Through { saves: self.save(w, file, s).into_iter().collect(), fails: fails(w), gives: w.gives_error },
                Act::Call(n) if n != name => self.called(node, file, &ranges, n, s.at, depth - 1),
                Act::Call(_) => Through::default(),
            })
            .collect();
        read::settle(&mut steps, &found.iter().map(|t| !t.saves.is_empty()).collect::<Vec<_>>());
        let mut out = Through { gives: flow.gives, ..Default::default() };
        for (n, (_, t)) in steps.iter().zip(found).enumerate().filter(|(_, (s, t))| s.handles.is_none() && !t.saves.is_empty()) {
            out.fails.add(flow.seen(n, &t.fails, t.gives));
            out.saves.extend(t.saves);
        }
        if let Some(b) = out.fails.returns.as_mut().filter(|b| b.by.is_none() && !(b.handed && b.line.is_none())) {
            b.by = Some((name.to_string(), file));
        }
        out
    }

    /// Whether a function that code of `node` calls keeps something itself: on the device, or in the database.
    fn keeps(&mut self, node: u32, file: u32, ranges: &[Lines], name: &str, depth: usize) -> bool {
        if depth == 0 {
            return false;
        }
        let Some((node, file, ranges, i)) = self.callee(node, file, ranges, name) else { return false };
        let functions = self.file(file);
        functions[i].steps.iter().any(|s| match &s.act {
            Act::Save(w) => match w.how {
                How::Device | How::Database => true,
                How::Rpc(_) => self.save(w, file, s).is_some_and(|s| s.sure),
                // It may be how the page is asked for.
                How::Send | How::Invoke(_) => false,
            },
            Act::Call(n) => n != name && self.keeps(node, file, &ranges, n, depth - 1),
        })
    }

    fn sequence(&mut self, node: u32, file: u32, ranges: &[Lines], f: &Function) -> Sequence {
        // The steps that save, and where each one of the source went: a transaction is one step.
        let mut steps: Vec<Step> = Vec::new();
        let mut at: Vec<Option<usize>> = Vec::with_capacity(f.steps.len());
        let mut open: HashMap<u32, usize> = HashMap::new();
        let mut groups: HashMap<u32, Vec<usize>> = HashMap::new();
        let found: Vec<(Option<String>, Through)> = f
            .steps
            .iter()
            .map(|s| match &s.act {
                Act::Save(w) => (None, Through { saves: self.save(w, file, s).into_iter().collect(), ..Default::default() }),
                Act::Call(n) => (Some(n.clone()), self.called(node, file, ranges, n, s.at, DEPTH)),
            })
            .collect();
        let mut source = f.steps.clone();
        read::settle(&mut source, &found.iter().map(|(_, t)| !t.saves.is_empty()).collect::<Vec<_>>());
        for (n, (s, (through, Through { saves, fails, gives }))) in source.iter().zip(found).enumerate() {
            if saves.is_empty() {
                at.push(None);
                continue;
            }
            // What is sent somewhere else, or kept on the device, a transaction does not take back.
            let atomic = s.transaction.filter(|_| saves.iter().all(|s| matches!(s.write.how, How::Database | How::Rpc(_))));
            if let Some(&i) = atomic.and_then(|t| open.get(&t)) {
                steps[i].saves.extend(saves);
                at.push(Some(i));
                continue;
            }
            let i = steps.len();
            atomic.map(|t| open.insert(t, i));
            if let Some(t) = s.together {
                groups.entry(t).or_default().push(i);
            }
            let mut stays: Vec<(usize, bool)> = Vec::new();
            // Another try stands for the one that failed: one of the two is saved.
            let again = |d: usize| !source[d].caught && source[d].handles.as_ref().is_some_and(|h| h.iter().any(|f| s.done.contains_key(f)));
            for (d, sure) in s.done.iter().filter(|(d, _)| !again(**d)).filter_map(|(&d, &sure)| Some((at[d]?, sure))) {
                match stays.iter_mut().find(|(k, _)| *k == d) {
                    Some(known) => known.1 |= sure,
                    None => stays.push((d, sure)),
                }
            }
            let goes_on = match &through {
                Some(_) => f.flow.goes_on_after(n, &fails, gives),
                None => f.flow.goes_on(n),
            };
            steps.push(Step { line: s.line, through: through.filter(|_| atomic.is_none()), saves, stays, looped: s.looped, goes_on: goes_on.filter(|_| s.looped), together: Vec::new(), transaction: atomic.is_some(), after_failure: s.handles.is_some(), undone_by: Vec::new() });
            at.push(Some(i));
        }
        for g in groups.values().filter(|g| g.len() > 1) {
            for &i in g {
                steps[i].together = g.iter().copied().filter(|&o| o != i && !steps[i].stays.iter().any(|(s, _)| *s == o)).collect();
            }
        }
        // A step that runs after a failure may take back what stays.
        for (i, s) in source.iter().enumerate() {
            let (Some(undo), Some(handles)) = (at[i], &s.handles) else { continue };
            let places: BTreeSet<&str> = steps[undo].targets().collect();
            let undoes: BTreeSet<usize> = handles.iter().filter_map(|&h| at[h]).filter(|&h| h != undo && steps[h].stays.iter().any(|&(k, _)| steps[k].targets().any(|t| places.contains(t)))).collect();
            for h in undoes {
                if !steps[h].undone_by.contains(&undo) {
                    steps[h].undone_by.push(undo);
                }
            }
        }
        Sequence { name: f.name.clone(), line: f.lines.0, nested: f.nested, steps }
    }
}

impl Step {
    fn targets(&self) -> impl Iterator<Item = &str> {
        self.saves.iter().filter_map(|s| s.write.target.as_deref())
    }
}

impl Sequence {
    /// Whether it calls a database function that may save nothing and still answer. A call in another function of the
    /// same declaration (`file`, `ranges`) is listed there.
    fn may_save_nothing(&self, file: u32, ranges: &[Lines]) -> bool {
        let there = |s: &Save| s.file == file && within((s.line, s.line), ranges);
        self.steps.iter().any(|t| t.saves.iter().any(|s| !s.returns.is_empty() && (t.through.is_none() || !there(s))))
    }

    /// Whether it can stop with a part saved. Storage on the device alone hardly ever does.
    fn can_stop_halfway(&self) -> bool {
        self.steps.iter().flat_map(|s| &s.saves).any(|s| s.write.how != How::Device) && self.steps.iter().any(|s| s.looped || (!s.after_failure && (!s.stays.is_empty() || !s.together.is_empty())))
    }
}

fn within(l: Lines, ranges: &[Lines]) -> bool {
    ranges.iter().any(|&(a, b)| a <= l.0 && l.1 <= b)
}

/// What each item saves, in the order of `items`.
pub fn find<'r>(rep: &'r Report<'r>, src: &mut Source<'r>, items: &[Item], touched: Option<&Touched>) -> Vec<Saves> {
    let g = &rep.built.graph;
    let mut finder = Finder { src, rep, files: HashMap::new(), upserts: HashSet::new(), keys: HashMap::new() };
    items
        .iter()
        .map(|it| {
            if matches!(it.form, None | Some(Form::Value | Form::Data | Form::Sql)) {
                return Saves::default();
            }
            let file = g.node_file[it.node as usize];
            let changed = touched.and_then(|t| t.get(rep.file(file))).and_then(|l| l.as_deref());
            // With a diff, only the functions a changed line is in.
            let Some(lines) = finder.src.facts(file).map(|f| f.around(&it.ranges, changed)) else { return Saves::default() };
            let functions = finder.file(file);
            let mut out = Saves::default();
            for f in functions.iter().filter(|f| within(f.lines, &it.ranges)) {
                for d in f.downloads.iter().filter(|d| (d.lines.0..=d.lines.1).any(|l| lines.contains(&l))) {
                    if !d.calls.iter().any(|c| finder.keeps(it.node, file, &it.ranges, c, DEPTH)) {
                        out.downloads.push(Download { function: f.name.clone().filter(|_| f.nested), line: d.lines.0, kept: d.kept });
                    }
                }
            }
            for f in functions.iter().filter(|f| within(f.lines, &it.ranges) && f.steps.iter().any(|s| lines.contains(&s.line))) {
                let s = finder.sequence(it.node, file, &it.ranges, f);
                for save in s.steps.iter().flat_map(|s| &s.saves).filter(|s| s.write.network) {
                    if save.key.is_none() {
                        out.network = true;
                    } else if !out.keyed.iter().any(|k| (k.file, k.line) == (save.file, save.line)) {
                        out.keyed.push(save.clone());
                    }
                }
                if s.can_stop_halfway() || s.may_save_nothing(file, &it.ranges) {
                    out.sequences.push(s);
                }
            }
            out
        })
        .collect()
}
