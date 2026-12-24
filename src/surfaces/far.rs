//! Popups opened through another function: a hook that gives the opener (`const { openSize } = useSizeSheet()`), and a
//! store (`useAsk.setState({ text })`, or an action of it) whose field a host elsewhere reads to show itself. `triggers`
//! collects both sides in each file with the shapes read here, and `Follow` joins them once the graph knows which
//! declaration each name is.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_ast::ast::*;

use super::triggers::{Element, SHOW, Target, Value};
use crate::parse::static_string;

/// What a local name stands for: a field of what a hook or a store gives. With no field, all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Far {
    pub of: String,
    pub field: String,
    /// The text the field must hold, when the name is the comparison (`useUi((s) => s.kind === 'add')`).
    pub lit: Option<String>,
}

/// A popup shown while a field holds a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// The store, or empty for the state of the hook itself.
    pub of: String,
    /// The store's field, or the setter of the state.
    pub field: String,
    pub lit: Option<String>,
    pub element: Element,
}

/// How many functions a control's call is followed through.
const DEEP: usize = 4;

fn ident(e: &Expression) -> Option<String> {
    if let Expression::Identifier(i) = e.without_parentheses() { Some(i.name.to_string()) } else { None }
}

pub fn is_hook(name: &str) -> bool {
    name.strip_prefix("use").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// The names a declaration takes from a hook or a store: `const { open } = useSheet()`, `const [sheet, open] = useSheet()`,
/// `const size = useSheet()`, `const text = useAsk((s) => s.text)`.
pub fn names(id: &BindingPattern, init: &Expression) -> Vec<(String, Far)> {
    let Expression::CallExpression(c) = init.without_parentheses() else { return vec![] };
    let Some(of) = ident(&c.callee).filter(|n| is_hook(n) && n != "useState") else { return vec![] };
    let far = |field: &str| Far { of: of.clone(), field: field.to_string(), lit: None };
    let bound = |p: &BindingPattern| match p {
        BindingPattern::BindingIdentifier(i) => Some(i.name.to_string()),
        BindingPattern::AssignmentPattern(a) => match &a.left {
            BindingPattern::BindingIdentifier(i) => Some(i.name.to_string()),
            _ => None,
        },
        _ => None,
    };
    match id {
        BindingPattern::BindingIdentifier(i) => {
            let picked = c.arguments.first().and_then(|a| a.as_expression()).and_then(selected);
            match picked {
                Some((field, lit)) => vec![(i.name.to_string(), Far { lit, ..far(&field) })],
                None if c.arguments.is_empty() => vec![(i.name.to_string(), far(""))],
                None => vec![],
            }
        }
        BindingPattern::ObjectPattern(p) => {
            p.properties.iter().filter_map(|p| Some((bound(&p.value)?, far(p.key.static_name()?.as_str()?)))).collect()
        }
        BindingPattern::ArrayPattern(p) => p
            .elements
            .iter()
            .enumerate()
            .filter_map(|(i, x)| match x {
                ArrayPatternElement::BindingIdentifier(id) => Some((id.name.to_string(), far(&i.to_string()))),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// The field a selector reads: `(s) => s.text`, `(s) => !!s.text`, `(s) => s.text !== null`, `(s) => s.kind === 'add'`.
fn selected(f: &Expression) -> Option<(String, Option<String>)> {
    let Expression::ArrowFunctionExpression(a) = f.without_parentheses() else { return None };
    let BindingPattern::BindingIdentifier(s) = &a.params.items.first()?.pattern else { return None };
    read(a.get_expression()?, &s.name)
}

fn read(e: &Expression, state: &str) -> Option<(String, Option<String>)> {
    match e.without_parentheses() {
        Expression::StaticMemberExpression(m) => match ident(&m.object) {
            Some(o) if o == state => Some((m.property.name.to_string(), None)),
            _ => None,
        },
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => match u.argument.without_parentheses() {
            Expression::UnaryExpression(i) if i.operator == UnaryOperator::LogicalNot => read(&i.argument, state),
            _ => None,
        },
        Expression::BinaryExpression(b) => {
            let (field, _) = read(&b.left, state)?;
            match b.operator {
                BinaryOperator::StrictEquality | BinaryOperator::Equality => Some((field, Some(static_string(&b.right)?))),
                BinaryOperator::StrictInequality | BinaryOperator::Inequality if static_string(&b.right).is_none() => Some((field, None)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `useAsk.getState().ask`: the store and its action.
pub fn action(callee: &Expression) -> Option<(String, String)> {
    let Expression::StaticMemberExpression(m) = callee.without_parentheses() else { return None };
    let Expression::CallExpression(c) = m.object.without_parentheses() else { return None };
    let Expression::StaticMemberExpression(get) = c.callee.without_parentheses() else { return None };
    (get.property.name == "getState").then_some(())?;
    Some((ident(&get.object)?, m.property.name.to_string()))
}

/// The function an expression is, through `useCallback`.
fn function<'p, 'a>(e: &'p Expression<'a>) -> Option<(&'p FormalParameters<'a>, Option<&'p Expression<'a>>, Option<&'p FunctionBody<'a>>)> {
    match e.without_parentheses() {
        Expression::ArrowFunctionExpression(a) => Some((&a.params, a.get_expression(), a.get_function_body())),
        Expression::FunctionExpression(f) => Some((&f.params, None, f.body.as_deref())),
        Expression::CallExpression(c) if super::scan::callee(&c.callee).is_some_and(|n| n.ends_with("useCallback")) => {
            function(c.arguments.first()?.as_expression()?)
        }
        _ => None,
    }
}

/// The name of a function's first parameter.
pub fn param(params: &FormalParameters) -> Option<String> {
    match &params.items.first()?.pattern {
        BindingPattern::BindingIdentifier(i) => Some(i.name.to_string()),
        _ => None,
    }
}

pub fn param_of(e: &Expression) -> Option<String> {
    param(function(e)?.0)
}

/// Whether a component's props name what shows or closes it (`{ visible, onClose }`): the code that draws it decides.
pub fn told(params: &FormalParameters) -> bool {
    let Some(BindingPattern::ObjectPattern(p)) = params.items.first().map(|p| &p.pattern) else { return false };
    p.properties.iter().filter_map(|p| p.key.static_name()).any(|k| {
        k.as_str().is_some_and(|k| SHOW.contains(&k) || matches!(k, "onClose" | "onDismiss" | "onCancel" | "onHide" | "onRequestClose" | "onOpenChange"))
    })
}

pub fn told_of(e: &Expression) -> bool {
    function(e).is_some_and(|(params, ..)| told(params))
}

/// Whether a value written to a field says that it is set. One that may leave the field as it was or empty
/// (`fresh.length ? fresh : s.pending`) does not.
pub fn certain(e: &Expression) -> bool {
    match e.without_parentheses() {
        Expression::ConditionalExpression(c) => plain(&c.consequent) && plain(&c.alternate),
        Expression::LogicalExpression(l) => l.operator != LogicalOperator::And && plain(&l.right),
        _ => true,
    }
}

/// A text or an object, written in place.
fn plain(e: &Expression) -> bool {
    match e.without_parentheses() {
        Expression::ObjectExpression(_) | Expression::TemplateLiteral(_) => true,
        Expression::BooleanLiteral(b) => b.value,
        e => static_string(e).is_some_and(|s| !s.is_empty()),
    }
}

/// Where the object or the array that a value is starts, through `useMemo`.
fn literal(e: &Expression) -> Option<u32> {
    match e.without_parentheses() {
        Expression::ObjectExpression(o) => Some(o.span.start),
        Expression::ArrayExpression(a) => Some(a.span.start),
        Expression::TSAsExpression(x) => literal(&x.expression),
        Expression::TSSatisfiesExpression(x) => literal(&x.expression),
        Expression::CallExpression(c) if super::scan::callee(&c.callee).is_some_and(|n| n.ends_with("useMemo")) => {
            given(c.arguments.first()?.as_expression()?)
        }
        _ => None,
    }
}

/// Where the object or the array that a function's body returns last starts.
pub fn returned(body: &FunctionBody) -> Option<u32> {
    body.statements.iter().rev().find_map(|s| match s {
        Statement::ReturnStatement(r) => Some(r.argument.as_ref().and_then(literal)),
        _ => None,
    })?
}

/// The same, for a function held in a `const`.
pub fn given(f: &Expression) -> Option<u32> {
    let (_, value, body) = function(f)?;
    value.map_or_else(|| returned(body?), literal)
}

/// A store: `create((set) => ({ ... }))`, through its middleware (`create<Ui>()(persist((set) => ({ ... }), {}))`). Where
/// the object of its fields starts, and the name of its `set`.
pub fn store(init: &Expression) -> Option<(u32, Option<String>)> {
    let Expression::CallExpression(c) = init.without_parentheses() else { return None };
    let made = match c.callee.without_parentheses() {
        Expression::CallExpression(curried) => ident(&curried.callee),
        e => ident(e),
    };
    made.filter(|n| n.starts_with("create") && n != "createContext")?;
    fn inner(c: &CallExpression) -> Option<(u32, Option<String>)> {
        let f = c.arguments.first()?.as_expression()?;
        match f.without_parentheses() {
            Expression::CallExpression(c) => inner(c),
            _ => Some((given(f)?, param_of(f))),
        }
    }
    inner(c)
}

/// The fields that `set(...)` and `setState(...)` write: those of an object, or of the one a function gives.
pub fn written<'p, 'a>(arg: &'p Expression<'a>) -> Vec<(String, &'p Expression<'a>)> {
    let object = match arg.without_parentheses() {
        Expression::ObjectExpression(o) => o,
        e => match function(e).and_then(|(_, value, _)| value).map(|e| e.without_parentheses()) {
            Some(Expression::ObjectExpression(o)) => o,
            _ => return vec![],
        },
    };
    let fields = object.properties.iter().filter_map(|p| match p {
        ObjectPropertyKind::ObjectProperty(p) => Some((p.key.static_name()?.as_str()?.to_string(), &p.value)),
        _ => None,
    });
    fields.collect()
}

/// What a name in the code of a declaration is: the declarations of it, in its file or in the one it is imported from.
pub type Resolve<'r> = dyn FnMut(u32, &str) -> Vec<u32> + 'r;

/// Both sides of every declaration, joined by `popups`.
#[derive(Default)]
pub struct Follow<'m> {
    /// What calling a declaration does, or a function in a field of what it gives.
    does: HashMap<u32, &'m [(String, Target)]>,
    /// Popups shown by a hook's own state, by the hook.
    own: HashMap<u32, Vec<&'m Shown>>,
    /// Popups shown by a field of a store, by the store: the declaration that shows it too.
    by_store: HashMap<u32, Vec<(u32, &'m Shown)>>,
}

impl<'m> Follow<'m> {
    pub fn add(&mut self, node: u32, does: &'m [(String, Target)], shown: &'m [Shown], resolve: &mut Resolve) {
        if !does.is_empty() {
            self.does.insert(node, does);
        }
        for s in shown {
            if s.of.is_empty() {
                self.own.entry(node).or_default().push(s);
                continue;
            }
            for store in resolve(node, &s.of) {
                self.by_store.entry(store).or_default().push((node, s));
            }
        }
    }

    /// The popups that a target opens, named in the code of `node`: each with the declaration whose code shows it.
    pub fn popups(&self, node: u32, to: &Target, resolve: &mut Resolve) -> Vec<(u32, Element)> {
        let mut out = Vec::new();
        if !self.own.is_empty() || !self.by_store.is_empty() {
            self.walk(node, to, &Value::On, DEEP, &mut HashSet::default(), resolve, &mut out);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        node: u32,
        to: &Target,
        arg: &Value,
        left: usize,
        seen: &mut HashSet<(u32, String, Value)>,
        resolve: &mut Resolve,
        out: &mut Vec<(u32, Element)>,
    ) {
        let (of, field, v) = match to {
            Target::Made(name, v) => (name, "", v.with(arg)),
            Target::Field(of, field, v) => (of, field.as_str(), v.with(arg)),
            Target::Set(of, field, v) => {
                let v = v.with(arg);
                let own = self.own.get(&node).into_iter().flatten().filter(|_| of.is_empty()).map(|s| (node, *s));
                let stores = if of.is_empty() { vec![] } else { resolve(node, of) };
                let far = stores.iter().filter_map(|s| self.by_store.get(s)).flatten().map(|(n, s)| (*n, *s));
                for (n, s) in own.chain(far) {
                    let shows = s.field == *field && v != Value::Off && s.lit.as_ref().is_none_or(|l| v == Value::Lit(l.clone()));
                    if shows && !out.contains(&(n, s.element.clone())) {
                        out.push((n, s.element.clone()));
                    }
                }
                return;
            }
            _ => return,
        };
        if left == 0 {
            return;
        }
        for f in resolve(node, of) {
            let Some(does) = self.does.get(&f) else { continue };
            if !seen.insert((f, field.to_string(), v.clone())) {
                continue;
            }
            for (_, to) in does.iter().filter(|(k, _)| k == field) {
                self.walk(f, to, &v, left - 1, seen, resolve, out);
            }
        }
    }
}
