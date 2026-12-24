//! Which control makes each move, read from one parsed file. A move is a navigation (`router.push('/x')`,
//! `<Link href="/x">`) or a popup opening (`Alert.alert('Delete?')`, or a surface shown by state:
//! `<FinishSheet visible={open} />` after `setOpen(true)`). Its trigger is the JSX element whose handler makes it,
//! directly or through a function of the file, labelled from `label`, `title`, `accessibilityLabel` or its text; or an
//! object with a handler passed to an element (`items={[{ label: 'Add', onPress: add }]}`, see `items`).
//! A handler that calls a function of another file makes the navigations of that function too, which `graph` looks up.
//! A move with no handler around it (a redirect in an effect) keeps no trigger. Positions only: `parse` gives each
//! edge to the declaration that holds it, and `graph` resolves its target.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::rc::Rc;

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_span::GetSpan;

use super::far::{self, Far, Shown as FarShown};
use super::fields;
use super::items::{self, Held};
use super::scope::{Locals, Scope};
use super::titles::Titles;
use crate::parse::{href_of, is_handler_name, static_string};

/// A label as written: plain text, or a translation key that a locale file may resolve.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Label {
    Text(String),
    Key(String),
}

/// The control: its element name (`Pressable`, `DropdownMenu.Item`) and its label when one can be read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Trigger {
    pub element: String,
    pub label: Option<Label>,
}

/// Where a move goes, before the graph resolves it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    /// An app path (`/workout/*`).
    Link(String),
    /// The paths a function returns, or a `const` holds, by its name as written: `playlistHref`, or
    /// `nav.playlistHref`. Kept only for one of another file, which the graph resolves.
    Returned(String),
    /// Wherever a function of another file navigates, by its name as called (`resumeOrder`, `orders.resume`). The graph
    /// puts the function's own navigations in its place.
    /// It also opens the popups that the function does, through a store (see `far`). The value is its first argument.
    Made(String, Value),
    /// Calls a function in a field of what a hook or a store gives: (`useSizeSheet`, `openSize`, its first argument).
    Field(String, String, Value),
    /// Gives a field of a store a value: (`useAsk`, `text`, the value). With no store, a state of the hook that holds the
    /// code, by its setter.
    Set(String, String, Value),
    /// A component the file shows by state, with its `title`.
    Component(String, Option<String>),
    /// A call that may open a popup: (callee as written, title).
    Call(String, Option<String>),
}

/// One move: `push`, `replace`, `link` or `opens`, its target and its trigger.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Move {
    pub via: &'static str,
    pub to: Target,
    pub trigger: Option<Trigger>,
    /// For a component drawn in place of what has the control: the elements around the control, and itself. One that is
    /// the same popup is open already when the control can be pressed (a sheet with a button that changes its page).
    pub inside: Vec<Element>,
}

/// An element: its name and its title.
pub type Element = (String, Option<String>);

/// A component shown by state.
struct Show {
    /// Where the condition is written.
    pos: u32,
    /// The names that the whole condition reads.
    legs: Vec<String>,
    of: Element,
    when: Cond,
    how: Shown,
}

/// How a condition shows a component.
#[derive(Clone, Copy)]
enum Shown {
    /// It is always drawn, and told to show itself: `<A visible={open} />`.
    Told,
    /// Drawn beside the rest while the condition holds, at this place: `{open && <A />}`.
    Beside(Span),
    /// Drawn in place of the rest: `if (open) return <A />`, `open ? <A /> : <B />`.
    Instead,
}

/// A move of a graph node, its link resolved: the screens a `Link` or a `Returned` target opens. No `Made`, `Field` or
/// `Set` is left.
#[derive(Debug, Clone)]
pub struct Edge {
    pub line: u32,
    /// The declaration whose code names the popup, when it is not the one that makes the move.
    pub shown_in: Option<u32>,
    pub mv: Move,
    pub screens: Vec<u32>,
}

/// What a state, a field or a function is given.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Value {
    Off,
    On,
    Lit(String),
    /// The first argument of the function that holds the code.
    Arg,
}

impl Value {
    /// The value once the function's first argument is known.
    pub fn with(&self, arg: &Value) -> Value {
        if *self == Value::Arg { arg.clone() } else { self.clone() }
    }
}

#[derive(Debug, Clone)]
enum Act {
    Nav(&'static str, Target),
    Call(String, Option<String>),
    Set(String, Value),
    /// A call of a function by name, with its first argument.
    Fn(String, Value),
    /// A field of a store given a value.
    Store(String, String, Value),
    /// An action of a store called: `useAsk.getState().ask('x')`.
    Action(String, String, Value),
}

impl Act {
    fn with(&self, arg: &Value) -> Act {
        match self {
            Act::Set(s, v) => Act::Set(s.clone(), v.with(arg)),
            Act::Fn(n, v) => Act::Fn(n.clone(), v.with(arg)),
            Act::Store(o, f, v) => Act::Store(o.clone(), f.clone(), v.with(arg)),
            Act::Action(o, f, v) => Act::Action(o.clone(), f.clone(), v.with(arg)),
            a => a.clone(),
        }
    }
}

#[derive(Debug, Clone)]
enum Cond {
    Var(String),
    Eq(String, String),
}

/// Attributes that show a component while their value holds.
pub(crate) const SHOW: [&str; 7] = ["visible", "open", "isOpen", "isVisible", "show", "opened", "presented"];
/// Attributes that label a control, best first.
pub(crate) const LABELS: [&str; 6] = ["label", "title", "accessibilityLabel", "aria-label", "text", "name"];
/// Calls that hold a string but open nothing.
const SKIP: [&str; 4] = ["t", "require", "i18n.t", "import"];

/// An element with a handler.
#[derive(Clone)]
struct Handler {
    pos: u32,
    trigger: Trigger,
    /// What the handler does.
    acts: Vec<(u32, Act)>,
    /// The elements around it and itself, outermost first.
    inside: Vec<Element>,
}
/// An object with a handler: its label, and what the handler does.
type Item = (Option<Label>, Vec<(u32, Act)>);

#[derive(Default)]
pub struct Triggers {
    /// Collectors for the function or handler being read, innermost last.
    stack: Vec<Vec<(u32, Act)>>,
    /// Named functions of the file (`const finish = () => ...`): what each does.
    named: HashMap<String, Vec<(u32, Act)>>,
    /// Named functions of the file that return app paths (`const playlistHref = (id) => ({ pathname: ... })`).
    returns: HashMap<String, Vec<String>>,
    /// Where each `const`, field of one or enum member that holds an href goes (`const BASKET = '/basket' as Href`).
    hrefs: Locals<Vec<Target>>,
    /// `const [open, setOpen] = useState(...)`: state to setter.
    states: HashMap<String, String>,
    /// The router's methods taken out by name: `const { push, replace: swap } = useRouter()`.
    methods: HashMap<String, String>,
    /// Elements with a handler.
    handlers: Vec<Handler>,
    /// Objects with an `on...` property, by position: the label, and what the handlers do.
    objects: HashMap<u32, Item>,
    /// What each `const` holds that may be, or name, such objects.
    consts: Locals<Vec<Held>>,
    /// What each element is passed: (position, the elements around it and itself, objects and names).
    passed: Vec<(u32, Vec<Element>, Vec<Held>)>,
    /// The elements around the code being read, outermost first.
    around: Vec<Element>,
    scope: Scope,
    /// Conditions given a name first: `const show = open && !busy`.
    conds: HashMap<String, (Cond, Vec<String>)>,
    /// Components shown by state.
    shows: Vec<Show>,
    /// Names taken from a hook or a store: `const { openSize } = useSizeSheet()`.
    far: Locals<Far>,
    far_names: HashSet<String>,
    /// Where the object starts that a hook returns, or that holds a store's fields, and whose it is.
    givers: HashMap<u32, String>,
    /// What the functions in those objects do: (hook or store, field).
    gives: HashMap<(String, String), Vec<(u32, Act)>>,
    /// The stores around the code being read, each with the name of its `set`.
    stores: Vec<(String, String)>,
    /// The top-level statements with a component that takes `onClose`, `visible` or the like: see `far::told`.
    told: HashSet<usize>,
    /// The first parameter of the named functions around the code being read, innermost last.
    params: Vec<Option<String>>,
    /// Navigations whose receiver does not look like a router (`parts.push('/')`): a `/` there is a separator.
    unsure: HashSet<u32>,
    /// Every navigation and call, to keep the ones no handler makes.
    all: Vec<(u32, Act)>,
    titles: Rc<Titles>,
}

pub(crate) fn element_name(n: &JSXElementName) -> Option<String> {
    fn member(m: &JSXMemberExpression) -> Option<String> {
        let obj = match &m.object {
            JSXMemberExpressionObject::IdentifierReference(i) => i.name.to_string(),
            JSXMemberExpressionObject::MemberExpression(inner) => member(inner)?,
            JSXMemberExpressionObject::ThisExpression(_) => return None,
        };
        Some(format!("{obj}.{}", m.property.name))
    }
    match n {
        JSXElementName::Identifier(i) => Some(i.name.to_string()),
        JSXElementName::IdentifierReference(i) => Some(i.name.to_string()),
        JSXElementName::MemberExpression(m) => member(m),
        _ => None,
    }
}

pub(crate) fn attr_name(a: &JSXAttribute) -> String {
    match &a.name {
        JSXAttributeName::Identifier(i) => i.name.to_string(),
        JSXAttributeName::NamespacedName(n) => format!("{}:{}", n.namespace.name, n.name.name),
    }
}

pub(crate) fn attr_expr<'b, 'a>(a: &'b JSXAttribute<'a>) -> Option<&'b Expression<'a>> {
    match a.value.as_ref()? {
        JSXAttributeValue::ExpressionContainer(c) => c.expression.as_expression(),
        _ => None,
    }
}

/// `t('key')`, `i18n.t('key')`, `translate('key')` as a key.
pub fn translation(e: &Expression) -> Option<String> {
    let Expression::CallExpression(c) = e.without_parentheses() else { return None };
    let name = match c.callee.without_parentheses() {
        Expression::Identifier(i) => i.name.as_str(),
        Expression::StaticMemberExpression(m) => m.property.name.as_str(),
        _ => return None,
    };
    if !matches!(name, "t" | "translate") {
        return None;
    }
    c.arguments.first()?.as_expression().and_then(static_string)
}

pub(crate) fn label_of_expr(e: &Expression) -> Option<Label> {
    if let Some(s) = static_string(e.without_parentheses()) {
        let s = squash(&s);
        return (!s.is_empty()).then_some(Label::Text(s));
    }
    translation(e).map(Label::Key)
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text inside an element: its text and string children, nested elements included, or its first translation.
fn text_label(children: &[JSXChild]) -> Option<Label> {
    fn collect(children: &[JSXChild], out: &mut Vec<Label>) {
        for c in children {
            match c {
                JSXChild::Text(t) => {
                    let s = squash(t.value.as_str());
                    if !s.is_empty() {
                        out.push(Label::Text(s));
                    }
                }
                JSXChild::ExpressionContainer(e) => {
                    if let Some(l) = e.expression.as_expression().and_then(label_of_expr) {
                        out.push(l);
                    }
                }
                JSXChild::Element(el) => collect(&el.children, out),
                JSXChild::Fragment(f) => collect(&f.children, out),
                JSXChild::Spread(_) => {}
            }
        }
    }
    let mut parts = Vec::new();
    collect(children, &mut parts);
    if let Some(k) = parts.iter().find(|l| matches!(l, Label::Key(_))) {
        return Some(k.clone());
    }
    let text: Vec<String> = parts.into_iter().map(|l| if let Label::Text(s) = l { s } else { String::new() }).collect();
    let s = squash(&text.join(" "));
    (!s.is_empty()).then_some(Label::Text(s))
}

pub(crate) fn label_of(el: &JSXElement) -> Option<Label> {
    for want in LABELS {
        for item in &el.opening_element.attributes {
            let JSXAttributeItem::Attribute(a) = item else { continue };
            if attr_name(a) != want {
                continue;
            }
            let l = match a.value.as_ref() {
                Some(JSXAttributeValue::StringLiteral(s)) => Some(Label::Text(squash(s.value.as_str().unwrap_or("")))),
                Some(JSXAttributeValue::ExpressionContainer(c)) => c.expression.as_expression().and_then(label_of_expr),
                _ => None,
            };
            if let Some(l) = l.filter(|l| *l != Label::Text(String::new())) {
                return Some(l);
            }
        }
    }
    text_label(&el.children)
}

/// Where an href goes: `'/x'`, `{ pathname: '/x' }`, each branch of `a ? '/x' : '/y'` or `x ?? '/y'`, the call of a
/// function that returns one of these (`playlistHref(id)`), and the name of a `const` that holds one (`BASKET`, or
/// `paths.BASKET` through a namespace import), or a field that does (`ROUTES.basket`). What follows a `?` or `#` in a path
/// put together from parts doesn't matter (`BASKET + '?from=home'`).
fn paths_of(e: &Expression) -> Vec<Target> {
    match e.without_parentheses() {
        Expression::ObjectExpression(o) => o
            .properties
            .iter()
            .find_map(|p| match p {
                ObjectPropertyKind::ObjectProperty(p) if p.key.static_name().is_some_and(|k| k.as_str() == Some("pathname")) => {
                    Some(paths_of(&p.value))
                }
                _ => None,
            })
            .unwrap_or_default(),
        Expression::ConditionalExpression(c) => [paths_of(&c.consequent), paths_of(&c.alternate)].concat(),
        Expression::LogicalExpression(l) => [paths_of(&l.left), paths_of(&l.right)].concat(),
        Expression::TSAsExpression(x) => paths_of(&x.expression),
        Expression::TSSatisfiesExpression(x) => paths_of(&x.expression),
        Expression::TSNonNullExpression(x) => paths_of(&x.expression),
        Expression::CallExpression(c) => crate::surfaces::scan::callee(&c.callee).map(Target::Returned).into_iter().collect(),
        e @ (Expression::Identifier(_) | Expression::StaticMemberExpression(_)) => {
            fields::dotted(e).map(Target::Returned).into_iter().collect()
        }
        e @ Expression::ComputedMemberExpression(_) => fields::dotted(e).map(Target::Returned).into_iter().collect(),
        Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => {
            if static_string(&b.right).is_some_and(|s| s.starts_with(['?', '#'])) {
                return paths_of(&b.left);
            }
            joined(e).and_then(|s| href_of(&s)).map(Target::Link).into_iter().collect()
        }
        Expression::TemplateLiteral(t)
            if t.quasis.first().is_some_and(|q| q.value.raw.is_empty()) && t.quasis.get(1).is_some_and(|q| q.value.raw.starts_with(['?', '#'])) =>
        {
            paths_of(&t.expressions[0])
        }
        e => {
            let s = static_string(e).or_else(|| match e {
                Expression::TemplateLiteral(t) => {
                    Some(t.quasis.iter().map(|q| q.value.raw.as_str()).collect::<Vec<_>>().join("*"))
                }
                _ => None,
            });
            s.and_then(|s| href_of(&s)).map(Target::Link).into_iter().collect()
        }
    }
}

/// `'/cart/' + id` as a template would be read: `/cart/*`. None when it does not start with a text.
fn joined(e: &Expression) -> Option<String> {
    match e.without_parentheses() {
        Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => {
            Some(joined(&b.left)? + static_string(&b.right).as_deref().unwrap_or("*"))
        }
        e => static_string(e),
    }
}

/// The app paths a function returns, on every branch; not those of the functions inside it.
#[derive(Default)]
struct Returns(Vec<String>);

impl Returns {
    fn add(&mut self, e: &Expression) {
        for t in paths_of(e) {
            if let Target::Link(l) = t
                && !self.0.contains(&l)
            {
                self.0.push(l);
            }
        }
    }

    fn of_body(body: &FunctionBody) -> Vec<String> {
        let mut r = Returns::default();
        r.visit_function_body(body);
        r.0
    }

    fn of(f: &Expression) -> Vec<String> {
        let mut r = Returns::default();
        match f.without_parentheses() {
            Expression::ArrowFunctionExpression(a) => match a.get_expression() {
                Some(e) => r.add(e),
                None => walk::walk_arrow_function_expression(&mut r, a),
            },
            Expression::FunctionExpression(f) => return f.body.as_ref().map(|b| Returns::of_body(b)).unwrap_or_default(),
            _ => {}
        }
        r.0
    }
}

impl<'a> Visit<'a> for Returns {
    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        if let Some(e) = &it.argument {
            self.add(e);
        }
    }

    fn visit_function(&mut self, _: &Function<'a>, _: oxc_semantic::ScopeFlags) {}

    fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}
}

/// When a component is shown: `open`, `kind === 'delete'`, `!!item`, `item != null`.
fn cond_of(e: &Expression) -> Option<Cond> {
    match e.without_parentheses() {
        Expression::Identifier(i) => Some(Cond::Var(i.name.to_string())),
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => match u.argument.without_parentheses() {
            Expression::UnaryExpression(inner) if inner.operator == UnaryOperator::LogicalNot => cond_of(&inner.argument),
            _ => None,
        },
        Expression::BinaryExpression(b) => {
            let var = |e: &Expression| match e.without_parentheses() {
                Expression::Identifier(i) => Some(i.name.to_string()),
                _ => None,
            };
            let (v, other) = match (var(&b.left), var(&b.right)) {
                (Some(v), _) => (v, &b.right),
                (None, Some(v)) => (v, &b.left),
                _ => return None,
            };
            match b.operator {
                BinaryOperator::StrictEquality | BinaryOperator::Equality => static_string(other).map(|s| Cond::Eq(v, s)),
                BinaryOperator::StrictInequality | BinaryOperator::Inequality => Some(Cond::Var(v)),
                _ => None,
            }
        }
        Expression::StaticMemberExpression(m) => match m.object.without_parentheses() {
            Expression::Identifier(i) => Some(Cond::Var(i.name.to_string())),
            _ => None,
        },
        Expression::LogicalExpression(l) if l.operator == LogicalOperator::And => cond_of(&l.left),
        _ => None,
    }
}

fn value_of(e: Option<&Expression>) -> Value {
    match e.map(|e| e.without_parentheses()) {
        None => Value::On,
        Some(Expression::BooleanLiteral(b)) => if b.value { Value::On } else { Value::Off },
        Some(Expression::NullLiteral(_)) => Value::Off,
        Some(Expression::Identifier(i)) if i.name == "undefined" => Value::Off,
        Some(e) => match static_string(e) {
            Some(s) if s.is_empty() => Value::Off,
            Some(s) => Value::Lit(s),
            None => Value::On,
        },
    }
}

/// The names that the parts of a condition read: `asked` and `products` in `!asked || !products.length`.
fn legs(e: &Expression) -> Vec<String> {
    match e.without_parentheses() {
        Expression::LogicalExpression(l) => [legs(&l.left), legs(&l.right)].concat(),
        Expression::UnaryExpression(u) => legs(&u.argument),
        Expression::BinaryExpression(b) => [legs(&b.left), legs(&b.right)].concat(),
        Expression::StaticMemberExpression(m) => legs(&m.object),
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::StaticMemberExpression(m) => legs(&m.object),
            _ => vec![],
        },
        Expression::Identifier(i) => vec![i.name.to_string()],
        _ => vec![],
    }
}

/// When the code after `if (...) return` runs: `!open`, `item == null`, `kind !== 'add'`, or the first of them.
fn cond_unless(e: &Expression) -> Option<Cond> {
    match e.without_parentheses() {
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => cond_of(&u.argument),
        Expression::BinaryExpression(b) => {
            let Expression::Identifier(v) = b.left.without_parentheses() else { return None };
            let (v, text) = (v.name.to_string(), static_string(&b.right));
            match b.operator {
                BinaryOperator::StrictInequality | BinaryOperator::Inequality => text.map(|s| Cond::Eq(v, s)),
                BinaryOperator::StrictEquality | BinaryOperator::Equality => (value_of(Some(&b.right)) == Value::Off).then_some(Cond::Var(v)),
                _ => None,
            }
        }
        // The rest is mostly data that the popup waits for (`!asked || !products`).
        Expression::LogicalExpression(l) if l.operator == LogicalOperator::Or => cond_unless(&l.left),
        _ => None,
    }
}

fn returns(st: &Statement) -> bool {
    match st {
        Statement::ReturnStatement(_) => true,
        Statement::BlockStatement(b) => b.body.last().is_some_and(returns),
        _ => false,
    }
}

/// Whether an attribute decides when the element is seen (`visible={open}`): a condition around it only mounts it.
fn has_own_show(el: &JSXElement) -> bool {
    el.opening_element.attributes.iter().any(|item| match item {
        JSXAttributeItem::Attribute(a) if SHOW.contains(&attr_name(a).as_str()) => {
            attr_expr(a).is_some_and(|e| !matches!(e.without_parentheses(), Expression::BooleanLiteral(b) if b.value))
        }
        _ => false,
    })
}

/// The name and the title of an element that a condition around it shows.
fn jsx_name(e: &Expression, titles: &Titles) -> Option<Element> {
    match e.without_parentheses() {
        Expression::JSXElement(el) if has_own_show(el) => None,
        Expression::JSXElement(el) => Some((element_name(&el.opening_element.name)?, titles.element(&el.opening_element))),
        _ => None,
    }
}

/// `router.push`, `navigation.replace`, `history.push`: a receiver named after what navigates.
fn is_router(callee: &str) -> bool {
    let receiver = callee.split('.').next().unwrap_or("").to_ascii_lowercase();
    ["rout", "nav", "history"].iter().any(|w| receiver.contains(w))
}

fn is_setter(name: &str) -> bool {
    name.strip_prefix("set").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// The element a statement returns: `return <A />`, or a block that ends so.
fn returned_element(st: &Statement, titles: &Titles) -> Option<Element> {
    match st {
        Statement::ReturnStatement(r) => jsx_name(r.argument.as_ref()?, titles),
        Statement::BlockStatement(b) => returned_element(b.body.last()?, titles),
        _ => None,
    }
}

impl Triggers {
    pub fn new(titles: Rc<Titles>) -> Triggers {
        Triggers { titles, ..Default::default() }
    }

    fn act(&mut self, pos: u32, a: Act) {
        if matches!(a, Act::Nav(..) | Act::Call(..)) {
            self.all.push((pos, a.clone()));
        }
        if let Some(top) = self.stack.last_mut() {
            top.push((pos, a));
        }
    }

    fn returned(&mut self, name: &str, paths: Vec<String>) {
        if !paths.is_empty() {
            self.returns.entry(name.to_string()).or_default().extend(paths);
        }
    }

    /// The targets of an href used at `pos`: a function or a `const` of this file gives its paths.
    fn arrive(&self, pos: u32, to: Target) -> Vec<Target> {
        let mut out = Vec::new();
        let mut seen: HashSet<String> = HashSet::default();
        let mut next = vec![to];
        while let Some(to) = next.pop() {
            let Target::Returned(name) = &to else {
                out.push(to);
                continue;
            };
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(paths) = self.returns.get(name) {
                out.extend(paths.iter().cloned().map(Target::Link));
            } else if let Some(held) = self.scope.find(&self.hrefs, pos, name) {
                next.extend(held.iter().cloned());
            } else {
                out.push(to);
            }
        }
        if self.unsure.contains(&pos) {
            out.retain(|t| !matches!(t, Target::Link(l) if l == "/"));
        }
        out
    }

    /// The app paths a declaration gives another file: those its function returns, or its `const` holds.
    pub fn paths(&self, name: &str) -> Vec<String> {
        if let Some(paths) = self.returns.get(name) {
            return paths.clone();
        }
        let held = self.scope.top(&self.hrefs, name).into_iter().flatten().cloned();
        let ends = held.flat_map(|t| self.arrive(self.scope.pos(name), t));
        ends.filter_map(|t| if let Target::Link(l) = t { Some(l) } else { None }).collect()
    }

    /// The app paths in the fields of a declaration, for the files that import it: `("shop.cart", ["/cart"])`.
    pub fn field_paths(&self, name: &str) -> Vec<(String, Vec<String>)> {
        let own = format!("{name}.");
        let at = self.scope.key(self.scope.pos(name), name).0;
        let mut out: Vec<(String, Vec<String>)> = self
            .hrefs
            .keys()
            .filter(|(st, n)| *st == at && n.starts_with(&own))
            .map(|(_, n)| (n[own.len()..].to_string(), self.paths(n)))
            .filter(|(_, paths)| !paths.is_empty())
            .collect();
        out.sort();
        out
    }

    /// Where a function of the file navigates, itself or through others of the file, for the files that import it.
    pub fn navigates(&self, name: &str) -> Vec<(&'static str, Target)> {
        let mut flat = Vec::new();
        if let Some(acts) = self.named.get(name) {
            self.flatten(acts, &Value::On, &mut HashSet::from_iter([name.to_string()]), &mut flat);
        }
        let mut out: Vec<(&'static str, Target)> = Vec::new();
        for (at, a) in flat {
            let Act::Nav(via, to) = a else { continue };
            out.extend(self.arrive(at, to).into_iter().map(|to| (via, to)));
        }
        out.sort();
        out.dedup();
        out
    }

    /// The components that a value given to a setter shows.
    fn shown_by(&self, setter: &str, v: &Value) -> Vec<&Show> {
        let shows = self.shows.iter().filter(|s| {
            let mut c = &s.when;
            // `const show = open && !busy`: what it is made of, a few names deep.
            for _ in 0..4 {
                let (var, want) = match c {
                    Cond::Var(var) => (var, None),
                    Cond::Eq(var, lit) => (var, Some(lit)),
                };
                if self.states.get(var).is_some_and(|s| s == setter) {
                    return want.is_none_or(|lit| *v == Value::Lit(lit.clone()));
                }
                match (want, self.conds.get(var)) {
                    (None, Some((of, _))) => c = of,
                    _ => return false,
                }
            }
            false
        });
        shows.collect()
    }

    /// The field of a hook or a store that a name stands for: `openSize`, or `size.open` for `const size = useSizeSheet()`.
    fn far<'s>(&'s self, pos: u32, name: &'s str) -> Option<(&'s str, &'s str)> {
        let (head, rest) = name.split_once('.').unwrap_or((name, ""));
        // Most names are not: told apart without making a key.
        if !self.far_names.contains(head) {
            return None;
        }
        let f = self.scope.find(&self.far, pos, head)?;
        match (f.field.as_str(), rest) {
            ("", "") => None,
            ("", field) | (field, "") => Some((&f.of, field)),
            _ => None,
        }
    }

    /// The target of an act that another function may turn into a popup.
    fn elsewhere(&self, at: u32, a: &Act) -> Option<Target> {
        match a {
            Act::Store(of, field, v) => Some(Target::Set(of.clone(), field.clone(), v.clone())),
            Act::Action(of, field, v) => Some(Target::Field(of.clone(), field.clone(), v.clone())),
            Act::Set(name, v) | Act::Fn(name, v) => {
                self.far(at, name).map(|(of, field)| Target::Field(of.to_string(), field.to_string(), v.clone()))
            }
            _ => None,
        }
    }

    /// What calling a declaration does for `far`, under an empty name, and what each function in the object it gives does.
    pub fn does(&self, name: &str) -> Vec<(String, Target)> {
        let mut out = Vec::new();
        let mut add = |field: &str, acts: &[(u32, Act)]| {
            let mut flat = Vec::new();
            self.flatten(acts, &Value::Arg, &mut HashSet::from_iter([name.to_string()]), &mut flat);
            for (at, a) in flat {
                let to = self.elsewhere(at, &a).or_else(|| match a {
                    Act::Set(s, v) | Act::Fn(s, v) if self.is_state(&s) => Some(Target::Set(String::new(), s, v)),
                    Act::Fn(f, v) => Some(Target::Made(f, v)),
                    _ => None,
                });
                out.extend(to.map(|to| (field.to_string(), to)));
            }
        };
        // Not a hook or a component: calling one draws.
        if !far::is_hook(name) && !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            self.named.get(name).into_iter().for_each(|acts| add("", acts));
        }
        for ((_, field), acts) in self.gives.iter().filter(|((of, _), _)| of == name) {
            add(field, acts);
        }
        out.sort();
        out.dedup();
        out
    }

    /// The popups shown by a store's field or by a state, each with where: a state matters only in a hook.
    pub fn far_shown(&self) -> Vec<(u32, FarShown)> {
        let mut out = Vec::new();
        for s in &self.shows {
            let (mut c, mut legs) = (&s.when, &s.legs);
            for _ in 0..4 {
                let (var, want) = match c {
                    Cond::Var(var) => (var, None),
                    Cond::Eq(var, lit) => (var, Some(lit)),
                };
                let shown = |of: &str, field: &str, lit: Option<&String>| FarShown {
                    of: of.to_string(),
                    field: field.to_string(),
                    lit: lit.cloned(),
                    element: s.of.clone(),
                };
                if let Some((of, field)) = self.far(s.pos, var) {
                    // Of two fields, one is data that the popup waits for, and nothing here says which. In a component
                    // that is told to close (`onClose`) or to show, what draws it opens it, and a field is data too.
                    let other = legs.iter().any(|l| l != var && self.far(s.pos, l).is_some());
                    if other || self.told.contains(&self.scope.key(s.pos, "").0) {
                        break;
                    }
                    let lit = self.scope.find(&self.far, s.pos, var).and_then(|f| f.lit.as_ref());
                    out.push((s.pos, shown(of, field, want.or(lit))));
                    break;
                }
                if let Some(setter) = self.states.get(var) {
                    out.push((s.pos, shown("", setter, want)));
                    break;
                }
                match (want, self.conds.get(var)) {
                    (None, Some((of, more))) => (c, legs) = (of, more),
                    _ => break,
                }
            }
        }
        out
    }

    fn is_state(&self, setter: &str) -> bool {
        self.states.values().any(|s| s == setter)
    }

    fn value(&self, e: Option<&Expression>) -> Value {
        if let Some(Expression::Identifier(i)) = e.map(|e| e.without_parentheses())
            && self.params.last().is_some_and(|p| p.as_deref() == Some(i.name.as_str()))
        {
            return Value::Arg;
        }
        value_of(e)
    }

    /// What a function does, its first parameter known by name.
    fn body<F: FnOnce(&mut Self)>(&mut self, param: Option<String>, f: F) -> Vec<(u32, Act)> {
        self.params.push(param);
        let acts = self.collect(f);
        self.params.pop();
        acts
    }

    /// What a value in an object that a hook or a store gives does when it is called: a function, or the name of one.
    fn give(&mut self, at: u32, e: &Expression) -> Vec<(u32, Act)> {
        match e.without_parentheses() {
            Expression::Identifier(id) => vec![(at, Act::Fn(id.name.to_string(), Value::Arg))],
            _ => self.body(far::param_of(e), |s| s.visit_expression(e)),
        }
    }

    fn hold(&mut self, at: u32, fields: Vec<(String, &Expression)>) {
        for (name, e) in fields {
            let to = paths_of(e);
            if !to.is_empty() {
                self.hrefs.insert(self.scope.key(at, &name), to);
            }
        }
    }

    fn collect<F: FnOnce(&mut Self)>(&mut self, f: F) -> Vec<(u32, Act)> {
        self.stack.push(Vec::new());
        f(self);
        self.stack.pop().unwrap_or_default()
    }

    /// What a list of acts does in the end, through the named functions it calls. A function of another file stays.
    /// `arg` is what the function that holds the acts is given.
    fn flatten(&self, acts: &[(u32, Act)], arg: &Value, seen: &mut HashSet<String>, out: &mut Vec<(u32, Act)>) {
        for (pos, a) in acts {
            if let Act::Fn(name, v) = a {
                if !seen.insert(name.clone()) {
                    continue;
                }
                if let Some(inner) = self.named.get(name) {
                    self.flatten(inner, &v.with(arg), seen, out);
                    // The name may also be one that a hook of this file gives.
                    if self.far(*pos, name).is_none() {
                        continue;
                    }
                }
            }
            out.push((*pos, a.with(arg)));
        }
    }

    /// The objects with a handler that an element is passed, each a control of that element.
    fn item_handlers(&self) -> Vec<Handler> {
        let mut out = Vec::new();
        for (at, inside, held) in &self.passed {
            let Some((element, _)) = inside.last() else { continue };
            let mut seen: HashSet<&str> = HashSet::default();
            let mut next: Vec<&Held> = held.iter().collect();
            while let Some(h) = next.pop() {
                match h {
                    Held::Object(pos) => {
                        if let Some((label, acts)) = self.objects.get(pos) {
                            out.push(Handler {
                                pos: *pos,
                                trigger: Trigger { element: element.clone(), label: label.clone() },
                                acts: acts.clone(),
                                inside: inside.clone(),
                            });
                        }
                    }
                    Held::Name(n) if seen.insert(n) => next.extend(self.scope.find(&self.consts, *at, n).into_iter().flatten()),
                    Held::Name(_) => {}
                }
            }
        }
        out
    }

    /// The moves of the file, each with its position: the handler's element or object, or the call itself when no
    /// handler makes it.
    pub fn moves(&self) -> Vec<(u32, Move)> {
        let mut out = Vec::new();
        let mut used: HashSet<u32> = HashSet::default();
        for Handler { pos, trigger, acts, inside } in self.handlers.iter().chain(&self.item_handlers()) {
            let mut flat = Vec::new();
            self.flatten(acts, &Value::On, &mut HashSet::default(), &mut flat);
            for (at, a) in flat {
                if let Some(to) = self.elsewhere(at, &a) {
                    out.push((*pos, Move { via: "opens", to, trigger: Some(trigger.clone()), inside: inside.clone() }));
                }
                let mut shown = |setter: &str, v: &Value| {
                    for s in self.shown_by(setter, v) {
                        used.insert(at);
                        let (name, title) = s.of.clone();
                        // Beside the popup with the control it is another one, on top, even if both go by one id.
                        let same = match s.how {
                            Shown::Told => false,
                            Shown::Beside(at) => at.contains_inclusive(Span::empty(*pos)),
                            Shown::Instead => true,
                        };
                        let inside = if same { inside.clone() } else { vec![] };
                        out.push((*pos, Move { via: "opens", to: Target::Component(name, title), trigger: Some(trigger.clone()), inside }));
                    }
                };
                let to = match a {
                    Act::Nav(via, to) => self.arrive(at, to).into_iter().map(|to| (via, to)).collect(),
                    Act::Call(c, t) => vec![("opens", Target::Call(c, t))],
                    // `onSelect={setItem}`: the setter itself is the handler, and gets a value.
                    Act::Fn(name, v) if self.is_state(&name) => {
                        if v != Value::Off {
                            shown(&name, &v);
                        }
                        continue;
                    }
                    Act::Fn(name, v) => vec![("push", Target::Made(name, v))],
                    Act::Set(setter, v) => {
                        if v != Value::Off {
                            shown(&setter, &v);
                        }
                        continue;
                    }
                    Act::Store(..) | Act::Action(..) => continue,
                };
                for (via, to) in to {
                    used.insert(at);
                    // What a call opens may be the popup that the control is in.
                    let inside = if matches!(to, Target::Made(..)) { inside.clone() } else { vec![] };
                    out.push((*pos, Move { via, to, trigger: Some(trigger.clone()), inside }));
                }
            }
        }
        for (pos, a) in &self.all {
            if used.contains(pos) {
                continue;
            }
            let to = match a.clone() {
                Act::Nav(via, to) => self.arrive(*pos, to).into_iter().map(|to| (via, to)).collect(),
                Act::Call(c, t) => vec![("opens", Target::Call(c, t))],
                _ => continue,
            };
            out.extend(to.into_iter().map(|(via, to)| (*pos, Move { via, to, trigger: None, inside: vec![] })));
        }
        out
    }
}

impl<'a> Visit<'a> for Triggers {
    fn visit_program(&mut self, it: &Program<'a>) {
        self.scope = Scope::of(it);
        walk::walk_program(self, it);
    }

    fn visit_array_expression(&mut self, it: &ArrayExpression<'a>) {
        let Some(of) = self.givers.get(&it.span.start).cloned() else { return walk::walk_array_expression(self, it) };
        for (i, x) in it.elements.iter().enumerate() {
            match x.as_expression() {
                Some(e) => {
                    let own = self.give(e.span().start, e);
                    self.gives.insert((of.clone(), i.to_string()), own);
                }
                None => self.visit_array_expression_element(x),
            }
        }
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        let mut acts = Vec::new();
        let giver = self.givers.get(&it.span.start).cloned();
        for p in &it.properties {
            if let Some(of) = &giver {
                let (key, own) = match p {
                    ObjectPropertyKind::ObjectProperty(p) => (&p.key, self.give(p.span.start, &p.value)),
                    ObjectPropertyKind::MethodProperty(p) => {
                        (&p.key, self.body(far::param(&p.value.params), |s| s.visit_object_method_property(p)))
                    }
                    p => {
                        self.visit_object_property_kind(p);
                        continue;
                    }
                };
                if let Some(key) = key.static_name().and_then(|k| k.as_str().map(String::from)) {
                    self.gives.insert((of.clone(), key), own);
                }
                continue;
            }
            let own = match p {
                ObjectPropertyKind::ObjectProperty(p) if items::is_handler(&p.key) => {
                    if let Expression::Identifier(id) = p.value.without_parentheses() {
                        acts.push((p.span.start, Act::Fn(id.name.to_string(), Value::On)));
                        continue;
                    }
                    self.collect(|s| s.visit_expression(&p.value))
                }
                ObjectPropertyKind::MethodProperty(p) if items::is_handler(&p.key) => {
                    self.collect(|s| s.visit_object_method_property(p))
                }
                p => {
                    self.visit_object_property_kind(p);
                    continue;
                }
            };
            // An object no element is passed (the buttons of `Alert.alert`) acts for the handler around it.
            if let Some(top) = self.stack.last_mut() {
                top.extend(own.iter().cloned());
            }
            acts.extend(own);
        }
        if !acts.is_empty() {
            self.objects.insert(it.span.start, (items::label(it), acts));
        }
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: oxc_semantic::ScopeFlags) {
        match &it.id {
            Some(id) => {
                let name = id.name.to_string();
                if let Some(at) = it.body.as_ref().filter(|_| far::is_hook(&name)).and_then(|b| far::returned(b)) {
                    self.givers.insert(at, name.clone());
                }
                if far::told(&it.params) {
                    self.told.insert(self.scope.key(it.span.start, "").0);
                }
                let acts = self.body(far::param(&it.params), |s| walk::walk_function(s, it, flags));
                if let Some(b) = &it.body {
                    self.returned(&name, Returns::of_body(b));
                }
                self.named.entry(name).or_default().extend(acts);
            }
            None => walk::walk_function(self, it, flags),
        }
    }

    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        for d in it.declarations.iter().filter(|_| it.kind == VariableDeclarationKind::Const) {
            if let (BindingPattern::BindingIdentifier(id), Some(init)) = (&d.id, &d.init) {
                let to = paths_of(init);
                if !to.is_empty() {
                    self.hrefs.insert(self.scope.key(d.span.start, &id.name), to);
                }
                self.hold(d.span.start, fields::of_object(&id.name, init));
            }
        }
        walk::walk_variable_declaration(self, it);
    }

    fn visit_ts_enum_declaration(&mut self, it: &TSEnumDeclaration<'a>) {
        self.hold(it.span.start, fields::of_enum(it));
        walk::walk_ts_enum_declaration(self, it);
    }

    /// `if (!open) return null; return <FinishSheet />;`
    fn visit_function_body(&mut self, it: &FunctionBody<'a>) {
        let mut when = Vec::new();
        for st in &it.statements {
            match st {
                Statement::IfStatement(i) if i.alternate.is_none() && returns(&i.consequent) => {
                    when.extend(cond_unless(&i.test).map(|c| (i.span.start, legs(&i.test), c)));
                }
                Statement::ReturnStatement(_) => {
                    if let Some(of) = returned_element(st, &self.titles) {
                        let shows = when.drain(..).map(|(pos, legs, when)| Show { pos, legs, of: of.clone(), when, how: Shown::Instead });
                        self.shows.extend(shows);
                    }
                    break;
                }
                _ => {}
            }
        }
        walk::walk_function_body(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let Some(init) = &it.init {
            for (name, far) in far::names(&it.id, init) {
                self.far.insert(self.scope.key(it.span.start, &name), far);
                self.far_names.insert(name);
            }
            if let BindingPattern::BindingIdentifier(id) = &it.id {
                let name = id.name.to_string();
                if let Some((at, set)) = far::store(init) {
                    self.givers.insert(at, name.clone());
                    self.stores.push((name, set.unwrap_or_default()));
                    walk::walk_variable_declarator(self, it);
                    self.stores.pop();
                    return;
                }
                if far::is_hook(&name)
                    && let Some(at) = far::given(init)
                {
                    self.givers.insert(at, name);
                }
            }
        }
        if let (BindingPattern::ArrayPattern(p), Some(init)) = (&it.id, &it.init)
            && let Expression::CallExpression(c) = init.without_parentheses()
            && crate::surfaces::scan::callee(&c.callee).is_some_and(|n| n == "useState" || n == "React.useState")
            && let [ArrayPatternElement::BindingIdentifier(v), ArrayPatternElement::BindingIdentifier(s), ..] =
                p.elements.as_slice()
        {
            self.states.insert(v.name.to_string(), s.name.to_string());
        }
        if let (BindingPattern::ObjectPattern(p), Some(init)) = (&it.id, &it.init)
            && let Expression::CallExpression(c) = init.without_parentheses()
            && crate::surfaces::scan::callee(&c.callee).is_some_and(|n| n == "useRouter" || n == "useNavigation")
        {
            for p in &p.properties {
                if let (Some(method), BindingPattern::BindingIdentifier(id)) = (p.key.static_name(), &p.value) {
                    self.methods.insert(id.name.to_string(), format!("router.{}", method.as_str().unwrap_or("")));
                }
            }
        }
        if let (BindingPattern::BindingIdentifier(id), Some(init)) = (&it.id, &it.init) {
            if let Some(c) = cond_of(init) {
                self.conds.insert(id.name.to_string(), (c, legs(init)));
            }
            let held = items::held(init);
            if !held.is_empty() {
                self.consts.insert(self.scope.key(it.span.start, &id.name), held);
            }
        }
        // `const finish = () => ...`, `useCallback(() => ...)` too.
        if let (BindingPattern::BindingIdentifier(id), Some(init)) = (&it.id, &it.init) {
            let body = match init.without_parentheses() {
                Expression::CallExpression(c)
                    if crate::surfaces::scan::callee(&c.callee).is_some_and(|n| n.ends_with("useCallback")) =>
                {
                    c.arguments.first().and_then(|a| a.as_expression())
                }
                e => Some(e),
            };
            if let Some(f) = body.filter(|f| {
                matches!(f.without_parentheses(), Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_))
            }) {
                let name = id.name.to_string();
                if far::told_of(f) {
                    self.told.insert(self.scope.key(it.span.start, "").0);
                }
                let acts = self.body(far::param_of(f), |s| s.visit_expression(f));
                self.returned(&name, Returns::of(f));
                self.named.entry(name).or_default().extend(acts);
                if let Some(init) = &it.init
                    && !std::ptr::eq(init, f)
                {
                    // the rest of `useCallback(fn, deps)`
                    if let Expression::CallExpression(c) = init.without_parentheses() {
                        for a in c.arguments.iter().skip(1) {
                            self.visit_argument(a);
                        }
                    }
                }
                return;
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let pos = it.span.start;
        let given = self.value(it.arguments.first().and_then(|a| a.as_expression()));
        if let Some((store, action)) = far::action(&it.callee) {
            self.act(pos, Act::Action(store, action, given.clone()));
        }
        if let Some(name) = crate::surfaces::scan::callee(&it.callee).map(|n| self.methods.get(&n).cloned().unwrap_or(n)) {
            let first = it.arguments.first().and_then(|a| a.as_expression());
            let method = name.rsplit('.').next().unwrap_or("");
            let store = match name.strip_suffix(".setState") {
                Some(store) => Some(store.to_string()),
                None => self.stores.last().filter(|(_, set)| *set == name).map(|(store, _)| store.clone()),
            };
            if let (Some(store), Some(e)) = (store, first) {
                for (field, e) in far::written(e).into_iter().filter(|(_, e)| far::certain(e)) {
                    let v = self.value(Some(e));
                    self.act(pos, Act::Store(store.clone(), field, v));
                }
            }
            let nav = match method {
                "push" | "navigate" | "dismissTo" => Some("push"),
                "replace" => Some("replace"),
                _ => None,
            };
            let to = nav.filter(|_| name.contains('.')).and(first).map(paths_of).unwrap_or_default();
            // `toast.push(message)` may be a configured call instead: a bare name does not say that it navigates.
            let written = to.iter().any(|t| matches!(t, Target::Link(_)))
                || !to.is_empty() && first.is_some_and(|e| matches!(e.without_parentheses(), Expression::CallExpression(_)));
            if let Some(via) = nav {
                if matches!(method, "push" | "replace") && !is_router(&name) {
                    self.unsure.insert(pos);
                }
                for t in to {
                    self.act(pos, Act::Nav(via, t));
                }
            }
            if is_setter(&name) && !name.contains('.') {
                self.act(pos, Act::Set(name.clone(), given));
            } else if !written && !SKIP.contains(&name.as_str()) {
                let title = self.titles.call(first);
                if title.is_some() || name.contains('.') {
                    self.act(pos, Act::Call(name.clone(), title));
                }
                self.act(pos, Act::Fn(name, given));
            }
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_logical_expression(&mut self, it: &LogicalExpression<'a>) {
        if it.operator == LogicalOperator::And
            && let (Some(of), Some(when)) = (jsx_name(&it.right, &self.titles), cond_of(&it.left))
        {
            self.shows.push(Show { pos: it.span.start, legs: legs(&it.left), of, when, how: Shown::Beside(it.right.span()) });
        }
        walk::walk_logical_expression(self, it);
    }

    /// `if (open) return <FinishSheet />;`
    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        if let (Some(of), Some(when)) = (returned_element(&it.consequent, &self.titles), cond_of(&it.test)) {
            self.shows.push(Show { pos: it.span.start, legs: legs(&it.test), of, when, how: Shown::Instead });
        }
        walk::walk_if_statement(self, it);
    }

    fn visit_conditional_expression(&mut self, it: &ConditionalExpression<'a>) {
        if let (Some(of), Some(when)) = (jsx_name(&it.consequent, &self.titles), cond_of(&it.test)) {
            // `open ? <A /> : null` stands beside the rest, as `open && <A />` does; `open ? <A /> : <B />` takes its place.
            let instead = matches!(it.alternate.without_parentheses(), Expression::JSXElement(_) | Expression::JSXFragment(_));
            let how = if instead { Shown::Instead } else { Shown::Beside(it.consequent.span()) };
            self.shows.push(Show { pos: it.span.start, legs: legs(&it.test), of, when, how });
        }
        walk::walk_conditional_expression(self, it);
    }

    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        let pos = it.span.start;
        let name = element_name(&it.opening_element.name);
        let depth = self.around.len();
        self.around.extend(name.clone().map(|n| (n, self.titles.element(&it.opening_element))));
        let mut acts = Vec::new();
        for item in &it.opening_element.attributes {
            let a = match item {
                JSXAttributeItem::Attribute(a) => a,
                JSXAttributeItem::SpreadAttribute(s) => {
                    self.visit_expression(&s.argument);
                    continue;
                }
            };
            let an = attr_name(a);
            if is_handler_name(&an) && let Some(e) = attr_expr(a) {
                // `onPress={finish}` names a function; `onPress={() => ...}` is read in place.
                if let Expression::Identifier(id) = e.without_parentheses() {
                    acts.push((a.span.start, Act::Fn(id.name.to_string(), Value::On)));
                } else if let Some(name) = fields::dotted(e).filter(|n| self.far(pos, n).is_some()) {
                    acts.push((a.span.start, Act::Fn(name, Value::On)));
                } else {
                    acts.extend(self.collect(|s| s.visit_expression(e)));
                }
                continue;
            }
            if an == "href" {
                let to: Vec<Target> = match a.value.as_ref() {
                    Some(JSXAttributeValue::StringLiteral(s)) => {
                        href_of(s.value.as_str().unwrap_or("")).map(Target::Link).into_iter().collect()
                    }
                    _ => attr_expr(a).map(paths_of).unwrap_or_default(),
                };
                for t in to {
                    self.all.push((a.span.start, Act::Nav("link", t.clone())));
                    acts.push((a.span.start, Act::Nav("link", t)));
                }
            }
            if let (Some(n), true, Some(e)) = (&name, SHOW.contains(&an.as_str()), attr_expr(a))
                && n.starts_with(|c: char| c.is_ascii_uppercase())
                && let Some(when) = cond_of(e)
            {
                self.shows.push(Show { pos, legs: legs(e), of: (n.clone(), self.titles.element(&it.opening_element)), when, how: Shown::Told });
            }
            if let (Some(_), Some(e)) = (&name, attr_expr(a)) {
                let held = items::held(e);
                if !held.is_empty() {
                    self.passed.push((pos, self.around.clone(), held));
                }
            }
            self.visit_jsx_attribute_item(item);
        }
        if !acts.is_empty()
            && let Some(element) = name
        {
            self.handlers.push(Handler { pos, trigger: Trigger { element, label: label_of(it) }, acts, inside: self.around.clone() });
        }
        for c in &it.children {
            self.visit_jsx_child(c);
        }
        self.around.truncate(depth);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    fn moves(src: &str) -> Vec<(Option<String>, &'static str, Target)> {
        let alloc = Allocator::default();
        let ret = Parser::new(&alloc, src, SourceType::tsx()).parse();
        let mut t = Triggers::default();
        t.visit_program(&ret.program);
        let mut out: Vec<_> = t
            .moves()
            .into_iter()
            // `parse` keeps the calls of imported names only, and these sources import nothing.
            .filter(|(_, m)| !matches!(m.to, Target::Made(..)))
            .map(|(_, m)| {
                let label = m.trigger.map(|t| match t.label {
                    Some(Label::Text(s)) => format!("{} {s:?}", t.element),
                    Some(Label::Key(k)) => format!("{} t({k})", t.element),
                    None => t.element,
                });
                (label, m.via, m.to)
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn an_href_from_a_function_or_a_branch_is_the_paths_it_gives() {
        let got = moves(
            r#"
            const bodyHref = (id: string) => ({ pathname: '/body/[id]', params: { id } }) as Href;
            function statsHref(kind) {
              const label = () => { return '/nested'; };
              if (kind === 'body') return '/stats/body';
              switch (kind) { case 'all': return { pathname: '/stats' }; default: return bodyHref(kind); }
            }
            export function Stats() {
              const localHref = () => `/local/${x}`;
              return <>
                <Button title="Body" onPress={() => router.push(bodyHref(1))} />
                <Button title="Stats" onPress={() => router.push(statsHref(kind))} />
                <Button title="Either" onPress={() => router.navigate(ok ? '/a' : { pathname: '/b' })} />
                <Link href={localHref()}>Local</Link>
                <Link href={playlistHref(1) ?? '/none'}>Playlist</Link>
              </>;
            }
            "#,
        );
        let to: Vec<(&str, &Target)> = got.iter().map(|(t, _, to)| (t.as_deref().unwrap(), to)).collect();
        let link = |l: &str| Target::Link(l.into());
        assert_eq!(
            to,
            [
                ("Button \"Body\"", &link("/body/[id]")),
                ("Button \"Either\"", &link("/a")),
                ("Button \"Either\"", &link("/b")),
                ("Button \"Stats\"", &link("/stats")),
                ("Button \"Stats\"", &link("/stats/body")),
                ("Link \"Local\"", &link("/local/*")),
                ("Link \"Playlist\"", &link("/none")),
                ("Link \"Playlist\"", &Target::Returned("playlistHref".into())),
            ]
        );
    }

    #[test]
    fn an_href_held_in_a_const_goes_where_it_is_written() {
        let got = moves(
            r#"
            const BASKET = '/basket' as unknown as Href;
            const ITEM = { pathname: '/item/[id]' };
            const EITHER = ok ? BASKET : ITEM;
            const LOOP = LOOP;
            let last = '/last';
            export function Shop({ note }) {
              const to = `/shelf/${id}`;
              const own = playlistHref(1);
              return <>
                <Link href={BASKET}>Basket</Link>
                <Button title="Either" onPress={() => router.replace(EITHER)} />
                <Button title="Shelf" onPress={() => router.push(to)} />
                <Button title="Own" onPress={() => router.push(own)} />
                <Button title="Far" onPress={() => router.push(paths.FAR)} />
                <Button title="None" onPress={() => { router.push(LOOP); router.push(last); }} />
                <Button title="Note" onPress={() => toast.push(note)} />
              </>;
            }
            // Its own `to`: not the shop's.
            export function Other({ to }) { return <Link href={to}>Other</Link>; }
            "#,
        );
        let s = |x: &str| Some(x.to_string());
        let link = |l: &str| Target::Link(l.into());
        let far = |n: &str| Target::Returned(n.into());
        let nav: Vec<_> = got.iter().filter(|(_, via, _)| *via != "opens").cloned().collect();
        assert_eq!(
            nav,
            vec![
                (s("Button \"Either\""), "replace", link("/basket")),
                (s("Button \"Either\""), "replace", link("/item/[id]")),
                (s("Button \"Far\""), "push", far("paths.FAR")),
                (s("Button \"None\""), "push", far("last")),
                (s("Button \"Note\""), "push", far("note")),
                (s("Button \"Own\""), "push", far("playlistHref")),
                (s("Button \"Shelf\""), "push", link("/shelf/*")),
                (s("Link \"Basket\""), "link", link("/basket")),
                (s("Link \"Other\""), "link", far("to")),
            ]
        );
        // A push of something that is not a written path may still be a configured call.
        assert!(got.contains(&(s("Button \"Note\""), "opens", Target::Call("toast.push".into(), None))), "{got:?}");
    }

    #[test]
    fn a_slash_is_the_home_screen_only_where_a_router_goes_there() {
        let got = moves(
            r#"
            const HOME = '/';
            export function Done() {
              return <>
                <Link href="/">Link</Link>
                <Link href={{ pathname: '/' }}>Object</Link>
                <Link href="/?tab=new">Query</Link>
                <Button title="Replace" onPress={() => router.replace('/')} />
                <Button title="Const" onPress={() => navigation.navigate(HOME)} />
                <Button title="Text" onPress={() => save(path.replace('/', '-'), path.replace(HOME, '-'))} />
                <Button title="List" onPress={() => parts.push('/')} />
              </>;
            }
            "#,
        );
        let nav: Vec<_> = got.iter().filter(|(_, via, _)| *via != "opens").map(|(t, via, to)| (t.as_deref().unwrap(), *via, to)).collect();
        let home = Target::Link("/".into());
        assert_eq!(
            nav,
            [
                ("Button \"Const\"", "push", &home),
                ("Button \"Replace\"", "replace", &home),
                ("Link \"Link\"", "link", &home),
                ("Link \"Object\"", "link", &home),
                ("Link \"Query\"", "link", &home),
            ]
        );
    }

    #[test]
    fn an_object_with_a_handler_passed_to_an_element_is_a_control() {
        let got = moves(
            r#"
            const LINKS = [{ title: t('nav.help'), onPress: () => router.push('/help') }];
            export function Shelf({ extra }) {
              const [sheet, setSheet] = useState(null);
              const remove = () => setSheet('remove');
              const items = [
                { label: 'Add', onPress: () => setSheet('add') },
                ...(extra ? [{ text: 'Remove', onPress: remove }] : []),
              ];
              const more = useMemo(() => { return [{ label: 'More', items: [{ label: 'Sort', onSelect() { setSheet('sort'); } }] }]; }, []);
              const unused = [{ label: 'Unused', onPress: () => setSheet('add') }, { label: 'Far', onPress: () => router.push('/far') }];
              return <>
                <ActionSheet items={[...items, ...more].filter(Boolean)} />
                <Links links={LINKS} />
                <Tags tags={tags.map((tag) => ({ label: 'Tag', onPress: () => router.push(`/tag/${tag}`) }))} />
                <Button title="Ask" onPress={() => Alert.alert('Sure?', '', [{ text: 'Yes', onPress: () => router.push('/yes') }])} />
                {sheet === 'add' && <AddSheet />}
                {sheet === 'remove' && <RemoveSheet />}
                {sheet === 'sort' && <SortSheet />}
              </>;
            }
            // Its own `items`: not the shelf's.
            export function Other({ items }) { return <Menu items={items} />; }
            "#,
        );
        let s = |x: &str| Some(x.to_string());
        let opens = |c: &str| Target::Component(c.into(), None);
        assert_eq!(
            got,
            vec![
                (None, "opens", Target::Call("tags.map".into(), None)),
                (None, "push", Target::Link("/far".into())),
                (s("ActionSheet \"Add\""), "opens", opens("AddSheet")),
                (s("ActionSheet \"Remove\""), "opens", opens("RemoveSheet")),
                (s("ActionSheet \"Sort\""), "opens", opens("SortSheet")),
                (s("Button \"Ask\""), "opens", Target::Call("Alert.alert".into(), s("Sure?"))),
                (s("Button \"Ask\""), "push", Target::Link("/yes".into())),
                (s("Links t(nav.help)"), "push", Target::Link("/help".into())),
                (s("Tags \"Tag\""), "push", Target::Link("/tag/*".into())),
            ]
        );
    }

    #[test]
    fn handlers_name_the_control_that_moves() {
        let got = moves(
            r#"
            export function Workout() {
              const [open, setOpen] = useState(false);
              const [kind, setKind] = useState(null);
              const finish = () => Alert.alert('Finish this workout?');
              useEffect(() => { router.replace('/login'); }, []);
              return <>
                <Button title="Finish" onPress={finish} />
                <Pressable onPress={() => router.push({ pathname: '/program/edit' })}><Text>{t('edit.title')}</Text></Pressable>
                <Pressable accessibilityLabel="More" onPress={() => setOpen(true)} />
                <Link href="/history">See all</Link>
                <Item onSelect={() => setKind('delete')}>Delete</Item>
                <Item onSelect={() => setOpen(false)}>Close</Item>
                <EndSheet visible={open} />
                {kind === 'delete' && <DeleteDialog />}
                {kind === 'rename' && <RenameDialog />}
              </>;
            }
            "#,
        );
        let s = |x: &str| Some(x.to_string());
        assert_eq!(
            got,
            vec![
                (None, "replace", Target::Link("/login".into())),
                (s("Button \"Finish\""), "opens", Target::Call("Alert.alert".into(), s("Finish this workout?"))),
                (s("Item \"Delete\""), "opens", Target::Component("DeleteDialog".into(), None)),
                (s("Link \"See all\""), "link", Target::Link("/history".into())),
                (s("Pressable \"More\""), "opens", Target::Component("EndSheet".into(), None)),
                (s("Pressable t(edit.title)"), "push", Target::Link("/program/edit".into())),
            ]
        );
    }
}
