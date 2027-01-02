//! `--test-plan`: what a test author needs to know about a change, by the level of the test pyramid that can see it.
//!
//! - **Unit**: the ways through each changed declaration (`paths`), and the test cases that already use it (`cases`).
//!   For a save in several steps, what stays when it stops halfway (`steps`). For an item that keeps its id and is about
//!   something else now, the merges that match by that id (`merges`). For data it returns, what saves it (`saved_by`).
//!   For an answer that it puts into a store, whether what it asked for may have changed (`actions::results::late`).
//! - **Integration**: the shared state, contexts, endpoints and database objects it uses itself, and the code its tests
//!   mock; and for each, which of the nearest tests leave it unmocked.
//! - **End to end**: the screens it reaches, and the specs that open one.
//! - **Before you rely on the tests**: the risk (`risk`), the packages they mock (`packages`), and what only a phone can show
//!   (`device`).
//!
//! It reports evidence only. Which cases matter and what their outcome should be comes from the requirement: a plan that
//! took it from the code would repeat the code's mistakes. A test that reaches a declaration is not known to take any one
//! of its paths: the graph says what a test loads, not which arguments it passes. A coverage report does (`coverage`).

mod by_position;
mod callbacks;
mod cases;
mod coverage;
mod database;
mod device;
mod given;
mod merges;
mod old_copies;
mod out;
mod overwrites;
mod packages;
mod paths;
mod realtime;
mod returns;
mod risk;
mod same_answer;
mod saved_by;
mod saves;
mod steps;
mod why;

use crate::data_view::later::Later;
use crate::data_view::removed::Removals;
use crate::data_view::same;
pub(crate) use merges::is_id;
pub(crate) use out::some;
pub use risk::{has_line, is_function, reads, saves_itself, send_themselves};
pub(crate) use saves::{How, chain, how, is_sql_template, may_save, saving};
pub(crate) use steps::{call_names, call_verb};

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::Arc;

use rayon::prelude::*;
use waterline_core::{INIT, TYPE_ONLY, Tier, Timing};

use crate::actions::Actions;
use crate::actions::results::kept::Found;
use crate::actions::results::late::Late;
use crate::diff::Touched;
use crate::report::Report;
use crate::resolve::Resolver;
use crate::scenarios::Need;
use crate::system::sql;
use crate::test_reach::{self, Kind};
use cases::Case;
use paths::{Form, Lines, PathPoint, Want};

/// Tests looked at per declaration that reach it only through other code: the nearest. Central code is reached by
/// hundreds, and a far one says nothing about it.
const NEAREST: usize = 10;
/// Test files read for their cases, per declaration.
const READ: usize = 20;

/// The lowest level at which a test can take the paths of a declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Call it.
    Unit,
    /// Draw it, or a component that calls it.
    Component,
    /// Run it in a database.
    Database,
}

pub struct Test {
    pub file: u32,
    pub kind: Kind,
    /// For `Integration`: the first declaration outside the test file on its way.
    pub via: Option<u32>,
    pub mock: Option<u32>,
    pub needs: Vec<Need>,
    /// The cases that use the declaration, or a `via` that uses it itself. For an action, only those that name it. None
    /// when they were not read: `via` is further away, or there are many tests.
    pub cases: Option<Vec<Case>>,
}

/// What a declaration meets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seam {
    /// A `hubs` file: a store.
    State,
    Context,
    /// A database object, by its kind.
    Database(sql::Kind),
    /// An endpoint it sends a request to.
    Endpoint,
    /// Other code that a test of the declaration mocks.
    Code,
}

pub struct Meet {
    pub node: u32,
    pub seam: Seam,
    /// Tests (indexes into `Item::tests`) with a way from the declaration to it past every module they mock.
    pub unmocked: Vec<usize>,
    pub mocked: Vec<usize>,
    /// Tests that run it, but mock a package it uses itself, such as a database client.
    pub without: Vec<(usize, BTreeSet<String>)>,
    /// For a database object or an endpoint: the test files that use it themselves. Whether a code test reaches the
    /// real one cannot be told, so the two lists above are empty.
    pub own_tests: Vec<u32>,
}

/// One changed declaration, or one action of a store.
pub struct Item {
    pub node: u32,
    /// For an action: its name in the store.
    pub action: Option<String>,
    pub line: Option<u32>,
    ranges: Vec<Lines>,
    /// For a database object: its changed columns, policies, triggers, grants and later changes.
    pub parts: Vec<u32>,
    /// The object itself did not change, only these.
    pub parts_only: bool,
    /// None when the source could not be read.
    pub form: Option<Form>,
    pub paths: Vec<PathPoint>,
    /// Lists it reads with the index of another list.
    pub by_position: Vec<by_position::ByPosition>,
    /// Helpers it hands a callback to, with the conditions they run it under.
    pub helpers: Vec<callbacks::Helper>,
    /// By kind, nearest first: every direct one, the nearest that reach it through other code, and those that mock it.
    pub tests: Vec<Test>,
    /// Other test files with some way to it.
    pub further: usize,
    pub meets: Vec<Meet>,
    /// Test files that use something else of the same file: where a first test of it would fit.
    pub beside: Vec<u32>,
    pub saves: steps::Saves,
    /// Merges by id that mix what it makes two things.
    pub mixed: Vec<merges::Mixed>,
    /// What saves the data it returns.
    pub saved_by: Found,
    /// What it writes over without having seen it, or what saves its data does.
    pub overwrites: Vec<overwrites::Overwrite>,
    /// Answers that it saves after a wait, though what they were asked for may have changed.
    pub late: Vec<Late>,
    /// For a database function: where it returns without saving.
    pub returns: Arc<[returns::Return]>,
}

impl Item {
    pub fn level(&self) -> Option<Level> {
        match self.form? {
            Form::Component | Form::Hook => Some(Level::Component),
            Form::Code => Some(Level::Unit),
            Form::Sql => Some(Level::Database),
            Form::Value | Form::Data => None,
        }
    }
}

pub struct Plan {
    pub items: Vec<Item>,
    /// Changed declarations that are types alone.
    pub types: Vec<u32>,
    /// Screens that run the change, nearest first, and whether only an event or effect does.
    pub screens: Vec<(u32, bool)>,
    /// Shared layouts that draw it.
    pub layouts: usize,
    pub guards: crate::guards::Guards,
    pub playwright: crate::playwright::Suggestions,
    /// Maestro flows, manual checks, and the screens that nothing opens.
    pub end_to_end: crate::end_to_end::EndToEnd,
    /// Packages the change uses that its tests mock.
    pub packages: Vec<packages::Package>,
    pub risk: risk::Risk,
    /// Functions that say "no" after a failure too, and the callers that act on it.
    pub same_answer: Vec<same_answer::Same>,
    /// Functions that say "no" in one more way, and the callers that take it for another one.
    pub new_answer: Vec<same_answer::Gained>,
    /// What else touches the data the change saves.
    pub same_data: Vec<same::Same>,
    /// Queues on the device that send the same data later.
    pub sent_later: Vec<Later>,
    pub removed: Option<Removals>,
    /// Private fields that the change lets out.
    pub private: crate::private::Skips,
    /// What only a phone or tablet can show.
    pub device: Vec<device::Check>,
    /// Stores kept on the device whose saved shape the change may touch.
    pub old_copies: Vec<(u32, crate::persisted::Kept)>,
    /// New columns that can outgrow a realtime message.
    pub realtime: Vec<realtime::Grows>,
    pub covered: Option<Covered>,
}

/// Which files of the plan the coverage reports know.
pub struct Covered {
    pub files: Vec<String>,
    pub missing: Vec<String>,
    /// Changed after the report was written, so not used.
    pub stale: Vec<String>,
}

impl Plan {
    /// Mark the paths that the tests took, from coverage reports.
    pub fn cover(&mut self, rep: &Report, reports: &[std::path::PathBuf]) -> anyhow::Result<()> {
        let g = &rep.built.graph;
        let file = |it: &Item| rep.file(g.node_file[it.node as usize]);
        // A report of JavaScript knows no SQL and no JSON.
        let code = |it: &&Item| !matches!(it.form, Some(Form::Sql | Form::Data));
        let wanted: BTreeSet<&str> = self.items.iter().filter(code).map(file).collect();
        let wanted: Vec<&str> = wanted.into_iter().collect();
        let c = coverage::read(&rep.cfg.root, reports, &wanted)?;
        for it in &mut self.items {
            let f = file(it);
            it.paths.iter_mut().for_each(|p| p.taken = c.of(f, p));
        }
        let (files, rest): (Vec<&str>, Vec<&str>) = wanted.iter().partition(|f| c.has(f));
        let own = |l: Vec<&str>| l.into_iter().map(String::from).collect::<Vec<_>>();
        let missing = own(rest).into_iter().filter(|f| !c.stale.contains(f)).collect();
        self.covered = Some(Covered { files: own(files), missing, stale: c.stale });
        Ok(())
    }
}

/// A test file, or any file in a test directory.
pub(crate) fn in_tests(f: &str) -> bool {
    crate::config::is_test_file(f) || f.split('/').rev().skip(1).any(|d| matches!(d, "test" | "tests" | "__tests__" | "spec" | "specs" | "__mocks__"))
}

/// Test code: a test file, or a helper in a test directory that nothing else uses. It needs no tests of its own.
fn is_support(rep: &Report, n: u32, users: &[Vec<u32>]) -> bool {
    let g = &rep.built.graph;
    let test = |n: u32| in_tests(rep.file(g.node_file[n as usize]));
    test(n) && users[n as usize].iter().all(|&u| test(u)) && !g.screens.iter().any(|s| s.nodes.contains(&n))
}

/// A declaration to plan: its node, the action in it, and its lines.
struct Ask {
    node: u32,
    action: Option<String>,
    line: Option<u32>,
    ranges: Vec<Lines>,
    parts: Vec<u32>,
    parts_only: bool,
}

/// A whole declaration.
fn ask(rep: &Report, n: u32) -> Ask {
    let g = &rep.built.graph;
    let ranges = rep.built.ranges.get(rep.file(g.node_file[n as usize])).into_iter().flatten();
    let mut ranges: Vec<Lines> = ranges.filter(|r| r.0 == g.node_name[n as usize]).map(|r| (r.1, r.2)).collect();
    if g.node_name[n as usize] == INIT {
        ranges.extend(rep.top.get(rep.file(g.node_file[n as usize])).iter().flat_map(|t| &t.now));
    }
    Ask { node: n, action: None, line: ranges.first().map(|r| r.0), ranges, parts: Vec::new(), parts_only: false }
}

fn asks(rep: &Report, starts: &[u32], actions: &Actions) -> Vec<Ask> {
    let mut out = Vec::new();
    for &n in starts {
        for a in actions.list.iter().filter(|a| a.node == n) {
            out.push(Ask { node: n, action: Some(a.name.clone()), line: Some(a.line), ranges: a.lines.clone(), parts: Vec::new(), parts_only: false });
        }
        if actions.replaces(n) && actions.list.iter().any(|a| a.node == n) {
            continue;
        }
        out.push(ask(rep, n));
    }
    out
}

/// `touched` and `diff`: the changed lines, and the commit and the text of the diff, when the change comes from one. `all`: look at every test, not the nearest.
/// What a changed database function returns.
fn returned(rep: &Report, source: &risk::Source, it: &Item) -> Option<Arc<[returns::Return]>> {
    let info = rep.built.system.as_ref()?.info.get(&it.node).filter(|_| it.form == Some(Form::Sql) && !it.parts_only)?;
    (info.kind == sql::Kind::Function).then(|| source.returns(info.key.split('/').next().unwrap_or(&info.key)))
}

pub fn find(rep: &Report, starts: &[u32], actions: &Actions, touched: Option<&Touched>, diff: Option<(&str, &str)>, guards: crate::guards::Guards, all: bool) -> Plan {
    let g = &rep.built.graph;
    let users = test_reach::users(rep);
    let starts: Vec<u32> = starts.iter().copied().filter(|&n| !is_support(rep, n, &users)).collect();
    let (types, code): (Vec<u32>, Vec<u32>) = starts.iter().copied().partition(|n| rep.built.types.contains(n));
    // A re-export holds nothing, and top-level code runs on import: a test can check that only where it changed.
    let plain = |n: u32| g.node_name[n as usize] != INIT || rep.top.get(rep.file(g.node_file[n as usize])).is_some_and(|t| !t.now.is_empty());
    let code: Vec<u32> = code.into_iter().filter(|&n| plain(n) && !rep.built.reexports.contains(&n)).collect();
    let asks = database::fold(rep, asks(rep, &code, actions));
    // The code with the same data takes as long as all the rest, and needs only what the change is.
    let changes: Vec<same::Change> = asks.iter().map(|a| same::Change { node: a.node, action: a.action.clone(), parts: a.parts.clone() }).collect();
    let of = Of { starts, types, asks, users };
    let own: Vec<u32> = of.starts.iter().copied().chain(of.types.iter().copied()).collect();
    let ((around, private), mut plan) = rayon::join(
        || rayon::join(|| same::find(rep, &changes, all), || crate::private::Skips::find(rep, own.into_iter())),
        || planned(rep, of, actions, touched, diff, guards, all),
    );
    for (it, mut late) in plan.items.iter_mut().zip(around.late) {
        // With a diff, only the functions that a changed line is in.
        let lines = touched.and_then(|t| t.get(rep.file(g.node_file[it.node as usize]))).and_then(|l| l.as_deref());
        late.retain(|l| lines.is_none_or(|t| t.iter().any(|x| l.around.0 <= *x && *x <= l.around.1)));
        it.late = late;
    }
    Plan { same_data: around.same, sent_later: around.later, removed: Some(around.removed), private, ..plan }
}

/// What to plan: the changed declarations, and who uses each declaration of the app.
struct Of {
    starts: Vec<u32>,
    types: Vec<u32>,
    asks: Vec<Ask>,
    users: Vec<Vec<u32>>,
}

/// The plan without the code with the same data.
fn planned(rep: &Report, of: Of, actions: &Actions, touched: Option<&Touched>, diff: Option<(&str, &str)>, guards: crate::guards::Guards, all: bool) -> Plan {
    let g = &rep.built.graph;
    let Of { starts, types, asks, users } = of;
    let files: HashSet<String> = g.files.iter().cloned().collect();
    let resolver = Resolver::new(rep.cfg, &files);
    let mut by_file: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, a) in asks.iter().enumerate().filter(|(_, a)| database::form(rep, a.node).is_none()) {
        by_file.entry(g.node_file[a.node as usize]).or_default().push(i);
    }
    let mut shapes: HashMap<usize, paths::Shape> = by_file
        .into_par_iter()
        .flat_map_iter(|(f, list)| {
            let file = rep.file(f);
            let lines = touched.map(|t| t.get(file).and_then(|l| l.as_deref()));
            let wants: Vec<Want> = list.iter().map(|&i| Want { ranges: &asks[i].ranges, touched: lines }).collect();
            let read = std::fs::read_to_string(rep.cfg.root.join(file)).ok().and_then(|text| paths::read(file, &text, &wants));
            list.into_iter().zip(read.into_iter().flatten()).collect::<Vec<_>>()
        })
        .collect();
    let mut calls: Vec<Vec<callbacks::Call>> = Vec::with_capacity(asks.len());
    let mut items: Vec<Item> = asks
        .into_iter()
        .enumerate()
        .map(|(i, a)| {
            let mut shape = shapes.remove(&i);
            let its = shape.as_mut().map_or(Vec::new(), |s| std::mem::take(&mut s.calls));
            // With a diff, only the calls a changed line is in.
            calls.push(its.into_iter().filter(|c| all || c.changed != Some(false)).collect());
            let (form, paths, by_position) = shape.map_or((None, Vec::new(), Vec::new()), |s| (Some(s.form), s.paths, s.by_position));
            // A plain call at the top level runs too.
            let form = if form == Some(Form::Value) && g.node_name[a.node as usize] == INIT { Some(Form::Code) } else { form };
            let form = form.or_else(|| database::form(rep, a.node));
            Item { node: a.node, action: a.action, line: a.line, ranges: a.ranges, parts: a.parts, parts_only: a.parts_only, form, paths, by_position, helpers: Vec::new(), tests: Vec::new(), further: 0, meets: Vec::new(), beside: Vec::new(), saves: Default::default(), mixed: Vec::new(), saved_by: Default::default(), overwrites: Vec::new(), late: Vec::new(), returns: Default::default() }
        })
        .collect();
    let helpers = callbacks::find(rep, &items, &calls);
    items.iter_mut().zip(helpers).for_each(|(it, h)| it.helpers = h);
    // The graph knows what a store uses, not which action does: an action uses what its lines name.
    let said: Vec<Option<HashSet<String>>> =
        items.iter().map(|it| it.action.is_some().then(|| words(rep, rep.file(g.node_file[it.node as usize]), &it.ranges))).collect();
    items.par_iter_mut().zip(&said).for_each(|(it, said)| {
        (it.tests, it.further) = tests(rep, it, &users, &resolver, all);
        it.meets = if it.parts_only { Vec::new() } else { meets(rep, it.node, said.as_ref(), &it.tests, &users) };
        if !it.tests.iter().any(|t| t.kind == Kind::Direct) {
            it.beside = beside(rep, it.node, &users);
        }
        if it.form == Some(Form::Sql) {
            database::complete(rep, it, &users);
        }
    });

    let drawn: Vec<u32> = starts.iter().copied().filter(|&n| !actions.replaces(n)).collect();
    let hit = rep.engine.impact(&drawn);
    let mut screens: Vec<(usize, u32, bool)> = hit.draws.iter().map(|h| (h.chain.len(), h.screen, h.timing == Timing::Later)).collect();
    screens.extend(actions.list.iter().flat_map(|a| &a.hits).map(|h| (h.chain.len(), h.screen, h.timing == Timing::Later)));
    screens.sort_unstable();
    let mut seen = HashSet::default();
    let screens: Vec<(u32, bool)> = screens.into_iter().filter(|s| seen.insert(s.1)).map(|s| (s.1, s.2)).collect();
    let layouts = hit.layouts.iter().filter(|l| l.tier == Tier::Draws).map(|l| l.layout).collect::<BTreeSet<_>>().len();
    // A spec that imports the change is among the tests already.
    let confirmed = items.iter().flat_map(|i| &i.tests).filter(|t| t.kind != Kind::Mocked).map(|t| rep.file(t.file).to_string()).collect();
    let playwright = crate::playwright::find(rep, &starts, &confirmed);
    let end_to_end = crate::end_to_end::find(rep, &starts, &screens.iter().map(|s| s.0).collect::<Vec<_>>(), &playwright);
    // Neither the old copies and packages, nor the risk and the steps needs another.
    let risks = || {
        let mut source = risk::Source::new(rep);
        let risk = risk::find(rep, &mut source, &items, &users, touched);
        let saves = steps::find(rep, &mut source, &items, touched);
        let returns: Vec<_> = items.iter().map(|it| returned(rep, &source, it)).collect();
        (risk, saves, returns, source.functions())
    };
    let ((risk, saves, returns, functions), ((mixed, (saved_by, (same_answer, new_answer))), (packages, device, old_copies))) = rayon::join(risks, || {
        rayon::join(
            || rayon::join(|| merges::find(rep, &items, &users, touched), || rayon::join(|| saved_by::find(rep, &items), || (same_answer::find(rep, &items, &users, touched), same_answer::find_gained(rep, &items, &users, touched, diff.map(|d| d.1))))),
            || (packages::find(rep, &items, &said), device::find(rep, &items, &said), old_copies::find(rep, &items, &types, touched, diff)),
        )
    });
    items.iter_mut().zip(saves).for_each(|(it, s)| it.saves = s);
    items.iter_mut().zip(mixed).for_each(|(it, m)| it.mixed = m);
    items.iter_mut().zip(saved_by).for_each(|(it, s)| it.saved_by = saved_by::told(rep, s, &functions));
    items.iter_mut().zip(returns).filter_map(|(it, r)| Some((it, r?))).for_each(|(it, r)| it.returns = r);
    let realtime = realtime::find(rep, &items);
    let over = overwrites::find(rep, &items, touched);
    items.iter_mut().zip(over).for_each(|(it, o)| it.overwrites = o);
    Plan { items, realtime, same_answer, new_answer, same_data: Vec::new(), sent_later: Vec::new(), removed: None, private: Default::default(), packages, device, old_copies, risk, types, screens, layouts, guards, playwright, end_to_end, covered: None }
}

/// The test files with some way to `node`: the ones that use it themselves (through re-exports), then the others, nearest
/// first.
fn reaching(rep: &Report, node: u32, users: &[Vec<u32>]) -> (Vec<u32>, Vec<u32>) {
    let g = &rep.built.graph;
    let is_test: HashSet<u32> = rep.built.tests.iter().copied().collect();
    let walk = |on: &dyn Fn(u32) -> bool| {
        let (mut seen, mut files, mut out) = (HashSet::from_iter([node]), HashSet::default(), Vec::new());
        let mut queue = std::collections::VecDeque::from([node]);
        while let Some(n) = queue.pop_front() {
            let f = g.node_file[n as usize];
            if is_test.contains(&f) && files.insert(f) {
                out.push(f);
            }
            queue.extend(users[n as usize].iter().copied().filter(|&u| on(u) && seen.insert(u)));
        }
        out
    };
    let near = walk(&|n| rep.built.reexports.contains(&n) || is_test.contains(&g.node_file[n as usize]));
    let direct: HashSet<u32> = near.iter().copied().collect();
    let far = walk(&|_| true).into_iter().filter(|f| !direct.contains(f)).collect();
    (near, far)
}

/// The tests of a declaration, and how many more reach it.
fn tests(rep: &Report, it: &Item, users: &[Vec<u32>], resolver: &Resolver, all: bool) -> (Vec<Test>, usize) {
    let g = &rep.built.graph;
    let word = it.action.as_deref().map(|a| a.rsplit('.').next().unwrap_or(a));
    let (mut look, mut far) = reaching(rep, it.node, users);
    let rest = if all { Vec::new() } else { far.split_off(far.len().min(NEAREST)) };
    look.extend(far);
    let mut further = rest.len();
    let file = g.node_file[it.node as usize];
    let mut out = Vec::new();
    for h in test_reach::hits(rep, &[it.node], users, &look) {
        // A test that mocks something on a longer way says nothing about this declaration.
        if h.kind == Kind::Mocked && !h.mock.is_some_and(|m| g.node_file[named(rep, m) as usize] == file) {
            further += 1;
            continue;
        }
        let test = rep.file(h.file);
        // The first declaration on the way that the test file does not hold: what its cases use.
        let used = h.chain.iter().position(|&n| g.node_file[n as usize] != h.file);
        let close = |at: usize| h.chain[at..].iter().filter(|n| !rep.built.reexports.contains(n)).count() <= 2;
        let cases = used.filter(|&at| h.kind != Kind::Mocked && close(at) && (all || out.len() < READ)).and_then(|at| {
            let n = h.chain[at];
            let target = rep.file(g.node_file[n as usize]);
            let from = |spec: &str| resolver.resolve(test, spec).iter().any(|f| f == target);
            // Through other code, a case has no reason to name the action.
            let word = word.filter(|_| h.kind == Kind::Direct);
            let text = std::fs::read_to_string(rep.cfg.root.join(test)).ok()?;
            cases::using(test, &text, &g.node_name[n as usize], &from, word)
        });
        let via = used.filter(|_| h.kind == Kind::Integration).map(|at| h.chain[at]);
        out.push(Test { file: h.file, kind: h.kind, via, mock: h.mock, needs: h.needs, cases });
    }
    (out, further)
}

/// What a re-export stands for.
pub(crate) fn named(rep: &Report, n: u32) -> u32 {
    let mut at = n;
    for _ in 0..8 {
        if !rep.built.reexports.contains(&at) {
            break;
        }
        let Some((to, _)) = rep.engine.deps(at).find(|(_, f)| f & TYPE_ONLY == 0) else { break };
        at = to;
    }
    at
}

/// What `n` is, when a declaration that uses it meets something outside itself there.
fn seam(rep: &Report, from: u32, n: u32) -> Option<Seam> {
    let g = &rep.built.graph;
    if let Some(sys) = &rep.built.system {
        if let Some(i) = sys.info.get(&n) {
            // A table stands for its columns and policies.
            return matches!(i.kind, sql::Kind::Function | sql::Kind::Table | sql::Kind::View).then_some(Seam::Database(i.kind));
        }
        if sys.requests.contains(&(from, n)) {
            return Some(Seam::Endpoint);
        }
    }
    if rep.built.context.contains(&n) {
        return Some(Seam::Context);
    }
    // A type or a constant next to a store is no state, but which is which is not known.
    (rep.engine.is_hub(n) && g.node_name[n as usize] != INIT && !rep.engine.is_hub(from)).then_some(Seam::State)
}

/// The words in some lines of a file.
fn words(rep: &Report, file: &str, ranges: &[Lines]) -> HashSet<String> {
    let text = std::fs::read_to_string(rep.cfg.root.join(file)).unwrap_or_default();
    let lines = text.lines().zip(1u32..).filter(|(_, n)| ranges.iter().any(|(a, b)| a <= n && n <= b));
    lines.flat_map(|(l, _)| l.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))).map(String::from).collect()
}

/// What the declaration uses itself that a test can leave real or replace. `said`: only what these words name.
fn meets(rep: &Report, node: u32, said: Option<&HashSet<String>>, tests: &[Test], users: &[Vec<u32>]) -> Vec<Meet> {
    let g = &rep.built.graph;
    let file = g.node_file[node as usize];
    let says = |n: u32| {
        let name = g.node_name[n as usize].split('(').next().unwrap_or_default().rsplit(' ').next().unwrap_or_default();
        said.is_none_or(|w| w.contains(name))
    };
    // A migration is no module: what it defines side by side meets like the rest.
    let sql = |n: u32| rep.built.system.as_ref().is_some_and(|s| s.info.contains_key(&n));
    let mocks: Vec<(usize, HashSet<u32>)> = tests
        .iter()
        .enumerate()
        .filter(|(_, t)| t.kind != Kind::Mocked)
        .map(|(i, t)| (i, rep.built.replaced_in(t.file)))
        .collect();
    let mut out: BTreeMap<u32, Meet> = BTreeMap::new();
    for (to, flags) in rep.engine.deps(node) {
        let n = named(rep, to);
        if flags & TYPE_ONLY != 0 || (g.node_file[n as usize] == file && !sql(n)) || rep.built.types.contains(&n) || !says(n) {
            continue;
        }
        let (mocked, unmocked): (Vec<_>, Vec<_>) = mocks.iter().partition(|(_, m)| m.contains(&to) || m.contains(&n));
        let Some(seam) = seam(rep, node, n).or((!mocked.is_empty()).then_some(Seam::Code)) else { continue };
        let of = |l: &[&(usize, HashSet<u32>)]| l.iter().map(|(i, _)| *i).collect::<Vec<_>>();
        let without = |l: &[usize]| -> Vec<(usize, BTreeSet<String>)> {
            let with = l.iter().map(|&i| (i, packages::mocked_in(rep, n, tests[i].file).into_iter().map(String::from).collect::<BTreeSet<_>>()));
            with.filter(|(_, p)| !p.is_empty()).collect()
        };
        out.entry(n).or_insert_with(|| match seam {
            Seam::Database(_) | Seam::Endpoint => Meet { node: n, seam, unmocked: Vec::new(), mocked: Vec::new(), without: Vec::new(), own_tests: own_tests(rep, n, users) },
            _ => {
                let without = without(&of(&unmocked));
                let unmocked = of(&unmocked).into_iter().filter(|i| !without.iter().any(|(w, _)| w == i)).collect();
                Meet { node: n, seam, unmocked, mocked: of(&mocked), without, own_tests: Vec::new() }
            }
        });
    }
    let mut out: Vec<Meet> = out.into_values().collect();
    // First what no test leaves real.
    out.sort_by_key(|m| (!m.unmocked.is_empty() || !m.own_tests.is_empty(), m.seam, m.node));
    out
}

/// The test files that use a database object or an endpoint themselves: SQL tests, and tests of the entry's code.
fn own_tests(rep: &Report, n: u32, users: &[Vec<u32>]) -> Vec<u32> {
    let g = &rep.built.graph;
    let sql = rep.built.system.iter().flat_map(|s| &s.sql_tests).map(|&t| g.node_file[t as usize]);
    let is_test: HashSet<u32> = rep.built.tests.iter().copied().chain(sql).collect();
    let files: BTreeSet<u32> = users[n as usize].iter().map(|&u| g.node_file[u as usize]).filter(|f| is_test.contains(f)).collect();
    files.into_iter().collect()
}

/// Test files that import something else of the file `node` is in.
fn beside(rep: &Report, node: u32, users: &[Vec<u32>]) -> Vec<u32> {
    let g = &rep.built.graph;
    let tests: HashSet<u32> = rep.built.tests.iter().copied().collect();
    let near = rep.engine.file_nodes[g.node_file[node as usize] as usize].iter().flat_map(|&n| &users[n as usize]);
    let mut out: Vec<u32> = near.map(|&u| g.node_file[u as usize]).filter(|f| tests.contains(f)).collect::<BTreeSet<_>>().into_iter().collect();
    out.sort_by_key(|&f| rep.file(f));
    out
}
