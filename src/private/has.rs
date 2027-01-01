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
    /// The keys that were taken out of that, and by what. None: every private field.
    gone: BTreeSet<(Option<String>, Step)>,
    text: bool,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Has {
    pub ways: BTreeMap<Way, Mark>,
    /// Each with whether another way through the code takes the field out.
    pub args: BTreeMap<Arg, bool>,
    /// What took the field out on the way.
    pub steps: BTreeSet<Step>,
    /// A part of it could not be followed.
    pub unknown: bool,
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
        Has { unknown: true, ..Default::default() }
    }

    pub fn itself() -> Has {
        Has::of([Vec::new()], true)
    }

    pub fn of(ways: impl IntoIterator<Item = Way>, named: bool) -> Has {
        Has { ways: shortest(ways.into_iter().collect()).into_iter().map(|w| (w, Mark { named, handled: false })).collect(), ..Default::default() }
    }

    pub fn arg(fun: (u32, usize), place: usize) -> Has {
        Has { args: BTreeMap::from([(Arg { fun, place, at: Vec::new(), took: Vec::new(), gone: BTreeSet::new(), text: false }, false)]), ..Default::default() }
    }

    /// Nothing is known to be in it, and nothing was taken out.
    pub fn is_empty(&self) -> bool {
        self.ways.is_empty() && self.args.is_empty() && self.steps.is_empty()
    }

    pub fn join(&mut self, o: Has) {
        self.unknown |= o.unknown;
        self.steps.extend(o.steps);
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
        }
    }

    /// One of several. What one takes out and another does not was thought of.
    pub fn choice(list: Vec<Has>, field: &Field) -> Has {
        let strips = |h: &Has| !h.steps.is_empty() && h.ways.is_empty() && h.args.is_empty() || h.args.keys().any(|a| a.strips(field));
        let any = list.iter().any(strips);
        let mut out = Has::default();
        for mut h in list {
            if any && !strips(&h) {
                h.ways.values_mut().for_each(|m| m.handled = true);
                h.args.values_mut().for_each(|m| *m = true);
            }
            out.join(h);
        }
        out
    }

    pub fn under(self, key: &str) -> Has {
        let put = |w: Way| std::iter::once(key.to_string()).chain(w).collect::<Way>();
        let ways = self.ways.into_iter().filter(|w| w.0.len() < DEEP).map(|(w, m)| (put(w), m)).collect();
        let args = self.args.into_iter().filter(|a| a.0.at.len() < DEEP).map(|(a, m)| (Arg { at: put(a.at), ..a }, m)).collect();
        // The object is known, what stands under the key is not.
        Has { ways, args, steps: self.steps, unknown: false }
    }

    pub fn member(self, key: &str) -> Has {
        let ways = self.ways.into_iter().filter_map(|(w, m)| match w.first() {
            Some(first) => (first == key).then(|| (w[1..].to_vec(), m)),
            // A part of the field. Its length is none.
            None => (!matches!(key, "length" | "size" | "error" | "count" | "status")).then_some((w, m)),
        });
        let args = self.args.into_iter().filter_map(|(mut a, m)| {
            if !a.at.is_empty() {
                return (a.at.remove(0) == key).then_some((a, m));
            }
            if a.gone.iter().any(|g| g.0.as_deref() == Some(key)) || a.took.len() >= DEEP || key == "length" {
                return None;
            }
            a.took.push(key.to_string());
            a.gone.retain(|g| g.0.is_none());
            Some((a, m))
        });
        Has { ways: ways.collect(), args: args.collect(), steps: self.steps, unknown: self.unknown }
    }

    /// Without some keys. `by`: the declaration that takes them out.
    pub fn without(mut self, gone: &[String], by: Option<Step>, field: &Field) -> Has {
        let is = |k: &String| gone.contains(k);
        let before = self.ways.len();
        self.ways.retain(|w, _| !w.first().is_some_and(is));
        if let Some(by) = by {
            // Of something that is not known, the name says it.
            if self.ways.len() < before || self.unknown && gone.iter().any(|k| field.names(k)) {
                self.steps.insert(by);
            }
        }
        let mut args = BTreeMap::new();
        for (mut a, m) in std::mem::take(&mut self.args) {
            if a.at.first().is_some_and(is) {
                continue;
            }
            if a.at.is_empty() && let Some(by) = by {
                gone.iter().for_each(|k| a.lose(Some(k), by));
            }
            args.insert(a, m);
        }
        self.args = args;
        self
    }

    pub fn only(self, keys: &[String], by: Step, field: &Field) -> Has {
        let mut out = Has { unknown: false, steps: self.steps.clone(), ..Default::default() };
        let lost = |w: &Way| w.first().is_some_and(|k| !keys.contains(k));
        if self.ways.keys().any(lost) || (self.unknown || !self.args.is_empty()) && !keys.iter().any(|k| field.names(k)) {
            out.steps.insert(by);
        }
        for k in keys {
            out.join(self.clone().member(k).under(k));
        }
        out
    }

    /// Without the field, by a function that the config names.
    pub fn clean(mut self, by: Step) -> Has {
        if !self.ways.is_empty() || self.unknown {
            self.steps.insert(by);
        }
        self.ways.clear();
        self.args = std::mem::take(&mut self.args).into_iter().map(|(mut a, m)| { a.lose(None, by); (a, m) }).collect();
        self
    }

    /// A text made of it: an object in a text says nothing.
    pub fn text(mut self) -> Has {
        self.ways.retain(|w, _| w.is_empty());
        let args = self.args.into_iter().filter(|a| a.0.at.is_empty()).map(|(a, m)| (Arg { text: true, ..a }, m)).collect();
        Has { args, ..self }
    }

    /// The same, where the arguments of `fun` are known.
    pub fn given(&self, fun: (u32, usize), field: &Field, mut with: impl FnMut(usize) -> Has) -> Has {
        let mut out = Has { ways: self.ways.clone(), steps: self.steps.clone(), unknown: self.unknown, args: BTreeMap::new() };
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
    fn lose(&mut self, key: Option<&String>, by: Step) {
        if !self.gone.iter().any(|g| g.0.as_ref() == key) {
            self.gone.insert((key.cloned(), by));
        }
    }

    /// Whether the field is taken out of it, as far as its name tells.
    fn strips(&self, field: &Field) -> bool {
        self.gone.iter().any(|g| g.0.as_ref().is_none_or(|k| field.names(k)))
    }

    /// This part of a value.
    fn of(&self, v: Has, handled: bool, field: &Field) -> Has {
        let mut v = self.took.iter().fold(v, |v, k| v.member(k));
        for (k, by) in &self.gone {
            v = match k {
                Some(k) => v.without(std::slice::from_ref(k), Some(*by), field),
                None => v.clean(*by),
            };
        }
        if self.text {
            v = v.text();
        }
        v = self.at.iter().rev().fold(v, |v, k| v.under(k));
        if handled {
            v.ways.values_mut().for_each(|m| m.handled = true);
            v.args.values_mut().for_each(|m| *m = true);
        }
        v
    }
}
