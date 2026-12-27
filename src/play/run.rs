//! Statements, functions and patterns.

use std::rc::Rc;

use oxc_ast::ast::*;
use oxc_span::GetSpan;

use super::value::*;
use super::{DEPTH, Got, Play, ROUNDS, STEPS, Stop};

/// How a statement ends.
pub(super) enum Flow<'a> {
    On,
    Break(Option<&'a str>),
    Continue(Option<&'a str>),
    Return(Val<'a>),
}

type Ran<'a> = Result<Flow<'a>, Stop<'a>>;

/// What a loop does after its body.
enum Next<'a> {
    Again,
    Leave,
    Out(Flow<'a>),
}

fn next<'a>(f: Flow<'a>, label: Option<&'a str>) -> Next<'a> {
    match f {
        Flow::On | Flow::Continue(None) => Next::Again,
        Flow::Break(None) => Next::Leave,
        Flow::Continue(l) if l == label => Next::Again,
        Flow::Break(l) if l == label => Next::Leave,
        f => Next::Out(f),
    }
}

impl<'a> Play<'a, '_, '_> {
    pub(super) fn tick(&mut self) -> Result<(), Stop<'a>> {
        self.steps += 1;
        if self.steps > STEPS { Err(Stop::Abort) } else { Ok(()) }
    }

    pub(super) fn function(&mut self, f: &'a Function<'a>, env: usize) -> Val<'a> {
        let body = f.body.as_ref().filter(|_| !f.generator).map_or(Body::None, |b| Body::Block(&b.statements));
        Val::Func(Rc::new(Func { params: &f.params, body, is_async: f.r#async, env, is_arrow: false, this: None }))
    }

    pub(super) fn arrow(&mut self, f: &'a ArrowFunctionExpression<'a>, env: usize) -> Val<'a> {
        let body = match &f.body {
            ArrowFunctionBody::FunctionBody(b) => Body::Block(&b.statements),
            b => b.as_expression().map_or(Body::None, Body::Expr),
        };
        Val::Func(Rc::new(Func { params: &f.params, body, is_async: f.r#async, env, is_arrow: true, this: None }))
    }

    pub(super) fn rejected(&mut self, why: Val<'a>) -> Val<'a> {
        self.put(Obj::list(Kind::Rejected, vec![why]))
    }

    /// Calls a function of the code.
    pub(super) fn run(&mut self, f: &Func<'a>, given: Vec<Val<'a>>, this: Option<Val<'a>>) -> Got<'a> {
        let at = match f.body {
            Body::Block(b) => b.as_ptr() as usize,
            Body::Expr(e) => e as *const _ as usize,
            Body::None => return Ok(self.made_from(&given, f.params.span.start)),
        };
        // One that starts itself again, or that starts what called it, goes on another time.
        if self.running.len() >= DEPTH || self.running.iter().filter(|&&r| r == at).count() > 1 {
            return Ok(Val::unknown());
        }
        self.running.push(at);
        let line = self.at;
        let out = self.body(f, given, this);
        self.at = line;
        self.running.pop();
        match out {
            Err(Stop::Throw(v)) if f.is_async => Ok(self.rejected(v)),
            o => o,
        }
    }

    fn body(&mut self, f: &Func<'a>, given: Vec<Val<'a>>, this: Option<Val<'a>>) -> Got<'a> {
        let env = self.inner(f.env);
        if let Some(t) = f.this.clone().or(this).filter(|_| !f.is_arrow) {
            self.scopes[env].vars.insert("this", t);
        }
        let mut given = given.into_iter();
        for p in &f.params.items {
            let mut v = given.next().unwrap_or(Val::Undef);
            if let (Val::Undef, Some(e)) = (&v, &p.initializer) {
                v = self.eval(e, env)?;
            }
            if p.accessibility.is_some()
                && let (Some(id), Some(Val::Obj(this))) = (p.pattern.get_binding_identifier(), self.scopes[env].vars.get("this").cloned())
            {
                self.heap[this].put(&id.name, v.clone());
            }
            self.bind(&p.pattern, v, env)?;
        }
        if let Some(r) = &f.params.rest {
            let rest = self.list(given.collect());
            self.bind(&r.rest.argument, rest, env)?;
        }
        match f.body {
            Body::Block(b) => Ok(match self.block(b, env)? {
                Flow::Return(v) => v,
                _ => Val::Undef,
            }),
            Body::Expr(e) => self.eval(e, env),
            Body::None => Ok(Val::unknown()),
        }
    }

    fn block(&mut self, list: &'a [Statement<'a>], env: usize) -> Ran<'a> {
        for s in list {
            if let Statement::FunctionDeclaration(f) = s
                && let Some(id) = &f.id
            {
                let v = self.function(f, env);
                self.scopes[env].vars.insert(id.name.as_str(), v);
            }
        }
        for s in list {
            match self.statement(s, env, None)? {
                Flow::On => {}
                f => return Ok(f),
            }
        }
        Ok(Flow::On)
    }

    fn declare(&mut self, d: &'a VariableDeclaration<'a>, env: usize) -> Result<(), Stop<'a>> {
        for d in &d.declarations {
            let v = d.init.as_ref().map_or(Ok(Val::Undef), |e| self.eval(e, env))?;
            self.bind(&d.id, v, env)?;
        }
        Ok(())
    }

    fn statement(&mut self, s: &'a Statement<'a>, env: usize, label: Option<&'a str>) -> Ran<'a> {
        self.tick()?;
        let module = self.scopes[env].module;
        let start = s.span().start;
        if module == self.own.0 && self.own.1.start <= start && start < self.own.1.end {
            self.at = self.modules[module].line(start);
        }
        match s {
            Statement::BlockStatement(b) => {
                let env = self.inner(env);
                return self.block(&b.body, env);
            }
            Statement::VariableDeclaration(d) => self.declare(d, env)?,
            Statement::ExpressionStatement(e) => {
                self.eval(&e.expression, env)?;
            }
            Statement::ReturnStatement(r) => {
                let v = r.argument.as_ref().map_or(Ok(Val::Undef), |e| self.eval(e, env))?;
                return Ok(Flow::Return(v));
            }
            Statement::ThrowStatement(t) => {
                let v = self.eval(&t.argument, env)?;
                return Err(Stop::Throw(v));
            }
            Statement::BreakStatement(b) => return Ok(Flow::Break(b.label.as_ref().map(|l| l.name.as_str()))),
            Statement::ContinueStatement(c) => return Ok(Flow::Continue(c.label.as_ref().map(|l| l.name.as_str()))),
            Statement::IfStatement(i) => {
                if self.test(&i.test, env)? {
                    return self.statement(&i.consequent, env, None);
                } else if let Some(e) = &i.alternate {
                    return self.statement(e, env, None);
                }
            }
            Statement::LabeledStatement(l) => {
                return Ok(match self.statement(&l.body, env, Some(l.label.name.as_str()))? {
                    Flow::Break(Some(b)) if b == l.label.name.as_str() => Flow::On,
                    f => f,
                });
            }
            Statement::TryStatement(t) => return self.attempt(t, env),
            Statement::SwitchStatement(s) => return self.switch(s, env),
            Statement::ForOfStatement(f) => {
                let of = self.eval(&f.right, env)?;
                let of = self.each(&of);
                for v in of {
                    let env = self.inner(env);
                    let v = if f.r#await { self.awaited(v)? } else { v };
                    self.bind_left(&f.left, v, env)?;
                    match next(self.statement(&f.body, env, None)?, label) {
                        Next::Again => {}
                        Next::Leave => break,
                        Next::Out(f) => return Ok(f),
                    }
                }
            }
            Statement::ForInStatement(f) => {
                let of = self.eval(&f.right, env)?;
                for v in self.keys(&of) {
                    let env = self.inner(env);
                    self.bind_left(&f.left, v, env)?;
                    match next(self.statement(&f.body, env, None)?, label) {
                        Next::Again => {}
                        Next::Leave => break,
                        Next::Out(f) => return Ok(f),
                    }
                }
            }
            Statement::ForStatement(f) => {
                let env = self.inner(env);
                match &f.init {
                    Some(ForStatementInit::VariableDeclaration(d)) => self.declare(d, env)?,
                    Some(i) => {
                        if let Some(e) = i.as_expression() {
                            self.eval(e, env)?;
                        }
                    }
                    None => {}
                }
                return self.rounds(f.test.as_ref(), Some(&f.body), f.update.as_ref(), false, env, label);
            }
            Statement::WhileStatement(w) => return self.rounds(Some(&w.test), Some(&w.body), None, false, env, label),
            Statement::DoWhileStatement(w) => return self.rounds(Some(&w.test), Some(&w.body), None, true, env, label),
            _ => {}
        }
        Ok(Flow::On)
    }

    fn rounds(&mut self, test: Option<&'a Expression<'a>>, body: Option<&'a Statement<'a>>, update: Option<&'a Expression<'a>>, first: bool, env: usize, label: Option<&'a str>) -> Ran<'a> {
        for round in 0.. {
            if round == ROUNDS {
                return Err(Stop::Abort);
            }
            if let Some(t) = test.filter(|_| round > 0 || !first) {
                let v = self.eval(t, env)?;
                // Once, when it is not known how often.
                if !self.truth(&v).unwrap_or(round == 0) {
                    break;
                }
            }
            if let Some(b) = body {
                match next(self.statement(b, env, None)?, label) {
                    Next::Again => {}
                    Next::Leave => break,
                    Next::Out(f) => return Ok(f),
                }
            }
            if let Some(u) = update {
                self.eval(u, env)?;
            }
        }
        Ok(Flow::On)
    }

    fn attempt(&mut self, t: &'a TryStatement<'a>, env: usize) -> Ran<'a> {
        let inner = self.inner(env);
        let mut out = self.block(&t.block.body, inner);
        if let (Err(Stop::Throw(why)), Some(h)) = (&out, &t.handler) {
            let inner = self.inner(env);
            let bound = match &h.param {
                Some(p) => self.bind(&p.pattern, why.clone(), inner),
                None => Ok(()),
            };
            out = bound.and_then(|()| self.block(&h.body.body, inner));
        }
        if let (Some(f), false) = (&t.finalizer, matches!(out, Err(Stop::Abort))) {
            let inner = self.inner(env);
            match self.block(&f.body, inner)? {
                Flow::On => {}
                f => return Ok(f),
            }
        }
        out
    }

    fn switch(&mut self, s: &'a SwitchStatement<'a>, env: usize) -> Ran<'a> {
        let of = self.eval(&s.discriminant, env)?;
        let env = self.inner(env);
        let mut from = s.cases.iter().position(|c| c.test.is_none());
        for (i, c) in s.cases.iter().enumerate() {
            let Some(t) = &c.test else { continue };
            let v = self.eval(t, env)?;
            let same = match self.same(&of, &v) {
                Some(b) => b,
                None => {
                    let stain = self.stain(&of).join(self.stain(&v));
                    self.choose(t.span(), env, stain)
                }
            };
            if same {
                from = Some(i);
                break;
            }
        }
        for c in s.cases.iter().skip(from.unwrap_or(s.cases.len())) {
            for s in &c.consequent {
                match self.statement(s, env, None)? {
                    Flow::On => {}
                    Flow::Break(None) => return Ok(Flow::On),
                    f => return Ok(f),
                }
            }
        }
        Ok(Flow::On)
    }

    fn bind_left(&mut self, left: &'a ForStatementLeft<'a>, v: Val<'a>, env: usize) -> Result<(), Stop<'a>> {
        match left {
            ForStatementLeft::VariableDeclaration(d) => d.declarations.first().map_or(Ok(()), |d| self.bind(&d.id, v, env)),
            l => l.as_assignment_target().map_or(Ok(()), |t| self.assign(t, v, env)),
        }
    }

    pub(super) fn bind(&mut self, p: &'a BindingPattern<'a>, v: Val<'a>, env: usize) -> Result<(), Stop<'a>> {
        match p {
            BindingPattern::BindingIdentifier(id) => {
                self.scopes[env].vars.insert(id.name.as_str(), v);
            }
            BindingPattern::AssignmentPattern(a) => {
                let v = if matches!(v, Val::Undef) { self.eval(&a.right, env)? } else { v };
                self.bind(&a.left, v, env)?;
            }
            BindingPattern::ObjectPattern(o) => {
                let mut taken = Vec::new();
                for p in &o.properties {
                    let k = self.key(&p.key, env)?;
                    let of = if v.is_nothing() { Val::Undef } else { self.at(&v, &k, p.span.start)? };
                    taken.push(k);
                    self.bind(&p.value, of, env)?;
                }
                if let Some(r) = &o.rest {
                    let rest = self.copy(&v);
                    taken.iter().for_each(|k| self.remove(&rest, k));
                    self.bind(&r.argument, rest, env)?;
                }
            }
            BindingPattern::ArrayPattern(a) => {
                let list = self.each(&v);
                let known = matches!(&v, Val::Obj(_));
                for (i, e) in a.elements.iter().enumerate() {
                    let Some(p) = e.as_binding_pattern() else { continue };
                    let v = list.get(i).cloned().unwrap_or(if known { Val::Undef } else { Val::Unknown(self.stain(&v)) });
                    self.bind(p, v, env)?;
                }
                if let Some(r) = &a.rest {
                    let rest = self.list(list.into_iter().skip(a.elements.len()).collect());
                    self.bind(&r.argument, rest, env)?;
                }
            }
        }
        Ok(())
    }
}
