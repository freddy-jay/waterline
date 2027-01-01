//! What a call does that hurts when it was not meant: it deletes, clears or signs out; it asks the person; it saves or
//! sends. Messages, page changes and the state of a screen are none of these.

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_semantic::NodeId;
use oxc_span::GetSpan;

use super::answers::short;
use crate::actions::read::File;
use crate::test_plan::saves::{How, how};
use crate::test_plan::reads;
use crate::test_plan::steps::{call_names, call_said};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Does {
    Removes,
    /// A store, or a part of it.
    Empties,
    Asks,
    Saves,
}

impl Does {
    pub fn word(self) -> &'static str {
        match self {
            Does::Removes => "removes",
            Does::Empties => "empties",
            Does::Asks => "asks",
            Does::Saves => "saves",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Act {
    pub does: Does,
    /// `deleteOffers`, `delete offers`.
    pub what: String,
    pub line: u32,
    /// Only when the person says yes to a question.
    pub offered: bool,
    /// The caller compares the answer with `true` or `false`.
    pub named: bool,
    /// The condition that decides it, and its line.
    pub test: (String, u32),
    /// A function of the code that may save: it counts only if it does.
    pub check: Option<String>,
}

const REMOVE: [&str; 17] = ["delete", "remove", "clear", "wipe", "purge", "erase", "empty", "destroy", "revoke", "signout", "logout", "discard", "forget", "unlink", "drop", "cancel", "disable"];
/// What such a word is about when nothing of the person's is lost: timers, messages, the state of a screen, a cache.
const LEFT_OUT: [&str; 27] = [
    "timeout", "interval", "immediate", "listener", "frame", "error", "toast", "message", "notification", "selection", "input", "form", "query", "queries", "cache", "search", "filter", "alert", "class", "attribute", "child", "timer", "url", "loading", "subscription", "upload", "hide",
];

/// Whether a name says that it takes something away: `deleteOffers`, `signOut`, not `cleared`.
fn removes(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    let starts = REMOVE.iter().any(|v| {
        low.starts_with(v) && name[v.len()..].chars().next().is_none_or(|c| c.is_ascii_uppercase() || c == '_')
    });
    starts && !LEFT_OUT.iter().any(|w| low.contains(w))
}

/// Words alone say too little: `seen.delete(id)`, `list.clear()`, `node.remove()`.
fn is_bare(name: &str) -> bool {
    REMOVE.contains(&name) && name != "logout"
}

pub fn of(f: &File, text: &str, at: NodeId, c: &CallExpression) -> Option<Act> {
    let names = call_names(c);
    let last = names.last()?.as_str();
    let mut act = Act { does: Does::Saves, what: last.to_string(), line: f.line(c.span.start), offered: offered(f, at), named: false, test: Default::default(), check: None };
    if asks(c, &names) {
        act.does = Does::Asks;
        act.what = c.arguments.first().map_or(last.to_string(), |a| short(text, a.span()));
        return Some(act);
    }
    if last == "setState" && names.len() > 1 && names[0] != "this" {
        act.what = names[0].clone();
        act.does = if empties(c) { Does::Empties } else { return None };
        return Some(act);
    }
    if let Some(h) = how(c) {
        if matches!(&h, How::Rpc(n) | How::Invoke(n) if n.is_empty() || reads(n)) {
            return None;
        }
        let verb = call_said(c, h.clone());
        let gone = ["delete", "remove", "multiRemove", "DELETE"].iter().any(|v| last.starts_with(v) || verb.starts_with(v)) || matches!(&h, How::Rpc(n) | How::Invoke(n) if removes(&camel(n)));
        act.does = if gone { Does::Removes } else { Does::Saves };
        act.what = verb;
        return Some(act);
    }
    let own = names.len() == 1;
    if removes(last) && (own || !is_bare(last) || names.iter().any(|n| n == "getState")) {
        act.does = Does::Removes;
        return Some(act);
    }
    if own && !reads(last) {
        act.check = Some(last.to_string());
        return Some(act);
    }
    None
}

/// `delete_offers` as `deleteOffers`.
fn camel(n: &str) -> String {
    let mut parts = n.split(['_', '-']);
    let first = parts.next().unwrap_or_default().to_string();
    parts.fold(first, |a, p| a + &p[..1.min(p.len())].to_ascii_uppercase() + p.get(1..).unwrap_or_default())
}

/// `confirm(...)`, and a message with more than one button.
fn asks(c: &CallExpression, names: &[String]) -> bool {
    let last = names.last().map(String::as_str);
    last == Some("confirm") && (names.len() == 1 || names[0] == "window") || is_question(c, names)
}

fn is_question(c: &CallExpression, names: &[String]) -> bool {
    names == ["Alert", "alert"] && matches!(c.arguments.get(2).and_then(|a| a.as_expression()).map(|e| e.get_inner_expression()), Some(Expression::ArrayExpression(a)) if a.elements.len() > 1)
}

/// Whether it runs only from a button of a question.
fn offered(f: &File, at: NodeId) -> bool {
    f.nodes.ancestor_kinds(at).any(|k| matches!(k, AstKind::CallExpression(c) if is_question(c, &call_names(c))))
}

/// `setState({ orders: [] })`
fn empties(c: &CallExpression) -> bool {
    let Some(Expression::ObjectExpression(o)) = c.arguments.first().and_then(|a| a.as_expression()).map(|e| e.get_inner_expression()) else { return false };
    o.properties.iter().any(|p| match p {
        ObjectPropertyKind::ObjectProperty(p) => match p.value.get_inner_expression() {
            Expression::ArrayExpression(a) => a.elements.is_empty(),
            Expression::ObjectExpression(o) => o.properties.is_empty(),
            Expression::NullLiteral(_) => true,
            _ => false,
        },
        _ => false,
    })
}
