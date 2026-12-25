//! Where values go inside a function: what each was made from, the text of a path or a query, and the files and tables
//! that code saves and reads. `data` follows them on through the calls.

use std::rc::Rc;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::{Expr, ExprMethodCall, Lit, Macro, Token, punctuated::Punctuated};

use super::super::inputs::under;
use super::super::names::Ty;
use super::super::names::Found;
use super::super::read::{What, member};
use super::super::types::{ident, line, names};
use super::Walker;
use crate::system::sql;

/// Above every declaration's number: a parameter of the function (the rest is its place), or a file or table being saved
/// (the rest is its place in `Out::io`).
const PARAM: u32 = 1 << 30;
const HANDLE: u32 = 1 << 31;

/// The place of the parameter that `made` names, if it names one.
pub fn param(made: u32) -> Option<usize> {
    (made & (PARAM | HANDLE) == PARAM).then_some((made & !PARAM) as usize)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Piece {
    Lit(String),
    /// What the caller gives in this place.
    Param(usize, String),
    /// What a call of a closure gives in this place: the closure, the place and its name.
    Own(usize, usize, String),
    /// Only known when it runs: the name the code has for it.
    Hole(String),
    /// What a function of the repo gives back for these arguments (`self` first), and its name.
    Call(u32, Vec<Text>, String),
}

/// A text as far as the source tells it: `out/{name}.csv`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Text(pub Vec<Piece>);

impl Text {
    fn lit(s: impl Into<String>) -> Text {
        Text(vec![Piece::Lit(s.into())])
    }

    fn hole(s: impl Into<String>) -> Text {
        Text(vec![Piece::Hole(s.into())])
    }

    /// Whether a call of one of these closures says more.
    pub(super) fn has_own(&self, of: impl Fn(usize) -> bool + Copy) -> bool {
        self.0.iter().any(|p| match p {
            Piece::Own(id, ..) => of(*id),
            Piece::Call(_, args, _) => args.iter().any(|t| t.has_own(of)),
            _ => false,
        })
    }

    /// With what a call of the closure gives.
    pub(super) fn with_own(&self, id: usize, args: &[Text]) -> Text {
        Text(self.0.iter().flat_map(|p| match p {
            Piece::Own(of, i, name) if *of == id => args.get(*i).map_or_else(|| vec![Piece::Hole(name.clone())], |t| t.0.clone()),
            Piece::Call(f, given, name) => vec![Piece::Call(*f, given.iter().map(|t| t.with_own(id, args)).collect(), name.clone())],
            p => vec![p.clone()],
        }).collect())
    }

    pub fn show(&self) -> String {
        self.0.iter().map(|p| match p {
            Piece::Lit(s) => s.clone(),
                        Piece::Param(_, n) | Piece::Own(_, _, n) | Piece::Hole(n) | Piece::Call(_, _, n) => format!("{{{n}}}"),
        }).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Thing {
    File(Text),
    Table(String),
}

/// A file or table that code saves or reads.
#[derive(Debug, Clone)]
pub struct Io {
    pub from: u32,
    pub line: u32,
    pub save: bool,
    pub thing: Thing,
    /// What the saved data was made from, and what decides whether it is saved: declarations and parameters.
    pub of: Vec<u32>,
    /// The commands of the function it is under, as in `Arm`. Empty: none.
    pub under: Vec<String>,
}

/// A call of a function of the repo: per argument (`self` first) its text and what it was made from.
#[derive(Debug, Clone)]
pub struct Given {
    pub from: u32,
    pub to: u32,
    pub args: Vec<(Option<Text>, Vec<u32>)>,
    /// What decides whether the call runs.
    pub when: Vec<u32>,
    /// The texts of one word written in it: `run(&["report", "--dry-run"])`.
    pub words: Vec<String>,
    /// The words of the list in it, in order, up to one that is not written there.
    pub list: Vec<String>,
    /// A list in it has parts that are not written there, or a whole argument may be more words.
    pub more: bool,
    pub loose: bool,
    /// As in `Io`.
    pub under: Vec<String>,
}

/// What a local variable holds.
#[derive(Debug, Clone, Default)]
pub struct Val {
    pub made: Rc<Vec<u32>>,
    pub text: Option<Text>,
    /// The flag it holds: `let json = cli.json;`.
    pub flag: Vec<String>,
    /// For a `bool`: what it asks of the command line.
    pub ask: Option<Rc<super::Ask>>,
    pub closure: Option<Rc<super::closures::Closure>>,
}

/// Calls whose text argument is a query.
const ASKS: [&str; 16] = ["query", "query_as", "query_scalar", "query_with", "query_row", "query_map", "query_one", "query_opt", "query_as_with", "execute", "execute_batch", "batch_execute", "prepare", "prepare_cached", "sql_query", "fetch_all"];

/// Calls that give back the same text.
const SAME: [&str; 22] = [
    "as_str", "as_ref", "as_path", "as_os_str", "to_string", "to_owned", "to_path_buf", "to_str", "to_string_lossy", "into", "into_owned", "into_os_string", "clone", "display", "borrow", "deref", "unwrap", "expect", "unwrap_or_default", "context", "with_context", "trim",
];

impl Walker<'_> {
    /// `x = value` and `x.field = value`: what `x` holds is made from the value too.
    pub(super) fn assigned(&mut self, to: &Expr, v: &Val) {
        if let Expr::Field(f) = to {
            self.set_here.insert(member(&f.member));
        }
        let whole = matches!(to, Expr::Path(_)) && self.around.is_empty();
        let Some(name) = root(to) else { return };
        if let Some((_, l)) = self.locals.iter_mut().rev().find_map(|s| s.get_mut(&name)) {
            if whole {
                *l = v.clone();
                return;
            }
            let mut made: Vec<u32> = l.made.iter().chain(v.made.iter()).chain(&self.around).copied().collect();
            made.sort_unstable();
            made.dedup();
            *l = Val { made: Rc::new(made), text: None, flag: Vec::new(), ask: None, closure: None };
        }
    }

    /// Everything used since `start`, without files being saved.
    pub(super) fn made(&self, start: usize) -> Vec<u32> {
        let mut v: Vec<u32> = self.seen[start.min(self.seen.len())..].iter().copied().filter(|m| m & HANDLE == 0).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The same, with files being saved: what a variable keeps.
    pub(super) fn kept(&self, start: usize) -> Rc<Vec<u32>> {
        let mut v = self.seen[start.min(self.seen.len())..].to_vec();
        v.sort_unstable();
        v.dedup();
        Rc::new(v)
    }

    pub(super) fn a_param(&self, i: usize, name: &str) -> Val {
        if self.nested {
            return Val::default();
        }
        Val { made: Rc::new(vec![PARAM | i as u32]), text: Some(Text(vec![Piece::Param(i, name.to_string())])), flag: Vec::new(), ask: None, closure: None }
    }

    /// Runs `f` where what is saved depends on `on` too: what a condition was made from.
    pub(super) fn when<T>(&mut self, on: &[u32], f: impl FnOnce(&mut Self) -> T) -> T {
        let had = self.around.len();
        self.around.extend(on);
        let t = f(self);
        self.around.truncate(had);
        t
    }

    /// After a call: `parts` are its arguments, each with where its uses begin. `on`: the first is what a method is
    /// called on.
    pub(super) fn called(&mut self, to: &[u32], start: usize, parts: &[(usize, &Expr)], on: bool) {
        let handles: Vec<usize> = self.seen[start..].iter().filter(|&&m| m & HANDLE != 0).map(|m| (m & !HANDLE) as usize).collect();
        let fns: Vec<u32> = to.iter().copied().filter(|&n| self.n.decl(n).what == Some(What::Fn)).collect();
        let changes = |e: &Expr| matches!(e, Expr::Reference(r) if r.mutability.is_some());
        let into: Vec<String> = parts.iter().enumerate().filter_map(|(i, (_, e))| {
            let name = root(e)?;
            (changes(e) || on && i == 0 && parts.len() > 1 && self.changing.contains(&name)).then_some(name)
        }).collect();
        if handles.is_empty() && fns.is_empty() && into.is_empty() {
            return;
        }
        let all = self.made(start);
        for h in handles {
            // Written to a file that is open, or bound to a query.
            let around = self.around.clone();
            let of = &mut self.out.io[h].of;
            of.extend(&all);
            of.extend(around);
        }
        for name in into {
            if let Some(l) = self.locals.iter_mut().rev().find_map(|s| s.get_mut(&name)) {
                let mut v = (*l.1.made).clone();
                v.extend(&all);
                v.sort_unstable();
                v.dedup();
                l.1.made = Rc::new(v);
            }
        }
        if fns.is_empty() {
            return;
        }
        let args: Vec<(Option<Text>, Vec<u32>)> = parts.iter().enumerate().map(|(i, (from, e))| {
            let to = parts.get(i + 1).map_or(self.seen.len(), |p| p.0);
            let mut v: Vec<u32> = self.seen[*from..to.max(*from)].iter().copied().filter(|m| m & HANDLE == 0).collect();
            v.sort_unstable();
            v.dedup();
            (Some(self.text(e)), v)
        }).collect();
        let mut when = self.around.clone();
        when.sort_unstable();
        when.dedup();
        let mut words = Vec::new();
        parts.iter().for_each(|(_, e)| spelled(e, &mut words));
        let (mut list, mut more, mut loose) = (Vec::new(), false, false);
        for (_, e) in parts {
            match elements(e) {
                Some(v) => {
                    for e in &v {
                        match self.told(e) {
                            Some(w) if !more => list.push(w),
                            Some(_) => {}
                            None => more = true,
                        }
                    }
                }
                None => loose |= self.told(e).is_none() && self.may_be_words(e),
            }
        }
        for to in fns {
            self.out.given.push(Given { from: self.nd, to, args: args.clone(), when: when.clone(), words: words.clone(), list: list.clone(), more, loose, under: self.under_gate.to_vec() });
        }
        // What the function gives back is not the open file.
        let mut i = 0;
        self.seen.retain(|m| {
            i += 1;
            i <= start || m & HANDLE == 0
        });
    }

    fn io(&mut self, save: bool, thing: Thing, of: Vec<u32>, at: u32) {
        let of = if save { of.into_iter().chain(self.around.iter().copied()).collect() } else { Vec::new() };
        self.out.io.push(Io { from: self.nd, line: at, save, thing, of, under: self.under_gate.to_vec() });
    }

    /// The file or table just noted is still open: what is written to it later counts too.
    fn open(&mut self) {
        self.seen.push(HANDLE | (self.out.io.len() - 1) as u32);
    }

    /// A call of the standard library, or of another crate, that saves or reads a file.
    pub(super) fn file_call(&mut self, path: &[String], start: usize, args: &[&Expr], at: u32) {
        let [.., of, name] = path else { return };
        let arg = |i: usize| args.get(i).map(|e| self.text(e));
        match (of.as_str(), name.as_str()) {
            ("fs" | "fs_err", "write") => {
                let (Some(t), made) = (arg(0), self.made(start)) else { return };
                self.io(true, Thing::File(t), made, at);
            }
            ("File", "create" | "create_new") | ("Writer", "from_path") => {
                let (Some(t), made) = (arg(0), self.made(start)) else { return };
                self.io(true, Thing::File(t), made, at);
                self.open();
            }
            ("fs" | "fs_err", "read" | "read_to_string") | ("File", "open") | ("Reader", "from_path") => {
                let Some(t) = arg(0) else { return };
                self.io(false, Thing::File(t), Vec::new(), at);
            }
            ("fs" | "fs_err", "rename" | "copy") => {
                let (Some(from), Some(to)) = (arg(0), arg(1)) else { return };
                let mut made = self.made(start);
                // Written under another name first, so that nobody reads half a file.
                let from = Thing::File(from);
                let first = self.out.io.iter().rposition(|i| i.from == self.nd && i.save && i.thing == from);
                match first {
                    Some(i) if name == "rename" => {
                        self.out.io[i].of.extend(made);
                        self.out.io[i].thing = Thing::File(to);
                    }
                    Some(i) => {
                        made.extend(&self.out.io[i].of);
                        self.io(true, Thing::File(to), made, at);
                    }
                    None => {
                        if name == "copy" {
                            self.io(false, from, Vec::new(), at);
                        }
                        self.io(true, Thing::File(to), made, at);
                    }
                }
            }
            _ => {}
        }
    }

    /// `OpenOptions::new().append(true).open(path)`.
    pub(super) fn open_call(&mut self, c: &ExprMethodCall, start: usize, at: u32) {
        let (Some(path), Some(how)) = (c.args.first(), options(&c.receiver)) else { return };
        let (t, made) = (self.text(path), self.made(start));
        self.io(how, Thing::File(t), made, at);
        if how {
            self.open();
        }
    }

    /// A text that is known here, or that the caller gives. None: only known when it runs.
    fn told(&self, e: &Expr) -> Option<String> {
        let t = self.text(e);
        let known = |p: &Piece| matches!(p, Piece::Lit(_) | Piece::Param(..));
        (!t.0.is_empty() && t.0.iter().all(known)).then(|| t.show())
    }

    /// Whether an argument that is no text here can hold words for a program: not a path, a number or a closure.
    fn may_be_words(&self, e: &Expr) -> bool {
        match self.peek(e) {
            Ty::Outside(n, _) => matches!(n.as_str(), "str" | "String" | "Vec" | "OsString" | "Cow"),
            Ty::Unknown => !matches!(e, Expr::Closure(_) | Expr::Lit(_)),
            _ => false,
        }
    }

    /// `Command::cargo_bin("shop")` of assert_cmd.
    pub(super) fn starts(&mut self, name: &str, args: &[&Expr]) {
        if matches!(name, "cargo_bin" | "cargo_bin_cmd" | "get_cargo_bin")
            && let Some(Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. })) = args.first()
        {
            self.out.programs.push((self.nd, s.value()));
        }
    }

    pub(super) fn is_ask(name: &str) -> bool {
        ASKS.contains(&name)
    }

    /// The query a call is given, when it is not written there in capitals, which `literal` reads.
    pub(super) fn query(&mut self, args: &[&Expr], at: u32) {
        for e in args.iter().take(2) {
            let t = self.text(e).show();
            if !matches!(e, Expr::Lit(_)) || !shouts(&t) {
                self.sql(&t, at);
            }
        }
    }

    pub(super) fn literal(&mut self, s: &str, at: u32) {
        if let Some(p) = s.strip_prefix("CARGO_BIN_EXE_") {
            self.out.programs.push((self.nd, p.to_string()));
        } else if is_word(s) {
            self.out.words.push((self.nd, s.to_string()));
        } else if s.starts_with('-') && s.len() <= WORD {
            // `"--json --all".split(' ')`.
            self.out.words.extend(s.split_whitespace().map(|w| (self.nd, w.to_string())));
        } else if s.len() <= WORD && !s.contains('\n') && s.split_whitespace().next().is_some_and(|w| w.contains(['/', '.'])) {
            // `src/money.rs:<Money as Add>::add`.
            self.out.words.push((self.nd, s.to_string()));
        }
        // A constant is read where it is used.
        if shouts(s) && !matches!(self.n.decl(self.nd).what, Some(What::Const | What::Static)) {
            self.sql(s, at);
        }
    }

    fn sql(&mut self, s: &str, at: u32) {
        let head = s.trim_start().get(..6).unwrap_or_default().to_ascii_lowercase();
        if !matches!(head.as_str(), "select" | "insert" | "update" | "delete" | "replac" | "merge ") && !head.starts_with("with ") {
            return;
        }
        let t = sql::tokens(s, at);
        let word = |i: usize| match t.get(i).map(|x| &x.tok) {
            Some(sql::Tok::Ident(w)) => w.as_str(),
            _ => "",
        };
        let has = |w: &str| (0..t.len()).any(|i| word(i) == w);
        let whole = match head.as_str() {
            "select" => has("from"),
            "update" => has("set"),
            "insert" | "replac" | "merge " => has("into"),
            _ => true,
        };
        if !whole {
            return;
        }
        // `with recent as (...)` names no table.
        let own: Vec<&str> = (0..t.len()).filter(|&i| word(i + 1) == "as" && matches!(t.get(i + 2).map(|x| &x.tok), Some(sql::Tok::Punct('(')))).map(word).collect();
        let (mut uses, mut unknown) = (Vec::new(), Vec::new());
        sql::body_uses(&t, &mut uses, &mut unknown, false);
        for (u, _) in uses {
            let (name, save) = match u {
                sql::Use::Table(n) => (n, false),
                sql::Use::Save(n, ops) if ops != 0 => (n, true),
                _ => continue,
            };
            // `o.total` is a column: its first part is a short name of a table.
            if own.contains(&name.as_str()) || !save && name.contains('.') && !(1..t.len()).any(|i| sql::norm(word(i)) == name && matches!(word(i - 1), "from" | "join")) {
                continue;
            }
            self.io(save, Thing::Table(name), Vec::new(), at);
            if save {
                self.open();
            }
        }
    }

    /// The names inside a format string: `"{total} for {name}"`.
    pub(super) fn format_names(&mut self, s: &str, at: u32) {
        for (hole, _) in holes(s) {
            let name = hole.split(':').next().unwrap_or_default().trim();
            if !name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                continue;
            }
            match self.local_val(name) {
                Some(v) => self.seen.extend(v.made.iter()),
                None => {
                    self.path(&[name.to_string()], at);
                }
            }
        }
    }

    pub(super) fn local_val(&self, name: &str) -> Option<Val> {
        self.locals.iter().rev().find_map(|s| s.get(name)).map(|(_, v)| v.clone())
    }

    /// What a call of `f` gives, when its last line tells.
    fn call_text(&self, f: Option<u32>, args: Vec<Text>, name: String) -> Text {
        match f.filter(|&f| self.n.decl(f).what == Some(What::Fn)) {
            Some(f) => Text(vec![Piece::Call(f, args, name)]),
            None => Text::hole(name),
        }
    }

    /// The last line of a function that gives a text back: `dir.join("state.json")`.
    pub(super) fn tail(&mut self, e: &Expr) {
        let t = self.text(e);
        if t.0.iter().any(|p| matches!(p, Piece::Lit(_) | Piece::Call(..))) {
            self.out.texts.push((self.nd, t));
        }
    }

    /// The text of an expression, as far as the source tells it.
    pub(super) fn text(&self, e: &Expr) -> Text {
        match e {
            Expr::Lit(l) => match &l.lit {
                Lit::Str(s) => Text::lit(s.value()),
                _ => Text::hole("value"),
            },
            Expr::Reference(r) => self.text(&r.expr),
            Expr::Paren(p) => self.text(&p.expr),
            Expr::Group(p) => self.text(&p.expr),
            Expr::Try(t) => self.text(&t.expr),
            Expr::Await(a) => self.text(&a.base),
            Expr::Index(i) => self.text(&i.expr),
            Expr::Unary(u) => self.text(&u.expr),
            Expr::Field(f) => Text::hole(member(&f.member)),
            Expr::Path(p) => {
                let path = names(&p.path);
                let name = path.last().cloned().unwrap_or_default();
                if let [one] = &path[..]
                    && let Some(v) = self.local_val(one)
                {
                    return v.text.unwrap_or_else(|| Text::hole(one));
                }
                match self.lookup(&path).first() {
                    Some(Found::Decl(n)) if self.n.decl(*n).text.is_some() => Text::lit(self.n.decl(*n).text.clone().unwrap()),
                    _ => Text::hole(name),
                }
            }
            Expr::Binary(b) if matches!(b.op, syn::BinOp::Add(_)) => {
                let mut t = self.text(&b.left);
                t.0.extend(self.text(&b.right).0);
                t
            }
            Expr::MethodCall(c) => {
                let name = ident(&c.method);
                match (name.as_str(), c.args.first()) {
                    ("join", Some(a)) => {
                        let mut t = self.text(&c.receiver);
                        t.0.push(Piece::Lit("/".into()));
                        t.0.extend(self.text(a).0);
                        t
                    }
                    ("with_extension", Some(a)) => {
                        let mut t = self.text(&c.receiver);
                        if let Some(Piece::Lit(s)) = t.0.last_mut()
                            && let Some((stem, _)) = s.rsplit_once('.').filter(|(_, ext)| !ext.contains('/'))
                        {
                            *s = stem.to_string();
                        }
                        t.0.push(Piece::Lit(".".into()));
                        t.0.extend(self.text(a).0);
                        t
                    }
                    (n, _) if SAME.contains(&n) => self.text(&c.receiver),
                    _ => {
                        let f = self.n.method(&self.peek(&c.receiver), &name).ok().and_then(|v| v.first().map(|f| f.0));
                        let on = self.text(&c.receiver);
                        if f.is_some() {
                            return self.call_text(f, [on].into_iter().chain(c.args.iter().map(|a| self.text(a))).collect(), name);
                        }
                        // `dir.canonicalize()`: named after what it is called on.
                        match on.0.last() {
                            Some(Piece::Hole(n)) => Text::hole(n),
                            _ => Text::hole(name),
                        }
                    }
                }
            }
            Expr::Call(c) => {
                let Expr::Path(p) = &*c.func else { return Text::hole("value") };
                if let Some(t) = self.held_text(&c.func, c.args.iter().map(|a| self.text(a))) {
                    return t;
                }
                let path = names(&p.path);
                let of = path.len().checked_sub(2).map_or("", |i| path[i].as_str());
                match (of, path.last().map_or("", String::as_str), c.args.first()) {
                    ("Path" | "PathBuf" | "String", "new" | "from", Some(a)) => self.text(a),
                    (_, "Some" | "Ok", Some(a)) => self.text(a),
                    ("env", "var" | "var_os", Some(Expr::Lit(l))) => match &l.lit {
                        Lit::Str(s) => Text::hole(s.value()),
                        _ => Text::hole("var"),
                    },
                    (_, name, _) => {
                        let f = self.lookup(&path).iter().find_map(|f| match f {
                            Found::Decl(n) => Some(*n),
                            _ => None,
                        });
                        self.call_text(f, c.args.iter().map(|a| self.text(a)).collect(), name.to_string())
                    }
                }
            }
            Expr::Macro(m) => self.macro_text(&m.mac),
            _ => Text::hole("value"),
        }
    }

    pub(super) fn macro_text(&self, m: &Macro) -> Text {
        let name = m.path.segments.last().map(|s| ident(&s.ident)).unwrap_or_default();
        let Ok(args) = m.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) else { return Text::hole(name) };
        match name.as_str() {
            "concat" => Text(args.iter().flat_map(|a| self.text(a).0).collect()),
            // `env!("CARGO_MANIFEST_DIR")`: the directory of the package.
            "env" => args.first().map(|a| Text::hole(self.text(a).show())).unwrap_or_default(),
            "format" => {
                let Some(Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. })) = args.first() else { return Text::hole(name) };
                let s = s.value();
                let named = |n: &str| args.iter().find_map(|a| match a {
                    Expr::Assign(a) if matches!(&*a.left, Expr::Path(p) if p.path.is_ident(n)) => Some(self.text(&a.right)),
                    _ => None,
                });
                let (mut out, mut last, mut next) = (Text::default(), 0, 1);
                for (hole, at) in holes(&s) {
                    out.0.push(Piece::Lit(unescaped(&s[last..at])));
                    last = at + hole.len() + 2;
                    let n = hole.split(':').next().unwrap_or_default().trim();
                    let t = if n.is_empty() {
                        next += 1;
                        args.iter().nth(next - 1).map(|a| self.text(a))
                    } else if let Ok(i) = n.parse::<usize>() {
                        args.iter().nth(i + 1).map(|a| self.text(a))
                    } else {
                        named(n).or_else(|| Some(self.local_val(n).and_then(|v| v.text).unwrap_or_else(|| Text::hole(n))))
                    };
                    out.0.extend(t.unwrap_or_else(|| Text::hole("value")).0);
                }
                out.0.push(Piece::Lit(unescaped(&s[last..])));
                out.0.retain(|p| !matches!(p, Piece::Lit(s) if s.is_empty()));
                out
            }
            _ => Text::hole(name),
        }
    }

    /// `include_str!("../data/prices.json")`: from the folder of the file it is written in, so its place in the repo is
    /// known.
    pub(super) fn include(&mut self, args: &Punctuated<Expr, Token![,]>, at: Span) {
        if let Some(a) = args.first() {
            let mut t = self.text(a);
            if let Some(Piece::Lit(s)) = t.0.first_mut().filter(|p| matches!(p, Piece::Lit(s) if !s.starts_with('/'))) {
                let file = &self.n.files[self.n.node_file[self.nd as usize] as usize];
                *s = format!("/{}", under(file.rsplit_once('/').map_or("", |(dir, _)| dir), s));
                t.0.insert(0, Piece::Hole("repo".into()));
            }
            self.io(false, Thing::File(t), Vec::new(), line(at));
        }
    }
}

/// The parts of a list as written: `&["report", month]`, `vec![..]`.
fn elements(e: &Expr) -> Option<Vec<Expr>> {
    match e {
        Expr::Reference(r) => elements(&r.expr),
        Expr::Paren(r) => elements(&r.expr),
        Expr::Array(a) => Some(a.elems.iter().cloned().collect()),
        Expr::Macro(m) if m.mac.path.is_ident("vec") => m.mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated).ok().map(|v| v.into_iter().collect()),
        _ => None,
    }
}

/// The longest text that can be a word of a command line.
const WORD: usize = 120;

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.len() <= WORD && !s.contains(char::is_whitespace)
}

/// The words written in an argument: a text, or a list of them.
fn spelled(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. }) => out.extend(Some(s.value()).filter(|s| is_word(s))),
        Expr::Reference(r) => spelled(&r.expr, out),
        Expr::Paren(r) => spelled(&r.expr, out),
        Expr::Array(a) => a.elems.iter().for_each(|e| spelled(e, out)),
        Expr::MethodCall(c) => spelled(&c.receiver, out),
        Expr::Macro(m) if m.mac.path.is_ident("vec") => {
            if let Ok(v) = m.mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) {
                v.iter().for_each(|e| spelled(e, out));
            }
        }
        _ => {}
    }
}

fn unescaped(s: &str) -> String {
    s.replace("{{", "{").replace("}}", "}")
}

/// The `{...}` of a format string, each with where it starts.
fn holes(s: &str) -> Vec<(&str, usize)> {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'{' {
            if b.get(i + 1) == Some(&b'{') {
                i += 2;
                continue;
            }
            let Some(end) = s[i..].find('}') else { break };
            out.push((&s[i + 1..i + end], i));
            i += end;
        }
        i += 1;
    }
    out
}

/// A query in capitals, which no sentence is.
fn shouts(s: &str) -> bool {
    let s = s.trim_start();
    ["SELECT", "INSERT", "UPDATE", "DELETE", "WITH", "MERGE", "REPLACE"].iter().any(|w| s.strip_prefix(w).is_some_and(|r| r.starts_with(char::is_whitespace)))
}

/// The variable an expression is a part of: `cart` in `&mut cart.lines`.
fn root(e: &Expr) -> Option<String> {
    match e {
        Expr::Path(p) => p.path.get_ident().map(ident),
        Expr::Field(f) => root(&f.base),
        Expr::Index(i) => root(&i.expr),
        Expr::Reference(r) => root(&r.expr),
        Expr::Paren(p) => root(&p.expr),
        Expr::Unary(u) => root(&u.expr),
        _ => None,
    }
}

/// Whether a chain that starts at `OpenOptions::new()` opens the file to write. None: another chain.
fn options(e: &Expr) -> Option<bool> {
    match e {
        Expr::MethodCall(c) => {
            let on = matches!(ident(&c.method).as_str(), "write" | "append" | "create" | "create_new" | "truncate");
            let on = on && !matches!(c.args.first(), Some(Expr::Lit(l)) if matches!(&l.lit, Lit::Bool(b) if !b.value));
            options(&c.receiver).map(|w| w || on)
        }
        Expr::Call(c) => {
            let Expr::Path(p) = &*c.func else { return None };
            let path = names(&p.path);
            matches!(&path[..], [.., a, b] if a == "OpenOptions" && b == "new" || a == "File" && b == "options").then_some(false)
        }
        _ => None,
    }
}

/// The line of a node, for what has a span.
pub(super) fn at(e: &impl Spanned) -> u32 {
    line(e.span())
}
