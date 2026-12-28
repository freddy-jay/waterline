//! What stays in a queue after a send failed: it is kept and sent again, or it is dropped, and the line that does it.
//! For `--test-plan`. The function that sends is played with three items, of which the second one fails (`play`), once
//! for each way a send fails. An item that ends up where a sent one does was dropped.
//!
//! What depends on something the source does not tell is played both ways, and the answer has the condition. Where the
//! play loses sight of the item, it says that it is not clear.

use std::collections::BTreeSet;

use oxc_allocator::Allocator;
use rayon::prelude::*;
use serde_json::{Value, json};

use super::later::By;
use super::out::some;
use super::{Data, effects, first};
use crate::device_storage::Use;
use crate::play::{self, Choice, Code, Guess, Mode, Place, State};
use crate::report::Report;

const MODES: [Mode; 3] = [Mode::NoAnswer, Mode::Server, Mode::Refused];
/// How many functions that send from one queue are played, and how many sends of each.
const SENDERS: usize = 3;
const SENDS: usize = 3;
const FEW: usize = 3;

/// What happens to the item whose send failed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fate {
    Kept,
    /// Put in another part of the same store.
    Moved(String),
    /// The line, and the condition when it is not always so.
    Dropped { line: u32, when: Option<Choice>, always: bool },
    Unclear,
}

pub struct After {
    by: By,
    /// The part of the store.
    part: Option<String>,
    fates: Vec<(Mode, Fate)>,
    /// The ones that were not sent yet are dropped too, at this line.
    rest: Option<u32>,
    /// The ones that arrived before it are sent again.
    again: bool,
    /// What sends it: `insert`, `POST`.
    verbs: BTreeSet<String>,
    /// Not played: there are too many.
    skipped: bool,
    /// What was sent is taken out. A list of records only changes, or stays.
    empties: bool,
}

/// What `by` leave in the queue. `uses`: every use of a key on the device.
pub(super) fn find(rep: &Report, queue: &Data, part: Option<&str>, by: &[By], uses: &[Use]) -> Vec<After> {
    let Some(at) = effects::place_of(rep, queue, part, uses) else { return unclear(by, false) };
    let whole = part.is_none() && matches!(queue, Data::Store(_));
    // No answer is an answer too: silence would read as if nothing was lost.
    let one = |(i, n): (usize, &By)| {
        let mut found: Vec<After> = Vec::new();
        // What the first one finds stands, clear or not, and only `Key` may still tell more.
        let mut written = false;
        // It is too long to play all of it, so a list that was not found says nothing.
        let mut cut = false;
        let text = if whole && i < SENDERS { first::own_text(rep, n.node) } else { String::new() };
        for guess in [Guess::AsWritten, Guess::Filled, Guess::Records, Guess::Key] {
            let beside = whole && written && !cut && !found.is_empty();
            let more = match guess {
                Guess::AsWritten | Guess::Filled => found.is_empty(),
                // All of a store: a list may be sent beside those that were found, by the records of its ids.
                Guess::Records => beside || !written && (found.is_empty() || found.iter().any(After::is_unclear)),
                Guess::Key => found.is_empty() || found.iter().any(After::is_unclear),
            };
            if i >= SENDERS || !more {
                continue;
            }
            let none = found.is_empty();
            // Beside those only what the sender names and what was not found: playing it takes long.
            let beside = beside && guess == Guess::Records;
            let known: BTreeSet<Option<String>> = found.iter().map(|f| f.part.clone()).collect();
            let asked = |part: Option<&str>| !beside || !known.contains(&part.map(str::to_string)) && part.is_some_and(|p| names(&text, p));
            let (more, short) = of_sender(rep, &at, n, guess, beside, &asked);
            cut |= short;
            for new in more {
                match found.iter_mut().find(|f| f.part == new.part) {
                    Some(old) if old.is_unclear() => *old = new,
                    Some(_) => {}
                    // The records of the items look like a queue too, once they are there.
                    None if guess == Guess::Records && !none && !(beside && new.empties && !new.is_unclear()) => {}
                    None => found.push(new),
                }
            }
            written |= guess == Guess::AsWritten && !found.is_empty();
        }
        if found.is_empty() { unclear(std::slice::from_ref(n), i >= SENDERS) } else { found }
    };
    by.par_iter().enumerate().flat_map_iter(one).collect()
}

/// Senders of which it is not known. `skipped`: they are not played at all.
pub(super) fn unclear(by: &[By], skipped: bool) -> Vec<After> {
    let one = |by: &By| After { by: by.clone(), part: None, fates: MODES.map(|m| (m, Fate::Unclear)).to_vec(), rest: None, again: false, verbs: BTreeSet::new(), skipped, empties: false };
    by.iter().map(one).collect()
}

/// Whether a word is in the text of a function.
fn names(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$').any(|w| w == word)
}

/// `beside`: other lists of the store were found already. `asked`: whether a part of the store is looked at. Also says whether some ways were left out.
fn of_sender(rep: &Report, at: &Place, n: &By, guess: Guess, beside: bool, asked: &dyn Fn(Option<&str>) -> bool) -> (Vec<After>, bool) {
    let alloc = Allocator::default();
    let code = Code::new(rep, &alloc, guess);
    let call = n.call(rep);
    let mut out = Vec::new();
    // First what it sends: how much is played has a limit, and this is what the rest starts from.
    let wells: Vec<_> = play::slots(&code, at).into_iter().filter(|s| asked(s.key.as_deref())).map(|slot| (play::play(&code, at, call, Mode::Well, None, &slot), slot)).collect();
    let cut = wells.iter().any(|w| w.0.0.cut);
    for ((well, mut sends), mut slot) in wells {
        // The other lists have records of the same items. What is sent from those when nothing waits here is their own:
        // `for (const id of gone)` after the loop over `dirty`.
        if guess == Guess::Records && (sends.len() > 1 || beside && !sends.is_empty()) {
            let (_, others) = play::play(&code, at, call, Mode::Well, None, &slot.emptied());
            if sends.iter().any(|s| !others.contains(s)) {
                sends.retain(|s| !others.contains(s));
                slot.not_its = others;
                // The record goes when another list is done with it.
                if beside && play::play(&code, at, call, Mode::Well, None, &slot).0.ends.iter().any(|e| e.by_other) {
                    continue;
                }
            } else if beside {
                // Only records, which go with the entry of another list.
                continue;
            }
        }
        // Where an item goes that was sent. Something else may go wrong after a part was sent, and then it stays with a mark:
        // when it leaves otherwise, that is no way to be done.
        let gone = |item: usize| -> BTreeSet<State> {
            let to: BTreeSet<State> = well.ends.iter().filter(|e| !e.unsure).map(|e| e.states[item].clone()).filter(|s| *s != well.start[item] && *s != State::Unsure).collect();
            if to.contains(&State::Gone) { BTreeSet::from([State::Gone]) } else { to }
        };
        let done = [gone(0), gone(1), gone(2)];
        if sends.is_empty() {
            continue;
        }
        let mut one = After { by: n.clone(), part: slot.key.clone(), fates: Vec::new(), rest: None, again: false, verbs: sends.iter().map(|s| s.verb.clone()).collect(), skipped: false, empties: done[1].contains(&State::Gone) };
        let is_done = |e: &play::End, item: usize| e.states[item] == State::Gone || done[item].contains(&e.states[item]);
        for mode in MODES {
            // Where a sent one goes is not known, so nor is it for this one.
            if done[1].is_empty() {
                one.fates.push((mode, Fate::Unclear));
                continue;
            }
            let mut ends = Vec::new();
            // Said only when it is so on every way through one of the sends.
            let each = |ends: &[play::End], yes: &dyn Fn(&play::End) -> bool| !ends.is_empty() && ends.iter().all(|e| !e.unsure && yes(e));
            let mut cut = done[1].is_empty();
            for s in sends.iter().take(SENDS) {
                let (mut played, _) = play::play(&code, at, call, mode, Some(s), &slot);
                cut |= played.cut;
                // What a second try brought there is not lost. The ways on which that failed too say what happens then.
                played.ends.retain(|e| !e.arrived);
                if each(&played.ends, &|e| e.sent & 4 == 0 && is_done(e, 2)) && !done[2].is_empty() {
                    one.rest = one.rest.or(played.ends[0].line_of(2));
                }
                one.again |= each(&played.ends, &|e| e.sent & 1 != 0 && e.states[0] == well.start[0]) && !done[0].is_empty();
                ends.extend(played.ends);
            }
            let sure = |e: &&play::End| !e.unsure && e.states[1] != State::Unsure;
            let (lost, kept): (Vec<&play::End>, Vec<&play::End>) = ends.iter().filter(sure).partition(|e| is_done(e, 1) && e.moved.is_none());
            let fate = match lost.first().and_then(|e| e.line_of(1)) {
                Some(line) if !done[1].is_empty() => {
                    // What holds each time it is dropped, and not each time it is kept.
                    let tells = |after: bool| {
                        // It decides only when it was seen to go the other way too, and the item stayed.
                        let decides = |c: &&Choice| c.is_after() == after && kept.iter().any(|e| e.choices.iter().any(|k| k.is_opposite(c)));
                        let only = |c: &&Choice| decides(c) && lost.iter().all(|e| e.choices.contains(c)) && !kept.iter().any(|e| e.choices.contains(c));
                        let all = |c: &&Choice| decides(c) && lost.iter().all(|e| e.choices.contains(c)) && !kept.iter().all(|e| e.choices.contains(c));
                        // Or one of several that is enough by itself: `code === '1' || code === '2'`.
                        let enough = |c: &&Choice| after && decides(c) && !kept.iter().any(|e| e.choices.contains(c));
                        // The one nearest to where it goes: what comes before may only start a second try.
                        let nearest = || lost.iter().flat_map(|e| e.choices.iter().rev()).filter(enough).fold(None, |a: Option<&Choice>, c| a.filter(|a| (&a.file, a.line) >= (&c.file, c.line)).or(Some(c)));
                        lost[0].choices.iter().rev().find(only).or_else(|| lost[0].choices.iter().rev().find(all)).or_else(nearest).cloned()
                    };
                    Fate::Dropped { line, always: kept.is_empty() && lost.len() == ends.len(), when: tells(true).or_else(|| tells(false)) }
                }
                _ if cut || ends.is_empty() || lost.len() + kept.len() < ends.len() => Fate::Unclear,
                _ => {
                    let moved = kept.iter().find_map(|e| match &e.states[1] {
                        State::Moved(k) => Some(k.clone()),
                        s => e.moved.clone().filter(|_| *s == State::Gone),
                    });
                    moved.map_or(Fate::Kept, Fate::Moved)
                }
            };
            one.fates.push((mode, fate));
        }
        out.push(one);
    }
    (out, cut)
}

impl After {
    fn is_unclear(&self) -> bool {
        self.fates.iter().all(|f| f.1 == Fate::Unclear) && self.rest.is_none() && !self.again
    }

    /// The part of the store that it sends.
    pub fn part(&self) -> Option<&str> {
        self.part.as_deref()
    }
}

fn how(m: Mode) -> &'static str {
    match m {
        Mode::NoAnswer => "no answer",
        Mode::Server => "server error",
        _ => "refused",
    }
}

fn condition(c: &Choice) -> String {
    let short = if c.text.chars().count() > 60 { format!("{}…", c.text.chars().take(59).collect::<String>()) } else { c.text.clone() };
    if c.took { format!("when {short}") } else { format!("unless {short}") }
}

impl Fate {
    fn text(&self) -> String {
        match self {
            Fate::Kept => "kept".into(),
            Fate::Moved(k) => format!("moved to {k}"),
            Fate::Dropped { line, when: Some(c), .. } => format!("dropped {}, line {line}", condition(c)),
            Fate::Dropped { line, always, .. } => format!("{}dropped, line {line}", if *always { "" } else { "may be " }),
            Fate::Unclear => "not clear".into(),
        }
    }

    fn word(&self) -> &'static str {
        match self {
            Fate::Kept => "kept",
            Fate::Moved(_) => "moved",
            Fate::Dropped { .. } => "dropped",
            Fate::Unclear => "unclear",
        }
    }
}

pub(super) fn text(rep: &Report, list: &[After], many: bool) {
    let by = |n: &By| if many { format!(" by {}", n.name(rep)) } else { String::new() };
    let (none, told): (Vec<&After>, Vec<&After>) = list.iter().partition(|a| a.is_unclear());
    for a in told {
        // The same fate is said once.
        let mut fates: Vec<(Vec<&str>, String)> = Vec::new();
        for (m, f) in &a.fates {
            let t = f.text();
            match fates.iter_mut().find(|f| f.1 == t) {
                Some(f) => f.0.push(how(*m)),
                None => fates.push((vec![how(*m)], t)),
            }
        }
        let mut said: Vec<String> = match &fates[..] {
            [(_, t)] => vec![t.clone()],
            f => f.iter().map(|(m, t)| format!("{}: {t}", m.join(" or "))).collect(),
        };
        said.extend(a.rest.map(|l| format!("the ones after it are dropped too, line {l}")));
        if a.again {
            said.push("the ones before it are sent again".into());
        }
        let part = a.part.as_ref().map_or(String::new(), |p| format!(" of {p}"));
        println!("      after a failed send{part}{}  {}", by(&a.by), said.join("; "));
        if a.fates.iter().any(|f| f.0 == Mode::NoAnswer && f.1 == Fate::Kept) {
            let verbs = a.verbs.iter().cloned().collect::<Vec<_>>().join(", ");
            println!("      {}", rep.d(&format!("when only the answer was lost, it is sent a second time ({verbs})")));
        }
    }
    // One line for all the parts that one function sends, and one for all functions without a part.
    for of in none.chunk_by(|a, b| a.skipped == b.skipped && (a.by == b.by || a.part.is_none() && b.part.is_none())) {
        let parts: Vec<String> = of.iter().filter_map(|a| a.part.clone()).collect();
        let part = if parts.is_empty() { String::new() } else { format!(" of {}", some(parts, FEW)) };
        let mut names: Vec<String> = of.iter().map(|a| a.by.name(rep)).collect();
        names.dedup();
        let by = if many { format!(" by {}", some(names, FEW)) } else { String::new() };
        println!("      after a failed send{part}{by}  {}", if of[0].skipped { "not looked at: there are too many" } else { "not clear" });
    }
}

pub(super) fn json(rep: &Report, list: &[After]) -> Value {
    let one = |a: &After| {
        let fate = |(m, f): &(Mode, Fate)| {
            let to = if let Fate::Moved(k) = f { Some(k) } else { None };
            let (line, when) = match f {
                Fate::Dropped { line, when, .. } => (Some(*line), when.as_ref().map(|c| json!({ "condition": c.text, "holds": c.took, "file": c.file, "line": c.line }))),
                _ => (None, None),
            };
            json!({ "failure": how(*m).replace(' ', "_"), "item": f.word(), "line": line, "when": when, "to": to })
        };
        json!({
            "by": a.by.id(rep),
            "file": rep.file(rep.built.graph.node_file[a.by.node as usize]),
            "part": a.part,
            "fates": a.fates.iter().map(fate).collect::<Vec<_>>(),
            "drops_the_rest": a.rest,
            "sends_again": a.again,
            "sent_with": a.verbs,
            "skipped": a.skipped,
        })
    };
    list.iter().map(one).collect()
}
