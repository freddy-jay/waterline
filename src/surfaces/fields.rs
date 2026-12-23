//! Paths kept together: the fields of an object (`const ROUTES = { shop: { cart: '/cart' } } as const`) and the members of
//! an enum, each by its name as code reads it (`ROUTES.shop.cart`).

use oxc_ast::ast::*;

use crate::parse::static_string;

/// A name with its fields: `cart`, `ROUTES.cart`, `ROUTES['cart']`, `paths.ROUTES.shop.cart`.
pub fn dotted(e: &Expression) -> Option<String> {
    match e.without_parentheses() {
        Expression::Identifier(id) => Some(id.name.to_string()),
        Expression::StaticMemberExpression(m) => Some(format!("{}.{}", dotted(&m.object)?, m.property.name)),
        Expression::ComputedMemberExpression(m) => Some(format!("{}.{}", dotted(&m.object)?, static_string(&m.expression)?)),
        _ => None,
    }
}

/// The object of `{ ... } as const`, `satisfies T` and `Object.freeze({ ... })`.
fn object<'p, 'a>(e: &'p Expression<'a>) -> Option<&'p ObjectExpression<'a>> {
    match e.without_parentheses() {
        Expression::ObjectExpression(o) => Some(o),
        Expression::TSAsExpression(x) => object(&x.expression),
        Expression::TSSatisfiesExpression(x) => object(&x.expression),
        Expression::CallExpression(c) if dotted(&c.callee).is_some_and(|n| n == "Object.freeze") => object(c.arguments.first()?.as_expression()?),
        _ => None,
    }
}

/// The values of an object by name, the objects inside it too. A spread or a computed key is passed over.
pub fn of_object<'p, 'a>(name: &str, e: &'p Expression<'a>) -> Vec<(String, &'p Expression<'a>)> {
    let mut out = Vec::new();
    for p in object(e).into_iter().flat_map(|o| &o.properties) {
        if let ObjectPropertyKind::ObjectProperty(p) = p
            && let Some(key) = p.key.static_name().and_then(|k| k.as_str().map(String::from))
        {
            let name = format!("{name}.{key}");
            out.extend(of_object(&name, &p.value));
            out.push((name, &p.value));
        }
    }
    out
}

pub fn of_enum<'p, 'a>(e: &'p TSEnumDeclaration<'a>) -> Vec<(String, &'p Expression<'a>)> {
    let name = |m: &TSEnumMember| match &m.id {
        TSEnumMemberName::Identifier(i) => Some(i.name.to_string()),
        TSEnumMemberName::String(s) => s.value.as_str().map(String::from),
        _ => None,
    };
    e.body.members.iter().filter_map(|m| Some((format!("{}.{}", e.id.name, name(m)?), m.initializer.as_ref()?))).collect()
}
