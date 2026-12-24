//! `[translations]`: which changed keys of a JSON dictionary a screen asks for, so `--review` picks a screen that shows
//! the changed copy and not only one that loads the file.
//!
//! The dictionary's reach in the graph is left as it is: every screen that loads the file. Beside it, the changed keys
//! (the JSON values that differ from the base) are matched to the calls of the configured functions. A literal
//! `t('cart.title')` is a match. A key built at run time, a plural or context form, one of several keys, a key written as a value, or a key that
//! another dictionary also holds is only possible, and the review says so. A key with no call on a screen is listed as
//! not checked. The calls are read only when a configured dictionary changed.

pub mod places;
mod tables;

use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use anyhow::{Result, bail};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::ScopeFlags;
use oxc_span::{GetSpan, SourceType, Span};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use waterline_core::{INIT, Impact, LayoutHit, Tier, Timing, label_has};

use crate::diff::Touched;
use crate::parse::{cooked, static_string};
use crate::report::{Changed, Report};
use places::{Asks, Place, Places};

/// Past this many changed keys in one file (a new language, a rewrite) they are not matched one by one: that would
/// ask for almost every screen.
const MOST: usize = 50;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RulesFile {
    /// Globs of the JSON dictionaries: `locales/*.json`.
    pub dictionaries: Vec<String>,
    /// The functions that take a key first, as the code calls them: `t`, `i18n.t`.
    pub functions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Rules {
    dictionaries: GlobSet,
    functions: Vec<String>,
}

impl Rules {
    pub fn from_file(f: RulesFile) -> Result<Rules> {
        if f.dictionaries.is_empty() || f.functions.is_empty() {
            bail!("translations: set both dictionaries and functions");
        }
        let mut set = GlobSetBuilder::new();
        for d in &f.dictionaries {
            if !d.ends_with(".json") {
                bail!("translations.dictionaries: {d} does not end in .json");
            }
            set.add(GlobBuilder::new(d.trim_start_matches("./")).literal_separator(true).build()?);
        }
        let word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
        if let Some(n) = f.functions.iter().find(|n| !n.split('.').all(word)) {
            bail!("translations.functions: {n} is not a function name such as t or i18n.t");
        }
        Ok(Rules { dictionaries: set.build()?, functions: f.functions })
    }

    pub fn is_dictionary(&self, file: &str) -> bool {
        self.dictionaries.is_match(file)
    }
}

/// `it`, `pt-BR`: a language code.
fn code(s: &str) -> Option<String> {
    let (l, r) = s.split_once(['-', '_']).map_or((s, None), |(l, r)| (l, Some(r)));
    (l.len() == 2 && l.bytes().all(|b| b.is_ascii_lowercase()) && r.is_none_or(|r| (2..=4).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_alphanumeric())))
        .then(|| s.to_string())
}

/// The directories that hold locale files.
pub const DIRS: [&str; 6] = ["locales", "locale", "i18n", "messages", "translations", "lang"];

/// The language of a locale file, by its place: the file's stem or its directory (`locales/it.json`,
/// `messages/it/common.json`).
pub fn language(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    let at = parts.iter().rposition(|p| DIRS.contains(p))?;
    let next = parts.get(at + 1)?;
    code(next.split('.').next().unwrap_or(next))
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".json").unwrap_or(name)
}

/// The language of a configured dictionary, wherever it is: its stem, else its directory.
pub fn dictionary_language(path: &str) -> Option<String> {
    code(stem(path)).or_else(|| code(path.rsplit('/').nth(1)?))
}

/// The values of a dictionary by dotted key. A list is one value.
fn leaves(v: &Value) -> BTreeMap<String, &Value> {
    fn walk<'v>(at: &str, v: &'v Value, out: &mut BTreeMap<String, &'v Value>) {
        match v {
            Value::Object(o) if !o.is_empty() || at.is_empty() => {
                for (k, v) in o {
                    walk(&if at.is_empty() { k.clone() } else { format!("{at}.{k}") }, v, out);
                }
            }
            v => {
                out.insert(at.to_string(), v);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk("", v, &mut out);
    out
}

/// The keys added, removed or with another value.
fn changed_keys(old: &Value, new: &Value) -> Vec<String> {
    let (old, new) = (leaves(old), leaves(new));
    let all: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    all.into_iter().filter(|k| old.get(*k) != new.get(*k)).cloned().collect()
}

/// How sure a call is to ask for a key, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sure {
    /// The call names the key.
    Literal,
    /// The call may ask for it: part of the key, or the way it is chosen, is known.
    Possible,
    /// The key is written as a value (`{ label: 'cart.title' }`), and some call may read it.
    Named,
    /// The call takes a key that only exists at run time: it may ask for any key, so it says nothing of one.
    Any,
}

impl Sure {
    /// As JSON says it.
    pub fn word(self) -> &'static str {
        if self == Sure::Literal { "literal" } else { "possible" }
    }
}

/// The key a call takes, as far as the source says.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Asked {
    /// The key, with `*` for each part made at run time.
    pub text: String,
    /// There is a `*`.
    pub built: bool,
    /// One of several keys: an arm of `a ? 'x' : 'y'`, or a list of fallbacks.
    one_of: bool,
    /// The call passes more than the key, such as `{ count }`.
    options: bool,
    /// Not a call: the key is a string somewhere else.
    value: bool,
    /// The field of a table's entry that holds it: `labelKey` in `const TABS = { cart: { labelKey: 'tabs.cart' } }`.
    field: Option<String>,
}

impl Asked {
    pub fn literal(key: &str) -> Asked {
        Asked { text: key.to_string(), built: false, one_of: false, options: true, value: false, field: None }
    }

    /// `t(...args)`.
    pub fn unknown() -> Asked {
        Asked { text: "*".into(), built: true, one_of: false, options: true, value: false, field: None }
    }
}

#[derive(Debug, Clone)]
struct Call {
    asked: Asked,
    /// Where it is written.
    node: u32,
    /// Where it is read: the same declaration, but for a key in a table.
    start: u32,
    line: u32,
    /// `t('cart.title')`.
    text: String,
}

/// The calls of the configured functions in one file: (position, key, text).
struct Calls<'s> {
    functions: &'s [String],
    /// The changed keys to look for outside calls.
    names: &'s BTreeSet<String>,
    src: &'s str,
    /// How many objects and lists of a top-level value are open, and the innermost field; None in a function or a call.
    table: Option<(u32, Option<String>)>,
    out: Vec<(u32, Asked, String)>,
}

impl Calls<'_> {
    fn within(&mut self, table: Option<(u32, Option<String>)>, walk: impl FnOnce(&mut Self)) {
        let before = std::mem::replace(&mut self.table, table);
        walk(self);
        self.table = before;
    }

    fn deeper(&self) -> Option<(u32, Option<String>)> {
        self.table.as_ref().map(|(n, _)| (n + 1, None))
    }
}

/// `t`, `i18n.t`, `this.i18n.t`.
pub fn callee(e: &Expression) -> Option<String> {
    match e.get_inner_expression() {
        Expression::Identifier(i) => Some(i.name.to_string()),
        Expression::ThisExpression(_) => Some("this".into()),
        Expression::StaticMemberExpression(m) => Some(format!("{}.{}", callee(&m.object)?, m.property.name)),
        _ => None,
    }
}

/// The text of an expression, with `*` for what is made at run time.
fn pattern(e: &Expression) -> (String, bool) {
    let e = e.get_inner_expression();
    if let Some(s) = static_string(e) {
        return (s, false);
    }
    match e {
        Expression::TemplateLiteral(t) => (t.quasis.iter().map(cooked).collect::<Vec<_>>().join("*"), true),
        Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => {
            let ((l, x), (r, y)) = (pattern(&b.left), pattern(&b.right));
            (l + &r, x || y)
        }
        _ => ("*".into(), true),
    }
}

pub fn asked(e: &Expression, one_of: bool, options: bool, out: &mut Vec<Asked>) {
    match e.get_inner_expression() {
        Expression::ConditionalExpression(c) => {
            asked(&c.consequent, true, options, out);
            asked(&c.alternate, true, options, out);
        }
        Expression::LogicalExpression(l) => {
            asked(&l.left, true, options, out);
            asked(&l.right, true, options, out);
        }
        Expression::ArrayExpression(a) => {
            for x in &a.elements {
                match x.as_expression() {
                    Some(x) => asked(x, true, options, out),
                    None => out.push(Asked { text: "*".into(), built: true, one_of: true, options, value: false, field: None }),
                }
            }
        }
        e => {
            let (text, built) = pattern(e);
            out.push(Asked { text, built, one_of, options, value: false, field: None });
        }
    }
}

impl<'a> Visit<'a> for Calls<'_> {
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Some(name) = callee(&it.callee).filter(|n| self.functions.contains(n))
            && let Some(first) = it.arguments.first()
        {
            let mut keys = Vec::new();
            match first.as_expression() {
                Some(e) => asked(e, false, it.arguments.len() > 1, &mut keys),
                None => keys.push(Asked::unknown()),
            }
            let Span { start, end, .. } = first.span();
            let arg = self.src[start as usize..end as usize].split_whitespace().collect::<Vec<_>>().join(" ");
            let short = if arg.chars().count() > 60 { arg.chars().take(59).chain(['…']).collect() } else { arg };
            let text = format!("{name}({short})");
            self.out.extend(keys.into_iter().map(|k| (it.span.start, k, text.clone())));
        }
        self.within(None, |v| walk::walk_call_expression(v, it));
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.within(None, |v| walk::walk_function(v, it, flags));
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.within(None, |v| walk::walk_arrow_function_expression(v, it));
    }

    fn visit_class(&mut self, it: &Class<'a>) {
        self.within(None, |v| walk::walk_class(v, it));
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        self.within(self.deeper(), |v| walk::walk_object_expression(v, it));
    }

    fn visit_array_expression(&mut self, it: &ArrayExpression<'a>) {
        self.within(self.deeper(), |v| walk::walk_array_expression(v, it));
    }

    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        let table = self.table.as_ref().map(|(n, _)| (*n, it.key.static_name().and_then(|k| k.as_str().map(String::from))));
        self.within(table, |v| walk::walk_object_property(v, it));
    }

    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        let text = crate::parse::js_text(it.value);
        // A key with no dot is a word any string may hold.
        if text.contains('.') && self.names.contains(&text) {
            let shown = format!("'{text}'");
            // The field of a flat object (`{ cart: 'tabs.cart' }`) is mostly picked at run time, so it says nothing.
            let field = self.table.clone().filter(|(n, _)| *n > 1).and_then(|(_, f)| f);
            self.out.push((it.span.start, Asked { text, built: false, one_of: false, options: false, value: true, field }, shown));
        }
    }

    // A union of all keys (`type Key = 'a.b' | ...`) uses none of them.
    fn visit_ts_type(&mut self, _: &TSType<'a>) {}
}

/// Whether `text` may call `name`: the last part of it as a whole word, before what can open a call. Cheap, so most
/// files are not parsed.
fn may_call(text: &str, name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    text.match_indices(last).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(word)
            && text[i + last.len()..].chars().next().is_some_and(|c| "(<?!".contains(c) || c.is_whitespace())
    })
}

fn line_starts(src: &str) -> Vec<u32> {
    std::iter::once(0).chain(src.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect()
}

fn calls_in(path: &str, src: &str, functions: &[String], names: &BTreeSet<String>) -> Vec<(u32, Asked, String)> {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, src, SourceType::from_path(path).unwrap_or_default()).parse();
    let mut v = Calls { functions, names, src, table: Some((0, None)), out: Vec::new() };
    v.visit_program(&ret.program);
    let starts = line_starts(src);
    v.out.into_iter().map(|(pos, k, t)| (starts.partition_point(|&s| s <= pos) as u32, k, t)).collect()
}

/// Every call of the functions in the graph's files, and every other place that writes one of `names`, but not in tests.
fn all_calls(rep: &Report, functions: &[String], names: &BTreeSet<String>) -> Vec<Call> {
    let mut files: Vec<&String> = rep.built.ranges.keys().filter(|f| !crate::config::is_test_file(f) && crate::resolve::CODE_EXT.iter().any(|e| f.ends_with(&format!(".{e}")))).collect();
    files.sort();
    files
        .into_par_iter()
        .flat_map_iter(|f| {
            let src = std::fs::read_to_string(rep.cfg.root.join(f)).unwrap_or_default();
            let read = functions.iter().any(|n| may_call(&src, n)) || names.iter().any(|n| n.contains('.') && src.contains(n.as_str()));
            let found = if read { calls_in(f, &src, functions, names) } else { Vec::new() };
            found.into_iter().flat_map(move |(line, asked, text)| {
                nodes_at(rep, f, line).into_iter().map(move |node| Call { asked: asked.clone(), node, start: node, line, text: text.clone() })
            })
        })
        .collect()
}

/// The declarations at a line. Top-level code spans the file, so it counts only where no declaration does.
pub fn nodes_at(rep: &Report, file: &str, line: u32) -> Vec<u32> {
    let names: Vec<&str> = rep.built.ranges[file].iter().filter(|(_, a, b)| (*a..=*b).contains(&line)).map(|r| r.0.as_str()).collect();
    let only_init = names.iter().all(|n| *n == INIT);
    let Some(&fi) = rep.built.file_index.get(file) else { return Vec::new() };
    rep.engine.file_nodes[fi as usize]
        .iter()
        .copied()
        .filter(|&n| {
            let name = rep.built.graph.node_name[n as usize].as_str();
            names.contains(&name) && (only_init || name != INIT) && !rep.built.reexports.contains(&n)
        })
        .collect()
}

fn fits(pattern: &str, key: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(mut rest) = key.strip_prefix(parts.next().unwrap_or("")) else { return false };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else { return rest.is_empty() };
    for p in parts {
        let Some(i) = rest.find(p) else { return false };
        rest = &rest[i + p.len()..];
    }
    rest.ends_with(last)
}

const UNDER_PREFIX: &str = "only if the call's keys start under a prefix";

/// Whether a call may ask for `key` of the dictionary `file`, and why it is not certain. `holds`: the dictionary has
/// this key itself.
fn matches(a: &Asked, key: &str, file: &str, holds: &dyn Fn(&str) -> bool) -> Option<(Sure, Option<&'static str>)> {
    if a.value {
        let group = key.strip_prefix(a.text.as_str()).is_some_and(|r| r.is_empty() || r.starts_with(['.', '_']));
        return group.then_some((Sure::Named, Some("the key is written here and read elsewhere")));
    }
    let mut text = a.text.as_str();
    // `common:save` asks for `save` of `common.json`, and of no other file.
    let mut spaced = false;
    if text != key && let Some((space, rest)) = text.split_once(':') && !space.contains('*') {
        if space != stem(file) {
            return None;
        }
        (text, spaced) = (rest, true);
    }
    if a.built {
        if !fits(text, key) {
            return None;
        }
        let known = spaced || text.contains(char::is_alphanumeric);
        return Some((if known { Sure::Possible } else { Sure::Any }, Some("the key is made at run time")));
    }
    let why = if text == key {
        if !a.one_of {
            return Some((Sure::Literal, None));
        }
        "one of several keys"
    } else if text.is_empty() {
        return None;
    } else if a.options && key.strip_prefix(text).is_some_and(|r| r.starts_with('_')) {
        "a plural or context form"
    } else if key.strip_prefix(text).is_some_and(|r| r.starts_with('.')) {
        "the call names the group that holds it"
    } else if key.strip_suffix(text).is_some_and(|r| r.ends_with('.')) && !holds(text) {
        UNDER_PREFIX
    } else {
        return None;
    };
    Some((Sure::Possible, Some(why)))
}

/// A screen where a call for the key is drawn.
#[derive(Debug, Clone)]
pub struct Show {
    pub screen: u32,
    pub platform: Option<String>,
    /// From the screen to the declaration with the call; empty when a layout around the screen draws it.
    pub chain: Vec<u32>,
    pub sure: Sure,
    pub why: Option<&'static str>,
    render: bool,
    node: u32,
    start: u32,
    line: u32,
    text: String,
}

impl Show {
    /// Best first: a call that names the key, then one drawn at once, then one the screen draws itself and not only a
    /// layout around it.
    fn rank(&self) -> (Sure, bool, bool) {
        (self.sure, !self.render, self.chain.is_empty())
    }
}

/// The screens that draw a call themselves, and the shared layouts that draw one. A text in a layout is around every
/// screen the layout wraps, so those are not counted as screens that ask for it.
#[derive(Default)]
struct Drawn {
    screens: BTreeSet<(Sure, u32)>,
    layouts: BTreeSet<(Sure, u32)>,
}

pub struct Key {
    pub name: String,
    pub shows: Vec<Show>,
    /// Where the calls are drawn, by how sure they are.
    drawn: Drawn,
    /// The same with the surest call of each place, but without the guesses of a prefix.
    pub places: Places,
    /// A call that asks for it, on no screen.
    off: Option<(u32, u32)>,
}

impl Key {
    /// The best places to see it on a platform: calls that name it before calls that may, drawn at once before drawn
    /// on an event, and a screen that draws the call itself before one that only sits under a layout that does.
    pub fn on(&self, platform: &str) -> Vec<&Show> {
        let here = || self.shows.iter().filter(|s| label_has(s.platform.as_deref(), platform));
        let Some(best) = here().map(Show::rank).min() else { return Vec::new() };
        here().filter(|s| s.rank() == best).collect()
    }
}

/// A changed dictionary.
pub struct Dictionary {
    pub keys: Vec<Key>,
    /// Why its keys were not matched to calls.
    pub reason: Option<String>,
    /// The calls whose key is known only at run time, when a key has no better one: (node, line, text).
    any: Vec<(u32, u32, String)>,
}

impl Dictionary {
    /// The keys no screen is known to show.
    fn unmatched(&self) -> Vec<&Key> {
        self.keys.iter().filter(|k| k.shows.is_empty()).collect()
    }

    /// Its text did not change: another layout or order of the same values.
    pub fn same_text(&self) -> bool {
        self.keys.is_empty() && self.reason.is_none()
    }

    /// How many screens, and how many shared layouts, draw a call that may ask for a changed key.
    pub fn asked_on(&self) -> (usize, usize) {
        let count = |of: fn(&Drawn) -> &BTreeSet<(Sure, u32)>| self.keys.iter().flat_map(|k| of(&k.drawn)).map(|(_, at)| *at).collect::<BTreeSet<_>>().len();
        (count(|d| &d.screens), count(|d| &d.layouts))
    }
}

/// The changed dictionaries, by file.
#[derive(Default)]
pub struct Copy(BTreeMap<String, Dictionary>);

/// What one picked screen says of the changed copy: (row, key index), and the rows whose file it loads without a
/// changed key known to show.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shown {
    pub keys: Vec<(usize, usize)>,
    pub file_only: Vec<usize>,
}

/// `old` is the merge base the change is read against; None when files were named instead.
pub fn find(rep: &Report, touched: &Touched, changed: &[Changed], old: Option<&str>) -> Copy {
    let mut out = BTreeMap::new();
    // The files whose keys are matched: (file, its values now, the changed keys).
    let mut found: Vec<(&str, Value, Vec<String>)> = Vec::new();
    let mut reach: HashMap<u32, Impact> = HashMap::default();
    for c in changed.iter().filter(|c| c.names.is_none() && c.file.ends_with(".json")) {
        let rules = rep.cfg.translations.as_ref().filter(|r| r.is_dictionary(&c.file));
        if rules.is_none() && language(&c.file).is_none() {
            continue;
        }
        let mut skip = |reason: String| {
            out.insert(c.file.clone(), Dictionary { keys: Vec::new(), reason: Some(reason), any: Vec::new() });
        };
        if rules.is_none() {
            skip("name this file and the translation function in [translations] of waterline.toml to match its keys".into());
            continue;
        }
        let Some(old) = old else {
            skip("which keys changed is only known with --diff".into());
            continue;
        };
        let read = |text: Option<String>| text.map_or(Ok(json!({})), |t| serde_json::from_str::<Value>(&t));
        // A file missing on one side has no keys there.
        let before = read(crate::diff::git(&rep.cfg.root, &["show", &format!("{old}:{}", c.file)]).ok());
        let after = read(std::fs::read_to_string(rep.cfg.root.join(&c.file)).ok());
        let (Ok(before), Ok(after)) = (before, after) else {
            skip("it could not be read as JSON".into());
            continue;
        };
        let names = changed_keys(&before, &after);
        if names.len() > MOST {
            skip(format!("{} keys changed, more than the {MOST} matched one by one", names.len()));
            continue;
        }
        if names.is_empty() {
            out.insert(c.file.clone(), Dictionary { keys: Vec::new(), reason: None, any: Vec::new() });
            continue;
        }
        found.push((&c.file, after, names));
    }
    let Some(rules) = rep.cfg.translations.as_ref().filter(|_| !found.is_empty()) else { return Copy(out) };
    // A plural is read by its group: `cart.items` for `cart.items.one` and `cart.items_one`.
    let with_groups = |k: &String| k.match_indices(['.', '_']).map(|(i, _)| k[..i].to_string()).chain([k.clone()]).collect::<Vec<_>>();
    let calls = tables::follow(rep, all_calls(rep, &rules.functions, &found.iter().flat_map(|f| f.2.iter().flat_map(with_groups)).collect()));
    let others = dictionaries(rep, rules, touched);
    for (file, after, names) in found {
        let mine = leaves(&after);
        let lang = dictionary_language(file);
        let mut keys = Vec::new();
        let mut any = Vec::new();
        for name in names {
            // Another dictionary of the language holds the key too: a bare key does not say which one is asked.
            let shared = others.iter().any(|(f, v)| {
                let l = dictionary_language(f);
                f != file && (l == lang || l.is_none() || lang.is_none()) && v.get(&name).is_some()
            });
            let mut by: BTreeMap<Sure, Vec<(&Call, Option<&'static str>)>> = BTreeMap::new();
            for call in &calls {
                let Some((mut sure, mut why)) = matches(&call.asked, &name, file, &|k| mine.contains_key(k)) else { continue };
                if sure == Sure::Literal && shared && call.asked.text == name {
                    (sure, why) = (Sure::Possible, Some("another dictionary has this key too"));
                }
                by.entry(sure).or_default().push((call, why));
            }
            // A call that may take any key is no reason to open its screen for this one.
            let run_time = by.remove(&Sure::Any).unwrap_or_default();
            let off = by.iter().find(|(s, _)| **s < Sure::Named).map(|(_, f)| (f[0].0.node, f[0].0.line));
            let (shows, drawn, places) = shows(rep, &by, &mut reach);
            if shows.is_empty() {
                any = run_time.iter().map(|(c, _)| (c.node, c.line, c.text.clone())).collect();
            }
            keys.push(Key { name, shows, drawn, places, off });
        }
        out.insert(file.to_string(), Dictionary { keys, reason: None, any });
    }
    Copy(out)
}

/// The screens that draw the calls, the surest kind first; a less sure kind only while a platform has no screen. Where
/// less sure calls are drawn is kept in any case, but not for the guess that a key is under a prefix.
fn shows(rep: &Report, by: &BTreeMap<Sure, Vec<(&Call, Option<&'static str>)>>, reach: &mut HashMap<u32, Impact>) -> (Vec<Show>, Drawn, Places) {
    let mut out: Vec<Show> = Vec::new();
    let mut drawn = Drawn::default();
    let mut places = Places::default();
    // A surer call of a declaration already says all that another one there could.
    let mut done = HashSet::default();
    for (&sure, calls) in by {
        let enough = ["ios", "android", "web"].iter().all(|p| out.iter().any(|s| label_has(s.platform.as_deref(), p)));
        // One place per screen, platform and timing is enough, for its own calls and for those of the layouts around it.
        let mut seen = HashSet::default();
        // One declaration at a time: a hit's platform and timing are then those of this call.
        for &(call, why) in calls {
            let guess = why == Some(UNDER_PREFIX);
            if (guess && enough) || !done.insert((call.start, guess)) {
                continue;
            }
            let r = reach.entry(call.start).or_insert_with(|| rep.engine.impact(&[call.start]));
            drawn.screens.extend(r.draws.iter().map(|h| (sure, h.screen)));
            drawn.layouts.extend(wrapping(rep, r).map(|l| (sure, l.layout)));
            if !guess {
                let asks = || Asks { sure, why, node: call.node, line: call.line, text: call.text.clone() };
                // Not certain, and only on an event: too weak to name the place, and one shared helper can give a hundred.
                let near = |t: Timing| sure == Sure::Literal || t != Timing::Later;
                r.draws.iter().filter(|h| near(h.timing)).for_each(|h| places.add(Place::Screen(h.screen), asks));
                wrapping(rep, r).filter(|l| near(l.timing)).for_each(|l| places.add(Place::Layout(l.layout), asks));
            }
            if enough {
                continue;
            }
            let own = r.draws.iter().map(|h| (h.screen, &h.platform, h.timing, h.chain.as_slice()));
            let around = r.layouts.iter().filter(|l| l.tier == Tier::Draws).flat_map(|l| {
                rep.built.graph.layouts[l.layout as usize].wraps.iter().map(move |&s| (s, &l.platform, l.timing, [].as_slice()))
            });
            for (screen, platform, timing, chain) in own.chain(around) {
                let render = timing == Timing::Render;
                if seen.insert((screen, platform.clone(), render, chain.is_empty())) {
                    out.push(Show { screen, platform: platform.clone(), chain: chain.to_vec(), sure, why, render, node: call.node, start: call.start, line: call.line, text: call.text.clone() });
                }
            }
        }
    }
    (out, drawn, places)
}

/// The layouts that draw a change around some screen.
fn wrapping<'r>(rep: &'r Report, r: &'r Impact) -> impl Iterator<Item = &'r LayoutHit> {
    r.layouts.iter().filter(|l| l.tier == Tier::Draws && !rep.built.graph.layouts[l.layout as usize].wraps.is_empty())
}

/// Every configured dictionary with its keys (as a flat object): the ones git tracks and the new ones.
fn dictionaries(rep: &Report, rules: &Rules, touched: &Touched) -> Vec<(String, Value)> {
    let tracked = crate::diff::git(&rep.cfg.root, &["-c", "core.quotePath=false", "ls-files", "--", "*.json"]).unwrap_or_default();
    read_flat(rep, tracked.lines().chain(touched.keys().map(String::as_str)).filter(|f| rules.is_dictionary(f)).collect())
}

fn read_flat(rep: &Report, files: BTreeSet<&str>) -> Vec<(String, Value)> {
    files
        .into_par_iter()
        .filter_map(|f| {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(rep.cfg.root.join(f)).ok()?).ok()?;
            let flat = leaves(&v).into_iter().map(|(k, v)| (k, v.clone())).collect::<serde_json::Map<_, _>>();
            Some((f.to_string(), Value::Object(flat)))
        })
        .collect()
}

/// What the functions of `[translations]` can ask for, as `--texts` reads it: every key with its text, by dictionary.
/// Without `[translations]`, the usual functions and the `locale` file of `[surfaces]`.
pub struct Texts {
    pub functions: Vec<String>,
    /// The dictionary a person is shown first leads.
    files: Vec<(String, Value)>,
}

/// A group or a set of plural forms with more keys than this is not one text.
const FORMS: usize = 6;

impl Texts {
    pub fn load(rep: &Report) -> Texts {
        let locale = rep.cfg.surfaces.locale.as_deref().map(|l| l.trim_start_matches("./"));
        let (functions, mut files) = match &rep.cfg.translations {
            Some(rules) => {
                let git = |args: &[&str]| crate::diff::git(&rep.cfg.root, args).unwrap_or_default();
                let list = git(&["-c", "core.quotePath=false", "ls-files", "--cached", "--others", "--exclude-standard", "--", "*.json"]);
                (rules.functions.clone(), read_flat(rep, list.lines().filter(|f| rules.is_dictionary(f)).collect()))
            }
            None => (["t", "i18n.t", "translate"].map(String::from).to_vec(), read_flat(rep, locale.into_iter().collect())),
        };
        files.sort_by_key(|(f, _)| (Some(f.as_str()) != locale, dictionary_language(f).as_deref() != Some("en")));
        Texts { functions, files }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Some dictionary has this very key.
    pub fn has(&self, key: &str) -> bool {
        self.files.iter().any(|(f, v)| v.get(bare(key, f)).is_some())
    }

    /// The text a call gets from each dictionary that has the key, and why a match is not certain.
    pub fn of(&self, a: &Asked) -> (Vec<(&str, String)>, Option<&'static str>) {
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), String::from);
        let (mut out, mut unsure) = (Vec::new(), None);
        for (file, v) in &self.files {
            if let Some(x) = v.get(bare(&a.text, file)) {
                out.push((file.as_str(), text(x)));
                continue;
            }
            let Some(all) = v.as_object() else { continue };
            let found: Vec<(&Value, Option<&'static str>)> =
                all.iter().filter_map(|(k, x)| matches(a, k, file, &|k| all.contains_key(k)).map(|(_, why)| (x, why))).collect();
            // A key under a prefix is a guess: only when one key ends that way.
            let most = if found.iter().any(|(_, why)| *why == Some(UNDER_PREFIX)) { 1 } else { FORMS };
            if !found.is_empty() && found.len() <= most {
                unsure = unsure.or(found[0].1);
                out.push((file.as_str(), found.iter().map(|(x, _)| text(x)).collect::<Vec<_>>().join(" | ")));
            }
        }
        (out, unsure)
    }
}

/// `common:save` as `common.json` has it.
fn bare<'k>(key: &'k str, file: &str) -> &'k str {
    key.split_once(':').filter(|(space, _)| *space == stem(file)).map_or(key, |(_, rest)| rest)
}

impl Copy {
    pub fn of(&self, file: &str) -> Option<&Dictionary> {
        self.0.get(file)
    }

    /// The changed dictionaries that `[translations]` names.
    pub fn configured<'c>(&'c self, rep: &'c Report) -> impl Iterator<Item = (&'c String, &'c Dictionary)> {
        self.0.iter().filter(|(f, _)| rep.cfg.translations.as_ref().is_some_and(|r| r.is_dictionary(f)))
    }

    /// Some changed copy is not known to show on a screen.
    pub fn is_open(&self) -> bool {
        self.0.values().any(|d| d.reason.is_some() || !d.unmatched().is_empty())
    }

    /// The best call for a key on a screen.
    fn show(&self, file: &str, key: usize, screen: u32, platform: Option<&str>) -> Option<(&Key, &Show)> {
        let k = &self.of(file)?.keys[key];
        let on = |s: &&Show| s.screen == screen && platform.is_none_or(|p| label_has(s.platform.as_deref(), p));
        k.shows.iter().filter(on).min_by_key(|s| (s.rank(), s.chain.len())).map(|s| (k, s))
    }

    /// The way from a screen to the call for one of `keys`, when the screen draws one itself.
    pub fn chain<'c>(&'c self, file: &str, keys: impl Iterator<Item = usize>, screen: u32, platform: &str) -> Option<&'c [u32]> {
        keys.filter_map(|k| self.show(file, k, screen, Some(platform))).map(|(_, s)| s.chain.as_slice()).filter(|c| !c.is_empty()).min_by_key(|c| c.len())
    }

    /// One of the keys a screen was picked for is only possible there.
    pub fn is_unsure<'f>(&self, shown: &Shown, screen: u32, platform: &str, file_of: &dyn Fn(usize) -> &'f str) -> bool {
        shown.keys.iter().filter_map(|&(i, k)| self.show(file_of(i), k, screen, Some(platform))).any(|(_, s)| s.sure != Sure::Literal)
    }

    /// The declarations that call for the keys a screen shows.
    pub fn callers<'f>(&self, shown: &Shown, screen: u32, platform: &str, file_of: &dyn Fn(usize) -> &'f str) -> Vec<u32> {
        shown.keys.iter().filter_map(|&(i, k)| self.show(file_of(i), k, screen, Some(platform))).map(|(_, s)| s.start).collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// The languages of the changed dictionaries a screen shows or loads.
    pub fn languages<'f>(&self, shown: &Shown, file_of: &dyn Fn(usize) -> &'f str) -> Vec<String> {
        let rows = shown.keys.iter().map(|k| k.0).chain(shown.file_only.iter().copied());
        rows.filter_map(|i| dictionary_language(file_of(i))).collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// Per key a screen was picked for: how sure it is, and the call. `file_of` gives a row's file.
    pub fn shown_json<'f>(&self, rep: &Report, shown: &Shown, screen: u32, platform: &str, file_of: &dyn Fn(usize) -> &'f str) -> Value {
        let list = shown.keys.iter().filter_map(|&(i, k)| {
            let (key, s) = self.show(file_of(i), k, screen, Some(platform))?;
            let g = &rep.built.graph;
            let mut v = json!({
                "id": file_of(i),
                "key": key.name,
                "language": dictionary_language(file_of(i)),
                "match": s.sure.word(),
                "why": s.why,
                "call": s.text,
                "file": rep.file(g.node_file[s.node as usize]),
                "line": s.line,
            });
            let also = key.places.json(rep, s.sure);
            if !also.is_empty() {
                v["also"] = json!(also);
            }
            Some(v)
        });
        Value::Array(list.collect())
    }

    pub fn shown_text<'f>(&self, rep: &Report, shown: &Shown, screen: u32, platform: &str, file_of: &dyn Fn(usize) -> &'f str) -> Vec<String> {
        let mut out = Vec::new();
        for &(i, k) in &shown.keys {
            let Some((key, s)) = self.show(file_of(i), k, screen, Some(platform)) else { continue };
            let at = rep.d(&format!("{}:{}", rep.short(rep.file(rep.built.graph.node_file[s.node as usize])), s.line));
            let name = match dictionary_language(file_of(i)) {
                Some(l) => format!("{} [{l}]", key.name),
                None => key.name.clone(),
            };
            out.push(match s.why {
                None => format!("asks for changed key {name}: {}  {at}", s.text),
                Some(why) => format!("may ask for changed key {name}: {}  {at}  {}", s.text, rep.d(&format!("({why})"))),
            });
            // Said once for a key that changed in several languages.
            for line in key.places.text(rep, &key.name, s.sure, (s.node, s.line)) {
                if !out.contains(&line) {
                    out.push(line);
                }
            }
        }
        for &i in &shown.file_only {
            out.push(format!("checks only that {} loads: the changed copy still needs verification", rep.short(file_of(i))));
        }
        out
    }

    /// The changed copy no picked screen is known to show, by file.
    pub fn open_json(&self, rep: &Report) -> Value {
        let list = self.0.iter().filter(|(_, d)| d.reason.is_some() || !d.unmatched().is_empty());
        Value::Array(list.map(|(f, d)| json!({ "id": f, "keys": d.unmatched().iter().map(|k| &k.name).collect::<Vec<_>>(), "reason": d.reason,
            "run_time_calls": d.any.len(),
            "run_time_call": d.any.first().map(|(n, line, text)| json!({ "call": text, "file": rep.file(rep.built.graph.node_file[*n as usize]), "line": line })),
        })).collect())
    }

    pub fn open_text(&self, rep: &Report) {
        if !self.is_open() {
            return;
        }
        println!("\n{}", rep.b("Changed copy to verify by hand: no screen is known to show it"));
        for (f, d) in &self.0 {
            if let Some(r) = &d.reason {
                println!("  {}  {}", rep.short(f), rep.d(r));
            }
            for k in d.unmatched() {
                let why = match k.off {
                    Some((n, line)) => format!("asked for at {}:{line}, which no screen draws", rep.short(rep.file(rep.built.graph.node_file[n as usize]))),
                    None => "no call names it".into(),
                };
                println!("  {}  {}  {}", rep.short(f), k.name, rep.d(&why));
            }
            if let Some((n, line, text)) = d.any.first() {
                let at = format!("{}:{line}", rep.short(rep.file(rep.built.graph.node_file[*n as usize])));
                let calls = if d.any.len() == 1 { "1 call takes".to_string() } else { format!("{} calls take", d.any.len()) };
                println!("    {calls} a key known only at run time, so any of them may be asked for: {text}  {}", rep.d(&at));
            }
        }
    }
}

/// Whether a file is one the review should hold though nothing imports it: a dictionary loaded at run time.
pub fn loose<'t>(cfg: &crate::config::Config, built: &crate::graph::Built, touched: &'t Touched) -> Vec<&'t String> {
    let Some(rules) = &cfg.translations else { return Vec::new() };
    touched.keys().filter(|f| rules.is_dictionary(f) && !built.file_index.contains_key(*f)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(src: &str) -> Vec<Asked> {
        calls_in("a.tsx", src, &["t".into(), "i18n.t".into()], &BTreeSet::from(["n.v".to_string()])).into_iter().map(|c| c.1).collect()
    }

    fn sure(src: &str, key: &str, file: &str) -> Option<Sure> {
        asks(src).iter().filter_map(|a| matches(a, key, file, &|_| false)).map(|m| m.0).min()
    }

    #[test]
    fn changed_keys_are_leaves_added_removed_or_edited() {
        let old = json!({ "a": "1", "b": { "c": "2", "d": "3" }, "gone": "x", "list": ["p", "q"] });
        let new = json!({ "b": { "d": "3", "c": "two" }, "a": "1", "new": "y", "list": ["p", "r"] });
        assert_eq!(changed_keys(&old, &new), ["b.c", "gone", "list", "new"]);
        assert!(changed_keys(&old, &old).is_empty());
    }

    #[test]
    fn only_a_literal_key_is_certain() {
        let f = "locales/en.json";
        assert_eq!(sure("t('a.b')", "a.b", f), Some(Sure::Literal));
        assert_eq!(sure("i18n.t(`a.b` as Key)", "a.b", f), Some(Sure::Literal));
        assert_eq!(sure("t(ok ? 'a.b' : 'c')", "a.b", f), Some(Sure::Possible));
        assert_eq!(sure("t(['x', 'a.b'])", "a.b", f), Some(Sure::Possible));
        assert_eq!(sure("t(`a.${x}`)", "a.b", f), Some(Sure::Possible));
        assert_eq!(sure("t('a.' + x)", "a.b", f), Some(Sure::Possible));
        assert_eq!(sure("t(key)", "a.b", f), Some(Sure::Any));
        assert_eq!(sure("t('item', { count })", "item_one", f), Some(Sure::Possible));
        assert_eq!(sure("t('a', { returnObjects: true })", "a.b", f), Some(Sure::Possible));
        assert_eq!(sure("t('b')", "a.b", f), Some(Sure::Possible));
        for other in ["t('a.bc')", "t(`c.${x}`)", "t('item')", "other('a.b')", "x.t('a.b')", "t()"] {
            assert_eq!(sure(other, "a.b", f), None, "{other}");
        }
        assert_eq!(sure("t('item')", "item_one", f), None, "no options, no form");
    }

    #[test]
    fn a_key_written_as_a_value_is_better_than_none() {
        let f = "locales/en.json";
        assert_eq!(sure("const tabs = { label: 'n.v' }; t(tabs.label)", "n.v", f), Some(Sure::Named));
        assert_eq!(sure("t('n.v')", "n.v", f), Some(Sure::Literal));
        assert_eq!(sure("type Key = 'n.v' | 'n.w'", "n.v", f), None);
    }

    #[test]
    fn a_namespace_names_the_file() {
        assert_eq!(sure("t('common:save')", "save", "locales/en/common.json"), Some(Sure::Literal));
        assert_eq!(sure("t('common:save')", "save", "locales/en/cart.json"), None);
        assert_eq!(sure("t('Total: all')", "Total: all", "locales/en.json"), Some(Sure::Literal));
    }

    #[test]
    fn patterns_fit_whole_keys() {
        assert!(fits("a.*.c", "a.b.c") && fits("*", "x") && fits("a", "a") && fits("*b", "ab"));
        assert!(!fits("a.*", "b.a.c") && !fits("a", "ab") && !fits("a*a", "a") && !fits("a.*.c", "a.b.d"));
    }

    #[test]
    fn files_without_a_call_are_not_parsed() {
        assert!(may_call("x = t('a')", "t") && may_call("i18n.t<K>('a')", "i18n.t"));
        assert!(!may_call("set('a'); format(b); $t('a')", "t"));
    }

    #[test]
    fn rules_are_checked() {
        let rules = |d: &str, f: &str| Rules::from_file(RulesFile { dictionaries: vec![d.into()], functions: vec![f.into()] });
        assert!(rules("locales/*.ts", "t").is_err() && rules("locales/*.json", "t('a')").is_err());
        let r = rules("./locales/*.json", "i18n.t").unwrap();
        assert!(r.is_dictionary("locales/en.json") && !r.is_dictionary("locales/en/a.json"));
    }
}
