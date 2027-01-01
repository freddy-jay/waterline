//! The calls that let data leave the device: a log, an error report, a request, a save in the database.

use oxc_ast::ast::*;

use crate::parse::{js_text, static_string};
use crate::test_plan::{How, chain, how};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Request,
    Database,
    ErrorReport,
    Event,
    Log,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Request => "request",
            Kind::Database => "database",
            Kind::ErrorReport => "error report",
            Kind::Event => "event",
            Kind::Log => "log",
        }
    }

    /// All places of a kind, as the config names them.
    pub fn many(self) -> &'static str {
        match self {
            Kind::Request => "requests",
            Kind::Database => "database",
            Kind::ErrorReport => "error reports",
            Kind::Event => "events",
            Kind::Log => "logs",
        }
    }
}

pub const KINDS: [Kind; 5] = [Kind::Request, Kind::Database, Kind::ErrorReport, Kind::Event, Kind::Log];

/// Where a call sends what it is given.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Out {
    pub kind: Kind,
    /// `console.log`, `/api/orders`, or the name of a table.
    pub to: String,
    /// How many of its first arguments do not leave.
    pub skip: usize,
}

const LOGS: [&str; 8] = ["log", "info", "warn", "error", "debug", "trace", "fatal", "verbose"];
/// Words in the name of an object or a package that reports errors, and of one that reports what people do.
const ERRORS: [&str; 7] = ["sentry", "bugsnag", "crashlytics", "rollbar", "datadog", "logrocket", "newrelic"];
const EVENTS: [&str; 5] = ["posthog", "analytics", "mixpanel", "amplitude", "segment"];
/// How the methods of both begin.
const REPORTS: [&str; 13] = ["capture", "track", "identify", "notify", "record", "log", "set", "add", "leave", "group", "alias", "register", "report"];

fn reporter(name: &str) -> Option<Kind> {
    let name = name.to_ascii_lowercase();
    let has = |l: &[&str]| l.iter().any(|r| name.contains(r));
    has(&ERRORS).then_some(Kind::ErrorReport).or_else(|| has(&EVENTS).then_some(Kind::Event))
}

/// Whether a source may have a call that `of` knows. `names`: the wrappers of the config, without their files.
pub fn may_send(text: &str, names: &[&str]) -> bool {
    const CALLS: [&str; 16] = ["console.", "log", "fetch(", "axios", "ky", "insert", "upsert", "update", "create", "rpc(", "invoke(", "upload(", "method", ".post(", ".put(", ".get("];
    CALLS.iter().chain(names).any(|w| text.contains(w)) || reporter(text).is_some()
}

/// What the file around a call knows of the name that it starts with.
pub struct Around<'i> {
    /// The package or file an imported name comes from, and its name there.
    pub import: &'i dyn Fn(&str) -> Option<(String, String)>,
    /// The kind that the config gives to a function: of the first name, and of all of them.
    pub wrapper: &'i dyn Fn(&str, &str) -> Option<Kind>,
}

pub fn of(c: &CallExpression, around: &Around) -> Option<Out> {
    let mut names = Vec::new();
    chain(&c.callee, &mut names);
    let last = names.last()?.clone();
    let whole = names.join(".");
    let out = |kind, to: String, skip| Some(Out { kind, to, skip });
    let root = names[0].as_str();
    if let Some(kind) = (around.wrapper)(root, &whole) {
        return out(kind, whole, 0);
    }
    // The functions of a package are its own; those of a file of the app are followed.
    let package = (around.import)(root).filter(|(from, _)| !from.starts_with('.')).and_then(|(from, name)| Some((reporter(&from)?, name)));
    let reports = |name: &str| REPORTS.iter().any(|r| name.starts_with(r));
    if names.len() == 1 {
        return match package {
            Some((kind, name)) if reports(&name) => out(kind, name, 0),
            _ => request(c, &names),
        };
    }
    let kind = package.map(|p| p.0).or_else(|| names[..names.len() - 1].iter().find_map(|n| reporter(n)));
    if let Some(kind) = kind.filter(|_| reports(&last)) {
        return out(kind, whole, 0);
    }
    if LOGS.contains(&last.as_str()) && names[..names.len() - 1].iter().any(|n| n == "console" || matches!(n.to_ascii_lowercase().as_str(), "logger" | "log")) {
        return out(Kind::Log, whole, 0);
    }
    match how(c) {
        Some(How::Device) => None,
        Some(How::Database) if !["delete", "remove"].iter().any(|p| last.starts_with(p)) => out(Kind::Database, table(c).unwrap_or(whole), 0),
        // `db.insert(orders)` names the table: what is saved comes in `values`.
        None if matches!(last.as_str(), "values" | "set") => {
            let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() else { return None };
            let Expression::CallExpression(on) = m.object.get_inner_expression() else { return None };
            (how(on)? == How::Database).then(|| Out { kind: Kind::Database, to: table(on).unwrap_or_default(), skip: 0 })
        }
        Some(How::Rpc(n) | How::Invoke(n)) if !n.is_empty() => out(if last == "rpc" { Kind::Database } else { Kind::Request }, n, 1),
        Some(How::Rpc(_) | How::Invoke(_)) => out(Kind::Request, whole, 1),
        _ => request(c, &names),
    }
}

/// `fetch(...)` and `axios.get(...)`, which send their address too.
fn request(c: &CallExpression, names: &[String]) -> Option<Out> {
    let last = names.last()?.as_str();
    let root = names[0].to_ascii_lowercase();
    let client = matches!(root.as_str(), "axios" | "api" | "client" | "http" | "ky" | "apiclient" | "httpclient");
    let sends = how(c) == Some(How::Send);
    let asks = names.len() == 1 && matches!(last, "fetch" | "axios" | "ky") || client && names.len() > 1 && matches!(last, "get" | "post" | "put" | "patch" | "delete" | "request");
    (sends || asks).then(|| Out { kind: Kind::Request, to: address(c).unwrap_or_else(|| names.join(".")), skip: 0 })
}

/// The address a request goes to, as far as it is written there: `/api/orders/…`.
fn address(c: &CallExpression) -> Option<String> {
    let e = c.arguments.first()?.as_expression()?.get_inner_expression();
    if let Some(s) = static_string(e) {
        return Some(s);
    }
    let Expression::TemplateLiteral(t) = e else { return None };
    let text = t.quasis.iter().map(|q| q.value.raw.as_str()).collect::<Vec<_>>().join("…");
    text.chars().any(|c| c.is_alphabetic()).then_some(text)
}

/// The table of `db.from('orders').insert(...)`, `db.insert(orders)` or `prisma.order.create(...)`.
fn table(c: &CallExpression) -> Option<String> {
    let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() else { return None };
    match m.object.get_inner_expression() {
        Expression::CallExpression(f) if f.callee_name() == Some("from") => f.arguments.first().and_then(|a| a.as_expression()).and_then(named),
        Expression::StaticMemberExpression(t) => Some(t.property.name.to_string()),
        Expression::Identifier(_) => c.arguments.first().and_then(|a| a.as_expression()).and_then(named),
        _ => None,
    }
}

fn named(e: &Expression) -> Option<String> {
    match e.get_inner_expression() {
        Expression::Identifier(i) => Some(i.name.to_string()),
        Expression::StaticMemberExpression(m) => Some(m.property.name.to_string()),
        Expression::StringLiteral(s) => Some(js_text(s.value)),
        _ => None,
    }
}

/// The table of a statement that is a template: `insert into orders (...)`.
pub fn sql_table(t: &TemplateLiteral) -> Option<String> {
    let text = t.quasis.iter().map(|q| q.value.raw.as_str()).collect::<Vec<_>>().join(" ");
    let mut words = text.split(|c: char| c.is_whitespace() || c == '(').filter(|w| !w.is_empty());
    let first = words.next()?;
    let name = if first.eq_ignore_ascii_case("update") { words.next()? } else { words.skip_while(|w| !w.eq_ignore_ascii_case("into")).nth(1)? };
    Some(name.trim_matches('"').to_string())
}

/// Keys of what a call is given that say where or which, not what: `{ where: { email } }`.
pub fn says_which(kind: Kind, key: &str) -> bool {
    kind == Kind::Database && matches!(key, "where" | "select" | "onConflict" | "include")
}
