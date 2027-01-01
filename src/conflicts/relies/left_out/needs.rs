//! What a finding takes for granted about code that the branch does not change: looked up only once there is a finding.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Result;
use oxc_ast::ast::*;
use oxc_ast_visit::Visit;
use oxc_semantic::ScopeFlags;
use oxc_span::GetSpan;

use super::{File, Function2, each};
use crate::diff;
use crate::resolve::CODE_EXT;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    /// The function gives back the object that it is given, perhaps with other fields: `stamped(o)`.
    HandsOn(String),
    /// What the store holds is kept on the device, to be sent later or read again.
    Stored(String),
}

impl Need {
    fn name(&self) -> &str {
        match self {
            Need::HandsOn(n) | Need::Stored(n) => n,
        }
    }
}

/// What is known of a name: the file that defines it, whether it hands on what it is given, and whether it is a stored store.
type Definition = (String, bool, bool);

/// The definitions of the names that findings need, in the base. The branches differ from it only in the files they
/// change, so Git searches the whole tree once, however many branches there are.
pub struct Definitions(BTreeMap<String, Vec<Definition>>);

impl Definitions {
    pub fn read(root: &Path, base: &str, needs: &BTreeSet<Need>) -> Result<Definitions> {
        let names: BTreeSet<&str> = needs.iter().map(Need::name).collect();
        let mut out = BTreeMap::new();
        if names.is_empty() {
            return Ok(Definitions(out));
        }
        let any = names.iter().map(|n| n.replace('$', "[$]")).collect::<Vec<_>>().join("|");
        let pattern = format!("(const|let|var|function) +({any})([^A-Za-z0-9_$]|$)");
        let only: Vec<String> = CODE_EXT.iter().map(|e| format!("*.{e}")).collect();
        let mut args = vec!["grep", "-lzE", &pattern, base, "--"];
        args.extend(only.iter().map(String::as_str));
        // Git says "nothing found" with an error.
        let found = diff::git(root, &args).unwrap_or_default();
        let files: Vec<&str> = found.split('\0').filter_map(|l| Some(l.split_once(':')?.1)).collect();
        for (path, text) in files.iter().zip(diff::blobs(root, base, &files)?) {
            if let Some(text) = text {
                define(path, &text, &names, &mut out);
            }
        }
        Ok(Definitions(out))
    }

    /// Which of `needs` a branch meets that changes `files`.
    pub fn met(&self, needs: &BTreeSet<Need>, files: &[File]) -> BTreeSet<Need> {
        let names: BTreeSet<&str> = needs.iter().map(Need::name).collect();
        let mut own = BTreeMap::new();
        for f in files.iter().filter(|f| names.iter().any(|n| f.now.contains(n))) {
            define(&f.name, &f.now, &names, &mut own);
        }
        let is = |n: &Need| {
            let yes = |d: &Definition| if matches!(n, Need::Stored(_)) { d.2 } else { d.1 };
            own.get(n.name()).is_some_and(|all| all.iter().any(yes))
                || self.0.get(n.name()).is_some_and(|all| all.iter().any(|d| yes(d) && !files.iter().any(|f| f.name == d.0)))
        };
        needs.iter().filter(|n| is(n)).cloned().collect()
    }
}

/// Adds the definitions of `names` at the top of a file.
fn define(path: &str, text: &str, names: &BTreeSet<&str>, out: &mut BTreeMap<String, Vec<Definition>>) {
    each(path, text, |name, f, _, _| {
        if names.contains(name.as_str()) {
            let span = f.span();
            let stored = text[span.start as usize..span.end as usize].contains("persist(");
            out.entry(name).or_default().push((path.to_string(), hands_on(&f, text), stored));
        }
    });
}

/// Whether a function gives back its first argument: the types say so (`(w: W): W`), or it returns it or a copy of it.
fn hands_on(f: &Function2, text: &str) -> bool {
    let (params, back) = match f {
        Function2::Plain(f) => (&f.params, &f.return_type),
        Function2::Value(e) => match e.get_inner_expression() {
            Expression::ArrowFunctionExpression(f) => (&f.params, &f.return_type),
            Expression::FunctionExpression(f) => (&f.params, &f.return_type),
            _ => return false,
        },
    };
    let Some(first) = params.items.first() else { return false };
    let of = |t: &TSTypeAnnotation| text[t.type_annotation.span().start as usize..t.type_annotation.span().end as usize].to_string();
    if let (Some(a), Some(b)) = (&first.type_annotation, back)
        && of(a) == of(b)
    {
        return true;
    }
    let Some(name) = first.pattern.get_binding_identifier() else { return false };
    let mut r = Returns { name: name.name.as_str(), deep: 0, yes: false };
    f.walk(&mut r);
    r.yes
}

struct Returns<'s> {
    name: &'s str,
    /// How many functions deep it is.
    deep: u32,
    yes: bool,
}

impl Returns<'_> {
    fn gives(&self, e: &Expression) -> bool {
        match e.get_inner_expression() {
            Expression::Identifier(i) => i.name == self.name,
            Expression::ConditionalExpression(c) => self.gives(&c.consequent) || self.gives(&c.alternate),
            Expression::ObjectExpression(o) => o.properties.iter().any(|p| matches!(p, ObjectPropertyKind::SpreadProperty(s) if self.gives(&s.argument))),
            _ => false,
        }
    }
}

impl<'a> Visit<'a> for Returns<'_> {
    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.deep += 1;
        oxc_ast_visit::walk::walk_function(self, it, flags);
        self.deep -= 1;
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.deep += 1;
        if self.deep == 1 && let Some(e) = it.body.as_expression() {
            self.yes |= self.gives(e);
        }
        oxc_ast_visit::walk::walk_arrow_function_expression(self, it);
        self.deep -= 1;
    }

    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        if self.deep == 1 && let Some(e) = &it.argument {
            self.yes |= self.gives(e);
        }
        oxc_ast_visit::walk::walk_return_statement(self, it);
    }
}
