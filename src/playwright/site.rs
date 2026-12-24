//! Whether a URL in a spec is the app's or another website's: a Playwright setup often serves both, on two ports. The
//! app is at the `baseURL` of the config; a URL in the spec starts with text or with a constant of the file. A value
//! from the environment counts as its fallback (`process.env.PORT ?? 4000`), which the config and the specs share.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};

use crate::parse::{cooked, static_string};

/// `localhost` and a port, or another host.
type Origin = (String, String);

/// Where the app is. Empty when the config does not say.
pub type App = HashSet<Origin>;

/// The origin at the start of a URL, and what follows it.
fn origin(url: &str) -> Option<(Origin, &str)> {
    let (port, rest) = match url.strip_prefix("http://") {
        Some(r) => ("80", r),
        None => ("443", url.strip_prefix("https://")?),
    };
    let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    // `http://localhost:*` is a pattern.
    if !rest[..at].bytes().all(|b| b.is_ascii_alphanumeric() || b".-_:[]@".contains(&b)) {
        return None;
    }
    let (name, port) = match rest[..at].rsplit_once(':') {
        Some((n, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (n, p),
        _ => (&rest[..at], port),
    };
    let name = if super::read::LOCAL.contains(&name) { "localhost" } else { name };
    (!name.is_empty()).then(|| ((name.to_string(), port.to_string()), &rest[at..]))
}

/// The top-level constants of a file whose text is known.
#[derive(Default)]
pub struct Constants(HashMap<String, String>);

impl Constants {
    pub fn read(p: &Program) -> Constants {
        let mut out = Constants::default();
        for s in &p.body {
            let d = match s {
                Statement::VariableDeclaration(d) => d,
                Statement::ExportDeclaration(e) => match &e.declaration {
                    Declaration::VariableDeclaration(d) => d,
                    _ => continue,
                },
                _ => continue,
            };
            if d.kind != VariableDeclarationKind::Const {
                continue;
            }
            for v in &d.declarations {
                if let (Some(name), Some(value)) = (v.id.get_identifier_name(), v.init.as_ref().and_then(|e| out.value(e))) {
                    out.0.insert(name.to_string(), value);
                }
            }
        }
        out
    }

    fn value(&self, e: &Expression) -> Option<String> {
        let e = e.get_inner_expression();
        match e {
            Expression::Identifier(i) => self.0.get(i.name.as_str()).cloned(),
            Expression::NumericLiteral(n) => Some(n.value.to_string()),
            Expression::LogicalExpression(l) if l.operator != LogicalOperator::And => self.value(&l.left).or_else(|| self.value(&l.right)),
            Expression::CallExpression(c) if ["Number", "String", "parseInt"].iter().any(|n| c.callee.is_specific_id(*n)) => {
                self.value(c.arguments.first()?.as_expression()?)
            }
            Expression::TemplateLiteral(_) | Expression::BinaryExpression(_) => {
                let l = self.lead(e);
                l.whole.then_some(l.text)
            }
            _ => static_string(e),
        }
    }

    /// The text an expression starts with, as far as it is known.
    fn lead(&self, e: &Expression) -> Lead {
        let e = e.get_inner_expression();
        match e {
            Expression::TemplateLiteral(t) => {
                let mut out = Lead { whole: true, ..Lead::default() };
                for (i, q) in t.quasis.iter().enumerate() {
                    let text = cooked(q);
                    if !text.is_empty() {
                        out.text += &text;
                        out.ends_in_value = false;
                    }
                    let Some(e) = t.expressions.get(i) else { continue };
                    let Some(v) = self.value(e) else { return Lead { whole: false, ..out } };
                    out.text += &v;
                    out.ends_in_value = true;
                }
                out
            }
            Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => {
                let left = self.lead(&b.left);
                if !left.whole {
                    return left;
                }
                let right = self.lead(&b.right);
                let ends_in_value = if right.text.is_empty() { left.ends_in_value } else { right.ends_in_value };
                Lead { text: left.text + &right.text, ends_in_value, whole: right.whole }
            }
            _ => match self.value(e) {
                Some(text) => Lead { text, ends_in_value: matches!(e, Expression::Identifier(_)), whole: true },
                None => Lead::default(),
            },
        }
    }

    /// Whether this is the app's own origin, held in a constant: `${APP}/cart`.
    pub fn is_app(&self, app: &App, e: &Expression) -> bool {
        self.value(e).is_some_and(|v| origin(&v).is_some_and(|(o, rest)| rest.is_empty() && app.contains(&o)))
    }

    /// Whether a URL is on another website than the app. False when it is not known.
    pub fn elsewhere(&self, app: &App, url: &Expression) -> bool {
        let url = url.get_inner_expression();
        match url {
            Expression::NewExpression(n) if n.callee.is_specific_id("RegExp") => {
                return n.arguments.first().and_then(|a| a.as_expression()).is_some_and(|e| self.elsewhere(app, e));
            }
            // `(url) => url.href.startsWith(OTHER)`
            Expression::ArrowFunctionExpression(f) => {
                let Some(Expression::CallExpression(c)) = f.get_expression().map(|e| e.get_inner_expression()) else { return false };
                let starts = matches!(&c.callee, Expression::StaticMemberExpression(m) if m.property.name == "startsWith");
                return starts && c.arguments.first().and_then(|a| a.as_expression()).is_some_and(|e| self.elsewhere(app, e));
            }
            _ => {}
        }
        let l = self.lead(url);
        let Some((o, rest)) = origin(&l.text) else { return false };
        // `http://localhost:${port}`: the origin goes on.
        if rest.is_empty() && !l.whole && !l.ends_in_value {
            return false;
        }
        // An app that is configured at a public address can still be opened on this machine.
        !app.contains(&o) && !app.is_empty() && (o.0 != "localhost" || app.iter().any(|a| a.0 == "localhost"))
    }
}

#[derive(Default)]
struct Lead {
    text: String,
    /// The last of it is a constant's value, not text around one.
    ends_in_value: bool,
    /// Nothing unknown follows.
    whole: bool,
}

struct Bases<'c> {
    known: &'c Constants,
    app: App,
    unknown: bool,
}

impl<'a> Visit<'a> for Bases<'_> {
    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if it.key.static_name().is_some_and(|n| n == "baseURL") {
            match self.known.value(&it.value).as_deref().and_then(origin) {
                Some((o, _)) => {
                    self.app.insert(o);
                }
                None => self.unknown = true,
            }
        }
        walk::walk_object_property(self, it);
    }
}

/// Every `baseURL` of a Playwright config. None of them when one is not known.
pub fn app(config: &Program) -> App {
    let known = Constants::read(config);
    let mut b = Bases { known: &known, app: App::default(), unknown: false };
    b.visit_program(config);
    if b.unknown { App::default() } else { b.app }
}
