//! What the code holds while it is played: known values, and for the rest what they were made from.

use std::rc::Rc;

use oxc_ast::ast::*;

/// The three things that wait in the queue. The send of `FAILS` fails; the one before it and the one after do not.
pub const BEFORE: u8 = 0;
pub const FAILS: u8 = 1;
pub const AFTER: u8 = 2;
/// Something that is not in the queue.
pub const NEW: u8 = 3;
pub const ITEMS: [u8; 3] = [BEFORE, FAILS, AFTER];

pub fn bit(item: u8) -> u8 {
    1 << item
}

/// What an unknown value was made from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stain {
    /// The items of the queue in it, as bits.
    pub items: u8,
    /// It has an item itself, not only its id or a field.
    pub whole: bool,
    /// It comes from the failure of the send.
    pub failed: bool,
    /// It is the answer of a send that went well, or a part of it.
    pub good: bool,
    /// Whether it counts as true, when that is known.
    pub truth: Option<bool>,
}

impl Stain {
    pub fn join(self, o: Stain) -> Stain {
        Stain { items: self.items | o.items, whole: self.whole || o.whole, failed: self.failed || o.failed, good: false, truth: None }
    }

    pub fn is(truth: bool) -> Stain {
        Stain { truth: Some(truth), ..Default::default() }
    }

    pub fn has(&self, item: u8) -> bool {
        self.items & bit(item) != 0
    }
}

/// What a call was given, as the `made` of a `Term`: the item, or its id.
pub(super) const GIVEN: &str = "given";

/// A field of one item, or what was made from its fields: the same for the same item at the same place.
#[derive(Debug, PartialEq, Eq)]
pub struct Term {
    pub item: u8,
    pub made: String,
    /// It tells the item from another one: `item.id`.
    pub id: bool,
}

#[derive(Clone)]
pub enum Val<'a> {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    /// A number between two others: the status of an answer.
    Status(u16, u16),
    /// By its place in `Play::heap`.
    Obj(usize),
    Func(Rc<Func<'a>>),
    Native(Rc<Native<'a>>),
    Term(Rc<Term>),
    Unknown(Stain),
}

pub enum Native<'a> {
    /// `JSON`, `Object`, `navigator`: a name that no file declares.
    Global(&'a str),
    /// Something a package exports, by its name.
    Package(String),
    /// The Zustand store that has the queue.
    Store,
    /// The `set` and the `get` of its creator.
    Set,
    Get,
    /// A function of what stands before the dot: `list.filter`.
    Method(Val<'a>, Rc<str>),
    /// What `new Promise` gives its callback: the object that gets the value, and whether it is `reject`.
    Settle(usize, bool),
    /// `produce(updater)`
    Update(Val<'a>),
    /// Everything a file exports.
    File(String),
    Class(&'a Class<'a>, usize),
}

#[derive(Clone)]
pub struct Func<'a> {
    pub params: &'a FormalParameters<'a>,
    pub body: Body<'a>,
    pub is_async: bool,
    pub env: usize,
    /// It has the `this` of the code around it.
    pub is_arrow: bool,
    /// The object a method was made for.
    pub this: Option<Val<'a>>,
}

#[derive(Clone, Copy)]
pub enum Body<'a> {
    Block(&'a [Statement<'a>]),
    Expr(&'a Expression<'a>),
    /// Not followed.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plain,
    List,
    /// What waits, as it is kept: a list, or an object with an id for each. The source tells by what it does with it.
    Kept,
    Set,
    /// `list` holds pairs.
    Map,
    /// A promise that failed, with the reason as its only item.
    Rejected,
    /// A text with this in it as JSON.
    Json,
}

#[derive(Clone)]
pub struct Obj<'a> {
    pub kind: Kind,
    pub props: Vec<(Rc<str>, Val<'a>)>,
    pub list: Vec<Val<'a>>,
    /// The item of the queue it is, or a copy of; `props` then has what was changed.
    pub item: Option<u8>,
    /// It has more than `props` says.
    pub open: Option<Stain>,
    /// The names of its class and of what that extends.
    pub class: Vec<String>,
}

impl<'a> Obj<'a> {
    pub fn new(kind: Kind) -> Obj<'a> {
        Obj { kind, props: Vec::new(), list: Vec::new(), item: None, open: None, class: Vec::new() }
    }

    pub fn list(kind: Kind, list: Vec<Val<'a>>) -> Obj<'a> {
        Obj { list, ..Obj::new(kind) }
    }

    pub fn get(&self, key: &str) -> Option<&Val<'a>> {
        self.props.iter().find(|p| &*p.0 == key).map(|p| &p.1)
    }

    pub fn put(&mut self, key: &str, v: Val<'a>) {
        match self.props.iter_mut().find(|p| &*p.0 == key) {
            Some(p) => p.1 = v,
            None => self.props.push((key.into(), v)),
        }
    }

    pub fn holds_many(&self) -> bool {
        matches!(self.kind, Kind::List | Kind::Kept | Kind::Set | Kind::Map)
    }
}

pub fn text<'a>(s: &str) -> Val<'a> {
    Val::Str(s.into())
}

impl Val<'_> {
    pub fn unknown() -> Self {
        Val::Unknown(Stain::default())
    }

    pub fn is_nothing(&self) -> bool {
        matches!(self, Val::Undef | Val::Null)
    }
}

/// Whether a field tells one item from another.
pub fn is_id(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    matches!(low.as_str(), "id" | "uuid" | "key" | "timestamp" | "createdat" | "created_at" | "queuedat" | "ts" | "nonce") || ["Id", "_id", "ID", "Key", "_key", "Uuid", "_uuid"].iter().any(|e| name.ends_with(e))
}

/// It counts as true, whatever it is: a text with something in it.
pub fn sure(v: Val) -> Val {
    match v {
        Val::Unknown(s) => Val::Unknown(Stain { truth: Some(true), ..s }),
        v => v,
    }
}
