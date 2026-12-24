//! Which `const` a name means, without the full scoping of `oxc_semantic`: one of the same top-level statement (a local
//! of the component), else a top-level one of the file. So two components that both have a local `items` keep their own.

use rustc_hash::FxHashMap as HashMap;

use oxc_ast::ast::*;
use oxc_span::GetSpan;

#[derive(Default)]
pub struct Scope {
    /// Where each top-level statement starts, in order.
    starts: Vec<u32>,
    /// The names of top-level variables and enums, each with where it is declared.
    top: HashMap<String, u32>,
}

/// Values by name, each under the top-level statement that declares it.
pub type Locals<T> = HashMap<(usize, String), T>;

impl Scope {
    pub fn of(program: &Program) -> Scope {
        let mut s = Scope::default();
        for st in &program.body {
            s.starts.push(st.span().start);
            let e = match st {
                Statement::TSEnumDeclaration(e) => Some(e),
                Statement::ExportDeclaration(d) => match &d.declaration {
                    Declaration::TSEnumDeclaration(e) => Some(e),
                    _ => None,
                },
                _ => None,
            };
            if let Some(e) = e {
                s.top.insert(e.id.name.to_string(), e.span.start);
            }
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
                    s.top.insert(id.name.to_string(), d.span.start);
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
        locals.get(&self.key(pos, name)).or_else(|| self.top(locals, name))
    }

    /// What a top-level variable of that name holds, or a field of one (`ROUTES.cart`).
    pub fn top<'m, T>(&self, locals: &'m Locals<T>, name: &str) -> Option<&'m T> {
        locals.get(&self.key(*self.top.get(name.split('.').next()?)?, name))
    }

    /// Where the top-level variable of that name is declared.
    pub fn pos(&self, name: &str) -> u32 {
        self.top.get(name).copied().unwrap_or(0)
    }
}
