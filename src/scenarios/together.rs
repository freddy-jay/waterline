//! Which changes one visit can show. A change draws when the tests on its way hold, and two changes can ask for
//! opposite things (`mode === 'loud'` and `mode === 'soft'`). Changes share a visit only when their tests are known to
//! hold at once; the others get visits of their own, and the plan says when that is only because the source does not
//! tell.
//!
//! Known to hold at once means that what one change needs already gives what the others need, or that all of it is
//! read from the URL, which the visit chooses. Tests on different values (`loading` and `failed`) can exclude each other
//! in ways no line says, so they never count as known.
//!
//! A test is read as in `widths`, at one window width on one platform. What is left is a set of checks on values, and it
//! fails for sure when some value would have to pass checks that no value passes.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use rustc_hash::FxHashMap as HashMap;
use std::rc::Rc;

use super::widths::{At, Ex, STEPS, Val};
use super::{Need, Step};

/// Ways to draw one change that are tried, and branches followed in one set of tests.
const WAYS: usize = 16;
const BRANCHES: u32 = 2000;

/// A check on one value.
#[derive(Debug, Clone, PartialEq)]
enum Check {
    Truthy,
    Is(Val),
    Below(f64),
    AtMost(f64),
}

/// Tests as checks that must pass or fail.
#[derive(Debug, Clone)]
enum Tree {
    Known(bool),
    /// The value's name, the check, whether it passes, and whether the visit chooses the value (a URL parameter).
    Leaf(String, Check, bool, bool),
    All(Vec<Tree>),
    Any(Vec<Tree>),
}

impl Tree {
    fn chosen(&self) -> bool {
        match self {
            Tree::Known(_) => true,
            Tree::Leaf(.., free) => *free,
            Tree::All(v) | Tree::Any(v) => v.iter().all(Tree::chosen),
        }
    }
}

/// The tests read so far: by width, platform, declaration, line and whether it is met, then by text.
#[derive(Default)]
pub(super) struct Trees(RefCell<HashMap<(u32, u8, u32, u32, bool), Vec<(String, Rc<Tree>)>>>);

/// A name for a part that cannot be read: the same part of the same test gets the same one.
struct Parts<'n> {
    need: &'n Need,
    next: Cell<u32>,
}

impl Parts<'_> {
    fn unread(&self, holds: bool) -> Tree {
        self.next.set(self.next.get() + 1);
        Tree::Leaf(format!("{}:{}#{}", self.need.site, self.need.test, self.next.get()), Check::Truthy, holds, false)
    }
}

/// True when every part of it can be read. A call is not: what it is given is not kept.
fn clean(e: &Ex) -> bool {
    match e {
        Ex::Unknown | Ex::Call(_) | Ex::Object(_) => false,
        Ex::Member(a, _) | Ex::Not(a) => clean(a),
        Ex::And(a, b) | Ex::Or(a, b) | Ex::Less(a, b, _) | Ex::Equal(a, b) => clean(a) && clean(b),
        Ex::Choice(a, b, c) => clean(a) && clean(b) && clean(c),
        _ => true,
    }
}

impl At<'_> {
    /// A need as checks, `met` or not.
    fn tree_of(&self, need: &Need, met: bool) -> Rc<Tree> {
        let holds = need.holds == met;
        let key = (self.width as u32, self.on, need.site, need.line, holds);
        if let Some((_, t)) = self.trees.0.borrow().get(&key).and_then(|l| l.iter().find(|x| x.0 == need.test)) {
            return t.clone();
        }
        let t = Rc::new(self.read_tree(need, holds));
        self.trees.0.borrow_mut().entry(key).or_default().push((need.test.clone(), t.clone()));
        t
    }

    fn read_tree(&self, need: &Need, holds: bool) -> Tree {
        let parts = Parts { need, next: Cell::new(0) };
        match self.raw(need.site).and_then(|raw| raw.tests.iter().find(|t| t.line == need.line && t.text == need.test)) {
            Some(t) => self.tree(&t.holds, need.site, holds, STEPS, &parts),
            None => parts.unread(holds),
        }
    }

    /// What a name in a declaration holds, when it is one constant that can be read.
    fn constant(&self, name: &str, node: u32) -> Option<&Ex> {
        let raw = self.raw(node)?;
        let lines = self.rep.lines_of(node);
        let mut own = raw.bindings.iter().filter(|b| b.name == name && lines.is_none_or(|(a, z)| (a..=z).contains(&b.line)));
        let one = match own.next() {
            Some(b) if own.next().is_none() => b,
            Some(_) => return None,
            None => raw.bindings.iter().find(|b| b.top && b.name == name)?,
        };
        clean(&one.holds).then_some(&one.holds)
    }

    /// The value an expression names, and whether the visit chooses it.
    fn subject(&self, e: &Ex, node: u32, steps: u32, need: &Need) -> Option<(String, bool)> {
        let steps = steps.checked_sub(1)?;
        match e {
            Ex::Params => Some(("?".into(), true)),
            Ex::Member(of, key) => self.subject(of, node, steps, need).map(|(s, free)| (format!("{s}.{key}"), free)),
            Ex::Name(n) => {
                if let Some(e @ (Ex::Params | Ex::Name(_) | Ex::Member(..))) = self.constant(n, node) {
                    return self.subject(e, node, steps, need);
                }
                // A name that changes, or that two things go by, is only the same value within one test.
                let raw = self.raw(node)?;
                let lines = self.rep.lines_of(node);
                let own = raw.bindings.iter().filter(|b| b.name == *n && lines.is_none_or(|(a, z)| (a..=z).contains(&b.line))).count();
                let one = own < 2 && !raw.assigned.contains(n);
                Some((if one { format!("{node}:{n}") } else { format!("{node}:{n}@{}", need.line) }, false))
            }
            _ => None,
        }
    }

    /// What is left of a test once the window's width and the platform are known.
    fn tree(&self, e: &Ex, node: u32, holds: bool, steps: u32, parts: &Parts) -> Tree {
        if let Some(v) = self.eval(e, node, STEPS) {
            return Tree::Known(v.truthy() == holds);
        }
        let Some(steps) = steps.checked_sub(1) else { return parts.unread(holds) };
        let sub = |e: &Ex, holds: bool| self.tree(e, node, holds, steps, parts);
        let leaf = |e: &Ex, check: Check, passes: bool| self.subject(e, node, STEPS, parts.need).map(|(s, free)| Tree::Leaf(s, check, passes, free));
        let number = |e: &Ex| match self.eval(e, node, STEPS) {
            Some(Val::Num(n)) => Some(n),
            _ => None,
        };
        let read = match e {
            Ex::Not(a) => Some(sub(a, !holds)),
            Ex::And(a, b) | Ex::Or(a, b) => {
                let both = vec![sub(a, holds), sub(b, holds)];
                Some(if matches!(e, Ex::And(..)) == holds { Tree::All(both) } else { Tree::Any(both) })
            }
            Ex::Choice(t, a, b) => Some(Tree::Any(vec![Tree::All(vec![sub(t, true), sub(a, holds)]), Tree::All(vec![sub(t, false), sub(b, holds)])])),
            Ex::Equal(a, b) => [(a, b), (b, a)].into_iter().find_map(|(a, b)| match self.eval(b, node, STEPS)? {
                Val::Window | Val::Object(..) => None,
                v => leaf(a, Check::Is(v), holds),
            }),
            Ex::Less(a, b, or_equal) => match (number(a), number(b)) {
                (None, Some(n)) => leaf(a, if *or_equal { Check::AtMost(n) } else { Check::Below(n) }, holds),
                // `600 < x` is `x` not at most 600.
                (Some(n), None) => leaf(b, if *or_equal { Check::Below(n) } else { Check::AtMost(n) }, !holds),
                _ => None,
            },
            Ex::Name(n) => match self.constant(n, node) {
                Some(e) if !matches!(e, Ex::Name(_) | Ex::Member(..) | Ex::Params) => Some(sub(e, holds)),
                _ => leaf(e, Check::Truthy, holds),
            },
            Ex::Member(..) => leaf(e, Check::Truthy, holds),
            _ => None,
        };
        read.unwrap_or_else(|| parts.unread(holds))
    }

    /// True when these cannot all hold, for sure.
    fn fails<'t>(&self, trees: impl IntoIterator<Item = &'t Rc<Tree>>) -> bool {
        fn passes<'t>(todo: &mut Vec<&'t Tree>, met: &mut BTreeMap<&'t str, Vec<(&'t Check, bool)>>, left: &mut u32) -> bool {
            // Too many branches to follow: not known to fail.
            if *left == 0 {
                return true;
            }
            *left -= 1;
            let Some(t) = todo.pop() else { return true };
            let ok = match t {
                Tree::Known(k) => *k && passes(todo, met, left),
                Tree::Leaf(s, check, holds, _) => {
                    met.entry(s).or_default().push((check, *holds));
                    let ok = some_value(&met[s.as_str()]) && passes(todo, met, left);
                    met.get_mut(s.as_str()).unwrap().pop();
                    ok
                }
                Tree::All(v) => {
                    let n = todo.len();
                    todo.extend(v);
                    let ok = passes(todo, met, left);
                    todo.truncate(n);
                    ok
                }
                Tree::Any(v) => v.iter().any(|t| {
                    let mut todo = todo.clone();
                    todo.push(t);
                    passes(&mut todo, met, left)
                }),
            };
            todo.push(t);
            ok
        }
        !passes(&mut trees.into_iter().map(|t| &**t).collect(), &mut BTreeMap::new(), &mut BRANCHES.clone())
    }

    /// The ways to draw a change here, the first uses first: the tests of each. None left when it cannot draw. The flag
    /// says that a step is met only in a way that was not read.
    pub(super) fn ways(&self, steps: &[Step]) -> (Vec<Vec<Need>>, bool) {
        let mut out: Vec<Vec<Need>> = vec![Vec::new()];
        let mut unread = false;
        for step in steps {
                        // One of the uses always draws (`wide ? <A big/> : <A/>`): nothing to ask for.
            let none = || Rc::new(Tree::All(step.ways.iter().map(|w| Tree::Any(w.iter().map(|n| (*self.tree_of(n, false)).clone()).collect())).collect()));
            if step.ways.len() > 1 && self.fails(&[none()]) {
                continue;
            }
            let open: Vec<&Vec<Need>> = step.ways.iter().filter(|w| !self.fails(&self.trees(w))).collect();
            if open.is_empty() && !step.only {
                unread = true;
                continue;
            }
            out = out.iter().flat_map(|had| open.iter().map(|w| had.iter().chain(w.iter()).cloned().collect())).take(WAYS).collect();
        }
        out.retain(|w: &Vec<Need>| !self.fails(&self.trees(w)));
        (out, unread)
    }

    fn trees(&self, needs: &[Need]) -> Vec<Rc<Tree>> {
        needs.iter().map(|n| self.tree_of(n, true)).collect()
    }

    /// True when the tests in `given` make all of `needs` hold.
    fn gives(&self, given: &[Rc<Tree>], needs: &[Need]) -> bool {
        needs.iter().all(|n| {
            let not = self.tree_of(n, false);
            self.fails(given.iter().chain([&not]))
        })
    }
}

/// True when some value passes the checks that must pass and fails the others.
fn some_value(checks: &[(&Check, bool)]) -> bool {
    let mut numbers: Vec<f64> = Vec::new();
    let mut values = vec![Val::Null, Val::Bool(true), Val::Bool(false), Val::Str(String::new()), Val::Str("\u{0}any".into())];
    let mut ordered = false;
    for (c, _) in checks {
        match c {
            Check::Is(Val::Num(n)) => numbers.push(*n),
            Check::Is(v) => values.push(v.clone()),
            Check::Below(n) | Check::AtMost(n) => {
                numbers.push(*n);
                ordered = true;
            }
            Check::Truthy => {}
        }
    }
    // Each number named, one between each two, and one past either end.
    numbers.push(0.0);
    numbers.sort_by(f64::total_cmp);
    let between: Vec<f64> = numbers.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect();
    let ends = [numbers[0] - 1.0, numbers[numbers.len() - 1] + 1.0];
    if ordered {
        values.clear();
    }
    values.extend(numbers.iter().copied().chain(between).chain(ends).map(Val::Num));
    values.iter().any(|v| {
        checks.iter().all(|(c, passes)| {
            *passes
                == match (c, v) {
                    (Check::Truthy, v) => v.truthy(),
                    (Check::Is(x), v) => x == v,
                    (Check::Below(n), Val::Num(v)) => v < n,
                    (Check::AtMost(n), Val::Num(v)) => v <= n,
                    _ => false,
                }
        })
    })
}

/// Changes one visit shows at once.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Group {
    /// By their place in `Open::covers`.
    pub shows: Vec<usize>,
    pub needs: Vec<Need>,
    /// Changes it shows in a way that was not read, so `needs` may lack a test.
    pub unread: Vec<usize>,
    /// Other groups that might hold at the same time, by place: the source does not tell.
    pub maybe: Vec<usize>,
}

/// Splits changes into groups that can each be shown at once. `at` holds the widths the window may have: a group needs
/// one of them.
pub(super) fn groups(at: &[At], steps: &[Vec<Step>]) -> Vec<Group> {
    struct Made {
        /// The widths it can hold at, by place in `at`.
        on: Vec<usize>,
        /// What each change in it needs.
        each: Vec<Vec<Need>>,
        needs: Vec<Need>,
    }
    let ways: Vec<Vec<(Vec<Vec<Need>>, bool)>> = at.iter().map(|a| steps.iter().map(|s| a.ways(s)).collect()).collect();
    // The one that asks for most first, so that the others find a place in its visit, and those with a choice of ways
    // last. Ties go by what they ask for, not by where they are declared.
    let mut order: Vec<(Vec<Vec<Need>>, Vec<usize>)> = Vec::new();
    for i in 0..steps.len() {
        let mut all: Vec<Vec<Need>> = Vec::new();
        for w in ways.iter().flat_map(|w| &w[i].0) {
            if !all.contains(w) {
                all.push(w.clone());
            }
        }
        match order.iter_mut().find(|o| o.0 == all) {
            Some(o) => o.1.push(i),
            None if all.is_empty() => {}
            None => order.push((all, vec![i])),
        }
    }
    order.sort_by_cached_key(|o| (o.0.len(), std::cmp::Reverse(o.0[0].len()), o.0.clone()));

    // One of them gives what all need, or the URL sets it all.
    let hold = |a: &At, each: &[Vec<Need>], union: &[Need]| {
        let trees = a.trees(union);
        !a.fails(&trees)
            && (trees.iter().all(|t| t.chosen()) || each.iter().any(|m| a.gives(&a.trees(m), union)))
    };
    let mut made: Vec<Made> = Vec::new();
    for (all, _) in &order {
        let joined = made.iter_mut().any(|g| {
            all.iter().any(|way| {
                let mut union = g.needs.clone();
                union.extend(way.iter().filter(|n| !g.needs.contains(n)).cloned());
                let mut each = g.each.clone();
                each.push(way.clone());
                let on: Vec<usize> = g.on.iter().copied().filter(|&k| hold(&at[k], &each, &union)).collect();
                if on.is_empty() {
                    return false;
                }
                *g = Made { on, each, needs: union };
                true
            })
        });
        if !joined {
            let on = |way: &Vec<Need>| (0..at.len()).filter(|&k| !at[k].fails(&at[k].trees(way))).collect::<Vec<_>>();
            if let Some((way, on)) = all.iter().map(|w| (w, on(w))).find(|w| !w.1.is_empty()) {
                made.push(Made { on, each: vec![way.clone()], needs: way.clone() });
            }
        }
    }
    let mut out: Vec<Group> = made
        .iter()
        .map(|g| {
            let k = g.on[0];
            let given = at[k].trees(&g.needs);
            let mut needs = g.needs.clone();
            let mut shows = Vec::new();
            for (i, (all, _)) in ways[k].iter().enumerate() {
                if let Some(way) = all.iter().find(|w| at[k].gives(&given, w)) {
                    shows.push(i);
                    needs.extend(way.iter().cloned());
                }
            }
            needs.sort();
            needs.dedup();
            Group { unread: shows.iter().copied().filter(|&i| ways[k][i].1).collect(), shows, needs, maybe: Vec::new() }
        })
        .collect();
    // A visit whose changes the others show is one too many.
    let mut k = 0;
    while k < out.len() {
        if out[k].shows.iter().all(|i| out.iter().enumerate().any(|(j, g)| j != k && g.shows.contains(i))) {
            out.remove(k);
            made.remove(k);
        } else {
            k += 1;
        }
    }
    for i in 0..made.len() {
        for j in i + 1..made.len() {
            let both = |k: &usize| {
                made[j].on.contains(k) && !at[*k].fails(at[*k].trees(&made[i].needs).iter().chain(&at[*k].trees(&made[j].needs)))
            };
            if made[i].on.iter().any(both) {
                out[i].maybe.push(j);
                out[j].maybe.push(i);
            }
        }
    }
    out
}
