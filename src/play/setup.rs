//! What the files set up before anything is called: the state of the store, and the values at the top of the files. It is
//! the same on every way through a function, so it is made once and copied for each. Making it again on each took most of
//! the steps of a function that uses a client or a session.
//!
//! Only what asks nothing: a value with a condition that could go both ways is made anew on each way, as part of it.

use std::rc::Rc;

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use super::code::Module;
use super::value::*;
use super::{Code, Mode, Place, Play, Scope, Send, Slot};

/// A value at the top of a file: the file, and its name.
type Name = (String, String);

#[derive(Default)]
pub struct Setup<'a> {
    /// The store it is for. None: nothing was made yet.
    of: Option<Option<Name>>,
    heap: Vec<Obj<'a>>,
    scopes: Vec<Scope<'a>>,
    modules: Vec<Rc<Module<'a>>>,
    tops: HashMap<(usize, String), Val<'a>>,
    state: Option<Val<'a>>,
    /// The values that were tried: they are in `tops`, or ask something.
    tried: HashSet<Name>,
    /// Those that the last way needed, for the next one to make.
    left: Vec<Name>,
}

fn store_of(place: &Place) -> Option<Name> {
    match place {
        Place::Store { file, name, .. } => Some((file.clone(), name.clone())),
        Place::Device { .. } => None,
    }
}

/// Whether nothing was asked, sent or written: then it is the same on every way.
fn is_plain(p: &Play) -> bool {
    p.choices.is_empty() && p.sends.is_empty() && p.history.is_empty() && !p.unsure && !p.handed && p.moved.is_none() && p.steps < super::STEPS
}

impl<'a, 'c, 'r> Play<'a, 'c, 'r> {
    /// A play with what the files set up, and three items in the queue.
    pub(super) fn ready(code: &'c Code<'a, 'r>, place: &'c Place, slot: &'c Slot, mode: Mode, fails: Option<&'c Send>, trace: Vec<bool>) -> Self {
        let mut p = Play::new(code, place, slot, mode, fails, trace);
        let of = store_of(place);
        if code.setup.borrow().of.as_ref() != Some(&of) {
            let mut first = Play::new(code, place, slot, Mode::Well, None, Vec::new());
            first.state = first.made();
            *code.setup.borrow_mut() = if is_plain(&first) { Setup { of: Some(of), ..first.setup() } } else { Setup { of: Some(of), ..Setup::default() } };
        }
        let left = std::mem::take(&mut code.setup.borrow_mut().left);
        if !left.is_empty() && !p.keep(&left) && left.len() > 1 {
            // One of them asks something: the others one by one.
            for n in &left {
                p.keep(std::slice::from_ref(n));
            }
        }
        p.start_from(&code.setup.borrow());
        p.fill();
        p
    }

    fn start_from(&mut self, s: &Setup<'a>) {
        self.heap.clone_from(&s.heap);
        self.scopes.clone_from(&s.scopes);
        self.modules.clone_from(&s.modules);
        self.tops.clone_from(&s.tops);
        self.state.clone_from(&s.state);
    }

    fn setup(self) -> Setup<'a> {
        Setup { heap: self.heap, scopes: self.scopes, modules: self.modules, tops: self.tops, state: self.state, ..Setup::default() }
    }

    /// Notes the values at the top of the files that this way needed.
    pub(super) fn learn(&self) {
        let mut s = self.code.setup.borrow_mut();
        let mut new: Vec<Name> = self.tops.keys().map(|(m, name)| (self.modules[*m].path.clone(), name.clone())).filter(|n| !s.tried.contains(n)).collect();
        new.sort();
        s.tried.extend(new.iter().cloned());
        s.left = new;
    }

    /// Makes these values for all ways, when none of them asks anything.
    fn keep(&self, names: &[Name]) -> bool {
        let mut one = Play::new(self.code, self.place, self.slot, Mode::Well, None, Vec::new());
        one.start_from(&self.code.setup.borrow());
        for (file, name) in names {
            let m = one.enter(self.code.module(file));
            one.top(m, name);
        }
        let plain = is_plain(&one);
        if plain {
            let mut s = self.code.setup.borrow_mut();
            let kept = std::mem::take(&mut *s);
            *s = Setup { of: kept.of, tried: kept.tried, ..one.setup() };
        }
        plain
    }
}
