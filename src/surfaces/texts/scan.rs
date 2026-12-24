//! The words one parsed file shows: calls of a translation function, text between tags, and the attributes and keys
//! that hold text (`label`, `confirmLabel`, `title`, `placeholder`). Each with the element that shows it and the popups
//! it is written inside. Positions become lines; `texts` gives each to the declaration that holds it.

use rustc_hash::FxHashSet as HashSet;
use std::rc::Rc;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType, Span};

use crate::parse::{cooked, js_text, static_string};
use crate::surfaces::Rules;
use crate::surfaces::items::is_handler;
use crate::surfaces::scan::callee;
use crate::surfaces::titles::Titles;
use crate::surfaces::triggers::{attr_name, element_name};
use super::uses;
use crate::translations::{Asked, asked, callee as dotted};

/// Stands for a part of a text that is only known at run time.
pub const HOLE: &str = "{…}";

/// Something that may be a popup and holds a text: the element or the call, as written, with its title.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Frame {
    Element(String, Option<String>),
    Call(String, Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Words {
    /// Text as written, with `HOLE` for each part made at run time.
    Plain(String),
    /// A call that asks for a key: the key as far as the source says, and the call.
    Ask(Asked, String),
    /// A string shaped like a key (`cart.title`), written as a value: a text only if a dictionary has the key.
    Key(String),
}

#[derive(Debug, Clone)]
pub struct Found {
    pub line: u32,
    pub words: Words,
    /// The control that holds it, else the element.
    pub element: Option<String>,
    /// `element` is a control: it has a handler, or a link's address.
    pub control: bool,
    /// The popups it is written inside, outermost first.
    pub frames: Vec<Frame>,
}

/// An element drawn, and the popups it is written inside.
#[derive(Debug, Clone)]
pub struct Drawn {
    pub line: u32,
    pub name: String,
    pub frames: Vec<Frame>,
}

/// A use of a top-level declaration or an import, by the name its file gives it.
#[derive(Debug, Clone)]
pub struct Use {
    pub line: u32,
    pub name: String,
    /// The words of what it names can show here (see `uses`).
    pub counts: bool,
}

#[derive(Debug, Default)]
pub struct File {
    pub texts: Vec<Found>,
    pub drawn: Vec<Drawn>,
    pub uses: Vec<Use>,
    /// Lines of the top-level constants a call makes: `const useCart = create(...)`.
    pub made: Vec<(u32, String)>,
}

struct Element {
    name: String,
    control: bool,
}

struct Scan<'s> {
    src: &'s str,
    functions: &'s [String],
    rules: &'s Rules,
    titles: Rc<Titles>,
    elements: Vec<Element>,
    frames: Vec<Frame>,
    /// Positions of strings already read.
    done: HashSet<u32>,
    texts: Vec<(u32, Found)>,
    drawn: Vec<(u32, Drawn)>,
}

pub fn scan(path: &str, src: &str, functions: &[String], rules: &Rules) -> File {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, src, SourceType::from_path(path).unwrap_or_default()).parse();
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
    let titles = Rc::new(Titles::new(sem.nodes(), sem.scoping()));
    let mut s = Scan {
        src,
        functions,
        rules,
        titles,
        elements: Vec::new(),
        frames: Vec::new(),
        done: HashSet::default(),
        texts: Vec::new(),
        drawn: Vec::new(),
    };
    s.visit_program(&ret.program);
    let starts: Vec<u32> =
        std::iter::once(0).chain(src.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
    let line = |pos: u32| starts.partition_point(|&s| s <= pos) as u32;
    let done = s.done;
    // A key-shaped string that was read as something else is not listed twice.
    s.texts.retain(|(pos, f)| !matches!(f.words, Words::Key(_)) || !done.contains(pos));
    s.texts.sort_by_key(|(pos, _)| *pos);
    File {
        texts: s.texts.into_iter().map(|(pos, f)| Found { line: line(pos), ..f }).collect(),
        drawn: s.drawn.into_iter().map(|(pos, d)| Drawn { line: line(pos), ..d }).collect(),
        uses: uses::uses(&sem).into_iter().map(|(pos, name, counts)| Use { line: line(pos), name, counts }).collect(),
        made: uses::made(&ret.program).into_iter().map(|(pos, name)| (line(pos), name)).collect(),
    }
}

/// Words a name ends in when it holds text: `title`, `confirmLabel`, `accessibilityHint`, `aria-label`.
const NAMES: [&str; 12] =
    ["label", "title", "subtitle", "text", "placeholder", "hint", "message", "description", "heading", "caption", "alt", "tooltip"];
/// Of these, the ones that also name things no one reads, in an object with no label and no handler.
const LOOSE: [&str; 3] = ["text", "message", "description"];

/// The last word of a name, when it is one of `NAMES`.
fn text_name(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    NAMES.into_iter().find(|n| {
        lower.strip_suffix(n).is_some_and(|rest| {
            rest.is_empty() || rest.ends_with('-') || name[rest.len()..].starts_with(|c: char| c.is_ascii_uppercase())
        })
    })
}

/// Text a person can read: it holds a letter, and is no color.
fn is_text(s: &str) -> bool {
    let known = s.replace(HOLE, "");
    known.chars().any(char::is_alphabetic) && !(s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit()))
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `cart.title`, `common:save`.
fn is_key(s: &str) -> bool {
    s.contains(['.', ':']) && !s.contains('/') && !s.contains(char::is_whitespace) && s.starts_with(char::is_alphabetic) && s.ends_with(char::is_alphanumeric)
}

/// The text an expression gives, one per branch, each with its position. A part made at run time is a `HOLE`.
fn words_of(e: &Expression, out: &mut Vec<(u32, String)>) {
    match e.without_parentheses() {
        Expression::ConditionalExpression(c) => {
            words_of(&c.consequent, out);
            words_of(&c.alternate, out);
        }
        Expression::LogicalExpression(l) => {
            if l.operator != LogicalOperator::And {
                words_of(&l.left, out);
            }
            words_of(&l.right, out);
        }
        Expression::TSAsExpression(x) => words_of(&x.expression, out),
        Expression::TSSatisfiesExpression(x) => words_of(&x.expression, out),
        Expression::TSNonNullExpression(x) => words_of(&x.expression, out),
        e => out.extend(joined(e).map(|s| (e.span().start, s))),
    }
}

/// A string, a template, or strings added up.
fn joined(e: &Expression) -> Option<String> {
    match e.without_parentheses() {
        Expression::StringLiteral(s) => Some(js_text(s.value)),
        Expression::TemplateLiteral(t) => Some(t.quasis.iter().map(cooked).collect::<Vec<_>>().join(HOLE)),
        Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => {
            let (l, r) = (joined(&b.left), joined(&b.right));
            (l.is_some() || r.is_some()).then(|| l.unwrap_or_else(|| HOLE.into()) + &r.unwrap_or_else(|| HOLE.into()))
        }
        _ => None,
    }
}

/// A list of utility classes (`text-white dark:text-black`), which style objects hold under names such as `label`.
fn is_classes(s: &str) -> bool {
    const HEADS: [&str; 8] = ["text-", "font-", "bg-", "border-", "px-", "py-", "mb-", "mt-"];
    s.split_whitespace().any(|w| HEADS.iter().any(|h| w.rsplit(':').next().unwrap_or(w).starts_with(h)))
}

/// `{ title: 'cardTitle' }`, `{ caption: 'caption' }`: the name of something in the code, not words.
fn is_name(key: &str, s: &str) -> bool {
    s == key || (s.starts_with(|c: char| c.is_ascii_lowercase()) && s.contains(|c: char| c.is_ascii_uppercase()) && s.chars().all(|c| c.is_ascii_alphanumeric()))
}

impl Scan<'_> {
    fn push(&mut self, pos: u32, words: Words) {
        let element = self.elements.iter().rev().find(|e| e.control).or(self.elements.last());
        let found = Found {
            line: 0,
            words,
            element: element.map(|e| e.name.clone()),
            control: element.is_some_and(|e| e.control),
            frames: self.frames.clone(),
        };
        self.texts.push((pos, found));
    }

    fn plain(&mut self, pos: u32, s: &str) {
        let s = squash(s);
        if is_text(&s) && self.done.insert(pos) {
            self.push(pos, Words::Plain(s));
        }
    }

    fn words(&mut self, e: &Expression) {
        let mut found = Vec::new();
        words_of(e, &mut found);
        for (pos, s) in found {
            self.plain(pos, &s);
        }
    }

    /// The text of an element's children: `Hi {name}` is one text with a hole, and an element between two ends it.
    fn children(&mut self, children: &[JSXChild]) {
        let mut at: Option<u32> = None;
        let mut text = String::new();
        for c in children {
            let (pos, more) = match c {
                // A child on lines of its own ends with a space, which `plain` trims.
                JSXChild::Text(t) => (t.span.start + (t.value.len() - t.value.trim_start().len()) as u32, Some(t.value.to_string())),
                JSXChild::ExpressionContainer(x) => match x.expression.as_expression() {
                    None => continue,
                    Some(e) => {
                        let s = joined(e).or_else(|| (!self.is_own(e) && !self.is_ask(e)).then(|| HOLE.to_string()));
                        if s.is_some() && static_string(e.without_parentheses()).is_some() {
                            self.done.insert(e.without_parentheses().span().start);
                        }
                        if s.is_none() {
                            self.words(e);
                        }
                        (e.span().start, s)
                    }
                },
                other => (other.span().start, None),
            };
            match more {
                Some(s) => {
                    if !s.trim().is_empty() {
                        at.get_or_insert(pos);
                    }
                    text += &s;
                }
                None => {
                    if let Some(p) = at.take() {
                        self.plain(p, &text);
                    }
                    text.clear();
                }
            }
        }
        if let Some(p) = at {
            self.plain(p, &text);
        }
    }

    /// The expression draws something, or a branch of it holds words: it is no value to leave a hole for. `n || 0` is one.
    fn is_own(&self, e: &Expression) -> bool {
        let own = |e: &Expression| joined(e).is_some() || self.is_ask(e) || self.is_own(e);
        match e.without_parentheses() {
            Expression::JSXElement(_) | Expression::JSXFragment(_) => true,
            Expression::ConditionalExpression(c) => own(&c.consequent) || own(&c.alternate),
            Expression::LogicalExpression(l) => own(&l.left) || own(&l.right),
            Expression::CallExpression(c) => c.arguments.iter().any(|a| {
                matches!(a.as_expression().map(Expression::without_parentheses), Some(Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)))
            }),
            _ => false,
        }
    }

    fn is_ask(&self, e: &Expression) -> bool {
        matches!(e.without_parentheses(), Expression::CallExpression(c) if dotted(&c.callee).is_some_and(|n| self.functions.contains(&n)))
    }

    /// An element that is a popup, or whose name says it may be one.
    fn frame(&self, o: &JSXOpeningElement, name: &str) -> Option<Frame> {
        let base = name.split('.').next().unwrap_or(name);
        // `<DropdownMenu.Item title="Edit">` is in the menu, and its title is not the menu's.
        let title = if base == name { self.titles.element(o) } else { None };
        (self.rules.primitive_kind(base).is_some() || self.rules.named(base).is_some()).then(|| Frame::Element(base.to_string(), title))
    }
}

/// Attributes that make an element a control. `onLayout` and `onScroll` do not.
fn is_control(o: &JSXOpeningElement) -> bool {
    o.attributes.iter().any(|a| match a {
        JSXAttributeItem::Attribute(a) => {
            let n = attr_name(a);
            matches!(n.as_str(), "href" | "to")
                || ["onPress", "onClick", "onSelect", "onChange", "onValueChange", "onCheckedChange", "onLongPress", "onTap"].iter().any(|h| n.starts_with(h))
        }
        _ => false,
    })
}

impl<'a> Visit<'a> for Scan<'_> {
    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        let o = &it.opening_element;
        let name = element_name(&o.name).unwrap_or_default();
        if name.starts_with(|c: char| c.is_ascii_uppercase()) {
            let base = name.split('.').next().unwrap_or(&name).to_string();
            self.drawn.push((it.span.start, Drawn { line: 0, name: base, frames: self.frames.clone() }));
        }
        let frame = self.frame(o, &name);
        let framed = frame.is_some();
        self.frames.extend(frame);
        self.elements.push(Element { name, control: is_control(o) });
        self.children(&it.children);
        walk::walk_jsx_element(self, it);
        self.elements.pop();
        if framed {
            self.frames.pop();
        }
    }

    fn visit_jsx_fragment(&mut self, it: &JSXFragment<'a>) {
        self.children(&it.children);
        walk::walk_jsx_fragment(self, it);
    }

    fn visit_jsx_attribute(&mut self, it: &JSXAttribute<'a>) {
        let name = attr_name(it);
        let key = name == "i18nKey";
        if key || name == "children" || text_name(&name).is_some() {
            match &it.value {
                Some(JSXAttributeValue::StringLiteral(s)) if key => {
                    let text = js_text(s.value);
                    self.done.insert(s.span.start);
                    self.push(s.span.start, Words::Ask(Asked::literal(&text), format!("i18nKey=\"{text}\"")));
                }
                Some(JSXAttributeValue::StringLiteral(s)) => self.plain(s.span.start, &js_text(s.value)),
                Some(JSXAttributeValue::ExpressionContainer(c)) if !key => c.expression.as_expression().into_iter().for_each(|e| self.words(e)),
                _ => {}
            }
        }
        walk::walk_jsx_attribute(self, it);
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        let names = || {
            it.properties.iter().filter_map(|p| match p {
                ObjectPropertyKind::ObjectProperty(p) => Some((p, p.key.static_name()?.as_str()?.to_string())),
                _ => None,
            })
        };
        // `{ title: '#fff' }` is no label.
        let reads = |e: &Expression| {
            let mut found = Vec::new();
            words_of(e, &mut found);
            found.is_empty() || found.iter().any(|(_, s)| is_text(s) && !is_classes(s))
        };
        let labelled =
            names().any(|(p, n)| is_handler(&p.key) || (text_name(&n).is_some_and(|w| !LOOSE.contains(&w)) && reads(&p.value)));
        let shown = labelled || !self.elements.is_empty() || !self.frames.is_empty();
        for (p, n) in names() {
            if text_name(&n).is_some_and(|w| shown || !LOOSE.contains(&w)) {
                let mut found = Vec::new();
                words_of(&p.value, &mut found);
                for (pos, s) in found.iter().filter(|(_, s)| !is_classes(s) && !is_name(&n, s)) {
                    self.plain(*pos, s);
                }
            }
        }
        walk::walk_object_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Some(name) = dotted(&it.callee).filter(|n| self.functions.contains(n))
            && let Some(first) = it.arguments.first()
        {
            let mut keys = Vec::new();
            match first.as_expression() {
                Some(e) => asked(e, false, it.arguments.len() > 1, &mut keys),
                None => keys.push(Asked::unknown()),
            }
            let Span { start, end, .. } = first.span();
            let call = format!("{name}({})", squash(&self.src[start as usize..end as usize]));
            for k in keys {
                self.push(it.span.start, Words::Ask(k, call.clone()));
            }
            // What the key is made of is no text.
            let from = self.texts.len();
            it.arguments.iter().for_each(|a| self.visit_argument(a));
            let kept: Vec<_> = self.texts.drain(from..).filter(|(pos, _)| !(start..end).contains(pos)).collect();
            self.texts.extend(kept);
            return;
        }
        let frame = callee(&it.callee)
            .filter(|n| self.rules.call_kind(n).is_some())
            .map(|n| Frame::Call(n, self.titles.call(it.arguments.first().and_then(|a| a.as_expression()))));
        let Some(frame) = frame else { return walk::walk_call_expression(self, it) };
        self.frames.push(frame);
        // The button that shows an alert is not what the alert's words are on.
        let around = std::mem::take(&mut self.elements);
        it.arguments.iter().filter_map(|a| a.as_expression()).for_each(|e| self.words(e));
        walk::walk_call_expression(self, it);
        self.elements = around;
        self.frames.pop();
    }

    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        let s = js_text(it.value);
        if is_key(&s) {
            self.push(it.span.start, Words::Key(s));
        }
    }

    fn visit_import_declaration(&mut self, _: &ImportDeclaration<'a>) {}

    // `type Key = 'a.b' | ...` shows none of them.
    fn visit_ts_type(&mut self, _: &TSType<'a>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(src: &str) -> Vec<String> {
        let rules = Rules::from_file(None).unwrap();
        let shown = |f: Found| {
            let words = match f.words {
                Words::Plain(s) => s,
                Words::Ask(_, call) => call,
                Words::Key(k) => format!("key {k}"),
            };
            let on = f.element.map_or(String::new(), |e| format!(" on {e}{}", if f.control { "!" } else { "" }));
            let within = f.frames.last().map_or(String::new(), |f| format!(" in {}", match f { Frame::Element(n, _) | Frame::Call(n, _) => n }));
            format!("{}: {words}{on}{within}", f.line)
        };
        scan("x.tsx", src, &["t".to_string()], &rules).texts.into_iter().map(shown).collect()
    }

    #[test]
    fn text_between_tags_joins_values_and_stops_at_elements() {
        assert_eq!(read("<Text>Hi {user.name}, you have {n} new</Text>"), ["1: Hi {…}, you have {…} new on Text"]);
        assert_eq!(read("<Text>\n  Read the\n  <Link href=\"/x\">terms</Link> first\n</Text>"), ["2: Read the on Text", "3: terms on Link!", "3: first on Text"]);
        assert_eq!(read("<Text>{ok ? 'Yes' : `No, ${why}`}{open && 'Open'}{n} · {'%'}</Text>"), ["1: Yes on Text", "1: No, {…} on Text", "1: Open on Text"]);
        assert_eq!(read("<Text>Sets ({sets.length || 0})</Text>"), ["1: Sets ({…}) on Text"]);
        assert_eq!(read("<List>{rows.map((r) => <Row title={r.name} label=\"Row\" />)}</List>"), ["1: Row on Row"]);
    }

    #[test]
    fn attributes_and_objects_that_hold_text() {
        assert_eq!(
            read("<Field aria-label=\"Name\" placeholder={'Ada'} name=\"first\" testID=\"field\" titleStyle=\"bold\" onChange={f} />"),
            ["1: Name on Field!", "1: Ada on Field!"]
        );
        assert_eq!(read("const a = [{ label: 'Day', value: 'day', text: 'Every day' }];"), ["1: Day", "1: Every day"]);
        assert_eq!(read("const colors = { text: 'black', title: '#fff' }; log({ message: 'Sent' });"), [""; 0]);
        assert_eq!(read("const look = { label: 'font-bold dark:text-black', text: 'black' };"), [""; 0]);
        assert_eq!(read("const role = { title: 'cardTitle', caption: 'caption', label: 'Size' };"), ["1: Size"]);
        assert_eq!(read("<Button onPress={go}><Text>Go</Text></Button>"), ["1: Go on Button!"]);
    }

    #[test]
    fn keys_are_read_from_calls_and_values() {
        assert_eq!(
            read("<Text title={t('a.b')}>{t(on ? 'x.on' : 'x.off')}{t(`s.${k}`, { count: n })}</Text>"),
            ["1: t('a.b') on Text", "1: t(on ? 'x.on' : 'x.off') on Text", "1: t(on ? 'x.on' : 'x.off') on Text", "1: t(`s.${k}`) on Text"]
        );
        assert_eq!(read("const tabs = [{ key: 'tab.day' }]; type K = 'tab.week';"), ["1: key tab.day"]);
        assert_eq!(read("<Trans i18nKey=\"terms.agree\" />"), ["1: i18nKey=\"terms.agree\" on Trans"]);
    }

    #[test]
    fn a_popup_holds_what_is_written_in_it() {
        assert_eq!(
            read("<Button label=\"Clear\" onPress={() => Alert.alert('Clear?', `All ${n} go`, [{ text: 'Cancel' }])} />"),
            ["1: Clear on Button!", "1: Clear? in Alert.alert", "1: All {…} go in Alert.alert", "1: Cancel in Alert.alert"]
        );
        assert_eq!(read("<><Text>Out</Text><Modal title=\"Done?\"><Text>In</Text></Modal></>"), ["1: Out on Text", "1: Done? on Modal in Modal", "1: In on Text in Modal"]);
    }
}
