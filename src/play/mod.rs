//! Plays a function that sends from a queue, with three items in it, and lets the send of the second one fail: what is
//! left in the queue afterwards says what the code does with an item that did not arrive. The source is not run: each
//! value is known, or it is unknown and remembers what it was made from (`value`). Where a condition depends on
//! something unknown, both ways are played.
//!
//! It knows Zustand stores, the storages of the device, `fetch`, axios, Supabase and the calls that `saves` knows. When
//! something else gets hold of the queue, the answer is that it is not clear, never a guess.

mod builtin;
mod calls;
mod code;
mod eval;
mod run;
mod setup;
mod value;

use std::rc::Rc;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

use crate::parse::js_text;
use crate::values::Text;
pub use code::{Code, Found, Guess, Top};
use code::Module;
use value::*;

/// How many ways through the code are played, and how much of it on each.
const WAYS: usize = 96;
const CONTEXTS: u8 = 2;
const STEPS: usize = 12_000;
/// How much is played of one call of `leaves`, all ways together: a long function that writes many things has too many.
pub const BUDGET: usize = 60_000;
/// How many calls deep, and how many times around a loop that says no end.
const DEPTH: usize = 24;
/// How much is played of one call of `play`, all ways together, and of all those with the same `Code`: a long function
/// that sends many things would take seconds, and its answer would not be clear.
const PLAY: usize = 60_000;
const ALL: usize = 300_000;
const ROUNDS: usize = 24;
/// How long a list may get.
const MANY: usize = 512;

/// Where the queue is kept.
pub enum Place {
    /// The store, by its file and name, and the part of it that waits, when that is told.
    Store { file: String, name: String, part: Option<String> },
    /// The key, and the places (file, byte) that use it.
    Device { key: Text, uses: HashSet<(String, u32)> },
}

/// How the send fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Mode {
    Well,
    /// No connection, or the answer was lost.
    NoAnswer,
    /// 500 to 599.
    Server,
    /// 400 to 499, or an error of the database.
    Refused,
}

enum Stop<'a> {
    Throw(Val<'a>),
    /// Too long, or something this does not play.
    Abort,
}

type Got<'a> = Result<Val<'a>, Stop<'a>>;

/// Where an item is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum State {
    Gone,
    /// In the queue, with what was changed in it.
    There(String),
    /// In another part of the same store.
    Moved(String),
    Unsure,
}

/// A condition that could go both ways.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Choice {
    pub file: String,
    pub line: u32,
    /// As written.
    pub text: String,
    pub took: bool,
    /// It has to do with the failure.
    after: bool,
    /// It has to do with an item of the queue.
    of_item: bool,
}

/// One send of what is in the queue.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Send {
    pub file: String,
    pub line: u32,
    at: u32,
    /// `insert`, `upsert`, `POST`, or the name of the database function.
    pub verb: String,
}

/// How one way through the code ended.
#[derive(Debug, Clone)]
pub struct End {
    pub states: [State; 3],
    /// The items that arrived, as bits.
    pub sent: u8,
    pub choices: Vec<Choice>,
    /// The line of the function that put each item where it is.
    lines: [Option<u32>; 3],
    /// Another key on the device that the failed item was saved under.
    pub moved: Option<String>,
    /// Something this does not play had the item or the queue.
    pub unsure: bool,
    /// The item was sent again to the same place after it failed, and that went well.
    pub arrived: bool,
    /// The item was taken out after a send that is not from this part (`Slot::not_its`).
    pub by_other: bool,
}

impl End {
    pub fn line_of(&self, item: usize) -> Option<u32> {
        self.lines[item]
    }
}

impl Choice {
    /// The same condition, gone the other way. Asked about an item, it is another one than about something else:
    /// `(id) => !ids.includes(id)` in an action that is called for two lists.
    pub fn is_opposite(&self, o: &Choice) -> bool {
        self.took != o.took && self.of_item == o.of_item && self.line == o.line && self.text == o.text && self.file == o.file
    }

    /// It has to do with the failure, or comes after it.
    pub fn is_after(&self) -> bool {
        self.after
    }

    pub fn is_of_item(&self) -> bool {
        self.of_item
    }
}

/// What waits, in one play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    /// The part of the store. None for a key on the device, or for all of the store.
    pub key: Option<String>,
    /// No list: a mark, or one value.
    single: bool,
    /// Kept by key: `{}` at the start.
    by_key: bool,
    /// Nothing waits in it.
    empty: bool,
    /// The sends that are not from this part: each always goes well.
    pub not_its: Vec<Send>,
}

pub struct Played {
    /// Where the items were before.
    pub start: [State; 3],
    pub ends: Vec<End>,
    /// Not every way was played.
    pub cut: bool,
}

/// Where a condition is, or what it says.
#[derive(PartialEq, Eq, Hash)]
enum Asked {
    At(u32),
    Text(String),
}

#[derive(Clone)]
struct Scope<'a> {
    vars: HashMap<&'a str, Val<'a>>,
    up: Option<usize>,
    module: usize,
}

struct Play<'a, 'c, 'r> {
    code: &'c Code<'a, 'r>,
    place: &'c Place,
    slot: &'c Slot,
    mode: Mode,
    /// The send that fails. None: the first one that has the item.
    fails: Option<&'c Send>,
    heap: Vec<Obj<'a>>,
    scopes: Vec<Scope<'a>>,
    modules: Vec<Rc<Module<'a>>>,
    tops: HashMap<(usize, String), Val<'a>>,
    /// The state of the store, or what is under the key.
    state: Option<Val<'a>>,
    /// Which way the first conditions go. The ones after them hold.
    trace: Vec<bool>,
    chosen: HashMap<(usize, Asked, bool), bool>,
    choices: Vec<Choice>,
    /// With `asks`: whether the queue was written before each of them.
    written: Vec<bool>,
    steps: usize,
    running: Vec<usize>,
    /// In an optional chain, where nothing has nothing in it.
    chain: usize,
    sent: u8,
    sends: Vec<Send>,
    failed: Option<Send>,
    /// Where that one went, and whether another send of the item to the same place went well after it.
    failed_at: String,
    arrived: bool,
    /// The last send of the second item was not from this part, and it was taken out after such a one.
    other_sent: bool,
    by_other: bool,
    /// No send is played: a test of an item in the queue goes both ways too.
    asks: bool,
    /// The other lists of the store that were filled (`Guess::Records`), each with where it is.
    others: Vec<(Rc<str>, usize)>,
    /// What the call was given is not in the queue.
    new: bool,
    /// The most that waited at once.
    most: usize,
    unsure: bool,
    /// The call that is waited for: `await f(id)`, `f(id).then(...)`.
    waits: Option<Span>,
    /// With `asks`: the items that something was given to do, by a function that this one was given itself, and was waited
    /// for while they were in the queue. As bits.
    passed: u8,
    /// With `asks`: the functions that ran when an item left the queue, each with that item.
    took: Vec<(u8, usize)>,
    /// The item was given to something this does not play, after its send failed.
    handed: bool,
    moved: Option<String>,
    history: Vec<(u32, [State; 3])>,
    /// The function that is played: its module and lines, and the line it is at.
    own: (usize, Span),
    at: u32,
}

/// Plays something with one part of the queue filled. Also gives the sends that had the item.
///
/// Not every combination of the unknown conditions is played: each condition goes both ways, in two contexts at most.
pub fn play<'a>(code: &Code<'a, '_>, place: &Place, call: Call, mode: Mode, fails: Option<&Send>, slot: &Slot) -> (Played, Vec<Send>) {
    let mut out = Played { start: [BEFORE, FAILS, AFTER].map(|_| State::Unsure), ends: Vec::new(), cut: false };
    let mut sends: Vec<Send> = Vec::new();
    let (mut steps, mut short) = (0, false);
    out.cut = each_way(|trace| {
        if steps > code.most.get() || code.played.get() > ALL {
            short = true;
            return Default::default();
        }
        let mut p = Play::ready(code, place, slot, mode, fails, trace);
        out.start = p.states();
        out.ends.extend(p.once(call));
        p.learn();
        steps += p.steps;
        code.played.set(code.played.get() + p.steps);
        for s in p.sends {
            if !sends.contains(&s) {
                sends.push(s);
            }
        }
        (p.choices, Vec::new())
    });
    out.cut |= short;
    (out, sends)
}

/// What is called: a function of a file, or an action of the store.
#[derive(Clone, Copy)]
pub enum Call<'x> {
    Function { file: &'x str, name: &'x str },
    Action(&'x str),
}

/// What one way through a function did to what waits.
pub struct Left {
    /// Where each item was, and where it is now.
    pub before: [State; 3],
    pub after: [State; 3],
    /// How many there are now. None when it does not tell.
    pub count: Option<usize>,
    /// Something was put in, also when it went again.
    pub grew: bool,
    /// The line that wrote it last.
    pub line: Option<u32>,
    pub choices: Vec<Choice>,
    pub unsure: bool,
    /// The items that were sent, as bits.
    sent: u8,
    /// Those that went to a function that this one was given: `cancel(id).then(() => remove(id))`. It may send them.
    passed: u8,
    /// The functions that ran when an item left the queue, by where they are in memory, each with that item.
    took: Vec<(u8, usize)>,
}

impl Left {
    /// Something that was in the queue was sent.
    pub fn has_sent(&self) -> bool {
        self.sent != 0
    }

    /// All that is not in the queue any more was sent, so it is not lost.
    pub fn only_sent_ones_left(&self) -> bool {
        self.has_sent() && self.all_gone_in(self.sent)
    }

    /// Something was taken out.
    pub fn takes_out(&self) -> bool {
        !self.unsure && !self.all_gone_in(0)
    }

    /// All that is not in the queue any more was sent, or went to a function that may do that.
    pub fn may_have_sent(&self) -> bool {
        self.all_gone_in(self.sent | self.passed)
    }

    /// One that nothing was asked to send was taken out while the function `name` ran.
    pub fn took_unsent_in(&self, code: &Code, file: &str, name: &str) -> bool {
        code.body_of(file, name).is_some_and(|b| self.took.iter().any(|&(i, f)| f == b && (self.sent | self.passed) & bit(i) == 0))
    }

    fn all_gone_in(&self, items: u8) -> bool {
        ITEMS.iter().zip(&self.after).all(|(&i, s)| !matches!(s, State::Gone | State::Moved(_)) || items & bit(i) != 0)
    }
}

/// Calls something that writes to the queue, and says what it leaves. Its first argument is the second item, or its id, or
/// with `new` something that is not in the queue.
pub fn leaves<'a>(code: &Code<'a, '_>, place: &Place, call: Call, slot: &Slot, new: bool) -> Vec<Left> {
    leaves_until(code, place, call, slot, new, |_| false)
}

/// The same, and no more ways than it takes until `done` says so.
pub fn leaves_until<'a>(code: &Code<'a, '_>, place: &Place, call: Call, slot: &Slot, new: bool, done: impl Fn(&Left) -> bool) -> Vec<Left> {
    let mut out: Vec<Left> = Vec::new();
    let mut steps = 0;
    let mut stop = false;
    each_way(|trace| {
        if steps > BUDGET || stop {
            return Default::default();
        }
        let mut p = Play::ready(code, place, slot, Mode::Well, None, trace);
        let (before, many) = (p.states(), p.count());
        p.asks = true;
        p.new = new;
        let Some(unsure) = p.call_it(call, new) else { return Default::default() };
        steps += p.steps;
        code.played.set(code.played.get() + p.steps);
        let (after, now) = (p.states(), p.count());
        out.push(Left { before, after, count: now, grew: now > many || many.is_some_and(|n| p.most > n), line: p.history.last().map(|h| h.0), choices: p.choices.clone(), unsure, sent: p.sent, passed: p.passed, took: std::mem::take(&mut p.took) });
        stop = out.last().is_some_and(&done);
        p.learn();
        (p.choices, p.written)
    });
    out
}

/// Plays each unknown condition both ways. `one` plays with the first conditions told, and gives all it met. Says
/// whether some were left out. With each condition it may say whether the queue was written by then: what follows a write is
/// another matter than the same condition without it.
fn each_way(mut one: impl FnMut(Vec<bool>) -> (Vec<Choice>, Vec<bool>)) -> bool {
    let mut known: HashMap<(Choice, bool, bool), u8> = HashMap::default();
    let mut left: Vec<Vec<bool>> = vec![Vec::new()];
    let mut ways = 0;
    while let Some(trace) = left.pop() {
        ways += 1;
        if ways > WAYS {
            return true;
        }
        let told = trace.len();
        let (choices, written) = one(trace);
        for (i, c) in choices.iter().enumerate().skip(told) {
            let times = known.entry((c.clone(), !c.took, written.get(i).copied().unwrap_or_default())).or_default();
            *times += 1;
            if *times <= CONTEXTS {
                left.push(choices[..i].iter().map(|c| c.took).chain([!c.took]).collect());
            }
        }
    }
    false
}

impl Slot {
    /// The same, with nothing in it. The other lists of the store still have their records (`Guess::Records`).
    pub fn emptied(&self) -> Slot {
        Slot { empty: true, ..self.clone() }
    }

    /// It holds a list, or may.
    pub fn is_list(&self) -> bool {
        !self.single
    }
}

/// The parts of the queue that may hold what waits.
pub fn slots(code: &Code, place: &Place) -> Vec<Slot> {
    let Place::Store { part, .. } = place else { return if code.guess == Guess::Key { Vec::new() } else { vec![Slot { key: None, single: false, by_key: false, empty: false, not_its: Vec::new() }] } };
    let none = Slot { key: None, single: true, by_key: false, empty: false, not_its: Vec::new() };
    let mut p = Play::new(code, place, &none, Mode::Well, None, Vec::new());
    let Some(Val::Obj(state)) = p.made() else { return Vec::new() };
    let one = |(k, v): &(Rc<str>, Val)| {
        let (list, empty) = if let Val::Obj(o) = v { (p.heap[*o].holds_many(), p.heap[*o].props.is_empty()) } else { (false, false) };
        Slot { key: Some(k.to_string()), single: !list && !empty, by_key: !list && empty, empty: false, not_its: Vec::new() }
    };
    let data: Vec<Slot> = p.heap[state].props.iter().filter(|(_, v)| !matches!(v, Val::Func(_) | Val::Native(_))).map(one).filter(|s| s.by_key || code.guess != Guess::Key).collect();
    match part {
        Some(part) => data.into_iter().filter(|s| s.key.as_ref() == Some(part)).collect(),
        None if data.iter().any(|s| !s.single) => data.into_iter().filter(|s| !s.single).collect(),
        None if code.guess == Guess::Key => Vec::new(),
        None => vec![none],
    }
}

/// The actions of the store, each with its line.
pub fn actions(code: &Code, place: &Place) -> Vec<(String, u32)> {
    let Place::Store { file, .. } = place else { return Vec::new() };
    let none = Slot { key: None, single: true, by_key: false, empty: false, not_its: Vec::new() };
    let mut p = Play::new(code, place, &none, Mode::Well, None, Vec::new());
    let Some(Val::Obj(state)) = p.made() else { return Vec::new() };
    let module = code.module(file);
    let line = |v: &Val| if let Val::Func(f) = v { Some(module.line(f.params.span.start)) } else { None };
    p.heap[state].props.iter().filter_map(|(k, v)| Some((k.to_string(), line(v)?))).collect()
}

fn unquoted(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl<'a, 'c, 'r> Play<'a, 'c, 'r> {
    fn new(code: &'c Code<'a, 'r>, place: &'c Place, slot: &'c Slot, mode: Mode, fails: Option<&'c Send>, trace: Vec<bool>) -> Self {
        Play {
            code,
            place,
            slot,
            mode,
            fails,
            heap: Vec::new(),
            scopes: Vec::new(),
            modules: Vec::new(),
            tops: HashMap::default(),
            state: None,
            trace,
            chosen: HashMap::default(),
            choices: Vec::new(),
            written: Vec::new(),
            steps: 0,
            running: Vec::new(),
            chain: 0,
            sent: 0,
            sends: Vec::new(),
            failed: None,
            failed_at: String::new(),
            arrived: false,
            other_sent: false,
            by_other: false,
            asks: false,
            others: Vec::new(),
            new: false,
            most: 0,
            unsure: false,
            waits: None,
            passed: 0,
            took: Vec::new(),
            handed: false,
            moved: None,
            history: Vec::new(),
            own: (usize::MAX, Span::default()),
            at: 0,
        }
    }

    /// The function `name`, as the one that is played.
    fn function_of(&mut self, file: &str, name: &str) -> Option<Val<'a>> {
        let m = self.enter(self.code.module(file));
        let span = match self.modules[m].tops.get(name)? {
            Top::Function(f) => f.span,
            Top::Class(c) => c.span,
            Top::Enum(e) => e.span,
            Top::Variable(d) => d.span,
            Top::Expr(e) => e.span(),
        };
        self.own = (m, span);
        self.at = self.modules[m].line(span.start);
        Some(self.top(m, name)).filter(|f| matches!(f, Val::Func(_)))
    }

    /// What is called, and where it stands for the lines.
    fn started(&mut self, call: Call) -> Option<Val<'a>> {
        let name = match call {
            Call::Function { file, name } => return self.function_of(file, name),
            Call::Action(name) => name,
        };
        let Some(Val::Obj(at)) = self.state else { return None };
        let f = self.heap[at].get(name).filter(|f| matches!(f, Val::Func(_)))?.clone();
        if let (Place::Store { file, .. }, Val::Func(f)) = (self.place, &f) {
            let m = self.enter(self.code.module(file));
            let end = match f.body {
                Body::Block(b) => b.last().map(|s| s.span().end),
                Body::Expr(e) => Some(e.span().end),
                Body::None => None,
            };
            self.own = (m, Span::new(f.params.span.start, end.unwrap_or(f.params.span.end)));
            self.at = self.modules[m].line(f.params.span.start);
        }
        Some(f)
    }

    /// Calls it with something given. Says whether it is unsure what it did; None when there is no such function.
    fn call_it(&mut self, call: Call, new: bool) -> Option<bool> {
        let f = self.started(call)?;
        let given = Val::Term(Rc::new(Term { item: if new { NEW } else { FAILS }, made: GIVEN.into(), id: true }));
        let out = self.apply(&f, vec![given, Val::unknown(), Val::unknown(), Val::unknown()], None);
        Some(matches!(out, Err(Stop::Abort)) || self.unsure)
    }

    /// None when nothing of the queue was sent on this way.
    fn once(&mut self, call: Call) -> Option<End> {
        let f = self.started(call)?;
        // What it is given is not known: `flush(userId)`. A default value counts.
        let given = match &f {
            Val::Func(f) => f.params.items.iter().map(|p| match self.code.guess {
                _ if p.initializer.is_some() => Val::Undef,
                Guess::Key => Val::Term(Rc::new(Term { item: FAILS, made: GIVEN.into(), id: true })),
                _ => Val::unknown(),
            }).collect(),
            _ => Vec::new(),
        };
        let out = self.apply(&f, given, None);
        let stopped = matches!(out, Err(Stop::Abort));
        let (states, states_sure) = (self.states(), !stopped);
        let lines = [0, 1, 2].map(|i| self.history.iter().rev().take_while(|h| h.1[i] == states[i]).last().map(|h| h.0));
        if self.failed.is_none() && (self.mode != Mode::Well || self.sent & bit(FAILS) == 0) {
            return None;
        }
        Some(End { states, sent: self.sent, moved: self.moved.take(), choices: self.choices.clone(), lines, unsure: self.unsure || !states_sure || self.handed, arrived: self.arrived, by_other: self.by_other })
    }

    fn enter(&mut self, m: Rc<Module<'a>>) -> usize {
        if let Some(i) = self.modules.iter().position(|o| o.path == m.path) {
            return i;
        }
        let i = self.modules.len();
        self.modules.push(m);
        i
    }

    fn put(&mut self, o: Obj<'a>) -> Val<'a> {
        self.heap.push(o);
        Val::Obj(self.heap.len() - 1)
    }

    fn list(&mut self, items: Vec<Val<'a>>) -> Val<'a> {
        self.put(Obj::list(Kind::List, items))
    }

    fn items(&mut self) -> Vec<Val<'a>> {
        ITEMS.iter().map(|&i| self.put(Obj { item: Some(i), ..Obj::new(Kind::Plain) })).collect()
    }

    /// Puts three items in the queue.
    fn fill(&mut self) {
        if matches!(self.place, Place::Device { .. }) {
            let items = self.items();
            let kept = self.put(Obj::list(Kind::Kept, items));
            self.state = Some(self.put_json(kept));
            return;
        }
        if self.state.is_none() {
            self.state = self.made();
        }
        let Some(state) = self.state.clone() else { return };
        let Val::Obj(at) = state else { return };
        match (&self.slot.key, self.slot.single) {
            (Some(key), false) => {
                let items = if self.slot.empty { Vec::new() } else { self.items() };
                let kept = self.put(Obj::list(Kind::Kept, items));
                self.heap[at].put(key, kept);
                if self.code.guess == Guess::Records {
                    self.fill_others(at, key);
                }
            }
            _ => {
                for p in &mut self.heap[at].props {
                    if !matches!(p.1, Val::Func(_) | Val::Native(_)) {
                        p.1 = Val::Term(Rc::new(Term { item: FAILS, made: p.0.to_string(), id: false }));
                    }
                }
            }
        }
    }

    /// The other lists of the store hold the records of the same items: `orders.find((o) => o.id === id)` for an id that
    /// waits in `dirty`.
    fn fill_others(&mut self, state: usize, key: &str) {
        let empty = |v: &Val| matches!(v, Val::Obj(o) if self.heap[*o].list.is_empty() && self.heap[*o].props.is_empty() && self.heap[*o].open.is_none());
        let others: Vec<Rc<str>> = self.heap[state].props.iter().filter(|(k, v)| **k != *key && empty(v)).map(|p| p.0.clone()).collect();
        for k in others {
            let items = self.items();
            let kept = self.put(Obj::list(Kind::Kept, items));
            self.others.push((k.clone(), self.heap.len() - 1));
            self.heap[state].put(&k, kept);
        }
    }

    /// Whether another list of the store has only the record of an item that it had, also when it lost others since.
    fn is_as_filled(&self, key: &str, v: &Val<'a>, item: u8) -> bool {
        let Some((_, filled)) = self.others.iter().find(|o| *o.0 == *key) else { return false };
        let had = |v: &Val| matches!(v, Val::Obj(o) if self.heap[*filled].list.iter().any(|f| matches!(f, Val::Obj(f) if f == o)));
        let Val::Obj(at) = v else { return false };
        let mut of = self.heap[*at].list.iter().filter(|v| self.is_of(v, item));
        self.heap[*at].holds_many() && of.next().is_none_or(had) && of.next().is_none()
    }

    fn put_json(&mut self, v: Val<'a>) -> Val<'a> {
        self.put(Obj::list(Kind::Json, vec![v]))
    }

    /// The state the store starts with.
    fn made(&mut self) -> Option<Val<'a>> {
        let Place::Store { file, name, .. } = self.place else { return None };
        let m = self.enter(self.code.module(file));
        let e = match self.modules[m].tops.get(name)? {
            Top::Variable(d) => d.init.as_ref()?,
            Top::Expr(e) => e,
            _ => return None,
        };
        let env = self.scope(None, m);
        let out = self.creator(e, env, 0)?;
        self.fill_empty(&out);
        matches!(out, Val::Obj(_)).then_some(out)
    }

    /// `{ user: null }`: what is empty when the app starts gets its value while it runs, so it is not known.
    fn fill_empty(&mut self, v: &Val<'a>) {
        if let Val::Obj(at) = v {
            for p in &mut self.heap[*at].props {
                if matches!(p.1, Val::Null | Val::Undef) {
                    p.1 = Val::unknown();
                }
            }
        }
    }

    /// The state of `create(persist((set, get) => ({ ... })))`.
    fn creator(&mut self, e: &'a Expression<'a>, env: usize, depth: u8) -> Option<Val<'a>> {
        if depth > 8 {
            return None;
        }
        match e.get_inner_expression() {
            Expression::CallExpression(c) if c.callee_name() == Some("combine") => {
                let first = self.eval(c.arguments.first()?.as_expression()?, env).ok()?;
                let rest = self.creator(c.arguments.get(1)?.as_expression()?, env, depth + 1)?;
                self.merged(&first, &rest)
            }
            Expression::CallExpression(c) => self.creator(c.arguments.first()?.as_expression()?, env, depth + 1),
            e => {
                let f = self.eval(e, env).ok()?;
                let given = vec![Val::Native(Rc::new(Native::Set)), Val::Native(Rc::new(Native::Get)), Val::Native(Rc::new(Native::Store))];
                if matches!(f, Val::Func(_)) { self.apply(&f, given, None).ok() } else { Some(f) }
            }
        }
    }

    fn merged(&mut self, a: &Val<'a>, b: &Val<'a>) -> Option<Val<'a>> {
        let (Val::Obj(a), Val::Obj(b)) = (a, b) else { return None };
        let mut out = self.heap[*a].clone();
        for (k, v) in self.heap[*b].props.clone() {
            out.put(&k, v);
        }
        Some(self.put(out))
    }

    fn scope(&mut self, up: Option<usize>, module: usize) -> usize {
        self.scopes.push(Scope { vars: HashMap::default(), up, module });
        self.scopes.len() - 1
    }

    fn inner(&mut self, env: usize) -> usize {
        let module = self.scopes[env].module;
        self.scope(Some(env), module)
    }

    /// The value of a name at the top of a file.
    fn top(&mut self, m: usize, name: &str) -> Val<'a> {
        let module = self.modules[m].clone();
        if matches!(self.place, Place::Store { file, name: n, .. } if *file == module.path && n == name) {
            return Val::Native(Rc::new(Native::Store));
        }
        let key = (m, name.to_string());
        if let Some(v) = self.tops.get(&key) {
            return v.clone();
        }
        // For one that needs itself.
        self.tops.insert(key.clone(), Val::unknown());
        let env = self.scope(None, m);
        let v = match module.tops.get(name) {
            Some(Top::Function(f)) => self.function(f, env),
            Some(Top::Class(c)) => Val::Native(Rc::new(Native::Class(c, env))),
            Some(Top::Enum(e)) => {
                let mut o = Obj::new(Kind::Plain);
                for x in &e.body.members {
                    let name = js_text(x.id.static_name());
                    let v = x.initializer.as_ref().and_then(|e| self.eval(e, env).ok());
                    o.put(&name, v.unwrap_or_else(|| text(&name)));
                }
                self.put(o)
            }
            Some(Top::Expr(e)) => self.eval(e, env).unwrap_or(Val::unknown()),
            Some(Top::Variable(d)) => {
                let mut v = d.init.as_ref().map_or(Ok(Val::Undef), |e| self.eval(e, env)).unwrap_or(Val::unknown());
                // `let user = null`, `const session = { user: null }`
                if !self.code.guess.is_filled() {
                    // As the file says.
                } else if matches!(v, Val::Null | Val::Undef) {
                    v = Val::unknown();
                } else if matches!(d.init.as_ref().map(|e| e.get_inner_expression()), Some(Expression::ObjectExpression(_))) {
                    self.fill_empty(&v);
                }
                let _ = self.bind(&d.id, v, env);
                self.scopes[env].vars.get(name).cloned().unwrap_or(Val::unknown())
            }
            None => Val::unknown(),
        };
        self.tops.insert(key, v.clone());
        v
    }

    fn found(&mut self, f: Option<Found<'a>>) -> Option<Val<'a>> {
        Some(match f? {
            Found::Here(m, name) => {
                let m = self.enter(m);
                self.top(m, &name)
            }
            Found::File(f) => Val::Native(Rc::new(Native::File(f))),
            Found::Package(name) => Val::Native(Rc::new(Native::Package(name))),
        })
    }

    fn name(&mut self, name: &'a str, env: usize) -> Val<'a> {
        let mut at = Some(env);
        while let Some(s) = at {
            if let Some(v) = self.scopes[s].vars.get(name) {
                return v.clone();
            }
            at = self.scopes[s].up;
        }
        let m = self.modules[self.scopes[env].module].clone();
        let found = self.code.find(&m, name, 8);
        self.found(found).unwrap_or_else(|| match name {
            "undefined" => Val::Undef,
            "NaN" => Val::Num(f64::NAN),
            "Infinity" => Val::Num(f64::INFINITY),
            _ => Val::Native(Rc::new(Native::Global(name))),
        })
    }

    /// Whether a name is declared in the function, or is one of its parameters.
    fn is_local(&self, name: &str, env: usize) -> bool {
        std::iter::successors(Some(env), |&s| self.scopes[s].up).any(|s| self.scopes[s].vars.contains_key(name))
    }

    fn assign_name(&mut self, name: &'a str, v: Val<'a>, env: usize) {
        let mut at = Some(env);
        while let Some(s) = at {
            if let Some(old) = self.scopes[s].vars.get_mut(name) {
                *old = v;
                return;
            }
            at = self.scopes[s].up;
        }
        let m = self.scopes[env].module;
        self.tops.insert((m, name.to_string()), v);
    }

    /// Goes one way where the code could go either, and notes that the other one is left.
    fn choose(&mut self, span: Span, env: usize, s: Stain) -> bool {
        if let Some(t) = s.truth {
            return t;
        }
        let module = self.scopes[env].module;
        let after = s.failed || self.failed.is_some() && s.has(FAILS);
        let m = &self.modules[module];
        let text = unquoted(m.text.get(span.start as usize..span.end as usize).unwrap_or_default());
        // What has nothing to do with the queue is the same wherever it is asked: `canStore()`.
        let place = if s.items == 0 && !s.failed { Asked::Text(text.clone()) } else { Asked::At(span.start) };
        let key = (module, place, after);
        if let Some(&t) = self.chosen.get(&key) {
            return t;
        }
        let took = self.trace.get(self.choices.len()).copied().unwrap_or(true);
        self.chosen.insert(key, took);
        if self.asks {
            self.written.push(!self.history.is_empty());
        }
        self.choices.push(Choice { file: m.path.clone(), line: m.line(span.start), text, took, after: after || self.failed.is_some(), of_item: s.items != 0 });
        took
    }

    /// Whether a value counts as true, when that is known.
    fn truth(&self, v: &Val<'a>) -> Result<bool, Stain> {
        Ok(match v {
            Val::Undef | Val::Null => false,
            Val::Bool(b) => *b,
            Val::Num(n) => *n != 0.0 && !n.is_nan(),
            Val::Str(s) => !s.is_empty(),
            Val::Status(a, _) => *a > 0,
            Val::Obj(_) | Val::Func(_) | Val::Native(_) => true,
            Val::Term(t) if self.is_there(t) => true,
            v => return self.stain(v).truth.ok_or(self.stain(v)),
        })
    }

    /// An id that each has: its own. `order.remoteId` it may not have yet.
    fn is_there(&self, t: &Term) -> bool {
        t.id && (self.code.guess != Guess::Records || !t.made.ends_with("Id") && !t.made.ends_with("_id"))
    }

    fn is_true(&mut self, v: &Val<'a>, span: Span, env: usize) -> bool {
        self.truth(v).unwrap_or_else(|s| self.choose(span, env, s))
    }

    /// What of the queue is in a value.
    fn stain(&self, v: &Val<'a>) -> Stain {
        self.stain_in(v, 5, &mut Vec::new())
    }

    /// `seen`: the objects that were counted already.
    fn stain_in(&self, v: &Val<'a>, left: u8, seen: &mut Vec<usize>) -> Stain {
        match v {
            Val::Unknown(s) => *s,
            Val::Term(t) => Stain { items: bit(t.item), ..Default::default() },
            Val::Obj(o) if left > 0 && !seen.contains(o) => {
                seen.push(*o);
                let o = &self.heap[*o];
                let own = o.item.map_or(Stain::default(), |i| Stain { items: bit(i), whole: true, ..Default::default() });
                let own = own.join(o.open.unwrap_or_default());
                o.list.iter().chain(o.props.iter().map(|p| &p.1)).fold(own, |s, v| s.join(self.stain_in(v, left - 1, seen)))
            }
            Val::Native(n) => match &**n {
                Native::Method(v, _) if left > 0 => self.stain_in(v, left - 1, seen),
                _ => Stain::default(),
            },
            _ => Stain::default(),
        }
    }

    /// What was made from these values by code that is not played.
    fn made_from(&self, of: &[Val<'a>], pos: u32) -> Val<'a> {
        let mut s = Stain::default();
        let (mut names, mut id) = (Vec::new(), false);
        for v in of {
            s = s.join(self.stain(v));
            match v {
                Val::Term(t) => {
                    names.push(t.made.clone());
                    id |= t.id;
                }
                Val::Unknown(_) => names.push("?".into()),
                _ => {}
            }
        }
        match ITEMS.iter().chain([&NEW]).find(|&&i| s.items == bit(i)) {
            Some(&item) if !s.failed => Val::Term(Rc::new(Term { item, made: format!("{pos}({})", names.join(",")), id })),
            _ => Val::Unknown(s),
        }
    }

    /// Notes where each item is after the queue was written.
    fn wrote(&mut self) {
        let states = self.states();
        let is_out = |s: &State| matches!(s, State::Gone | State::Moved(_));
        if self.asks {
            for (i, item) in ITEMS.into_iter().enumerate() {
                if is_out(&states[i]) && !self.history.last().is_some_and(|h| is_out(&h.1[i])) {
                    self.took.extend(self.running.iter().map(|&f| (item, f)));
                }
            }
        }
        let was_in = self.history.last().is_none_or(|h| !is_out(&h.1[1]));
        self.by_other |= self.other_sent && was_in && is_out(&states[1]);
        self.history.push((self.at, states));
        if self.asks {
            self.most = self.most.max(self.count().unwrap_or(0));
        }
    }

    fn states(&self) -> [State; 3] {
        [BEFORE, FAILS, AFTER].map(|i| self.state_of(i))
    }

    fn state_of(&self, item: u8) -> State {
        let Some(state) = &self.state else { return State::Unsure };
        let Place::Store { .. } = self.place else { return self.look(state, item, 6) };
        let Val::Obj(at) = state else { return State::Unsure };
        let o = &self.heap[*at];
        let Some(key) = &self.slot.key else {
            // The whole store is one value.
            let all: Vec<String> = o.props.iter().filter(|p| !matches!(p.1, Val::Func(_) | Val::Native(_))).map(|(k, v)| format!("{k}:{}", self.shown(v, 3))).collect();
            return State::There(all.join(","));
        };
        let Some(v) = o.get(key) else { return State::Unsure };
        if self.slot.single {
            return State::There(self.shown(v, 3));
        }
        match self.look(v, item, 6) {
            State::Gone if o.open.is_some() => State::Unsure,
            State::Gone => {
                let other = o.props.iter().find(|(k, v)| **k != **key && matches!(self.look(v, item, 4), State::There(_)) && !self.is_as_filled(k, v, item));
                other.map_or(State::Gone, |(k, _)| State::Moved(k.to_string()))
            }
            s => s,
        }
    }

    /// How many things wait. None when that is not known.
    fn count(&self) -> Option<usize> {
        let state = self.state.as_ref()?;
        let v = match (self.place, &self.slot.key, state) {
            (Place::Store { .. }, Some(key), Val::Obj(at)) => self.heap[*at].get(key)?,
            (Place::Store { .. }, ..) => return None,
            _ => state,
        };
        self.held(v, 4)
    }

    fn held(&self, v: &Val<'a>, left: u8) -> Option<usize> {
        match v {
            Val::Undef | Val::Null => Some(0),
            Val::Str(s) if s.is_empty() => Some(0),
            Val::Unknown(_) => None,
            Val::Obj(at) => {
                let o = &self.heap[*at];
                if o.item.is_some() || left == 0 {
                    return Some(1);
                }
                if o.open.is_some() {
                    return None;
                }
                // `{ ...session, open }`: one thing with fields, not many things.
                if o.kind == Kind::Kept && !o.props.is_empty() {
                    return None;
                }
                if o.holds_many() {
                    return Some(o.list.len());
                }
                o.list.iter().chain(o.props.iter().map(|p| &p.1)).map(|v| self.held(v, left - 1)).sum()
            }
            _ => Some(1),
        }
    }

    /// Where an item is in what is kept.
    fn look(&self, v: &Val<'a>, item: u8, left: u8) -> State {
        match v {
            Val::Unknown(s) if s.items == 0 && s.truth == Some(false) => State::Gone,
            Val::Unknown(_) => State::Unsure,
            Val::Term(t) if t.item == item => State::There(t.made.clone()),
            Val::Obj(at) => {
                let o = &self.heap[*at];
                if o.item == Some(item) {
                    // `{ ...order, ...patch }`: changed, and not known how.
                    let more = (self.asks && o.open.is_some()).then(|| "...".to_string());
                    return State::There(o.props.iter().map(|(k, v)| format!("{k}:{}", self.shown(v, 2))).chain(more).collect::<Vec<_>>().join(","));
                }
                if left == 0 || o.item.is_some() {
                    return State::Gone;
                }
                let mut out = if o.open.is_some() { State::Unsure } else { State::Gone };
                for v in o.list.iter().chain(o.props.iter().map(|p| &p.1)) {
                    match self.look(v, item, left - 1) {
                        State::Gone => {}
                        State::Unsure => out = State::Unsure,
                        s => return s,
                    }
                }
                out
            }
            _ => State::Gone,
        }
    }

    fn shown(&self, v: &Val<'a>, left: u8) -> String {
        match v {
            Val::Undef | Val::Null => "-".into(),
            Val::Bool(b) => b.to_string(),
            Val::Num(n) => n.to_string(),
            Val::Str(s) => s.to_string(),
            Val::Term(t) => t.made.clone(),
            Val::Obj(at) if left > 0 => {
                let o = &self.heap[*at];
                let props = o.props.iter().map(|(k, v)| format!("{k}:{}", self.shown(v, left - 1)));
                format!("{:?}{{{}}}", o.item, o.list.iter().map(|v| self.shown(v, left - 1)).chain(props).collect::<Vec<_>>().join(","))
            }
            _ => "?".into(),
        }
    }
}
