//! What is behind a storage that the app wrote itself: `const disk = { getItem, setItem, removeItem }` over IndexedDB,
//! with `localStorage` for when that fails.
//!
//! Read from what its `setItem` runs, through the app's own functions: where a store is written is where it is kept. A
//! storage that is only read (an old copy that is moved over) or only cleared does not count. What a function is given is
//! followed when its call names it: `overShelf(browserShelf())`.

use std::collections::VecDeque;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_semantic::ScopeFlags;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use crate::device_storage::{Does, Shelf, does};
use crate::parse::js_text;
use crate::play::{Code, Found, Top};
use crate::values::name_of;

/// How many declarations of the app one storage is followed through.
const MOST: usize = 60;
/// How many files a name is followed through.
const FILES: u8 = 8;
const INDEXED_DB: &str = "IndexedDB";

/// Packages that keep data on the device, and what to call the place.
fn of_package(spec: &str, name: &str) -> Option<&'static str> {
    if let Some(shelf) = Shelf::of_package(spec) {
        return Some(shelf.name());
    }
    let reads = matches!(name, "get" | "getMany" | "del" | "delMany" | "clear" | "keys" | "values" | "entries");
    match spec {
        "idb-keyval" => (!reads).then_some(INDEXED_DB),
        "idb" | "dexie" => Some(INDEXED_DB),
        "localforage" => Some("localforage"),
        "react-native-mmkv" => Some("MMKV"),
        "@capacitor/preferences" => Some("Preferences"),
        "@op-engineering/op-sqlite" | "react-native-quick-sqlite" => Some("SQLite"),
        s if s == "expo-sqlite" || s.starts_with("expo-sqlite/") => Some("SQLite"),
        _ => None,
    }
}

/// What is looked for in a piece of code.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Look {
    /// The storages it writes to.
    Writes,
    /// The storage that it is or returns.
    Is,
}

/// A declaration at the top of a file, or one member of it.
type Place = (String, String, Option<String>, Look);

/// Where the storage `name`, declared in `file`, writes. Empty when the source does not tell. `inside`: `name` is not the
/// storage but has it inside, so without a `setItem` there is none.
pub fn behind(code: &Code, file: &str, name: &str, inside: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<Place> = HashSet::default();
    // The name can be one that the file imports.
    let Some(Found::Here(at, name)) = code.find(&code.module(file), name, FILES) else { return out };
    // What each function is called with: the file that calls it, and the name of each argument.
    let mut given: HashMap<(String, String), (String, Vec<Option<String>>)> = HashMap::default();
    let mut left: VecDeque<Place> = [(at.path.clone(), name, Some("setItem".into()), Look::Is)].into();
    while let Some(place) = left.pop_front() {
        if seen.len() >= MOST || !seen.insert(place.clone()) {
            continue;
        }
        let (file, name, member, look) = place;
        let m = code.module(&file);
        let Some(&top) = m.tops.get(&name) else { continue };
        let mut members = Members { name: member.as_deref().unwrap_or_default(), found: Vec::new() };
        let mut locals = Locals::default();
        visit(&mut members, top);
        visit(&mut locals, top);
        let mut r = Reader { look, locals: locals.0, run: HashSet::default(), names: Vec::new(), calls: Vec::new(), given: Vec::new(), out: &mut out };
        if members.found.is_empty() {
            if inside && seen.len() == 1 {
                break;
            }
            visit(&mut r, top);
        } else {
            // A storage of the app's own: what counts is where it writes.
            r.look = Look::Writes;
            members.found.into_iter().for_each(|p| r.part(p));
        }
        let (names, calls, used) = (std::mem::take(&mut r.names), std::mem::take(&mut r.calls), std::mem::take(&mut r.given));
        for (to, args) in calls {
            if let Some(Found::Here(at, name)) = code.find(&m, &to, FILES) {
                given.entry((at.path.clone(), name)).or_insert((file.clone(), args));
            }
        }
        // `shelf.set(key, value)`, where `shelf` is what the function is given.
        for (param, member) in used {
            let Some((from, args)) = given.get(&(file.clone(), name.clone())) else { continue };
            let at = params(top).iter().position(|p| *p == Some(param.as_str()));
            let Some(arg) = at.and_then(|i| args.get(i)?.as_ref()) else { continue };
            match code.find(&code.module(from), arg, FILES) {
                Some(Found::Here(at, name)) => left.push_back((at.path.clone(), name, member, Look::Writes)),
                Some(Found::Package(spec)) => {
                    if let Some(place) = of_package(&spec, "*").filter(|p| !out.iter().any(|o| o == p)) {
                        out.push(place.into());
                    }
                }
                _ => {
                    if let Some(shelf) = Shelf::of_global(arg).filter(|s| !out.iter().any(|o| o == s.name())) {
                        out.push(shelf.name().into());
                    }
                }
            }
        }
        for (used, member, look) in names {
            // A storage that something is written to: its own `setItem`, when it has one.
            let member = if look == Look::Is { Some("setItem".to_string()) } else { member };
            // What is written to is closer than what else it runs.
            let mut on = |place: Place| if look == Look::Is { left.push_front(place) } else { left.push_back(place) };
            if used == "this" {
                on((file.clone(), name.clone(), member, look));
                continue;
            }
            match (code.find(&m, &used, FILES), m.imports.get(&used)) {
                (Some(Found::Here(at, name)), _) => on((at.path.clone(), name, member, look)),
                // `import * as db`: the member is the declaration.
                (Some(Found::File(f)), _) => {
                    if let Some(Found::Here(at, name)) = member.and_then(|m| code.exported(&f, &m, FILES)) {
                        on((at.path.clone(), name, None, look));
                    }
                }
                (Some(Found::Package(_)), Some((spec, imported))) => {
                    let used = if matches!(imported.as_str(), "*" | "default") { member.as_deref().unwrap_or(imported) } else { imported };
                    // One of the storages with `setItem` counts where it is written to.
                    let counts = look == Look::Is || Shelf::of_package(spec).is_none() || does(used) == Some(Does::Write);
                    if let Some(place) = of_package(spec, used).filter(|p| counts && !out.iter().any(|o| o == p)) {
                        out.push(place.into());
                    }
                }
                _ => {}
            }
        }
    }
    // The browser's own come last: next to another they are what it falls back on.
    out.sort_by_key(|p| matches!(p.as_str(), "localStorage" | "sessionStorage"));
    out
}

fn visit<'a>(v: &mut impl Visit<'a>, top: Top<'a>) {
    match top {
        Top::Function(f) => v.visit_function(f, ScopeFlags::Function),
        Top::Class(c) => v.visit_class(c),
        Top::Variable(d) => {
            if let Some(init) = &d.init {
                v.visit_expression(init);
            }
        }
        Top::Expr(e) => v.visit_expression(e),
        Top::Enum(_) => {}
    }
}

/// The names of what a declaration takes, when it is a function.
fn params<'a>(top: Top<'a>) -> Vec<Option<&'a str>> {
    let of = |e: &'a Expression<'a>| match e.get_inner_expression() {
        Expression::ArrowFunctionExpression(f) => Some(&f.params),
        Expression::FunctionExpression(f) => Some(&f.params),
        _ => None,
    };
    let all = match top {
        Top::Function(f) => Some(&f.params),
        Top::Variable(d) => d.init.as_ref().and_then(of),
        Top::Expr(e) => of(e),
        _ => None,
    };
    all.map_or(Vec::new(), |p| p.items.iter().map(|p| p.pattern.get_binding_identifier().map(|b| b.name.as_str())).collect())
}

/// The members with one name in a declaration: `setItem` in an object, in a class, in what a function returns.
struct Members<'a, 'n> {
    name: &'n str,
    found: Vec<AstKind<'a>>,
}

impl<'a> Visit<'a> for Members<'a, '_> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        let key = match kind {
            AstKind::ObjectProperty(p) => &p.key,
            AstKind::ObjectMethodProperty(p) => &p.key,
            AstKind::MethodDefinition(p) => &p.key,
            AstKind::PropertyDefinition(p) => &p.key,
            // `this.db = open()` in a class.
            AstKind::AssignmentExpression(a) => {
                if matches!(&a.left, AssignmentTarget::StaticMemberExpression(m) if m.property.name == self.name && matches!(m.object, Expression::ThisExpression(_))) {
                    self.found.push(kind);
                }
                return;
            }
            _ => return,
        };
        if name_of(key).as_deref() == Some(self.name) {
            self.found.push(kind);
        }
    }
}

/// The functions and values that a declaration has inside, by name. None: a parameter, whose value is not known.
#[derive(Default)]
struct Locals<'a>(HashMap<&'a str, Option<AstKind<'a>>>);

impl<'a> Visit<'a> for Locals<'a> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        match kind {
            AstKind::VariableDeclarator(d) => self.0.extend(d.id.get_binding_identifiers().iter().map(|b| (b.name.as_str(), Some(kind)))),
            AstKind::Function(f) => self.0.extend(f.id.iter().map(|id| (id.name.as_str(), Some(kind)))),
            AstKind::FormalParameter(p) => {
                for b in p.pattern.get_binding_identifiers() {
                    self.0.entry(b.name.as_str()).or_insert(None);
                }
            }
            _ => {}
        }
    }
}

struct Reader<'a, 'x> {
    look: Look,
    locals: HashMap<&'a str, Option<AstKind<'a>>>,
    /// The local names it has followed.
    run: HashSet<(String, Look)>,
    names: Vec<(String, Option<String>, Look)>,
    /// The functions that give the storage, with the name of each argument.
    calls: Vec<(String, Vec<Option<String>>)>,
    /// The parameters it uses, with the member that it takes.
    given: Vec<(String, Option<String>)>,
    out: &'x mut Vec<String>,
}

impl<'a> Reader<'a, '_> {
    fn found(&mut self, place: &str) {
        if !self.out.iter().any(|p| p == place) {
            self.out.push(place.into());
        }
    }

    fn part(&mut self, kind: AstKind<'a>) {
        match kind {
            AstKind::ObjectProperty(p) => self.visit_expression(&p.value),
            AstKind::ObjectMethodProperty(p) => self.function(&p.value),
            AstKind::MethodDefinition(p) => self.function(&p.value),
            AstKind::PropertyDefinition(p) => p.value.iter().for_each(|e| self.visit_expression(e)),
            AstKind::VariableDeclarator(d) => d.init.iter().for_each(|e| self.visit_expression(e)),
            AstKind::AssignmentExpression(a) => self.visit_expression(&a.right),
            AstKind::Function(f) => self.function(f),
            _ => {}
        }
    }

    /// `require('react-native-mmkv')`, `import('idb')`.
    fn package(&mut self, spec: &Expression<'a>) {
        let Expression::StringLiteral(s) = spec else { return };
        let spec = js_text(s.value);
        let counts = self.look == Look::Is || Shelf::of_package(&spec).is_none();
        if let Some(place) = of_package(&spec, "*").filter(|_| counts) {
            self.found(place);
        }
    }

    fn function(&mut self, f: &Function<'a>) {
        self.visit_function(f, ScopeFlags::Function);
    }

    /// A name, and the member that is taken from it.
    fn name(&mut self, name: &str, member: Option<&str>) {
        if let Some(local) = self.locals.get(name).copied() {
            if local.is_none() {
                self.given.push((name.into(), member.map(String::from)));
            }
            if self.run.insert((name.into(), self.look)) {
                local.into_iter().for_each(|l| self.part(l));
            }
            return;
        }
        let counts = self.look == Look::Is || member.and_then(does) == Some(Does::Write);
        match name {
            "indexedDB" => self.found(INDEXED_DB),
            // Clearing or reading one is no write.
            "localStorage" | "sessionStorage" => {
                if counts {
                    self.found(name);
                }
            }
            _ => self.names.push((name.into(), member.map(String::from), self.look)),
        }
    }

    /// The name of what is passed on: `shelf`, `browserShelf()`, or a constant here that is one of these.
    fn passed(&self, e: &Expression<'a>) -> Option<String> {
        let name = match e.get_inner_expression() {
            Expression::Identifier(id) => id.name.as_str(),
            Expression::CallExpression(c) => c.callee_name()?,
            Expression::NewExpression(n) => n.callee.get_identifier_reference()?.name.as_str(),
            Expression::StaticMemberExpression(m) if Shelf::of_global(&m.property.name).is_some() => m.property.name.as_str(),
            _ => return None,
        };
        match self.locals.get(name) {
            Some(Some(AstKind::VariableDeclarator(d))) => match d.init.as_ref()?.get_inner_expression() {
                Expression::Identifier(id) => Some(id.name.to_string()),
                Expression::CallExpression(c) => c.callee_name().map(String::from),
                _ => None,
            },
            Some(_) => None,
            None => Some(name.into()),
        }
    }

    fn storage(&mut self, e: &Expression<'a>) {
        let look = std::mem::replace(&mut self.look, Look::Is);
        self.visit_expression(e);
        self.look = look;
    }
}

impl<'a> Visit<'a> for Reader<'a, '_> {
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        self.name(&it.name, None);
    }

    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        let property = it.property.name.as_str();
        match it.object.get_inner_expression() {
            Expression::StaticMemberExpression(o) if Shelf::of_global(&o.property.name).is_some() => self.name(&o.property.name, Some(property)),
            Expression::Identifier(o) if matches!(o.name.as_str(), "window" | "globalThis" | "self") => self.name(property, None),
            Expression::Identifier(o) => self.name(&o.name, Some(property)),
            Expression::ThisExpression(_) => self.names.push(("this".into(), Some(property.into()), self.look)),
            _ => self.visit_expression(&it.object),
        }
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Expression::StaticMemberExpression(m) = it.callee.get_inner_expression()
            && does(&m.property.name) == Some(Does::Write)
        {
            // What it is given only makes the text that is kept.
            return self.storage(&m.object);
        }
        if let (Expression::Identifier(f), Some(spec)) = (&it.callee, it.arguments.first().and_then(|a| a.as_expression()))
            && f.name == "require"
        {
            return self.package(spec);
        }
        if let (Look::Is, Expression::Identifier(f), false) = (self.look, &it.callee, it.arguments.is_empty()) {
            self.calls.push((f.name.to_string(), it.arguments.iter().map(|a| self.passed(a.as_expression()?)).collect()));
        }
        self.visit_expression(&it.callee);
        // What a storage is made from is not the storage, except for `attempt(() => localStorage)`.
        for a in it.arguments.iter().filter_map(|a| a.as_expression()) {
            if self.look == Look::Writes || matches!(a, Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)) {
                self.visit_expression(a);
            }
        }
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        self.package(&it.source);
    }

    fn visit_statement(&mut self, it: &Statement<'a>) {
        // The other statements of a function do not say what it returns.
        if self.look == Look::Writes || !matches!(it, Statement::ExpressionStatement(_) | Statement::VariableDeclaration(_) | Statement::FunctionDeclaration(_)) {
            walk::walk_statement(self, it);
        }
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        if self.look == Look::Writes {
            self.visit_expression(&it.test);
        }
        self.visit_statement(&it.consequent);
        it.alternate.iter().for_each(|s| self.visit_statement(s));
    }

    fn visit_conditional_expression(&mut self, it: &ConditionalExpression<'a>) {
        if self.look == Look::Writes {
            self.visit_expression(&it.test);
        }
        self.visit_expression(&it.consequent);
        self.visit_expression(&it.alternate);
    }

    fn visit_ts_type(&mut self, _: &TSType<'a>) {}
}
