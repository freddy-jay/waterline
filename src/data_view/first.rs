//! Whether a function that also sends from a queue may empty it first, so that nothing is left to send:
//! `forget(); await flush()`. For `emptied`. It is asked for each caller of what empties a queue, and playing a long
//! function costs much, so: only when the calls are in that order, once, and only until the answer is there.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use oxc_allocator::Allocator;

use super::Data;
use super::effects::Keys;
use super::later::By;
use crate::play::{self, Call, Code, Guess, Place, Slot, State};
use crate::report::Report;
use crate::test_plan;

/// How much is played of one function, and for one queue.
const EACH: usize = play::BUDGET / 6;
const ENOUGH: usize = play::BUDGET;

/// What was asked already.
#[derive(Default)]
pub(super) struct First {
    told: RefCell<BTreeMap<(Data, Keys, u32), bool>>,
    /// Whether the play sees this one send, by the list.
    sends: RefCell<BTreeMap<(Data, By, Option<String>), bool>>,
    spent: RefCell<BTreeMap<Data, usize>>,
}

impl First {
    /// `n` calls `flush`, and `empties` when that is not itself what empties `queue`.
    pub fn empties(&self, rep: &Report, (queue, at): (&Data, &Place), parts: &Keys, n: u32, empties: Option<u32>, flush: &By) -> bool {
        if !test_plan::is_function(&rep.built.graph.node_name[n as usize]) || empties.is_some_and(|e| comes_after(rep, n, e, flush)) {
            return false;
        }
        let key = (queue.clone(), parts.clone(), n);
        if let Some(&known) = self.told.borrow().get(&key) {
            return known;
        }
        let spent = self.spent.borrow().get(queue).copied().unwrap_or_default();
        let alloc = Allocator::default();
        let code = Code::new(rep, &alloc, Guess::AsWritten);
        let yes = spent < ENOUGH && self.played(rep, &code, queue, at, parts, n, flush);
        *self.spent.borrow_mut().entry(queue.clone()).or_default() += code.played.get();
        self.told.borrow_mut().insert(key, yes);
        yes
    }

    /// Only when it is seen to send on another way, or `flush` by itself: else its send may be one that the play does not
    /// know.
    fn played(&self, rep: &Report, code: &Code, queue: &Data, at: &Place, parts: &Keys, n: u32, flush: &By) -> bool {
        let g = &rep.built.graph;
        let call = Call::Function { file: rep.file(g.node_file[n as usize]), name: &g.node_name[n as usize] };
        let lists = play::slots(code, at).into_iter().filter(|s| s.is_list() && s.key.as_ref().is_none_or(|k| parts.is_empty() || parts.contains(k)));
        let begin = code.played.get();
        for slot in lists {
            if code.played.get() - begin > ENOUGH {
                return false;
            }
            let key = (queue.clone(), flush.clone(), slot.key.clone());
            let mut alone = self.sends.borrow().get(&key).copied();
            // Most functions do not empty it, so `flush` by itself is only asked about after one that does.
            let (mut empty, mut sent) = self.until(code, at, call, &slot, |empty, sent| empty && (sent || alone != Some(false)));
            if !empty {
                continue;
            }
            if !sent && alone.is_none() {
                let sends = self.until(code, at, flush.call(rep), &slot, |_, sent| sent).1;
                self.sends.borrow_mut().insert(key, sends);
                alone = Some(sends);
                if !sends {
                    (empty, sent) = self.until(code, at, call, &slot, |empty, sent| empty && sent);
                }
            }
            if empty && (sent || alone == Some(true)) {
                return true;
            }
        }
        false
    }

    /// Whether `call` empties what waits on one way, and whether it sends on one. It is played until `done` with that, and
    /// never for long.
    fn until(&self, code: &Code, at: &Place, call: Call, slot: &Slot, done: impl Fn(bool, bool) -> bool) -> (bool, bool) {
        let start = code.played.get();
        let (empty, sent) = (Cell::new(false), Cell::new(false));
        play::leaves_until(code, at, call, slot, false, |w| {
            empty.set(empty.get() || !w.unsure && !w.has_sent() && w.after.iter().all(|s| *s == State::Gone));
            sent.set(sent.get() || w.has_sent());
            done(empty.get(), sent.get()) || code.played.get() - start > EACH
        });
        (empty.get(), sent.get())
    }
}

/// The source of a function.
pub(super) fn own_text(rep: &Report, n: u32) -> String {
    let text = std::fs::read_to_string(rep.cfg.root.join(rep.file(rep.built.graph.node_file[n as usize]))).unwrap_or_default();
    text.lines().zip(1..).filter(|(_, l)| test_plan::has_line(rep, n, *l)).map(|l| l.0).collect::<Vec<_>>().join("\n")
}

/// `await flush(); forget()`: every call that sends comes before the first that empties. Not known when a name is not found.
fn comes_after(rep: &Report, n: u32, empties: u32, flush: &By) -> bool {
    let g = &rep.built.graph;
    let own = own_text(rep, n);
    let sends = flush.action.as_ref().map_or(g.node_name[flush.node as usize].as_str(), |a| &a.0);
    let whole = |name: &str| {
        let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
        own.match_indices(name).map(|m| m.0).filter(|&i| !part(own[..i].chars().next_back()) && !part(own[i + name.len()..].chars().next())).collect::<Vec<_>>()
    };
    matches!((whole(sends).last(), whole(&g.node_name[empties as usize]).first()), (Some(s), Some(e)) if s < e)
}
