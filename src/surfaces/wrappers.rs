//! Transparent wrappers: a component whose only return value is one other component, always drawn
//! (`function PriceEditor() { return <PriceSheet /> }`) or drawn while a prop holds (`visible ? <PriceSheet /> : null`, or
//! after `if (!visible) return null`), so showing the wrapper shows what it wraps. A second element, a branch on anything
//! else, a sibling element, or a show attribute (`visible`, `open`) set from the wrapper's own state means that the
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
            None => body_draws(a.get_function_body()?, &a.params),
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
    body_draws(f.body.as_ref()?, &f.params)
}

/// What a body returns: at its end, with nothing returned before but `null` where a prop does not hold.
fn body_draws(body: &FunctionBody, params: &FormalParameters) -> Option<String> {
    let mut guards = 0;
    for st in &body.statements {
        match st {
            Statement::ReturnStatement(r) => {
                let mut count = Count(0);
                count.visit_function_body(body);
                return (count.0 == guards + 1).then(|| sole_component(r.argument.as_ref()?, params))?;
            }
            Statement::IfStatement(i) if i.alternate.is_none() && returns_nothing(&i.consequent) => {
                by_caller(&i.test, false, params).then_some(())?;
                guards += 1;
            }
            _ => {}
        }
    }
    None
}

/// `return null`, `return`, or a block of one.
fn returns_nothing(st: &Statement) -> bool {
    match st {
        Statement::ReturnStatement(r) => r.argument.as_ref().is_none_or(is_nothing),
        Statement::BlockStatement(b) => matches!(b.body.as_slice(), [one] if returns_nothing(one)),
        _ => false,
    }
}

fn is_nothing(e: &Expression) -> bool {
    match e.without_parentheses() {
        Expression::NullLiteral(_) => true,
        Expression::Identifier(i) => i.name == "undefined",
        Expression::BooleanLiteral(b) => !b.value,
        _ => false,
    }
}

/// Whether the caller alone decides that a condition is `want`, from props: `visible`, `!props.item`, `item != null`,
/// `visible && item`. A show attribute must be on for it.
fn by_caller(e: &Expression, want: bool, params: &FormalParameters) -> bool {
    match e.without_parentheses() {
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => by_caller(&u.argument, !want, params),
        Expression::LogicalExpression(l) if l.operator != LogicalOperator::Coalesce => {
            by_caller(&l.left, want, params) && by_caller(&l.right, want, params)
        }
        Expression::BinaryExpression(b) => {
            let want = match b.operator {
                BinaryOperator::StrictInequality | BinaryOperator::Inequality => want,
                BinaryOperator::StrictEquality | BinaryOperator::Equality => !want,
                _ => return false,
            };
            is_nothing(&b.right) && by_caller(&b.left, want, params)
        }
        Expression::Identifier(i) => is_param(e, params) && (want || !SHOW.contains(&i.name.as_str())),
        Expression::StaticMemberExpression(m) => is_param(&m.object, params) && (want || !SHOW.contains(&m.property.name.as_str())),
        _ => false,
    }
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
    let el = match e.without_parentheses() {
        Expression::JSXElement(el) => el,
        Expression::ConditionalExpression(c) if is_nothing(&c.alternate) && by_caller(&c.test, true, params) => {
            return sole_component(&c.consequent, params);
        }
        Expression::ConditionalExpression(c) if is_nothing(&c.consequent) && by_caller(&c.test, false, params) => {
            return sole_component(&c.alternate, params);
        }
        Expression::LogicalExpression(l) if l.operator == LogicalOperator::And && by_caller(&l.left, true, params) => {
            return sole_component(&l.right, params);
        }
        _ => return None,
    };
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
    match e.without_parentheses() {
        Expression::BooleanLiteral(b) => b.value,
        Expression::StaticMemberExpression(m) => is_param(&m.object, params),
        e => is_param(e, params),
    }
}

fn is_param(e: &Expression, params: &FormalParameters) -> bool {
    let Expression::Identifier(i) = e.without_parentheses() else { return false };
    params.items.iter().any(|p| p.pattern.get_binding_identifiers().iter().any(|b| b.name == i.name))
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

            function Prop({ visible }) { return visible ? <PriceSheet /> : null }
            const AndProp = (props) => props.open && props.item != null && <PriceSheet />;
            function EarlyProp({ visible, item }) { const x = useX(); if (!visible || !item) return null; return <PriceSheet x={x} /> }

            function Hidden({ visible }) { return visible ? null : <PriceSheet /> }
            function Either({ visible }) { return visible ? <PriceSheet /> : <Row /> }
            function Both({ visible }) { if (!visible) return <Row />; return <PriceSheet /> }
            function State({ item }) { const [open, setOpen] = useState(false); return item && open ? <PriceSheet /> : null }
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
        assert_eq!(names, ["Plain", "Arrow", "Memo", "Passed", "Props", "On", "Nested", "Prop", "AndProp", "EarlyProp"]);
        assert_eq!(got.len(), 11, "{got:?}"); // and Row, which draws its List
    }
}
