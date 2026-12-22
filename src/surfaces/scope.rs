//! Which `const` a name means, without the full scoping of `oxc_semantic`: one of the same top-level statement (a local
//! of the component), else a top-level one of the file. So two components that both have a local `items` keep their own.

use std::collections::HashMap;

use oxc_ast::ast::*;
use oxc_span::GetSpan;

#[derive(Default)]
pub struct Scope {
    /// Where each top-level statement starts, in order.
    starts: Vec<u32>,
    /// The names of top-level variables, each with its statement.
    top: HashMap<String, usize>,
}

/// Values by name, each under the top-level statement that declares it.
pub type Locals<T> = HashMap<(usize, String), T>;

impl Scope {
    pub fn of(program: &Program) -> Scope {
        let mut s = Scope::default();
        for (i, st) in program.body.iter().enumerate() {
            s.starts.push(st.span().start);
            let v = match st {
                Statement::VariableDeclaration(v) => v,
                Statement::ExportDeclaration(e) => match &e.declaration {
                    Declaration::VariableDeclaration(v) => v,
                    _ => continue,
                },
                _ => continue,
            };
            for d in &v.declarations {
                if let BindingPattern::BindingIdentifier(id) = &d.id {
                    s.top.insert(id.name.to_string(), i);
                }
            }
        }
        s
    }

    /// The key of a variable declared at `pos`.
    pub fn key(&self, pos: u32, name: &str) -> (usize, String) {
        (self.starts.partition_point(|s| *s <= pos), name.to_string())
    }

    /// What `name` means where it is used, at `pos`.
    pub fn find<'m, T>(&self, locals: &'m Locals<T>, pos: u32, name: &str) -> Option<&'m T> {
        locals.get(&self.key(pos, name)).or_else(|| locals.get(&(self.top.get(name)? + 1, name.to_string())))
    }
}
