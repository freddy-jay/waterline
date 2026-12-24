//! Which way a test takes to a change, and what must hold on it. A way through `flag ? <Badge/> : null` is there in the
//! imports, but a test that leaves the flag off never runs the change. So each walk looks for a way with no such edge
//! first, and only when there is none is the test conditional, with the tests on the way it would take.

use std::cell::RefCell;
use rustc_hash::FxHashSet as HashSet;
use std::sync::{Mutex, RwLock};

use rustc_hash::{FxHashMap, FxHashSet};
use waterline_core::TYPE_ONLY;

use crate::report::Report;
use crate::scenarios::Need;
use crate::states::Seen;

pub type Edges = FxHashSet<(u32, u32)>;

/// Parent pointers of a forward walk. Node ids are dense and a query walks once per test or more, so a list beats a map.
/// The lists are kept for the thread's next walks: undoing what one set is much less work than filling a new list.
pub struct Parents(Vec<u32>, Vec<u32>);

thread_local! {
    static SPARE: RefCell<Vec<Vec<u32>>> = const { RefCell::new(Vec::new()) };
}

impl Drop for Parents {
    fn drop(&mut self) {
        let mut list = std::mem::take(&mut self.0);
        for &n in &self.1 {
            list[n as usize] = Self::NEW;
        }
        // The thread may be ending: then the list is freed.
        let _ = SPARE.try_with(|s| s.borrow_mut().push(list));
    }
}

impl Parents {
    const NEW: u32 = u32::MAX;
    const START: u32 = u32::MAX - 1;

    pub fn new(nodes: usize) -> Self {
        // A list of another length is from another graph.
        let spare = SPARE.with(|s| s.borrow_mut().pop()).filter(|p| p.len() == nodes);
        Parents(spare.unwrap_or_else(|| vec![Self::NEW; nodes]), Vec::new())
    }

    pub fn has(&self, n: u32) -> bool {
        self.0[n as usize] != Self::NEW
    }

    pub fn start(&mut self, n: u32) {
        self.set(n, Self::START);
    }

    pub fn is_start(&self, n: u32) -> bool {
        self.0[n as usize] == Self::START
    }

    pub fn set(&mut self, n: u32, from: u32) {
        self.0[n as usize] = from;
        self.1.push(n);
    }

    /// From a start of the walk to `n`.
    pub fn chain(&self, n: u32) -> Vec<u32> {
        let mut out = vec![n];
        let mut at = self.0[n as usize];
        while at < Self::START {
            out.push(at);
            at = self.0[at as usize];
        }
        out.reverse();
        out
    }
}

/// A way from a test to a change.
pub struct Way {
    pub chain: Vec<u32>,
    /// What must hold on `chain`, from the test down. Empty when nothing on it hangs on a test the source shows.
    pub needs: Vec<Need>,
}

/// What one query has read about edges. An edge is conditional or not whatever test walks over it, so the tests can be
/// walked in any order, at the same time.
pub struct Branches<'a> {
    rep: &'a Report<'a>,
    /// Every node with a runtime way to the change, and the change.
    leads: &'a FxHashSet<u32>,
    goal: &'a HashSet<u32>,
    seen: Seen<'a>,
    read: Mutex<FxHashMap<(u32, u32), Vec<Need>>>,
    /// The edges found conditional so far.
    cut: RwLock<Edges>,
}

impl<'a> Branches<'a> {
    pub fn new(rep: &'a Report<'a>, leads: &'a FxHashSet<u32>, goal: &'a HashSet<u32>) -> Self {
        Branches { rep, leads, goal, seen: Seen::new(rep), read: Mutex::default(), cut: RwLock::default() }
    }

    /// The tests that every use of `to` in `from` sits behind.
    fn on(&self, from: u32, to: u32) -> Vec<Need> {
        // Every way on to the change, not one chain's, so that the answer holds for the edge.
        let on = |n: u32| -> Vec<u32> {
            if self.goal.contains(&n) {
                return Vec::new();
            }
            self.rep.engine.deps(n).filter(|&(t, flags)| flags & TYPE_ONLY == 0 && self.leads.contains(&t)).map(|d| d.0).collect()
        };
        if let Some(known) = self.read.lock().unwrap().get(&(from, to)) {
            return known.clone();
        }
        let found = self.rep.behind(&self.seen, from, to, &on);
        self.read.lock().unwrap().insert((from, to), found.clone());
        found
    }

    /// The needs of a chain, first node first.
    pub fn along(&self, chain: &[u32]) -> Vec<Need> {
        let mut out: Vec<Need> = Vec::new();
        for n in chain.windows(2).flat_map(|w| self.on(w[0], w[1])) {
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }

    /// The way `walk` finds without the edges it is given: one with nothing to hold when there is any, else the
    /// shortest.
    pub fn way(&self, walk: impl Fn(&Edges) -> Option<Vec<u32>>) -> Option<Way> {
        loop {
            let Some(chain) = walk(&self.cut.read().unwrap()) else { break };
            let shut: Vec<(u32, u32)> = chain.windows(2).map(|w| (w[0], w[1])).filter(|&(a, b)| !self.on(a, b).is_empty()).collect();
            if shut.is_empty() {
                return Some(Way { chain, needs: Vec::new() });
            }
            self.cut.write().unwrap().extend(shut);
        }
        let chain = walk(&Edges::default())?;
        let needs = self.along(&chain);
        Some(Way { chain, needs })
    }
}
