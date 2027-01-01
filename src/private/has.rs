//! What a value has of a field: the keys that lead to it, as far as that is known, and what a function is called with where it
//! depends on that (`Arg`).

use std::collections::{BTreeMap, BTreeSet};

use super::Field;

/// The keys that lead to the field: none when the value is the field itself.
pub type Way = Vec<String>;

/// Longer ways, and more of them, say nothing new: a list in itself has no end.
const DEEP: usize = 6;
const MANY: usize = 24;

/// How well a way is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mark {
    /// The source names the field. Else its type has it.
    pub named: bool,
    /// Another way through the code takes it out: `friend ? withoutNote(order) : order`.
    pub handled: bool,
}

/// What took the field out: a declaration.
pub type Step = u32;

/// A part of what a function is called with.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Arg {
    /// The function, by its file and its place there, and which argument.
    pub fun: (u32, usize),
    pub place: usize,
    /// The keys it was put under.
    at: Way,
    /// The keys that were taken from it.
    took: Way,
    /// The keys that were taken out of that (None: every private field), and by what (None: something else is put there).
    gone: BTreeSet<(Option<String>, Option<Step>)>,
    text: bool,
    /// Those of them that did so for an earlier send.
    before: BTreeSet<Step>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Has {
    pub ways: BTreeMap<Way, Mark>,
    /// Each with whether another way through the code takes the field out.
    pub args: BTreeMap<Arg, bool>,
    /// What took the field out on the way, and the keys to what it was taken out of.
    pub steps: BTreeSet<(Way, Step)>,
    /// What took out something else that had it: a snapshot of the order.
    pub rests: BTreeSet<(Way, Step)>,
    /// A part of it could not be followed.
    pub unknown: bool,
    /// What was not read to its end. The field is gone only when this is empty.
    pub open: Open,
}

/// The parts of a value that were not read to their end: they may still have the field, whatever was taken out.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Open {
    /// The keys to each: none for the value itself.
    pub at: BTreeSet<Way>,
    /// More than is kept here: nothing says any longer where.
    pub lost: bool,
    /// One of several ways takes the field out, and another is not known.
    pub choice: bool,
}

impl Open {
    pub fn itself() -> Open {
        Open { at: BTreeSet::from([Vec::new()]), ..Default::default() }
    }

    pub fn any(&self) -> bool {
        self.lost || !self.at.is_empty()
    }

    pub fn join(&mut self, o: Open) {
        self.at.extend(o.at);
        self.lost |= o.lost || self.at.len() > MANY;
        self.choice |= o.choice;
        while self.at.len() > MANY {
            self.at.pop_last();
        }
    }
}

/// The shortest of them, when there are more than say something new.
pub fn shortest(ways: BTreeSet<Way>) -> BTreeSet<Way> {
    if ways.len() <= MANY {
        return ways;
    }
    let mut list: Vec<Way> = ways.into_iter().collect();
    list.sort_by_key(Vec::len);
    list.truncate(MANY);
    list.into_iter().collect()
}

impl Has {
    pub fn unknown() -> Has {
        Has { unknown: true, open: Open::itself(), ..Default::default() }
    }

    /// Not read, and the source does not say that it has the field.
    pub fn unread() -> Has {
        Has { open: Open::itself(), ..Default::default() }
    }

    /// The same, where not all of it was read.
    pub fn not_all(mut self) -> Has {
        self.open.at.insert(Vec::new());
        self
    }

    /// What a function gives back that is not known, made of this.
    pub fn made(mut self) -> Has {
        self.open = Open::itself();
        self.steps.clear();
        self.rests.clear();
        self.unknown = true;
        self
    }

    /// The value itself is no longer a question: a type or a name says what it is.
    pub fn settled(mut self) -> Has {
        self.open.at.remove(&Vec::new());
        self
    }

    /// Whether something takes the field out of it, also where that depends on what it is called with.
    pub fn has_steps(&self) -> bool {
        !self.steps.is_empty() || self.args.keys().any(|a| a.gone.iter().any(|g| g.1.is_some()))
    }

    /// What took the field out did so for an earlier send.
    pub fn earlier(mut self) -> Has {
        self.move_to_rests(|_| true);
        self.args = self.args.into_iter().map(|(mut a, m)| {
            a.before.extend(a.gone.iter().filter_map(|g| g.1));
            (a, m)
        }).collect();
        self
    }

    /// `{ ...bare(order), giftNote }`: what was taken out is there again, by what `v` puts in the same place.
    pub fn undone_by(&mut self, v: &Has) {
        let back: BTreeSet<Way> = v.ways.iter().filter(|w| !w.1.handled).filter_map(|w| w.0.split_last().map(|l| l.1.to_vec())).collect();
        if !back.is_empty() {
            self.move_to_rests(|s| back.contains(&s.0) && !v.steps.contains(s));
        }
    }

    fn move_to_rests(&mut self, is: impl Fn(&(Way, Step)) -> bool) {
        let (before, own) = std::mem::take(&mut self.steps).into_iter().partition(is);
        self.steps = own;
        self.rests.extend::<BTreeSet<_>>(before);
    }

    pub fn itself() -> Has {
        Has::of([Vec::new()], true)
    }

    pub fn of(ways: impl IntoIterator<Item = Way>, named: bool) -> Has {
        let all: BTreeSet<Way> = ways.into_iter().collect();
        let open = Open { lost: all.len() > MANY, ..Default::default() };
        Has { ways: shortest(all).into_iter().map(|w| (w, Mark { named, handled: false })).collect(), open, ..Default::default() }
    }

    pub fn arg(fun: (u32, usize), place: usize) -> Has {
        Has { args: BTreeMap::from([(Arg { fun, place, at: Vec::new(), took: Vec::new(), gone: BTreeSet::new(), text: false, before: BTreeSet::new() }, false)]), ..Default::default() }
    }

    /// Nothing is known to be in it, and nothing was taken out.
    pub fn is_empty(&self) -> bool {
        self.ways.is_empty() && self.args.is_empty() && self.steps.is_empty() && self.rests.is_empty()
    }

    pub fn join(&mut self, o: Has) {
        self.unknown |= o.unknown;
        self.open.join(o.open);
        self.steps.extend(o.steps);
        self.rests.extend(o.rests);
        for (w, m) in o.ways {
            if let Some(own) = self.ways.get_mut(&w) {
                *own = Mark { named: own.named || m.named, handled: own.handled && m.handled };
            } else {
                self.ways.insert(w, m);
            }
        }
        while self.ways.len() > MANY
            && let Some(w) = self.ways.keys().max_by_key(|w| (w.len(), *w)).cloned()
        {
            self.ways.remove(&w);
            self.open.lost = true;
        }
        for (a, handled) in o.args {
            if let Some(own) = self.args.get_mut(&a) {
                *own &= handled;
            } else {
                self.args.insert(a, handled);
            }
        }
        // The simplest stay, whatever came first.
        while self.args.len() > MANY
            && let Some(a) = self.args.keys().max_by_key(|a| (a.at.len() + a.took.len() + a.gone.len(), *a)).cloned()
        {
            self.args.remove(&a);
            self.open.lost = true;
        }
    }

    /// One of several. What one takes out and another does not was thought of.
    pub fn choice(list: Vec<Has>, field: &Field) -> Has {
        let strips = |h: &Has| !h.steps.is_empty() && h.ways.is_empty() && h.args.is_empty() || h.ways.is_empty() && h.args.keys().any(|a| a.strips(field));
        let any = list.iter().any(strips);
        let mut out = Has::default();
        for mut h in list {
            if any && !strips(&h) {
                h.ways.values_mut().for_each(|m| m.handled = true);
                h.args.values_mut().for_each(|m| *m = true);
                h.open.choice |= h.open.any();
            }
            out.join(h);
        }
        out
    }

    pub fn under(self, key: &str) -> Has {
        let put = |w: Way| std::iter::once(key.to_string()).chain(w).collect::<Way>();
        let mut open = self.open;
        open.lost |= self.ways.keys().chain(self.args.keys().map(|a| &a.at)).chain(&open.at).any(|w| w.len() >= DEEP);
        open.at = open.at.into_iter().filter(|w| w.len() < DEEP).map(put).collect();
        let ways = self.ways.into_iter().filter(|w| w.0.len() < DEEP).map(|(w, m)| (put(w), m)).collect();
        let args = self.args.into_iter().filter(|a| a.0.at.len() < DEEP).map(|(a, m)| (Arg { at: put(a.at), ..a }, m)).collect();
        let steps = |l: BTreeSet<(Way, Step)>| l.into_iter().filter(|s| s.0.len() < DEEP).map(|(w, by)| (put(w), by)).collect();
        Has { ways, args, steps: steps(self.steps), rests: steps(self.rests), unknown: false, open }
    }

    pub fn member(self, key: &str) -> Has {
        let counts = matches!(key, "length" | "size" | "count" | "status");
        let ways = self.ways.into_iter().filter_map(|(w, m)| match w.first() {
            Some(first) => (first == key).then(|| (w[1..].to_vec(), m)),
            // A part of the field. Its length is none.
            None => (!counts && key != "error").then_some((w, m)),
        });
        // What was taken out of the whole says nothing of one part: `bare(order).id`.
        let steps = |l: BTreeSet<(Way, Step)>| l.into_iter().filter(|s| s.0.first().is_some_and(|k| k == key)).map(|(w, by)| (w[1..].to_vec(), by)).collect();
        let mut open = self.open;
        open.at = open.at.into_iter().filter_map(|w| match w.first() {
            Some(first) => (first == key).then(|| w[1..].to_vec()),
            None => (!counts).then_some(w),
        }).collect();
        let mut args = BTreeMap::new();
        for (mut a, m) in self.args {
            if !a.at.is_empty() {
                if a.at.remove(0) == key {
                    args.insert(a, m);
                }
            } else if a.took.len() >= DEEP {
                open.lost = true;
            } else if key != "length" && !a.gone.iter().any(|g| g.0.as_deref() == Some(key)) {
                a.took.push(key.to_string());
                a.gone.retain(|g| g.0.is_none());
                args.insert(a, m);
            }
        }
        Has { ways: ways.collect(), args, steps: steps(self.steps), rests: steps(self.rests), unknown: self.unknown, open }
    }

    /// Without some keys. `by`: the declaration that takes them out.
    pub fn without(mut self, gone: &[String], by: Option<Step>, field: &Field) -> Has {
        let is = |k: &String| gone.contains(k);
        let before = self.ways.len();
        self.ways.retain(|w, _| !w.first().is_some_and(is));
        // What the value itself has besides is no less open than before.
        self.open.at.retain(|w| !w.first().is_some_and(is));
        if let Some(by) = by {
            // Of something that is not known, the name says it.
            let named = gone.iter().any(|k| field.names(k));
            if self.ways.len() < before || self.unknown && named {
                if named { &mut self.steps } else { &mut self.rests }.insert((Vec::new(), by));
            }
            if named {
                self.unknown = false;
            }
        }
        let mut args = BTreeMap::new();
        for (mut a, m) in std::mem::take(&mut self.args) {
            if a.at.first().is_some_and(is) {
                continue;
            }
            if a.at.is_empty() {
                gone.iter().for_each(|k| a.lose(Some(k), by));
            }
            args.insert(a, m);
        }
        self.args = args;
        self
    }

    pub fn only(self, keys: &[String], by: Step, field: &Field) -> Has {
        let mut out = Has { ..Default::default() };
        let whole = |l: &BTreeSet<(Way, Step)>| l.iter().filter(|s| s.0.is_empty()).cloned().collect();
        (out.steps, out.rests) = (whole(&self.steps), whole(&self.rests));
        let lost = |w: &Way| w.first().is_some_and(|k| !keys.contains(k));
        if self.ways.keys().any(lost) || (self.unknown || !self.args.is_empty()) && !keys.iter().any(|k| field.names(k)) {
            out.steps.insert((Vec::new(), by));
        }
        for k in keys {
            out.join(self.clone().member(k).under(k));
        }
        out
    }

    /// Without the field, by a function that the config names.
    pub fn clean(mut self, by: Step) -> Has {
        if !self.ways.is_empty() || self.unknown {
            self.steps.insert((Vec::new(), by));
        }
        // Each part that had it: `clean(order).state`.
        self.steps.extend(self.ways.keys().filter(|w| w.len() > 1).map(|w| (w[..w.len() - 1].to_vec(), by)));
        self.unknown = false;
        self.open = Open::default();
        self.ways.clear();
        self.args = std::mem::take(&mut self.args).into_iter().map(|(mut a, m)| { a.lose(None, Some(by)); (a, m) }).collect();
        self
    }

    /// A text made of it: an object in a text says nothing.
    pub fn text(mut self) -> Has {
        self.ways.retain(|w, _| w.is_empty());
        let args = self.args.into_iter().filter(|a| a.0.at.is_empty()).map(|(a, m)| (Arg { text: true, ..a }, m)).collect();
        let whole = |l: BTreeSet<(Way, Step)>| l.into_iter().filter(|s| s.0.is_empty()).collect();
        let open = Open { at: self.open.at.into_iter().filter(Vec::is_empty).collect(), ..self.open };
        Has { args, open, steps: whole(self.steps), rests: whole(self.rests), ..self }
    }

    /// The same, where the arguments of `fun` are known.
    pub fn given(&self, fun: (u32, usize), field: &Field, mut with: impl FnMut(usize) -> Has) -> Has {
        let mut out = Has { ways: self.ways.clone(), steps: self.steps.clone(), rests: self.rests.clone(), unknown: self.unknown, open: self.open.clone(), args: BTreeMap::new() };
        for (a, &handled) in &self.args {
            if a.fun == fun {
                out.join(a.of(with(a.place), handled, field));
            } else {
                out.join(Has { args: BTreeMap::from([(a.clone(), handled)]), ..Default::default() });
            }
        }
        out
    }
}

impl Arg {
    /// What is gone already can't be taken out again: the first step counts.
    fn lose(&mut self, key: Option<&String>, by: Option<Step>) {
        // Of many keys with another value, the first are enough: the others only count as still there.
        if let Some(by) = by
            && let Some(old) = self.gone.iter().find(|g| g.0.as_ref() == key && g.1.is_some_and(|b| self.before.contains(&b))).cloned()
        {
            // That was for an earlier send, this one is not.
            self.gone.remove(&old);
            self.gone.insert((key.cloned(), Some(by)));
            self.before.remove(&by);
            return;
        }
        if (by.is_some() || self.gone.len() < MANY) && !self.gone.iter().any(|g| g.0.as_ref() == key) {
            self.gone.insert((key.cloned(), by));
        }
    }

    /// Whether the field is taken out of it, as far as its name tells.
    fn strips(&self, field: &Field) -> bool {
        self.gone.iter().any(|g| g.1.is_some_and(|b| !self.before.contains(&b)) && g.0.as_ref().is_none_or(|k| field.names(k)))
    }

    /// This part of a value.
    fn of(&self, v: Has, handled: bool, field: &Field) -> Has {
        let mut v = self.took.iter().fold(v, |v, k| v.member(k));
        // What was taken out of it on the way here is no step of that earlier send.
        let (own, own_args) = (v.steps.clone(), v.args.keys().flat_map(|a| &a.gone).filter_map(|g| g.1).collect::<BTreeSet<_>>());
        for (k, by) in &self.gone {
            v = match (k, by) {
                (None, Some(by)) => v.clean(*by),
                (k, by) => v.without(k.as_slice(), *by, field),
            };
        }
        if !self.before.is_empty() {
            v.move_to_rests(|s| self.before.contains(&s.1) && !own.contains(s));
            v.args = v.args.into_iter().map(|(mut a, m)| {
                a.before.extend(a.gone.iter().filter_map(|g| g.1).filter(|by| self.before.contains(by) && !own_args.contains(by)));
                (a, m)
            }).collect();
        }
        if self.text {
            v = v.text();
        }
        v = self.at.iter().rev().fold(v, |v, k| v.under(k));
        if handled {
            v.ways.values_mut().for_each(|m| m.handled = true);
            v.args.values_mut().for_each(|m| *m = true);
            v.open.choice |= v.open.any();
        }
        v
    }
}
