//! Transparent wrappers: a component whose only return value is one other component, always drawn
//! (`function PriceEditor() { return <PriceSheet /> }`), so showing the wrapper shows what it wraps. A second return, a
//! branch, a sibling element, or a show attribute (`visible`, `open`) set from the wrapper's own state means that the
//! wrapper decides when the inner component is seen: it is not transparent. Read from one parsed file; `edges`
//! follows the names.

use oxc_ast::ast::*;
use oxc_ast_visit::Visit;

use super::scan::callee;
use super::triggers::{SHOW, attr_expr, attr_name, element_name};

/// The top-level components of a file that are transparent, each with the component it draws.
pub fn wrappers(program: &Program) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for st in &program.body {
        match st {
            Statement::FunctionDeclaration(f) => of_function(f, &mut out),
            Statement::VariableDeclaration(v) => of_variables(v, &mut out),
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::FunctionDeclaration(f) => of_function(f, &mut out),
                Declaration::VariableDeclaration(v) => of_variables(v, &mut out),
                _ => {}
            },
            Statement::ExportDefaultDeclaration(e) => {
                if let ExportDefaultDeclarationKind::FunctionDeclaration(f) = &e.declaration {
                    of_function(f, &mut out);
                }
            }
            _ => {}
        }
    }
    out
}

fn of_function(f: &Function, out: &mut Vec<(String, String)>) {
    if let (Some(id), Some(inner)) = (&f.id, function_draws(f)) {
        out.push((id.name.to_string(), inner));
    }
}

fn of_variables(v: &VariableDeclaration, out: &mut Vec<(String, String)>) {
    for d in &v.declarations {
        if let (BindingPattern::BindingIdentifier(id), Some(init)) = (&d.id, &d.init)
            && let Some(inner) = value_draws(init)
        {
            out.push((id.name.to_string(), inner));
        }
    }
}

/// What a component held in a `const` draws, through `memo` and `forwardRef`.
fn value_draws(e: &Expression) -> Option<String> {
    match e.without_parentheses() {
        Expression::ArrowFunctionExpression(a) => match a.get_expression() {
            Some(e) => sole_component(e, &a.params),
            None => sole_component(only_return(a.get_function_body()?)?, &a.params),
        },
        Expression::FunctionExpression(f) => function_draws(f),
        Expression::CallExpression(c) => {
            let name = callee(&c.callee)?;
            matches!(name.rsplit('.').next(), Some("memo" | "forwardRef")).then_some(())?;
            value_draws(c.arguments.first()?.as_expression()?)
        }
        _ => None,
    }
}

fn function_draws(f: &Function) -> Option<String> {
    sole_component(only_return(f.body.as_ref()?)?, &f.params)
}

/// The value of a body's one return, when no branch holds it or another.
fn only_return<'b, 'a>(body: &'b FunctionBody<'a>) -> Option<&'b Expression<'a>> {
    let mut count = Count(0);
    count.visit_function_body(body);
    let direct = body.statements.iter().find_map(|s| match s {
        Statement::ReturnStatement(r) => r.argument.as_ref(),
        _ => None,
    });
    direct.filter(|_| count.0 == 1)
}

/// The returns of a function, not those of the functions inside it.
struct Count(usize);

impl<'a> Visit<'a> for Count {
    fn visit_return_statement(&mut self, _: &ReturnStatement<'a>) {
        self.0 += 1;
    }

    fn visit_function(&mut self, _: &Function<'a>, _: oxc_semantic::ScopeFlags) {}

    fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}
}

/// The component an expression is, when nothing of the wrapper's own decides if it shows.
fn sole_component(e: &Expression, params: &FormalParameters) -> Option<String> {
    let Expression::JSXElement(el) = e.without_parentheses() else { return None };
    let o = &el.opening_element;
    let name = element_name(&o.name).filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase()))?;
    let own_condition = o.attributes.iter().any(|item| match item {
        JSXAttributeItem::Attribute(a) if SHOW.contains(&attr_name(a).as_str()) => {
            a.value.is_some() && !attr_expr(a).is_some_and(|e| shown_by_caller(e, params))
        }
        _ => false,
    });
    (!own_condition).then_some(name)
}

/// The value of a show attribute that leaves the choice to the caller: `true`, or a prop passed on (`visible`,
/// `props.visible`).
fn shown_by_caller(e: &Expression, params: &FormalParameters) -> bool {
    let is_param = |e: &Expression| {
        let Expression::Identifier(i) = e.without_parentheses() else { return false };
        params.items.iter().any(|p| p.pattern.get_binding_identifiers().iter().any(|b| b.name == i.name))
    };
    match e.without_parentheses() {
        Expression::BooleanLiteral(b) => b.value,
        Expression::StaticMemberExpression(m) => is_param(&m.object),
        e => is_param(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    #[test]
    fn only_a_component_that_always_draws_one_other_is_transparent() {
        let src = r#"
            export function Plain() { return <PriceSheet /> }
            export const Arrow = () => (<PriceSheet title="Price" />);
            const Memo = React.memo(forwardRef((props, ref) => { const x = useX(); return <PriceSheet {...props} x={x} />; }));
            export default function Passed({ visible }) { return <PriceSheet visible={visible} /> }
            const Props = (props) => <PriceSheet open={props.open} />;
            const On = () => <PriceSheet visible />;
            function Nested() { const f = () => { return 1 }; return <PriceSheet onDone={f} /> }

            function Branch() { return ready ? <PriceSheet /> : null }
            function And() { return ready && <PriceSheet /> }
            function Early() { if (!ready) return null; return <PriceSheet /> }
            function Inside() { if (ready) { return <PriceSheet /> } }
            function Own() { const [open, setOpen] = useState(false); return <PriceSheet visible={open} /> }
            function Opener() { return <><Button onPress={go} /><PriceSheet /></> }
            function Off() { return <PriceSheet visible={false} /> }
            function Row() { const row = () => <PriceSheet />; return <List row={row} /> }
            function Host() { return <div><PriceSheet /></div> }
        "#;
        let alloc = Allocator::default();
        let ret = Parser::new(&alloc, src, SourceType::tsx()).parse();
        let got = wrappers(&ret.program);
        let names: Vec<&str> = got.iter().filter(|(_, i)| i == "PriceSheet").map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Plain", "Arrow", "Memo", "Passed", "Props", "On", "Nested"]);
        assert_eq!(got.len(), 8, "{got:?}"); // and Row, which draws its List
    }
}
