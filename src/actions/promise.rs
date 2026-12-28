//! Whether a function gives a promise. One that is not written as `async` tells by its type, or by what it returns:
//! `const post = (row) => fetch('/orders', { method: 'POST', body: row })`.

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::{AstNode, NodeId};

use super::read::{File, with_file};

/// How many functions of one file it looks through: `const post = (row) => request(row)`.
const DEPTH: u8 = 3;

/// How the next declaration starts.
const NEXT: [&str; 5] = ["\nexport ", "\nconst ", "\nfunction ", "\nasync ", "\nclass "];

/// `name`: a declaration at the top of the file.
pub(super) fn gives(path: &str, text: &str, name: &str) -> bool {
    let mut may = false;
    for (i, _) in text.match_indices(name) {
        let next = text[i + name.len()..].trim_start();
        if text[..i].ends_with("async function ") || next.strip_prefix('=').is_some_and(|v| v.trim_start().starts_with("async")) {
            return true;
        }
        // Only a declaration that has such a word is read: up to the next one at the start of a line.
        let line = text[..i].rfind('\n').map_or(0, |l| l + 1);
        if ["function ", "const ", "export "].iter().any(|w| text[line..].starts_with(w)) {
            let end = NEXT.iter().filter_map(|w| next.find(w)).min().unwrap_or(next.len());
            may |= ["Promise", ".then(", "fetch(", ".from(", ".rpc("].iter().any(|w| next[..end].contains(w));
        }
    }
    may && with_file(path, text, |f| function(f, name, DEPTH)).unwrap_or(false)
}

fn function(f: &File, name: &str, left: u8) -> bool {
    let Some(left) = left.checked_sub(1) else { return false };
    let Some((_, at)) = f.function_of(name) else { return false };
    let (is_async, told, only) = match f.nodes.kind(at) {
        AstKind::Function(x) => (x.r#async && !x.generator, x.return_type.as_deref(), None),
        AstKind::ArrowFunctionExpression(x) => (x.r#async, x.return_type.as_deref(), x.body.as_expression()),
        _ => return false,
    };
    let typed = |t: &TSTypeAnnotation| matches!(&t.type_annotation, TSType::TSTypeReference(r) if matches!(&r.type_name, TSTypeName::IdentifierReference(n) if matches!(n.name.as_str(), "Promise" | "PromiseLike")));
    if is_async || told.is_some_and(typed) || only.is_some_and(|e| promise(f, e, left)) {
        return true;
    }
    let own = |n: NodeId| f.nodes.ancestor_ids(n).find(|&a| matches!(f.nodes.kind(a), AstKind::Function(_) | AstKind::ArrowFunctionExpression(_))) == Some(at);
    let returned = |n: &AstNode| matches!(n.kind(), AstKind::ReturnStatement(r) if r.argument.as_ref().is_some_and(|e| promise(f, e, left)));
    f.nodes.iter().any(|n| returned(n) && own(n.id()))
}

fn promise(f: &File, e: &Expression, left: u8) -> bool {
    match e.get_inner_expression() {
        Expression::NewExpression(n) => matches!(&n.callee, Expression::Identifier(id) if id.name == "Promise"),
        Expression::ConditionalExpression(c) => promise(f, &c.consequent, left) || promise(f, &c.alternate, left),
        Expression::LogicalExpression(l) => promise(f, &l.right, left),
        Expression::CallExpression(c) => match c.callee.get_inner_expression() {
            Expression::Identifier(id) => id.name == "fetch" || function(f, &id.name, left),
            Expression::StaticMemberExpression(m) => {
                matches!(m.property.name.as_str(), "then" | "catch" | "finally") || matches!(&m.object, Expression::Identifier(o) if o.name == "Promise") || queries(c)
            }
            _ => false,
        },
        _ => false,
    }
}

/// `db.from('orders').insert(row).select()`, `db.rpc('close_day')`: it runs when it is awaited.
fn queries(c: &CallExpression) -> bool {
    let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() else { return false };
    let text = matches!(c.arguments.first(), Some(Argument::StringLiteral(_)));
    // Not `Buffer.from('x')`.
    let class = matches!(&m.object, Expression::Identifier(o) if o.name.starts_with(char::is_uppercase));
    text && !class && matches!(m.property.name.as_str(), "from" | "rpc") || matches!(m.object.get_inner_expression(), Expression::CallExpression(c) if queries(c))
}
