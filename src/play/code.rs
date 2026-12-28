//! The files the played code is in, each parsed once, and where a name in one of them comes from.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use rustc_hash::FxHashMap as HashMap;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_span::SourceType;

use super::setup::Setup;
use crate::parse::js_text;
use crate::report::Report;
use crate::resolve::Resolver;

/// A declaration at the top of a file.
#[derive(Clone, Copy)]
pub enum Top<'a> {
    Function(&'a Function<'a>),
    Class(&'a Class<'a>),
    Enum(&'a TSEnumDeclaration<'a>),
    /// One of the names of `const a = ...`, `const { a, b } = ...`.
    Variable(&'a VariableDeclarator<'a>),
    Expr(&'a Expression<'a>),
}

#[derive(Default)]
pub struct Module<'a> {
    pub path: String,
    pub text: &'a str,
    lines: Vec<u32>,
    pub tops: HashMap<String, Top<'a>>,
    /// Local name: the package or file, and the name there. `*` for all of it.
    pub imports: HashMap<String, (String, String)>,
    exports: HashMap<String, String>,
    /// `export { a as b } from './c'`: b, the file, a. `*` for all.
    from: Vec<(String, String, String)>,
}

/// Where a name leads.
pub enum Found<'a> {
    Here(Rc<Module<'a>>, String),
    File(String),
    Package(String),
}

/// What is taken for what the source does not tell. Each is tried when the one before it gives no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guess {
    /// A variable that is empty when its file is loaded stays empty, as is right for a copy that is kept in memory
    /// (`if (cached) return cached`).
    AsWritten,
    /// It has a value by now: `let token = null`, `if (!token) return`.
    Filled,
    /// So have the other lists of the store, with the same items, and an item may have no `remoteId` yet. A step of its own:
    /// where the queue alone is enough, those say less about it.
    Records,
    /// It is empty again, and what the function is given is the key of an item: `sendNote(account)` with `notes[account]`. Only for what is
    /// kept by key.
    Key,
}

impl Guess {
    /// The variables of a file have a value.
    pub fn is_filled(self) -> bool {
        matches!(self, Guess::Filled | Guess::Records)
    }
}

pub struct Code<'a, 'r> {
    alloc: &'a Allocator,
    rep: &'r Report<'r>,
    resolver: Rc<Resolver<'r>>,
    modules: Rc<RefCell<HashMap<String, Rc<Module<'a>>>>>,
    /// How much one play of a send may take.
    pub most: Cell<usize>,
    /// How much was played of it.
    pub played: Cell<usize>,
    /// What the files set up, kept between the ways.
    pub(super) setup: RefCell<Setup<'a>>,
    /// What is taken for what the source does not tell.
    pub guess: Guess,
}

fn declared<'a>(d: &'a Declaration<'a>, out: &mut HashMap<String, Top<'a>>) {
    match d {
        Declaration::FunctionDeclaration(f) => {
            if let (Some(id), true) = (&f.id, f.body.is_some()) {
                out.insert(id.name.to_string(), Top::Function(f));
            }
        }
        Declaration::ClassDeclaration(c) => {
            if let Some(id) = &c.id {
                out.insert(id.name.to_string(), Top::Class(c));
            }
        }
        Declaration::TSEnumDeclaration(e) => {
            out.insert(e.id.name.to_string(), Top::Enum(e));
        }
        Declaration::VariableDeclaration(v) => {
            for d in &v.declarations {
                for b in d.id.get_binding_identifiers() {
                    out.insert(b.name.to_string(), Top::Variable(d));
                }
            }
        }
        _ => {}
    }
}

impl<'a> Module<'a> {
    fn read(alloc: &'a Allocator, path: &str, text: &str) -> Module<'a> {
        let text: &'a str = alloc.alloc_str(text);
        let ret = Parser::new(alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
        let lines = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i as u32 + 1)).collect();
        let mut out = Module { path: path.to_string(), text, lines, ..Default::default() };
        if ret.fatal_error {
            return out;
        }
        let program: &'a Program<'a> = alloc.alloc(ret.program);
        for st in &program.body {
            match st {
                Statement::ImportDeclaration(d) => {
                    for s in d.specifiers.iter().flatten() {
                        let (local, name) = match s {
                            ImportDeclarationSpecifier::ImportSpecifier(s) => (&s.local, s.imported.name().to_string()),
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (&s.local, "default".into()),
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (&s.local, "*".into()),
                        };
                        out.imports.insert(local.name.to_string(), (js_text(d.source.value), name));
                    }
                }
                Statement::ExportDeclaration(d) => {
                    let mut made = HashMap::default();
                    declared(&d.declaration, &mut made);
                    out.exports.extend(made.keys().map(|k| (k.clone(), k.clone())));
                    out.tops.extend(made);
                }
                Statement::ExportDefaultDeclaration(d) => {
                    let top = match &d.declaration {
                        ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                            out.tops.extend(f.id.iter().map(|id| (id.name.to_string(), Top::Function(f))));
                            Some(Top::Function(f))
                        }
                        ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                            out.tops.extend(c.id.iter().map(|id| (id.name.to_string(), Top::Class(c))));
                            Some(Top::Class(c))
                        }
                        d => d.as_expression().map(Top::Expr),
                    };
                    out.tops.extend(top.map(|t| ("default".to_string(), t)));
                    out.exports.insert("default".into(), "default".into());
                }
                Statement::ExportNamedDeclaration(d) => {
                    out.exports.extend(d.specifiers.iter().map(|s| (s.exported.name().to_string(), s.local.name().to_string())));
                }
                Statement::ExportFromDeclaration(d) => {
                    let from = js_text(d.source.value);
                    out.from.extend(d.specifiers.iter().map(|s| (s.exported.name().to_string(), from.clone(), s.local.name().to_string())));
                }
                Statement::ExportAllDeclaration(d) => {
                    let name = d.exported.as_ref().map_or("*".into(), |n| n.name().to_string());
                    out.from.push((name, js_text(d.source.value), "*".into()));
                }
                st => {
                    if let Some(d) = st.as_declaration() {
                        declared(d, &mut out.tops);
                    }
                }
            }
        }
        out
    }

    pub fn line(&self, pos: u32) -> u32 {
        self.lines.partition_point(|&s| s <= pos) as u32
    }
}

impl<'a, 'r> Code<'a, 'r> {
    pub fn new(rep: &'r Report<'r>, alloc: &'a Allocator, guess: Guess) -> Code<'a, 'r> {
        Code { alloc, rep, resolver: Rc::new(Resolver::over(rep.cfg, &rep.built.graph.files)), modules: Rc::default(), most: Cell::new(super::PLAY), played: Cell::default(), setup: RefCell::default(), guess }
    }

    /// The same files, parsed only once, with another guess.
    pub fn with(&self, guess: Guess) -> Code<'a, 'r> {
        Code { alloc: self.alloc, rep: self.rep, resolver: self.resolver.clone(), modules: self.modules.clone(), most: Cell::new(super::PLAY), played: Cell::default(), setup: RefCell::default(), guess }
    }

    pub fn module(&self, path: &str) -> Rc<Module<'a>> {
        if let Some(m) = self.modules.borrow().get(path) {
            return m.clone();
        }
        let text = std::fs::read_to_string(self.rep.cfg.root.join(path)).unwrap_or_default();
        let m = Rc::new(Module::read(self.alloc, path, &text));
        self.modules.borrow_mut().insert(path.to_string(), m.clone());
        m
    }

    /// Where the body of a function at the top of a file is in memory, as `Play::running` has it.
    pub(super) fn body_of(&self, file: &str, name: &str) -> Option<usize> {
        let of = |b: &FunctionBody<'a>| b.statements.as_ptr() as usize;
        let e = match self.module(file).tops.get(name)? {
            Top::Function(f) => return f.body.as_ref().map(|b| of(b)),
            Top::Variable(d) => d.init.as_ref()?,
            Top::Expr(e) => e,
            _ => return None,
        };
        match e.get_inner_expression() {
            Expression::FunctionExpression(f) => f.body.as_ref().map(|b| of(b)),
            Expression::ArrowFunctionExpression(f) => match &f.body {
                ArrowFunctionBody::FunctionBody(b) => Some(of(b)),
                b => b.as_expression().map(|e| e as *const _ as usize),
            },
            _ => None,
        }
    }

    /// Where `name`, as code at the top of `m` has it, is declared.
    pub fn find(&self, m: &Rc<Module<'a>>, name: &str, left: u8) -> Option<Found<'a>> {
        if m.tops.contains_key(name) {
            return Some(Found::Here(m.clone(), name.to_string()));
        }
        let (spec, imported) = m.imports.get(name)?;
        self.from(m, spec, imported, left).or_else(|| (!self.resolver.is_local(spec)).then(|| Found::Package(if imported == "default" || imported == "*" { spec.clone() } else { imported.clone() })))
    }

    /// What `import('./c')` in `m` gives.
    pub fn imported(&self, m: &Module<'a>, spec: &str) -> Option<Found<'a>> {
        self.from(m, spec, "*", 8)
    }

    fn from(&self, m: &Module<'a>, spec: &str, name: &str, left: u8) -> Option<Found<'a>> {
        let files = self.resolver.resolve(&m.path, spec);
        files.into_iter().find_map(|f| if name == "*" { Some(Found::File(f)) } else { self.exported(&f, name, left) })
    }

    pub fn exported(&self, file: &str, name: &str, left: u8) -> Option<Found<'a>> {
        let left = left.checked_sub(1)?;
        let m = self.module(file);
        if let Some(local) = m.exports.get(name) {
            return self.find(&m, local, left);
        }
        match m.from.iter().find(|f| f.0 == name) {
            Some((_, spec, n)) => self.from(&m, spec, n, left),
            None => m.from.iter().filter(|f| f.0 == "*").find_map(|(_, spec, _)| self.from(&m, spec, name, left)),
        }
    }
}
