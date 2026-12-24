//! Writes a program in one plain form, so that two versions which run the same compare as equal: JSX children as React
//! reads them, no type annotations, and local variables and parameters numbered instead of named.
//!
//! What stays a change, as it can show or run differently: `as const` (a member check reads it), types in a class
//! (decorators may read them), the order of statements, and a function that becomes an arrow function (it is no longer
//! there before its line, and has its own `this`).

use rustc_hash::FxHashMap as HashMap;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, VisitMut, walk, walk_mut};
use oxc_semantic::{Scoping, SemanticBuilder, SymbolId};
use oxc_semantic::ScopeFlags;

pub fn write<'a>(alloc: &'a Allocator, program: &mut Program<'a>) {
    let scoping = SemanticBuilder::new().build(program).semantic.into_scoping();
    let mut locals = Locals { scoping: &scoping, at: HashMap::default() };
    // `eval` can read a local by its name.
    if !scoping.root_unresolved_references().keys().any(|n| n.as_str() == "eval") {
        locals.visit_program(program);
    }
    Plain { alloc, locals: locals.at, seen: HashMap::default(), in_class: false }.visit_program(program);
}

/// Where the file names a variable that is not at its top level, by position.
struct Locals<'s> {
    scoping: &'s Scoping,
    at: HashMap<u32, SymbolId>,
}

impl Locals<'_> {
    fn note(&mut self, at: u32, id: Option<SymbolId>) {
        if let Some(id) = id.filter(|&id| self.scoping.symbol_scope_id(id) != self.scoping.root_scope_id()) {
            self.at.insert(at, id);
        }
    }
}

impl<'a> Visit<'a> for Locals<'_> {
    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        self.note(it.span.start, it.symbol_id.get());
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        let id = it.reference_id.get().and_then(|r| self.scoping.get_reference(r).symbol_id());
        self.note(it.span.start, id);
    }

    /// In `({ a } = b)` the name is the key too.
    fn visit_assignment_target_property_identifier(&mut self, it: &AssignmentTargetPropertyIdentifier<'a>) {
        if let Some(e) = &it.init {
            walk::walk_expression(self, e);
        }
    }
}

struct Plain<'a> {
    alloc: &'a Allocator,
    locals: HashMap<u32, SymbolId>,
    /// The number of each local, in the order one top-level statement names them.
    seen: HashMap<SymbolId, usize>,
    in_class: bool,
}

impl<'a> Plain<'a> {
    fn name(&mut self, at: u32) -> Option<Ident<'a>> {
        let id = *self.locals.get(&at)?;
        let next = self.seen.len();
        let n = *self.seen.entry(id).or_insert(next);
        // No name in a source file starts with `#`.
        Some(Ident::from_str_in(&format!("#{n}"), &self.alloc))
    }
}

impl<'a> VisitMut<'a> for Plain<'a> {
    fn visit_program(&mut self, it: &mut Program<'a>) {
        for st in &mut it.body {
            self.seen.clear();
            self.visit_statement(st);
        }
    }

    fn visit_binding_identifier(&mut self, it: &mut BindingIdentifier<'a>) {
        if let Some(n) = self.name(it.span.start) {
            it.name = n;
        }
    }

    fn visit_identifier_reference(&mut self, it: &mut IdentifierReference<'a>) {
        if let Some(n) = self.name(it.span.start) {
            it.name = n;
        }
    }

    /// `{ a }` is `{ a: a }`: the key stays when the local gets another name.
    fn visit_object_property(&mut self, it: &mut ObjectProperty<'a>) {
        it.shorthand = false;
        walk_mut::walk_object_property(self, it);
    }

    fn visit_binding_property(&mut self, it: &mut BindingProperty<'a>) {
        it.shorthand = false;
        walk_mut::walk_binding_property(self, it);
    }

    fn visit_class(&mut self, it: &mut Class<'a>) {
        let outer = std::mem::replace(&mut self.in_class, true);
        walk_mut::walk_class(self, it);
        self.in_class = outer;
    }

    fn visit_function(&mut self, it: &mut Function<'a>, flags: ScopeFlags) {
        if !self.in_class && it.body.is_some() {
            it.return_type = None;
        }
        walk_mut::walk_function(self, it, flags);
    }

    fn visit_arrow_function_expression(&mut self, it: &mut ArrowFunctionExpression<'a>) {
        if !self.in_class {
            it.return_type = None;
        }
        walk_mut::walk_arrow_function_expression(self, it);
    }

    fn visit_formal_parameter(&mut self, it: &mut FormalParameter<'a>) {
        if !self.in_class {
            it.type_annotation = None;
            it.optional = false;
        }
        walk_mut::walk_formal_parameter(self, it);
    }

    fn visit_formal_parameter_rest(&mut self, it: &mut FormalParameterRest<'a>) {
        if !self.in_class {
            it.type_annotation = None;
        }
        walk_mut::walk_formal_parameter_rest(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &mut VariableDeclarator<'a>) {
        if !self.in_class {
            it.type_annotation = None;
        }
        walk_mut::walk_variable_declarator(self, it);
    }

    // A changed type is a change of that type: what is inside one stays as it is written.
    fn visit_ts_type(&mut self, _: &mut TSType<'a>) {}
    fn visit_ts_type_alias_declaration(&mut self, _: &mut TSTypeAliasDeclaration<'a>) {}
    fn visit_ts_interface_declaration(&mut self, _: &mut TSInterfaceDeclaration<'a>) {}

    /// No `{/* comment */}`, and no line breaks or indentation around a text.
    fn visit_jsx_children(&mut self, it: &mut oxc_allocator::Vec<'a, JSXChild<'a>>) {
        it.retain_mut(|c| match c {
            JSXChild::ExpressionContainer(e) => !matches!(e.expression, JSXExpression::EmptyExpression(_)),
            JSXChild::Text(t) if t.value.contains('\n') => {
                let last = t.value.split('\n').count() - 1;
                let kept: Vec<&str> = t
                    .value
                    .as_str()
                    .split('\n')
                    .enumerate()
                    .map(|(i, l)| {
                        let space = [' ', '\t', '\r'];
                        let l = if i > 0 { l.trim_start_matches(space) } else { l };
                        if i < last { l.trim_end_matches(space) } else { l }
                    })
                    .filter(|l| !l.is_empty())
                    .collect();
                t.value = Str::from_str_in(&kept.join(" "), &self.alloc);
                !t.value.is_empty()
            }
            _ => true,
        });
        walk_mut::walk_jsx_children(self, it);
    }
}
