//! What a finding takes for granted about code that the branch does not change: looked up only once there is a finding.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Result;
use oxc_ast::ast::*;
use oxc_ast_visit::Visit;
use oxc_semantic::ScopeFlags;
use oxc_span::GetSpan;

use super::{Function2, each};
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

/// Which of `needs` the code at `rev` meets.
pub fn met(root: &Path, rev: &str, needs: &BTreeSet<Need>) -> Result<BTreeSet<Need>> {
    let names: BTreeSet<&str> = needs.iter().map(Need::name).collect();
    if names.is_empty() {
        return Ok(BTreeSet::new());
    }
    let any = names.iter().map(|n| n.replace('$', "[$]")).collect::<Vec<_>>().join("|");
    let pattern = format!("(const|let|var|function) +({any})([^A-Za-z0-9_$]|$)");
    let only: Vec<String> = CODE_EXT.iter().map(|e| format!("*.{e}")).collect();
    let mut args = vec!["grep", "-lzE", &pattern, rev, "--"];
    args.extend(only.iter().map(String::as_str));
    // Git says "nothing found" with an error.
    let found = diff::git(root, &args).unwrap_or_default();
    let files: Vec<&str> = found.split('\0').filter_map(|l| Some(l.split_once(':')?.1)).collect();
    let mut all: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for (path, text) in files.iter().zip(diff::blobs(root, rev, &files)?) {
        let Some(text) = text else { continue };
        each(path, &text, |name, f, _, _| {
            if names.contains(name.as_str()) {
                let span = f.span();
                let stored = text[span.start as usize..span.end as usize].contains("persist(");
                let e = all.entry(name).or_default();
                *e = (e.0 || hands_on(&f, &text), e.1 || stored);
            }
        });
    }
    let is = |n: &Need| all.get(n.name()).is_some_and(|(on, stored)| if matches!(n, Need::Stored(_)) { *stored } else { *on });
    Ok(needs.iter().filter(|n| is(n)).cloned().collect())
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
