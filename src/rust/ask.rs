//! What must be typed for a part of a program to run, as conditions on the words of the command line, and whether the
//! words that a test gives can fulfil them.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::Arc;

use rustc_hash::FxHashSet;

use super::names::Names;
use super::types::Written;

#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// Not known from the command line alone.
    Open,
    /// This is typed: a flag, a subcommand, or a value (`<FILE>`).
    Typed(String),
    /// Of the text that is asked about: how it holds the given one.
    Text(How, String),
    /// Of the values typed: all of them, or one.
    Each(bool, Box<Ask>),
    /// What a function gives back, asked about the same command line or text.
    Call(u32),
    Not(Box<Ask>),
    All(Vec<Ask>),
    One(Vec<Ask>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    Starts,
    Ends,
    Holds,
}

impl Ask {
    /// Whether it says nothing that words could decide.
    pub fn is_open(&self) -> bool {
        match self {
            Ask::Open => true,
            Ask::Typed(_) | Ask::Text(..) | Ask::Call(_) => false,
            Ask::Each(_, a) | Ask::Not(a) => a.is_open(),
            Ask::All(v) | Ask::One(v) => v.iter().all(Ask::is_open),
        }
    }
}

impl Ask {
    /// Whether its answer can depend on a value being typed.
    fn about_values(&self) -> bool {
        match self {
            Ask::Open | Ask::Text(..) => false,
            Ask::Typed(w) => w.starts_with('<'),
            Ask::Each(..) | Ask::Call(_) => true,
            Ask::Not(a) => a.about_values(),
            Ask::All(v) | Ask::One(v) => v.iter().any(Ask::about_values),
        }
    }
}

pub fn not(a: Ask) -> Ask {
    match a {
        Ask::Open => Ask::Open,
        Ask::Not(a) => *a,
        a => Ask::Not(Box::new(a)),
    }
}

/// A condition inside others, which must hold too.
#[derive(Debug)]
pub struct Within {
    pub ask: Ask,
    pub around: Option<Arc<Within>>,
}

/// A use that runs only when this is asked for. None: always, as far as the function tells.
#[derive(Debug, Clone)]
pub struct Asked {
    pub from: u32,
    pub to: u32,
    pub when: Option<Arc<Within>>,
}

/// One start of a program by a test.
#[derive(Debug, Default)]
pub struct Start<'g> {
    /// Written where the test starts it.
    pub given: FxHashSet<&'g str>,
    /// Those, and what the code on the way there writes, which may be added or not.
    pub all: FxHashSet<&'g str>,
    /// The test may give it more values than are written.
    pub more: bool,
    /// A value is written, so there is at least one.
    pub value: bool,
    /// A flag of one letter is written.
    pub short: bool,
}

impl<'g> Start<'g> {
    /// Adds words, `--out` of `--out=all.csv` too. `sure`: they are always given.
    pub fn add(&mut self, words: impl Iterator<Item = &'g str>, sure: bool) {
        for w in words {
            for w in [Some(w), w.split_once('=').filter(|_| w.starts_with('-')).map(|(f, _)| f)].into_iter().flatten() {
                self.all.insert(w);
                if sure {
                    self.given.insert(w);
                    self.short |= w.len() > 1 && !w.starts_with("--") && w.starts_with('-') && w.as_bytes()[1].is_ascii_alphabetic();
                }
            }
        }
    }
}

/// The answer for one start: `None` when the words do not tell.
type Answer = Option<bool>;

/// What functions give back, by function.
pub struct Asks {
    pub gives: HashMap<u32, Ask>,
}

/// How deep functions that ask functions are followed.
const DEEP: usize = 8;

impl Asks {
    /// Whether the start can fulfil it: with a value typed, and without. The words do not always tell which it is.
    pub fn can(&self, a: &Ask, s: &Start) -> [bool; 2] {
        let with = |value: bool| self.answer(a, s, value, None, 0) != Some(false);
        let yes = with(true);
        [yes, !s.value && if a.about_values() { with(false) } else { yes }]
    }

    fn answer(&self, a: &Ask, s: &Start, value: bool, it: Option<&str>, deep: usize) -> Answer {
        let same = |a: &Ask| self.answer(a, s, value, it, deep);
        match a {
            Ask::Open => None,
            Ask::Typed(w) if w.starts_with('<') => Some(value),
            Ask::Typed(w) => typed(w, s),
            Ask::Text(how, part) => {
                let it = it?;
                Some(match how {
                    How::Starts => it.starts_with(part.as_str()),
                    How::Ends => it.ends_with(part.as_str()),
                    How::Holds => it.contains(part.as_str()),
                })
            }
            // Which of the words are its values is not known: it can hold when one of them fits.
            Ask::Each(every, of) => {
                if !value {
                    return Some(*every);
                }
                let fits = |w: &&str| self.answer(of, s, value, Some(w), deep) != Some(false);
                if s.more || s.all.iter().filter(|w| !w.starts_with('-')).any(fits) { None } else { Some(false) }
            }
            Ask::Call(f) if deep < DEEP => self.answer(self.gives.get(f)?, s, value, it, deep + 1),
            Ask::Call(_) => None,
            Ask::Not(a) => same(a).map(|b| !b),
            Ask::All(v) => some(v.iter().map(same), false),
            Ask::One(v) => some(v.iter().map(same), true),
        }
    }
}

/// `end` when one answer is that, the other when all are, else not known.
fn some(v: impl Iterator<Item = Answer>, end: bool) -> Answer {
    let mut out = Some(!end);
    for a in v {
        match a {
            Some(b) if b == end => return Some(end),
            None => out = None,
            _ => {}
        }
    }
    out
}

fn typed(w: &str, s: &Start) -> Answer {
    // A plain word can be a value, so it proves nothing. `-r` can be short for any flag.
    if w.starts_with('-') && s.given.contains(w) {
        return Some(true);
    }
    if s.all.contains(w) || (s.short && w.starts_with("--")) { None } else { Some(false) }
}

/// The flags of the programs of the repo that take no value. The other flags take the word after them.
pub fn switches(n: &Names) -> HashSet<&str> {
    let (mut alone, mut with) = (HashSet::default(), HashSet::default());
    for d in n.sources.iter().flat_map(|s| &s.decls) {
        for (field, t) in d.typed.iter().filter(|(_, t)| t.starts_with('-')) {
            let of = d.fields.iter().find(|(f, _)| f == field).map(|(_, w)| w);
            let switch = matches!(of, Some(Written::Path(p, _)) if matches!(p.last().map(String::as_str), Some("bool" | "u8")));
            if switch { alone.insert(t.as_str()) } else { with.insert(t.as_str()) };
        }
    }
    alone.retain(|f| !with.contains(f));
    alone
}

/// The subcommands of the programs of the repo.
pub fn subcommands(n: &Names) -> HashSet<&str> {
    n.sources.iter().flat_map(|s| &s.decls).flat_map(|d| &d.typed).map(|(_, t)| t.as_str()).filter(|t| !t.starts_with(['-', '<'])).collect()
}

/// Whether a list of words, as written, holds a value: a word that is no flag, no subcommand and not what a flag takes.
pub fn holds_value(list: &[String], switches: &HashSet<&str>, subcommands: &HashSet<&str>) -> bool {
    let mut after = false;
    for w in list {
        if w.starts_with('-') {
            after = !switches.contains(w.as_str()) && !w.contains('=');
        } else if after {
            after = false;
        } else {
            return !subcommands.contains(w.as_str());
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(given: &[&'static str], value: bool) -> Start<'static> {
        let mut s = Start { value, ..Start::default() };
        s.add(given.iter().copied(), true);
        s
    }

    #[test]
    fn every_target_is_of_a_kind() {
        // `!targets.is_empty() && !review && targets.iter().all(|t| is_rust(t))`
        let gives = HashMap::from_iter([(7, Ask::One(vec![Ask::Text(How::Ends, ".rs".into()), Ask::Text(How::Holds, ".rs:".into())]))]);
        let asks = Asks { gives };
        let can = |a: &Ask, s: &Start| asks.can(a, s) != [false; 2];
        let t = || Ask::Typed("<TARGETS>".into());
        let a = Ask::All(vec![t(), not(Ask::Typed("--review".into())), Ask::Each(true, Box::new(Ask::Call(7)))]);
        assert!(can(&a, &start(&["shop", "src/cart.rs:total"], true)));
        assert!(!can(&a, &start(&["shop", "src/Cart.tsx"], true)));
        assert!(!can(&a, &start(&["src/cart.rs", "--review"], true)));
        // Without a value the first part fails, though `all` of none holds.
        assert!(!can(&a, &start(&["shop"], false)));
        assert!(can(&a, &Start { more: true, ..start(&["shop"], false) }));
        // The helper may add the flag or not.
        let mut s = start(&["src/cart.rs"], true);
        s.add(["--review"].into_iter(), false);
        assert!(can(&a, &s));
    }

    #[test]
    fn what_a_flag_takes_is_no_value() {
        let (alone, sub) = (HashSet::from_iter(["--json"]), HashSet::from_iter(["init"]));
        let v = |l: &[&str]| holds_value(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &alone, &sub);
        assert!(v(&["--json", "a.rs"]));
        assert!(!v(&["--diff", "HEAD"]) && !v(&["init", "x"]) && !v(&["--json"]));
        assert!(v(&["--diff", "HEAD", "a.rs"]) && v(&["--diff=HEAD", "a.rs"]));
    }
}
