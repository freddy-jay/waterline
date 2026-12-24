//! Whether a loop goes on with the next item after the save of one item failed: a `continue`, a `catch` inside the loop,
//! or a result that nobody checks. It says so only when the source shows it: with a way out of the loop that may belong
//! to the failure, or a check it does not follow, it says nothing.
//!
//! For a function that the loop calls, it reads what the caller sees when a save in it fails (`Fails`): an error that is
//! thrown stops the loop, and a function that returns lets it go on.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_ast::ast::*;
use oxc_ast_visit::Visit;

/// The loop goes on after a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoesOn {
    /// The line that lets it: the `continue`, the check without a way out, or the `catch`.
    pub line: Option<u32>,
    /// The call gives its error back, and nothing looks at it.
    pub unchecked: bool,
    /// The called function that returns after the failure, and its file. `line` is in it.
    pub by: Option<(String, u32)>,
    /// False when it goes on after some failures only, or when the source does not show what happens.
    pub sure: bool,
}

impl GoesOn {
    fn at(line: Option<u32>) -> GoesOn {
        GoesOn { line, unchecked: false, by: None, sure: true }
    }

    fn unchecked() -> GoesOn {
        GoesOn { unchecked: true, ..GoesOn::at(None) }
    }
}

/// How a function goes on after a save in it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Back {
    /// The line that lets it return. None: nothing looked at the result.
    pub line: Option<u32>,
    /// The error is in the value it gives, for its caller to look at.
    pub handed: bool,
    /// The function, and its file.
    pub by: Option<(String, u32)>,
}

/// What a caller sees when a save fails. More than one of them: it depends on the failure, or on which save it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fails {
    pub returns: Option<Back>,
    pub throws: bool,
    pub unknown: bool,
}

impl Fails {
    pub fn add(&mut self, o: Fails) {
        self.returns = self.returns.take().or(o.returns);
        self.throws |= o.throws;
        self.unknown |= o.unknown;
    }

    fn back(line: Option<u32>, handed: bool) -> Fails {
        Fails { returns: Some(Back { line, handed, by: None }), ..Default::default() }
    }

    fn unknown() -> Fails {
        Fails { unknown: true, ..Default::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Loop {
        id: u32,
        /// It goes through items: not `while`, and not another try. What a transaction takes back does not count.
        items: bool,
        /// Its items are started together: `rows.map(async (r) => ...)`.
        together: bool,
    },
    Switch,
    /// A callback run in place, where `return` ends.
    Callback,
    /// The block of a `try` with a `catch`.
    Try(u32),
}

/// A `break`, `return` or `throw`.
struct Exit {
    /// The loops it leaves.
    leaves: Vec<u32>,
    /// The `try` that catches it.
    caught: Option<u32>,
    way: Way,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// `return` of the function itself, with its line.
    Return(u32),
    Throw,
    /// `break`, or `return` in a callback: the function goes on.
    Other,
}

/// The code that runs after a failure.
struct Region {
    exits: (usize, usize),
    line: u32,
    /// Its end is reached, so the rest of the loop runs too.
    falls: bool,
    /// It has a `continue`.
    continues: bool,
}

/// `if (error) ...`
struct Check {
    /// The steps the error may come from.
    of: Vec<usize>,
    inside: Option<u32>,
    /// None when the code after the failure is not told apart from the rest.
    region: Option<Region>,
    /// Then, in a function: the rest of the block, after `if (!error) return;`.
    rest: Option<Region>,
    /// The exits that only this failure leads to.
    own: (usize, usize),
}

/// Where a step stands in its loop.
#[derive(Clone, Copy)]
struct Place {
    inside: u32,
    together: bool,
    caught: Option<u32>,
    unchecked: bool,
}

/// Where a step stands in its function.
struct Spot {
    /// The nearest `try` around it.
    caught: Option<u32>,
    /// Nothing uses what it gives.
    dropped: bool,
    /// The function returns what it gives.
    returned: bool,
    /// How many exits were read before it.
    exits: usize,
}

/// Where the reader stands: remembered before the code that runs after a failure is read.
#[derive(Clone, Copy)]
pub struct Mark {
    exits: usize,
    continues: usize,
}

#[derive(Default)]
pub struct Flow {
    scopes: Vec<Scope>,
    exits: Vec<Exit>,
    /// Lines of the `continue`s.
    continues: Vec<u32>,
    checks: Vec<Check>,
    handlers: HashMap<u32, Region>,
    /// How many exits were read when each loop ended.
    ends: HashMap<u32, usize>,
    /// By step. None: in no loop over items.
    places: Vec<Option<Place>>,
    spots: Vec<Spot>,
    /// The function returns a value somewhere.
    pub gives: bool,
    /// Its end is reached, without a `return`.
    pub open_end: bool,
    /// The steps whose result a name holds, or a part of it. Empty: something else.
    from: HashMap<String, Vec<usize>>,
}

/// The names an expression reads.
#[derive(Default)]
struct Reads(HashSet<String>);

impl<'a> Visit<'a> for Reads {
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        self.0.insert(it.name.to_string());
    }
}

pub fn names_in(e: &Expression) -> HashSet<String> {
    let mut r = Reads::default();
    r.visit_expression(e);
    r.0
}

pub fn names_set(t: &AssignmentTarget) -> HashSet<String> {
    let mut r = Reads::default();
    r.visit_assignment_target(t);
    r.0
}

impl Flow {
    pub fn enter_loop(&mut self, id: u32, items: bool, together: bool) {
        self.scopes.push(Scope::Loop { id, items, together });
    }

    pub fn enter_switch(&mut self) {
        self.scopes.push(Scope::Switch);
    }

    pub fn enter_callback(&mut self) {
        self.scopes.push(Scope::Callback);
    }

    pub fn enter_try(&mut self, id: u32) {
        self.scopes.push(Scope::Try(id));
    }

    pub fn leave(&mut self) {
        if let Some(Scope::Loop { id, .. }) = self.scopes.pop() {
            self.ends.insert(id, self.exits.len());
        }
    }

    /// The loop around this place, when no other one is nearer.
    fn inside(&self) -> Option<u32> {
        self.scopes.iter().rev().find_map(|s| match s {
            Scope::Loop { id, .. } => Some(*id),
            _ => None,
        })
    }

    /// The next step was read.
    pub fn step(&mut self) {
        let around = self.scopes.iter().rev().find_map(|s| if let Scope::Try(t) = s { Some(*t) } else { None });
        self.spots.push(Spot { caught: around, dropped: false, returned: false, exits: self.exits.len() });
        let mut caught = None;
        for s in self.scopes.iter().rev() {
            match *s {
                Scope::Try(t) => caught = caught.or(Some(t)),
                Scope::Loop { id, items, together } => {
                    self.places.push(items.then_some(Place { inside: id, together, caught, unchecked: false }));
                    return;
                }
                _ => {}
            }
        }
        self.places.push(None);
    }

    /// Nothing looks at what this step gives back.
    pub fn unchecked(&mut self, step: usize) {
        self.dropped(step);
        if let Some(Some(p)) = self.places.get_mut(step) {
            p.unchecked = true;
        }
    }

    /// The call stands alone: what the function gives is not used.
    pub fn dropped(&mut self, step: usize) {
        self.spots[step].dropped = true;
    }

    /// The function gives back what these steps gave.
    pub fn hands_back(&mut self, steps: &[usize]) {
        steps.iter().for_each(|&s| self.spots[s].returned = true);
    }

    fn exit(&mut self, leaves: Vec<u32>, caught: Option<u32>, way: Way) {
        self.exits.push(Exit { leaves, caught, way });
    }

    pub fn throws(&mut self) {
        let mut leaves = Vec::new();
        for s in self.scopes.iter().rev() {
            match *s {
                Scope::Try(t) => return self.exit(leaves, Some(t), Way::Throw),
                Scope::Loop { id, .. } => leaves.push(id),
                _ => {}
            }
        }
        self.exit(leaves, None, Way::Throw);
    }

    pub fn returns(&mut self, line: u32) {
        let way = if self.scopes.contains(&Scope::Callback) { Way::Other } else { Way::Return(line) };
        self.leaves(way);
    }

    /// Out of the loops of this function or callback.
    fn leaves(&mut self, way: Way) {
        let own = self.scopes.iter().rev().take_while(|s| **s != Scope::Callback);
        let leaves = own.filter_map(|s| if let Scope::Loop { id, .. } = s { Some(*id) } else { None }).collect();
        self.exit(leaves, None, way);
    }

    pub fn breaks(&mut self, label: bool) {
        // A label names a loop further out, mostly.
        if label {
            return self.leaves(Way::Other);
        }
        let near = self.scopes.iter().rev().find(|s| matches!(s, Scope::Loop { .. } | Scope::Switch));
        if let Some(&Scope::Loop { id, .. }) = near {
            self.exit(vec![id], None, Way::Other);
        }
    }

    pub fn continues(&mut self, line: u32, label: bool) {
        if label { self.leaves(Way::Other) } else { self.continues.push(line) }
    }

    pub fn mark(&self) -> Mark {
        Mark { exits: self.exits.len(), continues: self.continues.len() }
    }

    fn region(&self, start: Mark, line: u32, falls: bool) -> Region {
        let first = self.continues.get(start.continues).copied();
        Region { exits: (start.exits, self.exits.len()), line: first.unwrap_or(line), falls, continues: first.is_some() }
    }

    /// The `catch` of a `try` was read, from `start`.
    pub fn handler(&mut self, id: u32, start: Mark, line: u32, falls: bool) {
        let r = self.region(start, line, falls);
        self.handlers.insert(id, r);
    }

    /// What runs after `of` failed was read, from `start`. None: it is not told apart.
    pub fn check(&mut self, of: Vec<usize>, start: Option<Mark>, line: u32, falls: bool) {
        let region = start.map(|s| self.region(s, line, falls));
        let own = region.as_ref().map_or((0, 0), |r| r.exits);
        self.checks.push(Check { of, inside: self.inside(), region, rest: None, own });
    }

    /// The same for a condition that a failure may meet or not, `!error || known.has(error.code)`: both sides were read,
    /// from `start`. `failure`: where the side is that only a failure leads to.
    pub fn either(&mut self, of: Vec<usize>, start: Mark, failure: Option<(Mark, Mark)>, line: u32, falls: bool) {
        let region = Some(self.region(start, line, falls));
        let own = failure.map_or((0, 0), |(a, b)| (a.exits, b.exits));
        self.checks.push(Check { of, inside: self.inside(), region, rest: None, own });
    }

    /// The block of the last check without a region ends: from `start`, it ran after the failure.
    pub fn rest(&mut self, check: usize, start: Mark, line: u32, falls: bool) {
        let r = self.region(start, line, falls);
        self.checks[check].rest = Some(r);
    }

    /// How many checks were read.
    pub fn checks(&self) -> usize {
        self.checks.len()
    }

    /// The last check, when it was read after the first `known` ones and what runs after its failure is the rest of the
    /// block.
    pub fn open_check(&self, known: usize) -> Option<usize> {
        let last = self.checks.len().checked_sub(1).filter(|&l| l >= known)?;
        let c = &self.checks[last];
        (c.region.is_none() && c.rest.is_none()).then_some(last)
    }

    /// The steps these names come from. None when none of them is known.
    pub fn origin(&self, names: &HashSet<String>) -> Option<Vec<usize>> {
        let mut known = names.iter().filter_map(|n| self.from.get(n)).peekable();
        known.peek()?;
        let mut all: Vec<usize> = known.flatten().copied().collect();
        all.sort_unstable();
        all.dedup();
        Some(all)
    }

    /// `name` now holds what these steps gave. `add`: or what it held before, for an assignment that may not run.
    /// None: a flag, a value that no call gave.
    pub fn holds(&mut self, name: &str, steps: Option<&[usize]>, add: bool) {
        if !add {
            self.from.remove(name);
        }
        if let Some(steps) = steps {
            self.from.entry(name.to_string()).or_default().extend(steps);
        }
    }

    /// Whether the loop around a step goes on when the step fails.
    pub fn goes_on(&self, step: usize) -> Option<GoesOn> {
        let p = (*self.places.get(step)?)?;
        if p.together {
            return Some(GoesOn::at(None));
        }
        let mut checks = self.checks.iter().filter(|c| c.inside == Some(p.inside) && c.of.contains(&step)).peekable();
        if checks.peek().is_none() {
            return match p.caught {
                _ if p.unchecked => Some(GoesOn::unchecked()),
                Some(t) => self.after(self.handlers.get(&t)?, p.inside, step).map(|l| GoesOn::at(Some(l))),
                None => None,
            };
        }
        let lines: Option<Vec<u32>> = checks.map(|c| self.after(c.region.as_ref()?, p.inside, step)).collect();
        Some(GoesOn::at(lines?.first().copied()))
    }

    /// The line after which the loop goes on. None when it may stop.
    fn after(&self, r: &Region, inside: u32, step: usize) -> Option<u32> {
        let mut line = r.line;
        for e in &self.exits[r.exits.0..r.exits.1] {
            if e.leaves.contains(&inside) {
                return None;
            }
            if let Some(t) = e.caught {
                line = self.after(self.handlers.get(&t)?, inside, step)?;
            }
        }
        let end = *self.ends.get(&inside)?;
        let stopped = r.falls && (r.exits.1..end).any(|k| self.stops(k, inside, step));
        (!stopped).then_some(line)
    }

    /// Whether this exit ends the loop, and not for the failure of another step: that says nothing about this one.
    fn stops(&self, k: usize, inside: u32, step: usize) -> bool {
        let e = &self.exits[k];
        !self.of_another(k, step) && (e.leaves.contains(&inside) || e.caught.is_some_and(|t| self.handlers.get(&t).is_none_or(|h| self.after(h, inside, step).is_none())))
    }

    fn of_another(&self, k: usize, step: usize) -> bool {
        self.checks.iter().any(|c| !c.of.contains(&step) && c.own.0 <= k && k < c.own.1)
    }

    /// The same for a call of a function in which a save `fails`. `gives`: the function returns a value.
    pub fn goes_on_after(&self, step: usize, fails: &Fails, gives: bool) -> Option<GoesOn> {
        let p = (*self.places.get(step)?)?;
        let checked = self.checks.iter().any(|c| c.inside == Some(p.inside) && c.of.contains(&step));
        if p.together || (checked && (gives || fails.returns.is_none())) {
            return self.goes_on(step);
        }
        let (mut on, mut sure) = (None, !fails.unknown);
        if let Some(b) = &fails.returns {
            if !gives || self.spots[step].dropped {
                on = Some(GoesOn { line: b.line, unchecked: b.line.is_none(), by: b.by.clone(), sure });
                // A way out further down may belong to the failure. One in the `catch` around the call does not: nothing
                // was thrown.
                let catch = p.caught.and_then(|t| self.handlers.get(&t)).map_or(0..0, |r| r.exits.0..r.exits.1);
                sure &= !(self.spots[step].exits..*self.ends.get(&p.inside)?).any(|k| !catch.contains(&k) && self.stops(k, p.inside, step));
            } else {
                sure = false;
            }
        }
        if fails.throws {
            match self.goes_on(step) {
                Some(g) => on = on.or(Some(g)),
                None if on.is_some() => sure = false,
                None => {}
            }
        }
        match on {
            Some(g) => Some(GoesOn { sure, ..g }),
            None => (!sure).then(|| GoesOn { sure, ..GoesOn::at(None) }),
        }
    }

    /// What a caller of this function sees when a step fails, by how the step itself `fails`. `gives`: the step gives
    /// a value, which can hold the error.
    pub fn seen(&self, step: usize, fails: &Fails, gives: bool) -> Fails {
        let spot = &self.spots[step];
        let checks: Vec<usize> = (0..self.checks.len()).filter(|&i| self.checks[i].of.contains(&step)).collect();
        let mut out = Fails::default();
        if !checks.is_empty() && (gives || fails.returns.is_none()) {
            for (n, &i) in checks.iter().enumerate() {
                let c = &self.checks[i];
                let Some(r) = c.region.as_ref().or(c.rest.as_ref()) else {
                    out.add(Fails::unknown());
                    continue;
                };
                // A later check of the same error decides what this one leaves open.
                let later = checks[n + 1..].iter().any(|&k| {
                    let l = &self.checks[k];
                    l.region.as_ref().or(l.rest.as_ref()).is_some_and(|l| l.exits.0 >= r.exits.1)
                });
                out.add(self.out_of(r, step, later));
            }
            return out;
        }
        out.unknown = fails.unknown;
        if fails.throws {
            match spot.caught {
                Some(t) => out.add(self.handled(t, step)),
                None => out.throws = true,
            }
        }
        if let Some(b) = &fails.returns {
            if !gives || spot.dropped {
                out.add(Fails { returns: Some(Back { handed: false, ..b.clone() }), ..Default::default() });
            } else if spot.returned {
                out.add(Fails::back(b.line, true));
                out.returns.iter_mut().for_each(|r| r.by = r.by.take().or(b.by.clone()));
                out.unknown |= (spot.exits..self.exits.len()).any(|k| self.throws_out(k, step));
            } else {
                // Not known who looks at it. If that throws, the `catch` around it has it.
                match spot.caught.map(|t| self.handled(t, step)) {
                    Some(h) if !h.throws => out.add(h),
                    _ => out.unknown = true,
                }
            }
        }
        out
    }

    fn handled(&self, handler: u32, step: usize) -> Fails {
        self.handlers.get(&handler).map_or_else(Fails::unknown, |r| self.out_of(r, step, false))
    }

    /// Whether this exit throws out of the function, and not for the failure of another step.
    fn throws_out(&self, k: usize, step: usize) -> bool {
        let e = &self.exits[k];
        e.way == Way::Throw && !self.of_another(k, step) && e.caught.is_none_or(|t| self.handled(t, step).throws)
    }

    /// Where the code that runs after a failure leads. `later`: another check has the rest.
    fn out_of(&self, r: &Region, step: usize, later: bool) -> Fails {
        let mut out = Fails::default();
        let mut on = r.falls || r.continues;
        for e in &self.exits[r.exits.0..r.exits.1] {
            match (e.way, e.caught) {
                (Way::Return(line), _) => out.add(Fails::back(Some(line), false)),
                (Way::Throw, None) => out.throws = true,
                (Way::Throw, Some(t)) => out.add(self.handled(t, step)),
                (Way::Other, _) => on = true,
            }
        }
        if on && !later {
            let after = r.exits.1..self.exits.len();
            out.throws |= after.clone().any(|k| self.throws_out(k, step));
            if self.open_end || after.clone().any(|k| matches!(self.exits[k].way, Way::Return(_))) {
                out.add(Fails::back(Some(r.line), false));
            }
        }
        out
    }
}
