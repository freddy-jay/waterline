//! Expressions: what they give, and what they change.

use std::rc::Rc;

use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

use super::calls::names_network;
use super::value::*;
use super::{Got, Guess, MANY, Mode, Play, Stop};
use crate::parse::{cooked, js_text};

/// Methods of lists, sets, maps and texts: a name that is none of them is a field.
const METHODS: [&str; 47] = [
    "push", "unshift", "pop", "shift", "splice", "slice", "concat", "filter", "map", "forEach", "find", "findIndex", "findLast", "some", "every", "includes", "indexOf", "sort", "toSorted", "reverse", "reduce", "flatMap", "flat", "at", "join", "entries", "keys", "values", "add", "delete", "has", "get", "set", "clear", "toString", "trim", "toLowerCase", "toUpperCase", "startsWith", "endsWith", "split",
    "replace", "test", "match", "hasOwnProperty", "size", "with",
];

pub(super) fn text_of<'a>(v: &Val<'a>) -> Option<Rc<str>> {
    match v {
        Val::Str(s) => Some(s.clone()),
        Val::Num(n) => Some(n.to_string().into()),
        _ => None,
    }
}

impl<'a> Play<'a, '_, '_> {
    /// A condition. Each part that is not known is chosen by itself, so that the ways through it make sense.
    pub(super) fn test(&mut self, e: &'a Expression<'a>, env: usize) -> Result<bool, Stop<'a>> {
        match e.get_inner_expression() {
            Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => Ok(!self.test(&u.argument, env)?),
            Expression::LogicalExpression(l) if l.operator == LogicalOperator::And => Ok(self.test(&l.left, env)? && self.test(&l.right, env)?),
            Expression::LogicalExpression(l) if l.operator == LogicalOperator::Or => Ok(self.test(&l.left, env)? || self.test(&l.right, env)?),
            e => {
                let v = self.eval(e, env)?;
                Ok(self.is_true(&v, e.span(), env))
            }
        }
    }

    pub(super) fn eval(&mut self, e: &'a Expression<'a>, env: usize) -> Got<'a> {
        self.tick()?;
        Ok(match e {
            Expression::BooleanLiteral(b) => Val::Bool(b.value),
            Expression::NullLiteral(_) => Val::Null,
            Expression::NumericLiteral(n) => Val::Num(n.value),
            Expression::StringLiteral(s) => text(&js_text(s.value)),
            // For `test` and `match`: what it looks for.
            Expression::RegExpLiteral(r) => {
                let mut o = Obj::new(Kind::Plain);
                o.class = vec!["RegExp".into()];
                o.put("source", text(&r.regex.pattern.text));
                o.put("flags", text(&r.regex.flags.to_string()));
                self.put(o)
            }
            Expression::TemplateLiteral(t) => {
                let mut parts = Vec::new();
                for e in &t.expressions {
                    parts.push(self.eval(e, env)?);
                }
                self.template(t, &parts)
            }
            Expression::Identifier(i) => self.name(i.name.as_str(), env),
            Expression::ThisExpression(_) => self.this(env),
            Expression::ArrayExpression(a) => {
                let mut out = Vec::new();
                for x in &a.elements {
                    match x {
                        ArrayExpressionElement::SpreadElement(s) => {
                            let v = self.eval(&s.argument, env)?;
                            out.extend(self.each(&v));
                        }
                        ArrayExpressionElement::Elision(_) => out.push(Val::Undef),
                        x => {
                            if let Some(e) = x.as_expression() {
                                out.push(self.eval(e, env)?);
                            }
                        }
                    }
                }
                if out.len() > MANY {
                    return Err(Stop::Abort);
                }
                self.list(out)
            }
            Expression::ObjectExpression(o) => self.object(o, env)?,
            Expression::ArrowFunctionExpression(f) => self.arrow(f, env),
            Expression::FunctionExpression(f) => self.function(f, env),
            Expression::ClassExpression(c) => Val::Native(Rc::new(Native::Class(c, env))),
            Expression::AssignmentExpression(a) => self.assignment(a, env)?,
            Expression::AwaitExpression(a) => {
                self.waits = Some(a.argument.get_inner_expression().span());
                let v = match a.argument.get_inner_expression() {
                    Expression::ImportExpression(i) => self.import(i, env)?,
                    Expression::CallExpression(c) => match imports_of(c) {
                        Some(list) => {
                            let mut out = Vec::new();
                            for e in list {
                                out.push(if let Expression::ImportExpression(i) = e { self.import(i, env)? } else { self.eval(e, env)? });
                            }
                            let list = self.list(out);
                            self.built_in(&Val::Native(Rc::new(Native::Global("Promise"))), "all", vec![list], c.span.start)?
                        }
                        None => self.eval(&a.argument, env)?,
                    },
                    _ => self.eval(&a.argument, env)?,
                };
                self.awaited(v)?
            }
            Expression::BinaryExpression(b) => {
                let (l, r) = (self.eval(&b.left, env)?, self.eval(&b.right, env)?);
                self.binary(b.operator, &l, &r, b.span)
            }
            Expression::LogicalExpression(l) => {
                let v = self.eval(&l.left, env)?;
                let takes_right = match l.operator {
                    LogicalOperator::Coalesce => match &v {
                        Val::Undef | Val::Null => true,
                        // Like a field that was never set, or one that was.
                        _ => false,
                    },
                    op => {
                        let and = op == LogicalOperator::And;
                        match self.truth(&v) {
                            Ok(t) => t == and,
                            // `error.name === 'AbortError' || error.message === 'offline'`
                            Err(s) if !and && s.failed && matches!(l.right.get_inner_expression(), Expression::BinaryExpression(b) if b.operator.is_equality()) => match self.choose(l.left.span(), env, s) {
                                true => return Ok(Val::Bool(true)),
                                false => true,
                            },
                            // `item.tries || 0`: what is there.
                            Err(_) if !and && !matches!(l.right.get_inner_expression(), Expression::CallExpression(_) | Expression::AwaitExpression(_) | Expression::LogicalExpression(_)) => false,
                            Err(s) => self.choose(l.left.span(), env, s) == and,
                        }
                    }
                };
                match v {
                    _ if takes_right => self.eval(&l.right, env)?,
                    // `error.code || 'unknown'`
                    Val::Unknown(s) if l.operator == LogicalOperator::Or && matches!(l.right.get_inner_expression(), Expression::StringLiteral(t) if !t.value.is_empty()) => sure(Val::Unknown(s)),
                    v => v,
                }
            }
            Expression::UnaryExpression(u) => self.unary(u, env)?,
            Expression::ConditionalExpression(c) => {
                if self.test(&c.test, env)? { self.eval(&c.consequent, env)? } else { self.eval(&c.alternate, env)? }
            }
            Expression::SequenceExpression(s) => {
                let mut v = Val::Undef;
                for e in &s.expressions {
                    v = self.eval(e, env)?;
                }
                v
            }
            Expression::UpdateExpression(u) => {
                let Some(e) = target_expression(&u.argument) else { return Ok(Val::unknown()) };
                let old = match e {
                    Target::Name(n) => self.name(n, env),
                    Target::Member(m) => self.member(m, env)?,
                };
                let by = if u.operator == UpdateOperator::Increment { 1.0 } else { -1.0 };
                let new = match &old {
                    Val::Num(n) => Val::Num(n + by),
                    v => self.made_from(std::slice::from_ref(v), u.span.start),
                };
                self.assign_simple(&u.argument, new.clone(), env)?;
                if u.prefix { new } else { old }
            }
            Expression::CallExpression(c) => self.call(c, env)?,
            Expression::NewExpression(n) => self.construct(n, env)?,
            Expression::ChainExpression(c) => {
                self.chain += 1;
                let out = match &c.expression {
                    ChainElement::CallExpression(c) => self.call(c, env),
                    ChainElement::TSNonNullExpression(t) => self.eval(&t.expression, env),
                    m => m.as_member_expression().map_or(Ok(Val::unknown()), |m| self.member(m, env)),
                };
                self.chain -= 1;
                out?
            }
            Expression::ParenthesizedExpression(p) => self.eval(&p.expression, env)?,
            Expression::TSAsExpression(t) => self.eval(&t.expression, env)?,
            Expression::TSSatisfiesExpression(t) => self.eval(&t.expression, env)?,
            Expression::TSNonNullExpression(t) => self.eval(&t.expression, env)?,
            Expression::TSTypeAssertion(t) => self.eval(&t.expression, env)?,
            Expression::TSInstantiationExpression(t) => self.eval(&t.expression, env)?,
            Expression::TaggedTemplateExpression(t) => {
                let mut parts = Vec::new();
                for e in &t.quasi.expressions {
                    parts.push(self.eval(e, env)?);
                }
                self.made_from(&parts, t.span.start)
            }
            e => match e.as_member_expression() {
                Some(m) => self.member(m, env)?,
                None => Val::unknown(),
            },
        })
    }

    /// `await import('./c')`. Only what is waited for is followed: `import('./log').then((m) => m.note(name))` writes a log
    /// beside the work, and playing that each time leaves too little for the rest.
    fn import(&mut self, i: &'a ImportExpression<'a>, env: usize) -> Got<'a> {
        let from = text_of(&self.eval(&i.source, env)?);
        let found = from.and_then(|f| self.code.imported(&self.modules[self.scopes[env].module], &f));
        Ok(self.found(found).unwrap_or(Val::unknown()))
    }

    fn this(&self, env: usize) -> Val<'a> {
        let mut at = Some(env);
        while let Some(s) = at {
            if let Some(v) = self.scopes[s].vars.get("this") {
                return v.clone();
            }
            at = self.scopes[s].up;
        }
        Val::unknown()
    }

    fn template(&mut self, t: &'a TemplateLiteral<'a>, parts: &[Val<'a>]) -> Val<'a> {
        let known: Option<Vec<Rc<str>>> = parts.iter().map(text_of).collect();
        let Some(known) = known else {
            let v = self.made_from(parts, t.span.start);
            return if t.quasis.iter().any(|q| !cooked(q).is_empty()) { sure(v) } else { v };
        };
        let mut out = String::new();
        for (i, q) in t.quasis.iter().enumerate() {
            out += &cooked(q);
            out += known.get(i).map_or("", |k| k);
        }
        text(&out)
    }

    pub(super) fn awaited(&mut self, v: Val<'a>) -> Got<'a> {
        match self.why(&v) {
            Some(why) => Err(Stop::Throw(why)),
            None => Ok(v),
        }
    }

    /// The reason a promise failed with.
    pub(super) fn why(&self, v: &Val<'a>) -> Option<Val<'a>> {
        let Val::Obj(at) = v else { return None };
        let o = &self.heap[*at];
        (o.kind == Kind::Rejected).then(|| o.list[0].clone())
    }

    pub(super) fn key(&mut self, k: &'a PropertyKey<'a>, env: usize) -> Got<'a> {
        if let Some(n) = k.static_name() {
            return Ok(n.as_str().map_or(Val::unknown(), text));
        }
        match k {
            PropertyKey::PrivateIdentifier(p) => Ok(text(&format!("#{}", p.name))),
            k => k.as_expression().map_or(Ok(Val::unknown()), |e| self.eval(e, env)),
        }
    }

    fn object(&mut self, o: &'a ObjectExpression<'a>, env: usize) -> Got<'a> {
        let out = self.put(Obj::new(Kind::Plain));
        let Val::Obj(at) = out else { return Ok(out) };
        for p in &o.properties {
            match p {
                ObjectPropertyKind::ObjectProperty(p) => {
                    let k = self.key(&p.key, env)?;
                    let v = self.eval(&p.value, env)?;
                    self.set(&out, &k, v);
                }
                ObjectPropertyKind::MethodProperty(p) => {
                    let k = self.key(&p.key, env)?;
                    let v = if p.kind == ObjectMethodKind::Method { self.function(&p.value, env) } else { Val::unknown() };
                    self.set(&out, &k, v);
                }
                ObjectPropertyKind::SpreadProperty(s) => {
                    let v = self.eval(&s.argument, env)?;
                    self.spread(at, &v);
                }
            }
        }
        Ok(out)
    }

    /// `{ ...v }` into the object at `at`.
    pub(super) fn spread(&mut self, at: usize, v: &Val<'a>) {
        match v {
            Val::Obj(from) => {
                let from = self.heap[*from].clone();
                let to = &mut self.heap[at];
                if from.kind == Kind::Kept {
                    to.kind = Kind::Kept;
                    to.list.extend(from.list);
                }
                to.item = to.item.or(from.item);
                to.open = to.open.or(from.open);
                for (k, v) in from.props {
                    to.put(&k, v);
                }
            }
            // `{ ...item, at: Date.now() }`: still that item.
            Val::Term(t) if t.made == GIVEN => self.heap[at].item = self.heap[at].item.or(Some(t.item)),
            Val::Term(_) | Val::Unknown(_) => {
                let s = self.stain(v);
                let to = &mut self.heap[at];
                to.open = Some(to.open.map_or(s, |o| o.join(s)));
            }
            _ => {}
        }
    }

    /// `{ ...v }`, or a list of the same.
    pub(super) fn copy(&mut self, v: &Val<'a>) -> Val<'a> {
        match v {
            Val::Obj(at) => {
                let o = self.heap[*at].clone();
                self.put(o)
            }
            v => v.clone(),
        }
    }

    pub(super) fn member(&mut self, m: &'a MemberExpression<'a>, env: usize) -> Got<'a> {
        let v = self.eval(m.object(), env)?;
        let k = self.member_key(m, env)?;
        self.at(&v, &k, m.span().start)
    }

    pub(super) fn member_key(&mut self, m: &'a MemberExpression<'a>, env: usize) -> Got<'a> {
        match m {
            MemberExpression::ComputedMemberExpression(c) => self.eval(&c.expression, env),
            MemberExpression::StaticMemberExpression(s) => Ok(text(&s.property.name)),
            MemberExpression::PrivateFieldExpression(p) => Ok(text(&format!("#{}", p.field.name))),
        }
    }

    fn special(&self, s: Stain, name: &str) -> Val<'a> {
        let says_no = matches!(name, "error" | "errors" | "message" | "err");
        let says_yes = matches!(name, "ok" | "success" | "succeeded");
        if s.failed {
            return match name {
                "status" | "statusCode" => self.status(),
                // An error says something: `fail(id, error.message)`, and there `if (why)`.
                _ => Val::Unknown(Stain { truth: if name == "message" { Some(true) } else { says_yes.then_some(false) }, good: false, ..s }),
            };
        }
        if s.good {
            return match name {
                "status" | "statusCode" => Val::Status(200, 299),
                _ if says_no => Val::Undef,
                _ => Val::Unknown(Stain { truth: Some(true), ..s }),
            };
        }
        Val::Unknown(Stain { truth: None, ..s })
    }

    /// The status of the answer that says the send failed.
    pub(super) fn status(&self) -> Val<'a> {
        match self.mode {
            Mode::Server => Val::Status(500, 599),
            Mode::Refused => Val::Status(400, 499),
            _ => Val::Undef,
        }
    }

    fn method(&self, v: &Val<'a>, name: &str) -> Val<'a> {
        Val::Native(Rc::new(Native::Method(v.clone(), name.into())))
    }

    /// With `Guess::Key`: a key that nothing is known of is the one that waits, `notes[currentUser()]`.
    fn guessed(&self, v: &Val<'a>, k: &Val<'a>) -> Option<Val<'a>> {
        let is_kept = matches!(v, Val::Obj(at) if self.heap[*at].kind == Kind::Kept);
        let unknown = matches!(k, Val::Unknown(s) if s.items == 0 && !s.failed);
        (self.code.guess == Guess::Key && is_kept && unknown).then(|| Val::Term(Rc::new(Term { item: FAILS, made: GIVEN.into(), id: true })))
    }

    /// `v[k]`
    pub(super) fn at(&mut self, v: &Val<'a>, k: &Val<'a>, pos: u32) -> Got<'a> {
        let guessed = self.guessed(v, k);
        let k = guessed.as_ref().unwrap_or(k);
        let name = text_of(k);
        Ok(match (v, &name) {
            (Val::Undef | Val::Null, _) => {
                if self.chain == 0 {
                    let mut o = Obj::new(Kind::Plain);
                    o.class = vec!["TypeError".into(), "Error".into()];
                    return Err(Stop::Throw(self.put(o)));
                }
                Val::Undef
            }
            (Val::Str(s), Some(n)) if &**n == "length" => Val::Num(s.chars().count() as f64),
            (Val::Native(n), Some(name)) => match &**n {
                Native::Global(g) if matches!(*g, "window" | "globalThis" | "self" | "global") => match &**name {
                    "localStorage" => Val::Native(Rc::new(Native::Global("localStorage"))),
                    "navigator" => Val::Native(Rc::new(Native::Global("navigator"))),
                    _ => Val::unknown(),
                },
                Native::Global("navigator") if &**name == "onLine" => match self.mode {
                    Mode::NoAnswer if self.failed.is_some() => Val::unknown(),
                    _ => Val::Bool(true),
                },
                Native::File(f) => {
                    let found = self.code.exported(f, name, 8);
                    self.found(found).unwrap_or(Val::unknown())
                }
                Native::Class(c, env) => {
                    let (c, env) = (*c, *env);
                    self.fixed(c, env, name)
                }
                _ => self.method(v, name),
            },
            (Val::Obj(at), _) => {
                let o = &self.heap[*at];
                if let Some(n) = &name {
                    if let Some(v) = o.get(n) {
                        return Ok(v.clone());
                    }
                    if matches!(&**n, "length" | "size") && o.holds_many() {
                        return Ok(Val::Num(o.list.len() as f64));
                    }
                    if METHODS.contains(&&**n) && (o.holds_many() || o.class.iter().any(|c| c == "RegExp") || &**n == "hasOwnProperty") {
                        return Ok(self.method(v, n));
                    }
                }
                match (o.kind, &name, k) {
                    (Kind::List | Kind::Kept, _, Val::Num(i)) => o.list.get(*i as usize).cloned().unwrap_or(Val::Undef),
                    // By its id, or by whatever tells the items apart.
                    (Kind::Kept, _, Val::Term(t)) => o.list.iter().find(|v| self.is_of(v, t.item)).cloned().unwrap_or(Val::Undef),
                    (Kind::Kept, Some(_), _) => Val::Unknown(self.stain(v)),
                    (_, Some(n), _) if o.item.is_some() => Val::Term(Rc::new(Term { item: o.item.unwrap_or_default(), made: n.to_string(), id: is_id(n) })),
                    (_, Some(n), _) => match o.open {
                        Some(s) => self.special(s, n),
                        // Another store: what it holds by now is not known.
                        None if &**n == "getState" => Val::unknown(),
                        None => Val::Undef,
                    },
                    _ => Val::Unknown(self.stain(v).join(self.stain(k))),
                }
            }
            // A field of the item that the call was given: the same as that of the one in the list.
            (Val::Term(t), Some(n)) if t.made == GIVEN => Val::Term(Rc::new(Term { item: t.item, made: n.to_string(), id: is_id(n) })),
            (Val::Term(t), Some(n)) => Val::Term(Rc::new(Term { item: t.item, made: format!("{}.{n}", t.made), id: is_id(n) })),
            (Val::Unknown(s), Some(n)) => self.special(*s, n),
            (Val::Str(_) | Val::Num(_), Some(n)) => self.method(v, n),
            (Val::Func(_), Some(n)) => self.method(v, n),
            _ => self.looked_up(v, k, pos).unwrap_or_else(|| self.made_from(&[v.clone(), k.clone()], pos)),
        })
    }

    /// `ids[item.shop]`, `ids.get(item.shop)`: what is found for one item is about that one, also when all were asked for.
    pub(super) fn looked_up(&self, v: &Val<'a>, k: &Val<'a>, pos: u32) -> Option<Val<'a>> {
        let (Val::Unknown(s), Val::Term(t)) = (v, k) else { return None };
        (!s.failed).then(|| Val::Term(Rc::new(Term { item: t.item, made: format!("{pos}[{}]", t.made), id: false })))
    }

    pub(super) fn is_of(&self, v: &Val<'a>, item: u8) -> bool {
        match v {
            Val::Term(t) => t.item == item,
            Val::Obj(at) => self.stain(&Val::Obj(*at)).items == bit(item),
            _ => false,
        }
    }

    /// `v[k] = x`
    pub(super) fn set(&mut self, v: &Val<'a>, k: &Val<'a>, x: Val<'a>) {
        let guessed = self.guessed(v, k);
        let k = guessed.as_ref().unwrap_or(k);
        let Val::Obj(at) = v else { return };
        match (k, text_of(k)) {
            (Val::Num(i), _) if self.heap[*at].holds_many() => {
                if let Some(old) = self.heap[*at].list.get_mut(*i as usize) {
                    *old = x;
                } else {
                    self.heap[*at].list.push(x);
                }
            }
            (Val::Str(s), _) if &**s == "length" && self.heap[*at].holds_many() => {
                if let Val::Num(n) = x {
                    self.heap[*at].list.truncate(n as usize);
                }
            }
            (_, Some(n)) => self.heap[*at].put(&n, x),
            (Val::Term(t), _) => {
                // `next[item.id] = { ...item, tries: 1 }`
                let old = self.heap[*at].list.iter().position(|v| self.is_of(v, t.item));
                let of = self.is_of(&x, t.item);
                let x = if of { x } else { self.pair(k.clone(), x) };
                let o = &mut self.heap[*at];
                if o.kind == Kind::Plain {
                    o.kind = Kind::Kept;
                }
                match old {
                    Some(i) => o.list[i] = x,
                    None => o.list.push(x),
                }
            }
            // `{ ...s.notes, [name]: note }`, with a name that is not there yet.
            _ if self.new && self.heap[*at].kind == Kind::Kept => self.heap[*at].list.push(x),
            _ => {
                let s = self.stain(&x).join(self.stain(k));
                self.heap[*at].open = Some(self.heap[*at].open.map_or(s, |o| o.join(s)));
            }
        }
    }

    pub(super) fn pair(&mut self, k: Val<'a>, v: Val<'a>) -> Val<'a> {
        self.list(vec![k, v])
    }

    /// `delete v[k]`
    pub(super) fn remove(&mut self, v: &Val<'a>, k: &Val<'a>) {
        let guessed = self.guessed(v, k);
        let k = guessed.as_ref().unwrap_or(k);
        let Val::Obj(at) = v else { return };
        match (k, text_of(k)) {
            (Val::Term(t), _) => {
                let gone = self.heap[*at].list.iter().position(|v| self.is_of(v, t.item));
                if let Some(i) = gone {
                    self.heap[*at].list.remove(i);
                }
            }
            (_, Some(n)) => {
                let o = &mut self.heap[*at];
                if o.item.is_some() || o.open.is_some() { o.put(&n, Val::Undef) } else { o.props.retain(|p| *p.0 != *n) }
            }
            _ => self.unsure |= self.stain(v).items != 0,
        }
    }

    fn assignment(&mut self, a: &'a AssignmentExpression<'a>, env: usize) -> Got<'a> {
        let old = |me: &mut Self| match a.left.as_simple_assignment_target().and_then(target_expression) {
            Some(Target::Name(n)) => Ok(me.name(n, env)),
            Some(Target::Member(m)) => me.member(m, env),
            None => Ok(Val::unknown()),
        };
        let v = match a.operator {
            AssignmentOperator::Assign => self.eval(&a.right, env)?,
            AssignmentOperator::LogicalOr | AssignmentOperator::LogicalAnd | AssignmentOperator::LogicalNullish => {
                let old = old(self)?;
                let and = a.operator == AssignmentOperator::LogicalAnd;
                let takes = if a.operator == AssignmentOperator::LogicalNullish { old.is_nothing() } else { self.truth(&old).is_ok_and(|t| t == and) };
                if !takes {
                    return Ok(old);
                }
                self.eval(&a.right, env)?
            }
            AssignmentOperator::Addition | AssignmentOperator::Subtraction => {
                let (l, r) = (old(self)?, self.eval(&a.right, env)?);
                let op = if a.operator == AssignmentOperator::Addition { BinaryOperator::Addition } else { BinaryOperator::Subtraction };
                self.binary(op, &l, &r, a.span)
            }
            _ => {
                let (l, r) = (old(self)?, self.eval(&a.right, env)?);
                self.made_from(&[l, r], a.span.start)
            }
        };
        self.assign(&a.left, v.clone(), env)?;
        Ok(v)
    }

    pub(super) fn assign(&mut self, t: &'a AssignmentTarget<'a>, v: Val<'a>, env: usize) -> Result<(), Stop<'a>> {
        if let Some(s) = t.as_simple_assignment_target() {
            return self.assign_simple(s, v, env);
        }
        match t {
            AssignmentTarget::ArrayAssignmentTarget(a) => {
                let list = self.each(&v);
                for (i, e) in a.elements.iter().enumerate() {
                    if let Some(t) = e.as_assignment_target() {
                        self.assign(t, list.get(i).cloned().unwrap_or(Val::Undef), env)?;
                    }
                }
            }
            AssignmentTarget::ObjectAssignmentTarget(o) => {
                for p in &o.properties {
                    match p {
                        AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(p) => {
                            let of = self.at(&v, &text(&p.binding.name), p.span.start)?;
                            self.assign_name(p.binding.name.as_str(), of, env);
                        }
                        AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                            let k = self.key(&p.name, env)?;
                            let of = self.at(&v, &k, p.span.start)?;
                            if let Some(t) = p.binding.as_assignment_target() {
                                self.assign(t, of, env)?;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn assign_simple(&mut self, t: &'a SimpleAssignmentTarget<'a>, v: Val<'a>, env: usize) -> Result<(), Stop<'a>> {
        match target_expression(t) {
            Some(Target::Name(n)) => self.assign_name(n, v, env),
            Some(Target::Member(m)) => {
                let of = self.eval(m.object(), env)?;
                let k = self.member_key(m, env)?;
                self.set(&of, &k, v);
            }
            None => {}
        }
        Ok(())
    }

    fn unary(&mut self, u: &'a UnaryExpression<'a>, env: usize) -> Got<'a> {
        if u.operator == UnaryOperator::Delete {
            if let Some(m) = u.argument.get_inner_expression().as_member_expression() {
                let of = self.eval(m.object(), env)?;
                let k = self.member_key(m, env)?;
                self.remove(&of, &k);
            }
            return Ok(Val::Bool(true));
        }
        let v = self.eval(&u.argument, env)?;
        Ok(match u.operator {
            UnaryOperator::Void => Val::Undef,
            UnaryOperator::LogicalNot => match self.truth(&v) {
                Ok(t) => Val::Bool(!t),
                Err(s) => Val::Unknown(s),
            },
            UnaryOperator::UnaryNegation => match v {
                Val::Num(n) => Val::Num(-n),
                v => self.made_from(&[v], u.span.start),
            },
            UnaryOperator::UnaryPlus if matches!(v, Val::Num(_)) => v,
            UnaryOperator::Typeof => match &v {
                Val::Undef => text("undefined"),
                Val::Null | Val::Obj(_) => text("object"),
                Val::Str(_) => text("string"),
                Val::Num(_) | Val::Status(..) => text("number"),
                Val::Bool(_) => text("boolean"),
                Val::Func(_) => text("function"),
                // `typeof window === 'undefined'`: it runs in the app.
                Val::Native(_) => text("object"),
                // `typeof error.message === 'string'`: of what an answer holds, only this is known to be there.
                Val::Unknown(s) if s.failed && s.truth == Some(true) => text("string"),
                v => self.made_from(std::slice::from_ref(v), u.span.start),
            },
            _ => self.made_from(&[v], u.span.start),
        })
    }

    /// `a === b`, when that is known.
    pub(super) fn same(&self, a: &Val<'a>, b: &Val<'a>) -> Option<bool> {
        let item = |v: &Val<'a>| match v {
            Val::Obj(at) => self.heap[*at].item,
            _ => None,
        };
        match (a, b) {
            (Val::Undef | Val::Null, Val::Undef | Val::Null) => Some(true),
            (Val::Bool(a), Val::Bool(b)) => Some(a == b),
            (Val::Num(a), Val::Num(b)) => Some(a == b),
            (Val::Str(a), Val::Str(b)) => Some(a == b),
            (Val::Status(a, b), Val::Num(n)) | (Val::Num(n), Val::Status(a, b)) => {
                let inside = f64::from(*a) <= *n && *n <= f64::from(*b);
                // All went well: with whatever the code hopes for.
                if inside { (*a == 200).then_some(true) } else { Some(false) }
            }
            (Val::Term(a), Val::Term(b)) if a.item == b.item => (a.made == b.made || a.id && b.id).then_some(true),
            (Val::Term(a), Val::Term(b)) => (a.id && b.id || a.made == b.made && (a.id || b.id)).then_some(false),
            (Val::Term(t), v) | (v, Val::Term(t)) if item(v).is_some() => t.id.then(|| item(v) == Some(t.item)),
            (Val::Obj(x), Val::Obj(y)) => Some(x == y || item(a).is_some() && item(a) == item(b)),
            // The row is there already: that is no failure.
            (Val::Unknown(s), Val::Str(t)) | (Val::Str(t), Val::Unknown(s)) if s.failed && &**t == "23505" => Some(false),
            // `error.message === 'Network request failed'`, `error.name === 'AbortError'`: only without an answer.
            (Val::Unknown(s), Val::Str(t)) | (Val::Str(t), Val::Unknown(s)) if s.failed && self.failed.is_some() && (names_network(t) || matches!(&**t, "AbortError" | "TypeError")) => match self.mode {
                Mode::NoAnswer => names_network(t).then_some(true),
                _ => Some(false),
            },
            (Val::Unknown(s), v) | (v, Val::Unknown(s)) if v.is_nothing() => (s.truth == Some(true)).then_some(false),
            (Val::Unknown(s), Val::Bool(b)) | (Val::Bool(b), Val::Unknown(s)) => s.truth.map(|t| t == *b),
            (Val::Term(t), v) | (v, Val::Term(t)) if v.is_nothing() => self.is_there(t).then_some(false),
            (Val::Unknown(_) | Val::Term(_), _) | (_, Val::Unknown(_) | Val::Term(_)) => None,
            _ => Some(false),
        }
    }

    pub(super) fn binary(&mut self, op: BinaryOperator, a: &Val<'a>, b: &Val<'a>, span: Span) -> Val<'a> {
        use BinaryOperator::*;
        let same = |b: Option<bool>, not: bool| b.map(|b| b != not);
        let known = match op {
            Equality | StrictEquality => same(self.same(a, b), false),
            Inequality | StrictInequality => same(self.same(a, b), true),
            LessThan | LessEqualThan | GreaterThan | GreaterEqualThan => match (range(a), range(b)) {
                (Some((al, ah)), Some((bl, bh))) => match op {
                    LessThan if ah < bl => Some(true),
                    LessThan if al >= bh => Some(false),
                    LessEqualThan if ah <= bl => Some(true),
                    LessEqualThan if al > bh => Some(false),
                    GreaterThan if al > bh => Some(true),
                    GreaterThan if ah <= bl => Some(false),
                    GreaterEqualThan if al >= bh => Some(true),
                    GreaterEqualThan if ah < bl => Some(false),
                    _ => None,
                },
                // `undefined > 1`
                _ if a.is_nothing() || b.is_nothing() => Some(false),
                _ => None,
            },
            Instanceof => self.instance(a, b),
            In => self.holds(b, a),
            _ => {
                return match (op, a, b) {
                    (Addition, Val::Num(a), Val::Num(b)) => Val::Num(a + b),
                    (Subtraction, Val::Num(a), Val::Num(b)) => Val::Num(a - b),
                    (Multiplication, Val::Num(a), Val::Num(b)) => Val::Num(a * b),
                    (Division, Val::Num(a), Val::Num(b)) => Val::Num(a / b),
                    (Remainder, Val::Num(a), Val::Num(b)) => Val::Num(a % b),
                    (Exponential, Val::Num(a), Val::Num(b)) => Val::Num(a.powf(*b)),
                    (Addition, a, b) if text_of(a).is_some() && text_of(b).is_some() => text(&format!("{}{}", text_of(a).unwrap_or_default(), text_of(b).unwrap_or_default())),
                    (_, a, b) => self.made_from(&[a.clone(), b.clone()], span.start),
                };
            }
        };
        match known {
            Some(b) => Val::Bool(b),
            None => {
                let failure = matches!(a, Val::Status(..)) || matches!(b, Val::Status(..));
                let mut s = self.stain(a).join(self.stain(b));
                s.failed |= failure && self.failed.is_some();
                match (a, b) {
                    (Val::Term(_), Val::Term(_)) => Val::Unknown(s),
                    _ if s.failed || s.items == 0 => Val::Unknown(s),
                    _ => match self.made_from(&[a.clone(), b.clone()], span.start) {
                        // The answer to a question tells no items apart.
                        Val::Term(t) => Val::Term(Rc::new(Term { item: t.item, made: t.made.clone(), id: false })),
                        v => v,
                    },
                }
            }
        }
    }

    /// `'message' in error`
    fn holds(&self, of: &Val<'a>, name: &Val<'a>) -> Option<bool> {
        let (Val::Obj(at), Some(name)) = (of, text_of(name)) else { return None };
        let o = &self.heap[*at];
        let there = o.get(&name).is_some_and(|v| !v.is_nothing()) || matches!(&*name, "message" | "name") && o.class.iter().any(|c| c == "Error");
        there.then_some(true)
    }

    fn instance(&self, a: &Val<'a>, b: &Val<'a>) -> Option<bool> {
        let name = match b {
            Val::Native(n) => match &**n {
                Native::Global(g) => (*g).to_string(),
                Native::Package(p) => p.clone(),
                Native::Class(c, _) => c.id.as_ref()?.name.to_string(),
                _ => return None,
            },
            _ => return None,
        };
        match a {
            Val::Obj(at) => {
                let o = &self.heap[*at];
                Some(o.class.contains(&name)).filter(|&y| y || o.open.is_none() || !o.class.is_empty())
            }
            Val::Unknown(_) | Val::Term(_) => None,
            _ => Some(false),
        }
    }

    /// What a loop over it goes through.
    pub(super) fn each(&mut self, v: &Val<'a>) -> Vec<Val<'a>> {
        match v {
            Val::Obj(at) if self.heap[*at].holds_many() => self.heap[*at].list.clone(),
            Val::Unknown(_) | Val::Term(_) => vec![Val::Unknown(Stain { truth: None, good: false, ..self.stain(v) })],
            _ => Vec::new(),
        }
    }

    /// `Object.keys(v)`
    pub(super) fn keys(&mut self, v: &Val<'a>) -> Vec<Val<'a>> {
        let Val::Obj(at) = v else { return self.each(v) };
        let o = self.heap[*at].clone();
        match o.kind {
            Kind::Kept => o.list.iter().map(|v| self.key_of(v)).chain(o.props.iter().map(|p| text(&p.0))).collect(),
            Kind::List => (0..o.list.len()).map(|i| Val::Num(i as f64)).collect(),
            Kind::Map => o.list.iter().filter_map(|p| self.each(p).into_iter().next()).collect(),
            Kind::Set => o.list,
            _ => o.props.iter().map(|p| text(&p.0)).collect(),
        }
    }

    /// The key an item is kept under.
    pub(super) fn key_of(&mut self, v: &Val<'a>) -> Val<'a> {
        let s = self.stain(v);
        match ITEMS.iter().find(|&&i| s.items == bit(i)) {
            Some(&item) => Val::Term(Rc::new(Term { item, made: "id".into(), id: true })),
            None => Val::Unknown(s),
        }
    }
}

/// The list of `Promise.all([import('./a'), load()])`, when there is an import in it.
fn imports_of<'a>(c: &'a CallExpression<'a>) -> Option<Vec<&'a Expression<'a>>> {
    let m = c.callee.get_inner_expression().as_member_expression()?;
    let is_all = m.static_property_name().is_some_and(|n| n.as_str() == Some("all")) && matches!(m.object().get_inner_expression(), Expression::Identifier(i) if i.name == "Promise");
    let Expression::ArrayExpression(a) = c.arguments.first().filter(|_| is_all)?.as_expression()?.get_inner_expression() else { return None };
    let list: Vec<&Expression> = a.elements.iter().map(|e| Some(e.as_expression()?.get_inner_expression())).collect::<Option<_>>()?;
    list.iter().any(|e| matches!(e, Expression::ImportExpression(_))).then_some(list)
}

fn range(v: &Val) -> Option<(f64, f64)> {
    match v {
        Val::Num(n) => Some((*n, *n)),
        Val::Status(a, b) => Some((f64::from(*a), f64::from(*b))),
        _ => None,
    }
}

pub(super) enum Target<'a> {
    Name(&'a str),
    Member(&'a MemberExpression<'a>),
}

fn target_expression<'a>(t: &'a SimpleAssignmentTarget<'a>) -> Option<Target<'a>> {
    let of = |e: &'a Expression<'a>| match e.get_inner_expression() {
        Expression::Identifier(i) => Some(Target::Name(i.name.as_str())),
        e => e.as_member_expression().map(Target::Member),
    };
    match t {
        SimpleAssignmentTarget::AssignmentTargetIdentifier(i) => Some(Target::Name(i.name.as_str())),
        SimpleAssignmentTarget::TSAsExpression(e) => of(&e.expression),
        SimpleAssignmentTarget::TSNonNullExpression(e) => of(&e.expression),
        SimpleAssignmentTarget::TSSatisfiesExpression(e) => of(&e.expression),
        SimpleAssignmentTarget::TSTypeAssertion(e) => of(&e.expression),
        t => t.as_member_expression().map(Target::Member),
    }
}
