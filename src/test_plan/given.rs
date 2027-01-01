//! What a way returns, short enough to read at a glance. A short value stays as written. In a long one the outside
//! stays, what it is and what it calls, and `…` stands for what is left out: `<Loading …>`, `res.status(404).json(…)`,
//! `{ ok: false, error: … }`.

use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

use super::paths::one_line;

/// Longest value kept as written, and longest short form.
const MAX: usize = 40;
/// Longest property value or argument that stays in a long value: `{ status: 404 }`.
const PART: usize = 15;

pub fn short(text: &str, e: &Expression) -> String {
    let e = e.without_parentheses();
    let whole = one_line(text, e.span(), usize::MAX);
    if len(&whole) <= MAX {
        return whole;
    }
    cut(outside(text, e).unwrap_or(whole))
}

fn len(s: &str) -> usize {
    s.chars().count()
}

fn cut(s: String) -> String {
    if len(&s) <= MAX { s } else { s.chars().take(MAX - 1).chain(['…']).collect() }
}

/// None when only the start of the text can stand for it: a string, a condition.
fn outside(text: &str, e: &Expression) -> Option<String> {
    Some(match e.without_parentheses() {
        Expression::JSXElement(j) => match &j.opening_element.name {
            // `<div …>` tells no more than that something is drawn.
            JSXElementName::Identifier(_) => "a view".into(),
            n => format!("<{} …>", one_line(text, n.span(), MAX)),
        },
        Expression::JSXFragment(_) => "a view".into(),
        Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) => "a function".into(),
        Expression::ArrayExpression(_) => "[…]".into(),
        Expression::ObjectExpression(o) => object(text, o),
        Expression::AwaitExpression(a) => format!("await {}", short(text, &a.argument)),
        Expression::TSAsExpression(t) => short(text, &t.expression),
        Expression::TSSatisfiesExpression(t) => short(text, &t.expression),
        Expression::TSNonNullExpression(t) => short(text, &t.expression),
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::CallExpression(c) => call(text, c),
            _ => return None,
        },
        Expression::CallExpression(c) => call(text, c),
        Expression::NewExpression(n) => args(text, format!("new {}", callee(text, &n.callee)), &n.arguments),
        _ => return None,
    })
}

fn call(text: &str, c: &CallExpression) -> String {
    args(text, callee(text, &c.callee) + if c.optional { "?." } else { "" }, &c.arguments)
}

/// What is called. Calls on the way to it keep theirs: `res.status(404).json`.
fn callee(text: &str, e: &Expression) -> String {
    match e {
        Expression::StaticMemberExpression(m) => format!("{}{}{}", callee(text, &m.object), if m.optional { "?." } else { "." }, m.property.name),
        Expression::CallExpression(c) => call(text, c),
        e => one_line(text, e.span(), MAX),
    }
}

/// The short arguments, when they fit after `callee`: `Response.json(…, { status: 404 })`.
fn args(text: &str, callee: String, a: &[Argument]) -> String {
    let parts: Vec<String> = a.iter().map(|a| part(text, a.span())).collect();
    let all = format!("{callee}({})", parts.join(", "));
    if parts.iter().any(|p| p != "…") && len(&all) <= MAX || a.is_empty() { all } else { format!("{callee}(…)") }
}

fn part(text: &str, s: Span) -> String {
    let said = one_line(text, s, MAX);
    if len(&said) <= PART { said } else { "…".into() }
}

/// Its properties, as many as fit, with the short values.
fn object(text: &str, o: &ObjectExpression) -> String {
    let mut out = String::from("{ ");
    for (i, p) in o.properties.iter().enumerate() {
        let said = match p {
            ObjectPropertyKind::ObjectProperty(p) if !p.shorthand => {
                let key = one_line(text, p.key.span(), MAX);
                let key = if text[p.span.start as usize..].starts_with('[') { format!("[{key}]") } else { key };
                format!("{key}: {}", part(text, p.value.span()))
            }
            ObjectPropertyKind::ObjectProperty(p) => one_line(text, p.key.span(), MAX),
            ObjectPropertyKind::MethodProperty(p) => format!("{}: …", one_line(text, p.key.span(), MAX)),
            ObjectPropertyKind::SpreadProperty(s) => one_line(text, s.span, MAX),
        };
        // Room for `, … }`, or for ` }` after the last one.
        let end = if i + 1 == o.properties.len() { 2 } else { 5 };
        let comma = if i == 0 { "" } else { ", " };
        if len(&out) + comma.len() + len(&said) + end > MAX {
            return format!("{out}{comma}… }}");
        }
        out = out + comma + &said;
    }
    out + " }"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(value: &str) -> String {
        let alloc = oxc_allocator::Allocator::default();
        let text = format!("({value})");
        let e = oxc_parser::Parser::new(&alloc, &text, oxc_span::SourceType::tsx().with_module(true)).parse_expression().unwrap();
        short(&text, &e)
    }

    #[test]
    fn a_short_value_stays_as_written() {
        for v in ["false", "<Loading />", "{ ok: false, error }", "[]", "() => stop()", "t('cart.empty')"] {
            assert_eq!(said(v), v);
        }
    }

    #[test]
    fn a_long_value_keeps_its_outside() {
        for (value, want) in [
            ("<Loading label={t('cart.loading')} size=\"large\" />", "<Loading …>"),
            ("<Cart.Empty label={t('cart.empty')} size=\"large\" />", "<Cart.Empty …>"),
            ("<div className=\"cart\"><Loading label=\"Loading\" /></div>", "a view"),
            ("<><Loading label={t('cart.loading')} /><Footer /></>", "a view"),
            ("{ ok: false, error: 'The cart could not be read', again: true }", "{ ok: false, error: …, again: true }"),
            ("{ ...cart, items: cart.items.filter(keep), total: sum(cart), at }", "{ ...cart, items: …, … }"),
            ("{ [id]: false, load() { return client.carts.find(shop) } }", "{ [id]: false, load: … }"),
            ("res\n  .status(404)\n  .json({ message: 'There is no such cart' })", "res.status(404).json(…)"),
            ("await client?.carts.find({ id, shop, open: true, owner })", "await client?.carts.find(…)"),
            ("new Response('The cart could not be read', { status: 500 })", "new Response(…, { status: 500 })"),
            ("Response.json({ error: 'There is no such cart' }, { status: 404 })", "Response.json(…, { status: 404 })"),
            ("[{ id: 'small', label: 'Small' }, { id: 'large', label: 'Large' }]", "[…]"),
            ("() => { controller.abort(); setLoading(false); stop() }", "a function"),
            ("loadCart(shop, owner, 'with every item that it holds') as Cart", "loadCart(shop, owner, …)"),
            ("'The cart could not be read, so it stays as it was'", "'The cart could not be read, so it stay…"),
        ] {
            assert_eq!(said(value), want);
            assert!(len(want) <= MAX, "{want}");
        }
    }
}
