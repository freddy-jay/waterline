//! Whether a loop goes on with the next item after the save of one item failed: a `continue`, a `catch` inside the loop,
//! or a result that nobody checks. It says so only when the source shows it: with a way out of the loop that may belong
//! to the failure, or a check it does not follow, it says nothing.

use std::collections::{HashMap, HashSet};

use oxc_ast::ast::*;
use oxc_ast_visit::Visit;

/// The loop goes on after a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GoesOn {
    /// The line that lets it: the `continue`, the check without a way out, or the `catch`.
    pub line: Option<u32>,
    /// The call gives its error back, and nothing looks at it.
    pub unchecked: bool,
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
}

/// The code that runs after a failure.
struct Region {
    exits: (usize, usize),
    line: u32,
    /// Its end is reached, so the rest of the loop runs too.
    falls: bool,
}

/// `if (error) ...`
struct Check {
    /// The steps the error may come from.
    of: Vec<usize>,
    inside: Option<u32>,
    /// None when the code after the failure is not told apart from the rest.
    region: Option<Region>,
}

#[derive(Clone, Copy)]
struct Place {
    inside: u32,
    together: bool,
    caught: Option<u32>,
    unchecked: bool,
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
    pub fn in_loop(&self) -> bool {
        self.scopes.iter().any(|s| matches!(s, Scope::Loop { .. }))
    }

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
        if let Some(Some(p)) = self.places.get_mut(step) {
            p.unchecked = true;
        }
    }

    fn exit(&mut self, leaves: Vec<u32>, caught: Option<u32>) {
        if !leaves.is_empty() || caught.is_some() {
            self.exits.push(Exit { leaves, caught });
        }
    }

    pub fn throws(&mut self) {
        let mut leaves = Vec::new();
        for s in self.scopes.iter().rev() {
            match *s {
                Scope::Try(t) => return self.exit(leaves, Some(t)),
                Scope::Loop { id, .. } => leaves.push(id),
                _ => {}
            }
        }
        self.exit(leaves, None);
    }

    pub fn returns(&mut self) {
        let own = self.scopes.iter().rev().take_while(|s| **s != Scope::Callback);
        let leaves = own.filter_map(|s| if let Scope::Loop { id, .. } = s { Some(*id) } else { None }).collect();
        self.exit(leaves, None);
    }

    pub fn breaks(&mut self, label: bool) {
        // A label names a loop further out, mostly.
        if label {
            return self.returns();
        }
        let near = self.scopes.iter().rev().find(|s| matches!(s, Scope::Loop { .. } | Scope::Switch));
        if let Some(&Scope::Loop { id, .. }) = near {
            self.exit(vec![id], None);
        }
    }

    pub fn continues(&mut self, line: u32, label: bool) {
        if label { self.returns() } else { self.continues.push(line) }
    }

    pub fn mark(&self) -> Mark {
        Mark { exits: self.exits.len(), continues: self.continues.len() }
    }

    fn region(&self, start: Mark, line: u32, falls: bool) -> Region {
        Region { exits: (start.exits, self.exits.len()), line: self.continues.get(start.continues).copied().unwrap_or(line), falls }
    }

    /// The `catch` of a `try` was read, from `start`.
    pub fn handler(&mut self, id: u32, start: Mark, line: u32, falls: bool) {
        let r = self.region(start, line, falls);
        self.handlers.insert(id, r);
    }

    /// What runs after `of` failed was read, from `start`. None: it is not told apart.
    pub fn check(&mut self, of: Vec<usize>, start: Option<Mark>, line: u32, falls: bool) {
        let region = start.map(|s| self.region(s, line, falls));
        self.checks.push(Check { of, inside: self.inside(), region });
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
            return Some(GoesOn::default());
        }
        let mut checks = self.checks.iter().filter(|c| c.inside == Some(p.inside) && c.of.contains(&step)).peekable();
        if checks.peek().is_none() {
            return match p.caught {
                _ if p.unchecked => Some(GoesOn { line: None, unchecked: true }),
                Some(t) => self.after(self.handlers.get(&t)?, p.inside, step).map(|l| GoesOn { line: Some(l), unchecked: false }),
                None => None,
            };
        }
        let lines: Option<Vec<u32>> = checks.map(|c| self.after(c.region.as_ref()?, p.inside, step)).collect();
        Some(GoesOn { line: lines?.first().copied(), unchecked: false })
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
        let stops = |k: usize| {
            let e = &self.exits[k];
            e.leaves.contains(&inside) || e.caught.is_some_and(|t| self.handlers.get(&t).is_none_or(|h| self.after(h, inside, step).is_none()))
        };
        // Another step's own failure says nothing about this one.
        let other = |k: usize| self.checks.iter().any(|c| !c.of.contains(&step) && c.region.as_ref().is_some_and(|r| r.exits.0 <= k && k < r.exits.1));
        let stopped = r.falls && (r.exits.1..end).any(|k| !other(k) && stops(k));
        (!stopped).then_some(line)
    }
}
