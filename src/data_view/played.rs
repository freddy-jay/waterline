//! Who sends from a queue that the config names, where the names and the calls do not tell: the `getState` of the store in
//! a constant, a save that is given as an argument, an action of the store itself. The functions that use it are played
//! with three items in it (`play`): one that sends them and writes the queue after that is it.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use oxc_allocator::Allocator;
use rayon::prelude::*;

use super::later::{By, Sender, calls};
use super::{Data, Views, effects};
use crate::actions::results::tables;
use crate::play::{self, Code, Guess, Mode, Place};
use crate::report::Report;
use crate::test_plan;

/// How many are played for one queue, and how many calls away the save may be.
const MOST: usize = 40;
const FAR: usize = 4;
/// How much is played for one queue, over all of these. One of which nothing is found costs all of it.
const ENOUGH: usize = play::BUDGET;
/// And of one of them with one guess: first a little of each, so that a long one leaves some for the others. Then those
/// that were not played to the end get more.
const LITTLE: usize = ENOUGH / 30;
const EACH: usize = ENOUGH / 4;
/// What more functions call than this is a client or a log.
const MANY_USERS: usize = 25;

/// Names of what may send.
const SAYS: [&str; 7] = ["send", "sync", "flush", "push", "upload", "post", "retry"];

/// A queue without a sender.
pub(super) struct Asked<'q> {
    pub data: &'q Data,
    pub part: Option<&'q str>,
    /// What reads it and what writes it, as far as that is known.
    pub readers: &'q BTreeSet<u32>,
    pub writers: &'q BTreeSet<u32>,
}

/// A queue that is still looked at.
struct Open<'q> {
    /// The number that it came with.
    queue: usize,
    at: Place,
    /// What may send it.
    by: BTreeSet<By>,
    asked: &'q Asked<'q>,
    spent: usize,
}

/// The senders, each with the queue by the number that it came with.
pub(super) fn find(views: &Views, queues: &[(usize, Asked)]) -> Vec<(usize, By, Sender)> {
    if queues.is_empty() {
        return Vec::new();
    }
    let rep = views.rep;
    let uses = views.device.as_ref().map_or(&[][..], |d| &d[..]);
    let runs = |n: u32| !test_plan::in_tests(views.file(n)) && !views.is_sql(n) && !views.results.is_store(n) && (test_plan::is_function(views.name(n)) || views.name(n).starts_with("use"));
    let users = |n: u32| -> Vec<u32> { views.users[n as usize].iter().copied().filter(|&u| u != n && runs(u)).collect() };
    let mut reach = Reach { views, far: BTreeMap::new() };
    let mut open: Vec<Open> = Vec::new();
    for (i, q) in queues {
        let Some(at) = effects::place_of(rep, q.data, q.part, uses) else { continue };
        let mut first: BTreeSet<By> = q.readers.union(q.writers).copied().filter(|&n| runs(n)).map(By::from).collect();
        if let &Data::Store(s) = q.data {
            first.extend(users(s).into_iter().map(By::from));
            if !reach.of(s).is_empty() {
                let alloc = Allocator::default();
                first.extend(play::actions(&Code::new(rep, &alloc, Guess::AsWritten), &at).into_iter().map(|a| By { node: s, action: Some(a) }));
            }
        }
        open.push(Open { queue: *i, at, by: first, asked: q, spent: 0 });
    }
    let mut out = Vec::new();
    // Then what calls those: a hook that gives the save.
    for _ in 0..2 {
        let asks: Vec<Vec<By>> = open.iter().map(|o| {
            let mut by: Vec<By> = o.by.iter().filter(|b| !reach.of(b.node).is_empty()).cloned().collect();
            // What says that it sends first, and what reads and writes it itself. Only then the rest is left out.
            by.sort_by_cached_key(|b| {
                let name = b.action.as_ref().map_or(views.name(b.node), |a| &a.0).to_ascii_lowercase();
                let says = SAYS.iter().any(|w| name.contains(w));
                let touches = if b.action.is_some() { 1 } else { usize::from(o.asked.readers.contains(&b.node)) + usize::from(o.asked.writers.contains(&b.node)) };
                Reverse(2 * usize::from(says) + touches)
            });
            by.truncate(MOST);
            by
        }).collect();
        // One after the other for a queue, so that how much is played does not depend on the computer.
        let one = |(at, (o, by)): (usize, (&mut Open, Vec<By>))| {
            let alloc = Allocator::default();
            // `Key` is only about what is kept by key, so it costs the lists nothing to ask that early.
            let first = Code::new(rep, &alloc, Guess::AsWritten);
            let more = [Guess::Key, Guess::Filled, Guess::Records].map(|g| first.with(g));
            let codes: Vec<&Code> = std::iter::once(&first).chain(&more).collect();
            let mut tried: Vec<(By, Tried)> = Vec::new();
            for b in by {
                if o.spent >= ENOUGH {
                    break;
                }
                let t = sends(rep, &o.at, &b, &codes, LITTLE, &mut o.spent);
                tried.push((b, t));
            }
            // One that sends may send more. Only after those, one of which nothing is known yet.
            for known in [true, false] {
                for (b, t) in tried.iter_mut().filter(|t| t.1.sends.is_some() == known && !t.1.short.is_empty()) {
                    if o.spent < ENOUGH {
                        let short: Vec<&Code> = codes.iter().copied().filter(|c| t.short.contains(&c.guess)).collect();
                        let more = sends(rep, &o.at, b, &short, EACH, &mut o.spent);
                        t.sends = more.sends.or(t.sends.take());
                    }
                }
            }
            // As they were asked, however long they are.
            tried.into_iter().filter_map(|(b, t)| Some((at, b, t.sends?))).collect::<Vec<_>>()
        };
        let mut found: Vec<(usize, By, BTreeSet<(String, u32)>)> = open.par_iter_mut().zip(asks).enumerate().flat_map_iter(one).collect();
        // `onPress` starts `flush`: that is the one.
        let all: BTreeSet<(usize, u32)> = found.iter().map(|f| (f.0, f.1.node)).collect();
        found.retain(|(i, by, _)| by.action.is_some() || !calls(views, by.node).iter().any(|&c| all.contains(&(*i, c))));
        let done: BTreeSet<usize> = found.iter().map(|f| f.0).collect();
        for (i, by, at) in found {
            let saves: BTreeSet<u32> = reach.of(by.node).iter().copied().filter(|&n| at.iter().any(|(f, line)| f == views.file(n) && test_plan::has_line(rep, n, *line))).collect();
            let tables = saves.iter().flat_map(|&n| tables::saved(rep, n).into_keys()).collect();
            out.push((open[i].queue, by, Sender { tables, sends: saves }));
        }
        let left = std::mem::take(&mut open).into_iter().enumerate().filter(|(i, _)| !done.contains(i));
        open = left.map(|(_, o)| {
            let up = o.by.iter().filter(|b| b.action.is_none()).flat_map(|b| users(b.node)).map(By::from).filter(|b| !o.by.contains(b)).collect();
            Open { by: up, ..o }
        }).collect();
    }
    out
}

/// What was seen of one that may send.
struct Tried {
    /// Where it sends what waits, when it also writes the queue then.
    sends: Option<BTreeSet<(String, u32)>>,
    /// The guesses with which it was not played to the end. When it sends, only the one with which it does.
    short: Vec<Guess>,
}

/// Plays it with each of these guesses until it sends. `most`: how much with one guess.
fn sends(rep: &Report, at: &Place, by: &By, codes: &[&Code], most: usize, spent: &mut usize) -> Tried {
    let mut short = Vec::new();
    for code in codes {
        code.most.set(most);
        let mut out = BTreeSet::new();
        let mut cut = false;
        for slot in play::slots(code, at) {
            if *spent >= ENOUGH {
                break;
            }
            let before = code.played.get();
            let (well, sends) = play::play(code, at, by.call(rep), Mode::Well, None, &slot);
            if well.ends.iter().any(|e| e.states[1] != well.start[1]) {
                out.extend(sends.into_iter().map(|s| (s.file, s.line)));
            }
            let played = code.played.get() - before;
            cut |= well.cut && played > most;
            *spent += played;
        }
        if !out.is_empty() {
            return Tried { sends: Some(out), short: if cut { vec![code.guess] } else { Vec::new() } };
        }
        if cut {
            short.push(code.guess);
        }
    }
    Tried { sends: None, short }
}

/// What each function can save with, itself or in what it calls.
struct Reach<'v, 'r> {
    views: &'v Views<'r>,
    far: BTreeMap<u32, BTreeSet<u32>>,
}

impl Reach<'_, '_> {
    fn of(&mut self, n: u32) -> &BTreeSet<u32> {
        let views = self.views;
        self.far.entry(n).or_insert_with(|| {
            let mut seen = BTreeSet::from([n]);
            let mut last = vec![n];
            for _ in 0..FAR {
                last = last.iter().flat_map(|&f| calls(views, f)).filter(|&f| views.users[f as usize].len() <= MANY_USERS && seen.insert(f)).collect();
            }
            let network = test_plan::send_themselves(views.rep, &seen.iter().copied().collect::<Vec<_>>());
            network.into_iter().filter(|&(f, sends)| sends || !tables::saved(views.rep, f).is_empty()).map(|f| f.0).collect()
        })
    }
}
