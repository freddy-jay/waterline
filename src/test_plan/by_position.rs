//! A list read with the index of another one: `lines.map((l, i) => ({ ...l, note: notes[i] }))`. The two go together by
//! position, so when one of them comes in another order, or misses an item, the wrong ones are joined.
//!
//! It counts only where the items of the first list are seen to be things of their own: their `id` is read, or they are
//! copied into a new object. Left out: a second list made from the first one, or both from the same list, constants,
//! lists that the code fills itself, refs, and code that compares the two at the index.

use rustc_hash::FxHashSet as HashSet;

use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_semantic::{NodeId, Semantic, SymbolId};
use oxc_span::{GetSpan, Span};
use serde_json::{Value, json};

pub struct ByPosition {
    /// The list read with the index of `with`, both as written.
    pub list: String,
    pub with: String,
    pub line: u32,
    /// The items of `with` are seen to have an id.
    pub has_id: bool,
    /// As for a path: None without a diff.
    pub changed: Option<bool>,
}

impl ByPosition {
    pub fn text(&self) -> String {
        let how = match self.has_id {
            true => "by position, not by id: test the same items in another order",
            false => "by position: if the items have an id, test them in another order",
        };
        format!("{} is matched to {} {how}", self.list, self.with)
    }

    pub fn json(&self) -> Value {
        json!({ "list": self.list, "with": self.with, "line": self.line, "has_id": self.has_id, "changed": self.changed })
    }
}

/// One of them, before its lines are known.
pub struct Found {
    pub list: Span,
    pub with: Span,
    /// The code that runs once per item.
    pub whole: Span,
    pub has_id: bool,
}

/// `saved.lines`: the variable it starts from, and all of it as written.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Path {
    root: Option<SymbolId>,
    text: String,
}

impl Path {
    /// Whether one is the other or holds it, as `saved` holds `saved.lines`.
    fn meets(&self, other: &Path) -> bool {
        let holds = |a: &str, b: &str| b.strip_prefix(a).is_some_and(|r| r.is_empty() || r.starts_with('.'));
        self.root == other.root && (holds(&self.text, &other.text) || holds(&other.text, &self.text))
    }

    fn is_name(&self) -> bool {
        !self.text.contains('.')
    }
}

/// What runs its callback once per item, and gives the index after the item.
fn runs_each(name: &str) -> bool {
    matches!(name, "map" | "forEach" | "filter" | "flatMap" | "some" | "every" | "find" | "findIndex" | "findLast" | "findLastIndex")
}

/// What gives a list in the order of the one it is called on, or a part of it.
fn makes_list(name: &str) -> bool {
    runs_each(name) || matches!(name, "slice" | "concat" | "sort" | "reverse" | "toSorted" | "toReversed" | "reduce" | "entries" | "values" | "flat")
}

fn is_id(name: &str) -> bool {
    matches!(name, "id" | "_id" | "uuid")
}

/// Without parentheses, casts, `!` and `?.`.
fn bare<'a, 'b>(e: &'b Expression<'a>) -> &'b Expression<'a> {
    e.get_inner_expression()
}

struct Reader<'s, 'a> {
    sem: &'s Semantic<'a>,
}

/// The lists some code names.
struct Names<'r, 's, 'a> {
    reader: &'r Reader<'s, 'a>,
    all: Vec<Path>,
    /// Those it makes another list from.
    lists: Vec<Path>,
}

impl<'a> Names<'_, '_, 'a> {
    fn list(&mut self, e: &Expression<'a>) {
        self.lists.extend(self.reader.list(e));
    }
}

impl<'a> Visit<'a> for Names<'_, '_, 'a> {
    fn visit_expression(&mut self, e: &Expression<'a>) {
        match self.reader.path(e) {
            Some(p) => self.all.push(self.reader.settle(p)),
            None => walk::walk_expression(self, e),
        }
    }

    fn visit_call_expression(&mut self, c: &CallExpression<'a>) {
        match bare(&c.callee) {
            // A function that is called is no list.
            Expression::Identifier(_) => {}
            Expression::StaticMemberExpression(m) => {
                if makes_list(m.property.name.as_str()) {
                    self.list(&m.object);
                }
                self.visit_expression(&m.object);
            }
            e => self.visit_expression(e),
        }
        // Object.keys(byId), Array.from(lines)
        if let Expression::StaticMemberExpression(m) = bare(&c.callee)
            && matches!(&m.object, Expression::Identifier(i) if matches!(i.name.as_str(), "Object" | "Array"))
            && let Some(e) = c.arguments.first().and_then(|a| a.as_expression())
        {
            self.list(e);
        }
        self.visit_arguments(&c.arguments);
    }

    fn visit_array_expression(&mut self, a: &ArrayExpression<'a>) {
        for e in &a.elements {
            if let ArrayExpressionElement::SpreadElement(s) = e {
                self.list(&s.argument);
            }
        }
        walk::walk_array_expression(self, a);
    }
}

/// The items of one list, run through one by one.
struct Run<'s, 'a> {
    /// The list as an expression, and all the code that runs per item.
    list: &'s Expression<'a>,
    whole: Span,
    /// The variable that holds the item.
    item: Option<SymbolId>,
    has_id: bool,
    copied: bool,
}

impl<'a> Run<'_, 'a> {
    /// With what the item is called: a name, or `{ id, ...rest }`.
    fn of(mut self, item: &BindingPattern<'a>) -> Self {
        match item {
            BindingPattern::ObjectPattern(o) => (self.has_id, self.copied) = (names_id(o), o.rest.is_some()),
            BindingPattern::BindingIdentifier(b) => self.item = b.symbol_id.get(),
            _ => {}
        }
        self
    }
}

impl<'s, 'a> Reader<'s, 'a> {
    fn symbol(&self, i: &IdentifierReference<'a>) -> Option<SymbolId> {
        self.sem.scoping().get_reference(i.reference_id.get()?).symbol_id()
    }

    fn path(&self, e: &Expression<'a>) -> Option<Path> {
        match bare(e) {
            Expression::Identifier(i) => Some(Path { root: self.symbol(i), text: i.name.to_string() }),
            Expression::StaticMemberExpression(m) => self.member(m),
            Expression::ChainExpression(c) => match &c.expression {
                ChainElement::StaticMemberExpression(m) => self.member(m),
                _ => None,
            },
            // order?.lines ?? []
            Expression::LogicalExpression(l) if l.operator != LogicalOperator::And => match bare(&l.right) {
                Expression::ArrayExpression(a) if a.elements.is_empty() => self.path(&l.left),
                _ => None,
            },
            _ => None,
        }
    }

    /// `saved.lines` for `lines`, after `const lines = saved.lines` or `const { lines } = saved`.
    fn settle(&self, mut p: Path) -> Path {
        for _ in 0..8 {
            let Some(of) = p.root.and_then(|s| self.stands_for(s)) else { break };
            let rest = p.text.find('.').map_or("", |at| &p.text[at..]);
            p = Path { root: of.root, text: format!("{}{rest}", of.text) };
        }
        p
    }

    fn stands_for(&self, s: SymbolId) -> Option<Path> {
        let AstKind::VariableDeclarator(d) = self.declared(s) else { return None };
        if !self.is_const(s) {
            return None;
        }
        let of = self.path(d.init.as_ref()?)?;
        let is = |p: &BindingPattern| p.get_binding_identifier().is_some_and(|b| b.symbol_id.get() == Some(s));
        match &d.id {
            BindingPattern::ObjectPattern(o) => {
                let property = o.properties.iter().find(|p| match &p.value {
                    BindingPattern::AssignmentPattern(a) => is(&a.left),
                    v => is(v),
                })?;
                Some(Path { root: of.root, text: format!("{}.{}", of.text, property.key.static_name()?.as_str()?) })
            }
            id => is(id).then_some(of),
        }
    }

    fn is_const(&self, s: SymbolId) -> bool {
        matches!(self.sem.nodes().parent_kind(self.sem.scoping().symbol_declaration(s)), AstKind::VariableDeclaration(v) if v.kind == VariableDeclarationKind::Const)
    }

    fn list(&self, e: &Expression<'a>) -> Option<Path> {
        self.path(e).map(|p| self.settle(p))
    }

    fn member(&self, m: &StaticMemberExpression<'a>) -> Option<Path> {
        let of = self.path(&m.object)?;
        Some(Path { root: of.root, text: format!("{}.{}", of.text, m.property.name) })
    }

    /// The nearest node around `id` that is more than parentheses, a cast, `!` or `?.`.
    fn around(&self, id: NodeId) -> (NodeId, AstKind<'a>) {
        let nodes = self.sem.nodes();
        let mut at = nodes.parent_id(id);
        while matches!(
            nodes.kind(at),
            AstKind::ParenthesizedExpression(_) | AstKind::ChainExpression(_) | AstKind::TSNonNullExpression(_) | AstKind::TSAsExpression(_) | AstKind::TSSatisfiesExpression(_)
        ) {
            at = nodes.parent_id(at);
        }
        (at, nodes.kind(at))
    }

    fn references(&self, s: SymbolId) -> impl Iterator<Item = NodeId> + '_ {
        self.sem.scoping().get_resolved_references(s).map(|r| r.node_id())
    }

    /// The code that declares a variable.
    fn declared(&self, s: SymbolId) -> AstKind<'a> {
        self.sem.nodes().kind(self.sem.scoping().symbol_declaration(s))
    }

    /// What is seen of an item where it stands: its id is read, or it is copied into a new object.
    fn look(&self, id: NodeId, run: &mut Run<'s, 'a>) {
        let (at, kind) = self.around(id);
        match kind {
            AstKind::StaticMemberExpression(m) => run.has_id |= is_id(m.property.name.as_str()),
            AstKind::SpreadElement(_) => run.copied |= matches!(self.sem.nodes().parent_kind(at), AstKind::ObjectExpression(_)),
            AstKind::VariableDeclarator(d) => match &d.id {
                BindingPattern::ObjectPattern(o) => run.has_id |= names_id(o),
                BindingPattern::BindingIdentifier(b) => {
                    // const line = lines[i];
                    if let Some(s) = b.symbol_id.get().filter(|s| run.item != Some(*s)) {
                        run.item.get_or_insert(s);
                        self.references(s).for_each(|id| self.look(id, run));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// What `index` counts the items of.
    fn run(&self, index: SymbolId) -> Option<Run<'s, 'a>> {
        let nodes = self.sem.nodes();
        let at = self.sem.scoping().symbol_declaration(index);
        let new = |list, whole| Run { list, whole, item: None, has_id: false, copied: false };
        match nodes.kind(at) {
            AstKind::FormalParameter(p) => {
                let AstKind::FormalParameters(all) = nodes.parent_kind(at) else { return None };
                let place = all.items.iter().position(|q| q.span == p.span)?;
                let function = nodes.parent_id(nodes.parent_id(at));
                if !matches!(nodes.kind(function), AstKind::ArrowFunctionExpression(_) | AstKind::Function(_)) {
                    return None;
                }
                let (_, AstKind::CallExpression(c)) = self.around(function) else { return None };
                let Expression::StaticMemberExpression(m) = bare(&c.callee) else { return None };
                let item = match m.property.name.as_str() {
                    "reduce" | "reduceRight" if place == 2 => 1,
                    n if runs_each(n) && place == 1 => 0,
                    _ => return None,
                };
                if c.arguments.first().is_none_or(|a| !a.span().contains_inclusive(p.span)) {
                    return None;
                }
                Some(new(&m.object, c.span).of(&all.items[item].pattern))
            }
            AstKind::VariableDeclarator(d) => {
                let declaration = nodes.parent_id(at);
                match nodes.parent_kind(declaration) {
                    AstKind::ForStatement(f) if f.init.as_ref().is_some_and(|i| i.span().contains_inclusive(d.span)) => {
                        Some(new(self.counted(f.test.as_ref()?, index)?, f.span))
                    }
                    // for (const [i, line] of lines.entries())
                    AstKind::ForOfStatement(f) if f.left.span().contains_inclusive(d.span) => {
                        let BindingPattern::ArrayPattern(p) = &d.id else { return None };
                        let names: Vec<Option<&BindingPattern>> = p.elements.iter().map(|e| e.as_binding_pattern()).collect();
                        let [Some(BindingPattern::BindingIdentifier(i)), Some(item)] = names.as_slice() else { return None };
                        let Expression::CallExpression(c) = bare(&f.right) else { return None };
                        let Expression::StaticMemberExpression(m) = bare(&c.callee) else { return None };
                        if i.symbol_id.get() != Some(index) || m.property.name != "entries" || !c.arguments.is_empty() {
                            return None;
                        }
                        Some(new(&m.object, f.span).of(item))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `lines` in `i < lines.length`.
    fn counted(&self, test: &'s Expression<'a>, index: SymbolId) -> Option<&'s Expression<'a>> {
        match bare(test) {
            Expression::LogicalExpression(l) => self.counted(&l.left, index).or_else(|| self.counted(&l.right, index)),
            Expression::BinaryExpression(b) => match (bare(&b.left), bare(&b.right)) {
                (Expression::Identifier(i), Expression::StaticMemberExpression(m)) if self.symbol(i) == Some(index) && m.property.name == "length" => Some(&m.object),
                _ => None,
            },
            _ => None,
        }
    }

    /// What a list is made from: what it names, and what the variables in it were made from. And of these, the lists.
    fn sources(&self, start: Names<'_, 's, 'a>) -> (HashSet<Path>, HashSet<Path>) {
        let (mut all, mut lists) = (HashSet::default(), HashSet::default());
        let mut seen: HashSet<SymbolId> = HashSet::default();
        let mut todo: Vec<SymbolId> = start.all.iter().filter_map(|p| p.root).collect();
        all.extend(start.all);
        lists.extend(start.lists);
        while let Some(s) = todo.pop() {
            if !seen.insert(s) {
                continue;
            }
            let AstKind::VariableDeclarator(d) = self.declared(s) else { continue };
            let Some(init) = &d.init else { continue };
            let mut names = self.names();
            names.visit_expression(init);
            todo.extend(names.all.iter().filter_map(|p| p.root));
            // const { lines, notes } = saved: neither is made from the other.
            let taken_apart = self.path(init).is_some();
            if !taken_apart {
                all.extend(names.all);
                lists.extend(names.lists);
            }
        }
        (all, lists)
    }

    fn names(&self) -> Names<'_, 's, 'a> {
        Names { reader: self, all: Vec::new(), lists: Vec::new() }
    }

    /// Whether a list never comes in another order: a constant, or one that the code around it builds.
    fn fixed(&self, list: &Path, run: &Run) -> bool {
        let Some(root) = list.root else { return true };
        if list.text.ends_with(".current") {
            return true;
        }
        let scoping = self.sem.scoping();
        let kind = self.declared(root);
        if run.whole.contains_inclusive(scoping.symbol_span(root)) {
            return true;
        }
        match kind {
            AstKind::VariableDeclarator(d) => {
                let constant = scoping.symbol_scope_id(root) == scoping.root_scope_id() && self.is_const(root);
                let built = list.is_name()
                    && match d.init.as_ref().map(|e| bare(e)) {
                        Some(Expression::ArrayExpression(a)) => !a.elements.iter().any(|e| matches!(e, ArrayExpressionElement::SpreadElement(_))),
                        Some(Expression::NewExpression(_) | Expression::ObjectExpression(_)) => true,
                        Some(Expression::CallExpression(c)) => match bare(&c.callee) {
                            Expression::Identifier(i) => i.name == "Array",
                            Expression::StaticMemberExpression(m) => matches!(bare(&m.object), Expression::Identifier(i) if i.name == "Array"),
                            _ => false,
                        },
                        _ => false,
                    };
                // const [refs] = useState(() => [...]): with no way to set it, it stays as it was made.
                let kept = matches!(&d.id, BindingPattern::ArrayPattern(p) if p.elements.len() == 1 && p.rest.is_none())
                    && matches!(d.init.as_ref().map(|e| bare(e)), Some(Expression::CallExpression(c)) if is_state(&c.callee));
                // const refs = useRef([]).current
                let held = matches!(d.init.as_ref().map(|e| bare(e)), Some(Expression::StaticMemberExpression(m)) if m.property.name == "current");
                constant || built || (list.is_name() && (kept || held))
            }
            // The row of a table, read by its columns, or what `reduce` builds.
            AstKind::FormalParameter(_) => {
                let nodes = self.sem.nodes();
                let function = nodes.parent_id(nodes.parent_id(scoping.symbol_declaration(root)));
                list.is_name()
                    && matches!(self.around(function).1, AstKind::CallExpression(c) if matches!(bare(&c.callee), Expression::StaticMemberExpression(m) if runs_each(m.property.name.as_str()) || m.property.name == "reduce"))
            }
            _ => true,
        }
    }

    /// Whether the item at the index, or its id, is compared: that code looks at the order itself.
    fn compared(&self, member: NodeId) -> bool {
        let (at, mut kind) = self.around(member);
        if matches!(kind, AstKind::StaticMemberExpression(m) if is_id(m.property.name.as_str())) {
            kind = self.around(at).1;
        }
        let nothing = |e: &Expression| matches!(bare(e), Expression::NullLiteral(_)) || matches!(bare(e), Expression::Identifier(i) if i.name == "undefined");
        matches!(kind, AstKind::BinaryExpression(b) if b.operator.is_equality() && !nothing(&b.left) && !nothing(&b.right))
    }

    fn index(&self, index: SymbolId, out: &mut Vec<Found>) {
        let Some(mut run) = self.run(index) else { return };
        // notes[i], by list, in the order they are written.
        let mut reads: Vec<(Path, Span, bool)> = Vec::new();
        let with = self.list(run.list);
        for id in self.references(index) {
            let (member, AstKind::ComputedMemberExpression(m)) = self.around(id) else { continue };
            if !matches!(bare(&m.expression), Expression::Identifier(i) if self.symbol(i) == Some(index)) {
                continue;
            }
            let Some(list) = self.path(&m.object) else { continue };
            if Some(self.settle(list.clone())) == with {
                self.look(member, &mut run);
                continue;
            }
            let written = matches!(self.around(member).1, AstKind::AssignmentExpression(a) if a.left.span().contains_inclusive(m.span));
            match reads.iter_mut().find(|r| r.0 == list) {
                // A list that is written at the index is built here.
                Some(known) => known.2 |= written || self.compared(member),
                None => reads.push((list, m.object.span(), written || self.compared(member))),
            }
        }
        reads.retain(|(list, _, out)| !out && !self.fixed(list, &run));
        if reads.is_empty() {
            return;
        }
        if let Some(item) = run.item {
            self.references(item).for_each(|id| self.look(id, &mut run));
        }
        if !run.has_id && !run.copied {
            return;
        }
        let mut names = self.names();
        names.visit_expression(run.list);
        names.lists.extend(with.clone());
        let (from, lists) = self.sources(names);
        for (list, span, _) in reads {
            let list = self.settle(list);
            let mut names = self.names();
            names.all.push(list.clone());
            names.lists.push(list.clone());
            let (its, its_lists) = self.sources(names);
            // `sums` made from `lines`, or from the order they are in; and the other way round.
            let made = its.iter().any(|p| *p != list && with.as_ref().is_some_and(|w| w.meets(p)))
                || from.iter().any(|p| Some(p) != with.as_ref() && list.meets(p))
                || !lists.is_disjoint(&its_lists);
            if !made {
                out.push(Found { list: span, with: run.list.span(), whole: run.whole, has_id: run.has_id });
            }
        }
    }
}

fn is_state(callee: &Expression) -> bool {
    match bare(callee) {
        Expression::Identifier(i) => i.name == "useState",
        Expression::StaticMemberExpression(m) => m.property.name == "useState",
        _ => false,
    }
}

fn names_id(o: &ObjectPattern) -> bool {
    o.properties.iter().any(|p| p.key.static_name().as_ref().and_then(|n| n.as_str()).is_some_and(is_id))
}

/// Every list of a file that is read with the index of another one.
pub fn find(sem: &Semantic) -> Vec<Found> {
    let reader = Reader { sem };
    let mut seen = HashSet::default();
    let mut out = Vec::new();
    for node in sem.nodes().iter() {
        if let AstKind::ComputedMemberExpression(m) = node.kind()
            && let Expression::Identifier(i) = bare(&m.expression)
            && let Some(s) = reader.symbol(i)
            && seen.insert(s)
        {
            reader.index(s, &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_semantic::SemanticBuilder;
    use oxc_span::SourceType;

    /// `notes / saved.lines`, with `?` when no id is seen.
    fn found(code: &str) -> Vec<String> {
        let alloc = Allocator::default();
        let ret = Parser::new(&alloc, code, SourceType::tsx()).parse();
        assert!(!ret.fatal_error, "{code}");
        let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
        let of = |s: oxc_span::Span| &code[s.start as usize..s.end as usize];
        super::find(&sem).iter().map(|f| format!("{} / {}{}", of(f.list), of(f.with), if f.has_id { "" } else { " ?" })).collect()
    }

    #[test]
    fn a_list_read_with_the_index_of_another() {
        for (code, want) in [
            ("const join = (saved, notes) => saved.lines.map((l, i) => (notes[i] ? { ...l, note: notes[i] } : l));", "notes / saved.lines ?"),
            ("const join = (saved, notes) => saved.lines.map((l, i) => ({ id: l.id, note: notes?.[i]?.text }));", "notes / saved.lines"),
            ("const join = (lines, notes) => lines.map(({ id, count }, i) => ({ id, count, note: notes[i]! }));", "notes / lines"),
            ("function join(lines, saved) { lines.forEach((l, i) => { put(l.id, saved.notes[i]); }); }", "saved.notes / lines"),
            ("function join(lines, notes) { for (let i = 0; i < lines.length; i++) { const l = lines[i]; put(l.id, notes[i]); } }", "notes / lines"),
            ("function join(lines, notes) { for (let i = 0; i < lines.length; i++) lines[i] = { ...lines[i], note: notes[i] }; }", "notes / lines ?"),
            ("function join(lines, notes) { for (const [i, l] of lines.entries()) put(l.id, notes[i]); }", "notes / lines"),
            ("const join = (lines, notes) => lines.reduce((all, l, i) => ({ ...all, [l.id]: notes[i] }), {});", "notes / lines"),
            // Both taken out of one object, or loaded side by side: neither is made from the other.
            ("const join = (saved) => { const { lines, notes } = saved; return lines.map((l, i) => put(l.id, notes[i])); };", "notes / lines"),
            ("async function join(id) { const lines = await loadLines(id); const notes = await loadNotes(id); return lines.map((l, i) => put(l.id, notes[i])); }", "notes / lines"),
            ("const join = (saved) => { const lines = saved.lines ?? []; return lines.map((l, i) => put(l.id, saved.notes[i])); };", "saved.notes / lines"),
            ("const List = ({ lines }) => { const [open, setOpen] = useState([]); return lines.map((l, i) => <Row key={l.id} open={open[i]} />); };", "open / lines"),
        ] {
            assert_eq!(found(code), [want], "{code}");
        }
    }

    #[test]
    fn left_out() {
        for code in [
            // Made from it, or both from the same list.
            "const f = (lines) => { const sums = lines.map(sum); return lines.map((l, i) => ({ ...l, sum: sums[i] })); };",
            "async function f(saved) { const got = await Promise.all(saved.lines.map((l) => load(l.id))); return saved.lines.map((l, i) => ({ ...l, stock: got[i] })); }",
            "const f = (orders) => { const ids = orders.map((o) => o.id); const rows = orders.map(toRow); return rows.map((r, i) => ({ ...r, id: ids[i] })); };",
            "const f = (lines) => { const sums = []; for (const l of lines) sums.push(sum(l)); return lines.map((l, i) => ({ ...l, sum: sums[i] })); };",
            "const f = (byId) => { const rows = Object.values(byId); const ids = Object.keys(byId); return rows.map((r, i) => ({ ...r, id: ids[i] })); };",
            "const f = (order) => { const sums = sumsOf(order?.lines ?? []); (order?.lines ?? []).forEach((l, i) => put(l.id, sums[i])); };",
            "const f = (order) => { const { lines = [] } = order; const sums = sumsOf(order.lines); return lines.map((l, i) => put(l.id, sums[i])); };",
            "const f = (order) => { const row = toRow(order); return row.lines.map((l, i) => ({ ...l, id: order.lines[i].id })); };",
            // By id, by itself, and a value that is no thing of its own.
            "const f = (lines, notes) => lines.map((l, i) => ({ ...l, note: notes[l.id], at: i }));",
            "const f = (lines) => lines.map((l, i) => ({ ...l, last: lines[i] === l }));",
            "const f = (a, b) => a.map((x, i) => x * b[i]);",
            // A constant, a ref, the row of a table.
            "const COLORS = ['red']; const f = (lines) => lines.map((l, i) => ({ ...l, color: COLORS[i] }));",
            "import { colors } from './theme'; const f = (lines) => lines.map((l, i) => ({ ...l, color: colors[i] }));",
            "const f = (lines, refs) => lines.map((l, i) => ({ ...l, at: refs.current[i] }));",
            "const List = ({ lines }) => { const [refs] = useState(() => [{ current: null }]); return lines.map((l, i) => <Row key={l.id} at={refs[i]} />); };",
            "const List = ({ lines }) => { const refs = useRef([]).current; return lines.map((l, i) => <Row key={l.id} at={refs[i]} />); };",
            "const f = (rows, columns) => rows.map((row) => columns.map((c, i) => put(c.id, row[i])));",
            "const f = (all, lines) => all.reduce((sum, row) => { lines.forEach((l, i) => put(l.id, sum[i])); return sum; }, start());",
            "const f = (byId, other) => { for (const [k, v] of Object.entries(byId)) put(v.id, other[k]); };",
            // It looks at the order itself.
            "const f = (a, b) => a.every((x, i) => x.id === b[i].id && x.count === b[i].count);",
            "const f = (lines, out) => lines.forEach((l, i) => { out[i] = l.id; });",
        ] {
            assert_eq!(found(code), [""; 0], "{code}");
        }
    }
}
