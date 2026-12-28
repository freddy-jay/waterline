//! Calls: the sends, the queue itself, functions of the code, and everything else.

use std::rc::Rc;

use oxc_ast::ast::*;
use oxc_span::GetSpan;

use super::eval::text_of;
use super::value::*;
use super::{Got, MANY, Mode, Place, Play, Send, State, Stop};
use crate::test_plan::{How, call_names, call_verb, how};

/// The class of what a call to Supabase gives.
const ANSWER: &str = "(answer)";

/// Calls that keep nothing: a log, a message to the person.
fn only_tells(names: &[String]) -> bool {
    const WORDS: [&str; 15] = ["log", "track", "report", "capture", "toast", "alert", "notif", "warn", "error", "debug", "info", "metric", "analytics", "breadcrumb", "sentry"];
    names.iter().any(|n| {
        let low = n.to_ascii_lowercase();
        low == "console" || WORDS.iter().any(|w| low.contains(w))
    })
}

/// Calls that answer yes or no.
fn is_question(name: &str) -> bool {
    matches!(name, "includes" | "has" | "some" | "every" | "startsWith" | "endsWith" | "test") || ["is", "has", "can", "should"].iter().any(|p| name.strip_prefix(p).is_some_and(|r| r.starts_with(char::is_uppercase)))
}

/// A text for a lost connection.
pub(super) fn names_network(word: &str) -> bool {
    let low = word.to_ascii_lowercase();
    ["network", "fetch", "offline", "connect", "internet", "timeout", "timed out"].iter().any(|w| low.contains(w))
}

/// A check by its name: `isNetworkError(error)`, `isOffline(error)`.
fn asks_for_network(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    is_question(name) && (low.ends_with("offline") || has(&["network", "connect", "offline"]) && has(&["error", "fail", "issue", "problem", "lost"])) && !has(&["not", "non"])
}

/// Calls that run what they are given another time, or when something happens.
fn runs_later(name: &str) -> bool {
    matches!(name, "setTimeout" | "setInterval" | "addEventListener" | "requestAnimationFrame" | "requestIdleCallback" | "queueMicrotask" | "subscribe" | "addListener") || name.strip_prefix("on").is_some_and(|r| r.starts_with(char::is_uppercase))
}

/// The calls in a chain, the last one first: `select`, `upsert`, `from`.
fn chain<'a>(c: &'a CallExpression<'a>) -> Vec<&'a CallExpression<'a>> {
    let mut out = vec![c];
    let mut e = &c.callee;
    loop {
        e = match e.get_inner_expression() {
            Expression::CallExpression(c) => {
                out.push(c);
                &c.callee
            }
            Expression::StaticMemberExpression(m) => &m.object,
            Expression::ComputedMemberExpression(m) => &m.object,
            _ => return out,
        };
    }
}

fn argument<'a>(a: &'a Argument<'a>) -> (&'a Expression<'a>, bool) {
    match a {
        Argument::SpreadElement(s) => (&s.argument, true),
        a => (a.to_expression(), false),
    }
}

impl<'a> Play<'a, '_, '_> {
    fn arguments(&mut self, args: &'a [Argument<'a>], env: usize) -> Result<Vec<Val<'a>>, Stop<'a>> {
        let mut out = Vec::new();
        for a in args {
            let (e, spread) = argument(a);
            let v = self.eval(e, env)?;
            if spread { out.extend(self.each(&v)) } else { out.push(v) }
        }
        if out.len() > MANY { Err(Stop::Abort) } else { Ok(out) }
    }

    pub(super) fn call(&mut self, c: &'a CallExpression<'a>, env: usize) -> Got<'a> {
        let waited = self.waits.take() == Some(c.span);
        let names = call_names(c);
        let last = c.callee_name().unwrap_or_default();
        if let Some(m) = c.callee.get_inner_expression().as_member_expression()
            && matches!(last, "then" | "catch" | "finally")
        {
            self.waits = Some(m.object().get_inner_expression().span());
            let v = match self.eval(m.object(), env) {
                Err(Stop::Throw(why)) => return Err(Stop::Throw(why)),
                v => v?,
            };
            let args = self.arguments(&c.arguments, env)?;
            return self.settled(v, last, &args);
        }
        if let Some(v) = self.kept_on_device(c, last, env)? {
            return Ok(v);
        }
        if let Some(v) = self.direct(c, &names, env)? {
            return Ok(v);
        }
        let (this, f) = match c.callee.get_inner_expression().as_member_expression() {
            Some(m) => {
                let v = self.eval(m.object(), env)?;
                let k = self.member_key(m, env)?;
                let f = self.at(&v, &k, m.span().start)?;
                (Some(v), f)
            }
            None => (None, self.eval(&c.callee, env)?),
        };
        if f.is_nothing() && (c.optional || self.chain > 0) {
            return Ok(Val::Undef);
        }
        let args = self.arguments(&c.arguments, env)?;
        if self.asks && waited && matches!(f, Val::Unknown(s) if s.items == 0) && matches!(c.callee.get_inner_expression(), Expression::Identifier(i) if self.is_local(i.name.as_str(), env)) {
            let given = args.iter().fold(0, |s, a| s | self.stain(a).items);
            self.passed |= ITEMS.iter().filter(|&&i| matches!(self.state_of(i), State::There(_))).fold(0, |s, &i| s | bit(i)) & given;
        }
        let asks = self.failed.is_some() && names.last().is_some_and(|n| asks_for_network(n)) && args.iter().any(|a| self.stain(a).failed);
        Ok(match self.called(&f, args, this, c, &names)? {
            // What it does is not known, or it comes from a package.
            Val::Unknown(_) | Val::Term(_) if asks => Val::Bool(self.mode == Mode::NoAnswer),
            v => v,
        })
    }

    /// Calls a function that some other code was given.
    pub(super) fn apply(&mut self, f: &Val<'a>, args: Vec<Val<'a>>, this: Option<Val<'a>>) -> Got<'a> {
        self.tick()?;
        match f {
            Val::Func(f) => self.run(&f.clone(), args, this),
            Val::Native(n) => match &**n {
                Native::Method(of, name) => {
                    let (of, name) = (of.clone(), name.clone());
                    self.built_in(&of, &name, args, 0)
                }
                Native::Settle(at, no) => {
                    let (at, no) = (*at, *no);
                    let v = args.into_iter().next().unwrap_or(Val::Undef);
                    let v = if no { self.rejected(v) } else { v };
                    if self.heap[at].get("value").is_none() {
                        self.heap[at].put("value", v);
                    }
                    Ok(Val::Undef)
                }
                Native::Set => {
                    self.set_state(&args)?;
                    Ok(Val::Undef)
                }
                Native::Get => Ok(self.state.clone().unwrap_or(Val::unknown())),
                Native::Store => self.selected(&args),
                Native::Update(f) => {
                    let f = f.clone();
                    self.updated(args.first().cloned().unwrap_or(Val::Undef), &f)
                }
                Native::Global(g) => {
                    let g = *g;
                    self.global(g, args, 0)
                }
                _ => Ok(self.made_from(&args, 0)),
            },
            _ => {
                let mut of = args;
                of.push(f.clone());
                Ok(self.made_from(&of, 0))
            }
        }
    }

    fn called(&mut self, f: &Val<'a>, args: Vec<Val<'a>>, this: Option<Val<'a>>, c: &'a CallExpression<'a>, names: &[String]) -> Got<'a> {
        let pos = c.span.start;
        match f {
            Val::Func(_) => return self.apply(f, args, this),
            Val::Native(n) => match &**n {
                Native::Method(of, name) => {
                    let (of, name) = (of.clone(), name.clone());
                    let known = matches!(&of, Val::Obj(_) | Val::Str(_)) || matches!(&of, Val::Native(n) if matches!(&**n, Native::Store | Native::Global(_)));
                    if known {
                        return self.built_in(&of, &name, args, pos);
                    }
                }
                Native::Package(name) => {
                    let name = name.clone();
                    if let Some(v) = self.package(&name, &args, pos)? {
                        return Ok(v);
                    }
                }
                Native::Global(g) if !runs_later(g) => {
                    let g = *g;
                    if let Some(v) = self.package(g, &args, pos)? {
                        return Ok(v);
                    }
                    return self.global(g, args, pos);
                }
                Native::Class(..) | Native::Global(_) | Native::File(_) => {}
                _ => return self.apply(f, args, this),
            },
            // A text that says what went wrong: `err.message.includes('Network')`.
            Val::Unknown(s) if s.failed => {
                if let Some(b) = self.about_network(names.last().map_or("", String::as_str), &args, true) {
                    return Ok(Val::Bool(b));
                }
            }
            _ => {}
        }
        if let Some(Val::Obj(at)) = &this
            && let Some(s) = self.heap[*at].open
        {
            // `query.eq('id', id)`: the same request, said more precisely.
            if self.heap[*at].class.iter().any(|c| c == ANSWER) {
                return Ok(Val::Obj(*at));
            }
            // `form.append('note', item.note)`
            if self.heap[*at].item.is_none() {
                self.heap[*at].open = Some(args.iter().fold(s, |s, v| s.join(self.stain(v))));
            }
        }
        let of = this.into_iter().chain([f.clone()]).chain(args.iter().cloned()).collect::<Vec<_>>();
        self.outside(&of, args, names, pos)
    }

    /// Code that is not played: it may run what it is given, and keep the item somewhere.
    fn outside(&mut self, of: &[Val<'a>], args: Vec<Val<'a>>, names: &[String], pos: u32) -> Got<'a> {
        let last = names.last().map_or("", String::as_str);
        self.handed |= self.has_failed_one(&args) && !only_tells(names);
        if let ("sort" | "toSorted", Some(list @ (Val::Unknown(_) | Val::Term(_)))) = (last, of.first()) {
            // Not what the callback gives.
            return Ok(self.made_from(std::slice::from_ref(list), pos));
        }
        if !runs_later(last) {
            // `pMap(list, send)`
            let list = args.first().filter(|v| matches!(v, Val::Obj(at) if self.heap[*at].holds_many())).cloned();
            for f in args.iter().filter(|a| matches!(a, Val::Func(_))) {
                if let Some(l) = &list {
                    return self.built_in(l, "map", vec![f.clone()], pos);
                }
                let v = self.apply(f, vec![Val::unknown()], None)?;
                if !matches!(v, Val::Undef) {
                    return Ok(v);
                }
            }
        }
        if let ("get", [from, _, k]) = (last, of)
            && let Some(v) = self.looked_up(from, k, pos)
        {
            return Ok(v);
        }
        Ok(match self.made_from(of, pos) {
            // `sent.has(item.id)` is yes or no, not an id.
            Val::Term(t) if t.id && is_question(last) => Val::Term(Rc::new(Term { item: t.item, made: t.made.clone(), id: false })),
            v => v,
        })
    }

    pub(super) fn outside_of(&mut self, args: Vec<Val<'a>>, names: &[String], pos: u32) -> Got<'a> {
        let of = args.clone();
        self.outside(&of, args, names, pos)
    }

    /// What a text of the failure is asked for: a word for a lost connection, or something else.
    pub(super) fn about_network(&self, method: &str, args: &[Val<'a>], failed: bool) -> Option<bool> {
        if !failed || self.failed.is_none() || !matches!(method, "includes" | "test" | "match" | "startsWith" | "indexOf") {
            return None;
        }
        let word = args.first().and_then(|a| match a {
            Val::Obj(at) => self.heap[*at].get("source").and_then(text_of),
            v => text_of(v),
        })?;
        if names_network(&word) { Some(self.mode == Mode::NoAnswer) } else { (self.mode == Mode::NoAnswer).then_some(false) }
    }

    /// A key on the device: the queue's own, or another one.
    fn kept_on_device(&mut self, c: &'a CallExpression<'a>, last: &str, env: usize) -> Result<Option<Val<'a>>, Stop<'a>> {
        let what = match last {
            "getItem" | "getItemAsync" | "getString" => 'r',
            "setItem" | "setItemAsync" => 'w',
            "removeItem" | "deleteItemAsync" => 'd',
            _ => return Ok(None),
        };
        // An object of the app's own around the storage.
        if let Some(m) = c.callee.get_inner_expression().as_member_expression() {
            let of = self.eval(m.object(), env)?;
            if matches!(&of, Val::Obj(at) if self.heap[*at].get(last).is_some()) {
                return Ok(None);
            }
        } else if matches!(self.eval(&c.callee, env)?, Val::Func(_)) {
            return Ok(None);
        }
        let args = self.arguments(&c.arguments, env)?;
        let key = args.first().cloned().unwrap_or(Val::Undef);
        let own = match self.place {
            Place::Device { key: k, uses } => match text_of(&key) {
                Some(t) => k.whole && k.head == *t || !k.whole && !k.head.is_empty() && t.starts_with(&k.head) && t.ends_with(&k.tail),
                None => {
                    let file = self.modules[self.scopes[env].module].path.clone();
                    uses.contains(&(file, c.span.start))
                }
            },
            Place::Store { .. } => false,
        };
        if own {
            return Ok(Some(match what {
                'r' => self.state.clone().unwrap_or(Val::unknown()),
                'w' => {
                    self.state = Some(args.get(1).cloned().unwrap_or(Val::Undef));
                    self.wrote();
                    Val::Undef
                }
                _ => {
                    self.state = Some(Val::Null);
                    self.wrote();
                    Val::Undef
                }
            }));
        }
        if what == 'r' {
            return Ok(Some(Val::Unknown(Stain::is(true))));
        }
        if self.has_failed_one(&args) {
            match text_of(&key) {
                Some(k) => self.moved = Some(k.to_string()),
                None => self.handed = true,
            }
        }
        Ok(Some(Val::Undef))
    }

    /// The item whose send failed is among them.
    fn has_failed_one(&self, args: &[Val<'a>]) -> bool {
        let s = args.iter().fold(Stain::default(), |s, v| s.join(self.stain(v)));
        self.failed.is_some() && s.whole && s.has(FAILS)
    }

    /// A call that saves or asks for something itself: `db.from('orders').upsert(o)`, `fetch(url, { method: 'POST' })`.
    fn direct(&mut self, c: &'a CallExpression<'a>, names: &[String], env: usize) -> Result<Option<Val<'a>>, Stop<'a>> {
        let calls = chain(c);
        let first = calls[calls.len() - 1];
        let has = |n: &str| names.iter().any(|x| x == n);
        let is_fetch = names == ["fetch"];
        let save = calls.iter().rev().find_map(|c| how(c).filter(|h| *h != How::Device).map(|h| (*c, h)));
        let supabase = has("rpc") || has("functions") || has("from") && has("select");
        if !is_fetch && save.is_none() && !supabase {
            return Ok(None);
        }
        // A function of the app's own with such a name is played instead.
        let own = match first.callee.get_inner_expression() {
            Expression::Identifier(_) => self.eval(&first.callee, env)?,
            e => match e.as_member_expression() {
                Some(m) => {
                    let v = self.eval(m.object(), env)?;
                    let k = self.member_key(m, env)?;
                    if v.is_nothing() { Val::unknown() } else { self.at(&v, &k, first.span.start)? }
                }
                None => Val::unknown(),
            },
        };
        let local = matches!(&own, Val::Func(_)) || matches!(&own, Val::Native(n) if matches!(&**n, Native::Method(v, _) if matches!(v, Val::Obj(_) | Val::Native(_)) && !matches!(v, Val::Native(n) if matches!(&**n, Native::Package(_) | Native::Global(_)))));
        if local && (calls.len() == 1 || save.as_ref().is_none_or(|(c, _)| std::ptr::eq(*c, first))) {
            return Ok(None);
        }
        let mut args = Vec::new();
        for c in calls.iter().rev() {
            args.push(self.arguments(&c.arguments, env)?);
        }
        let mut s = args.iter().flatten().fold(Stain::default(), |s, v| s.join(self.stain(v)));
        // `fetch` alone: what it is given tells whether it sends.
        let mut verb = save.as_ref().map(|(c, h)| call_verb(c, h.clone()));
        if is_fetch {
            let method = match args[0].get(1) {
                Some(o @ Val::Obj(_)) => self.at(o, &text("method"), 0)?,
                Some(o) if !o.is_nothing() => Val::Unknown(self.stain(o)),
                _ => Val::Undef,
            };
            verb = match text_of(&method) {
                Some(m) if matches!(&*m.to_ascii_uppercase(), "GET" | "HEAD") => None,
                Some(m) => Some(m.to_ascii_uppercase()),
                None if method.is_nothing() => None,
                None => Some("fetch".into()),
            };
        }
        let gives = is_fetch || has("from") || has("rpc") || has("functions");
        let gives = gives && !has("throwOnError");
        // A file of the device's own, or a call by a name that says it reads.
        if let Some((c, How::Database)) = &save
            && c.callee_name().is_some_and(|n| n.starts_with("run") || n.starts_with("exec"))
        {
            self.handed |= self.has_failed_one(&args.concat());
            return Ok(Some(Val::Unknown(Stain::is(true))));
        }
        let Some(verb) = verb else { return Ok(Some(self.answer(is_fetch, gives, false, s))) };
        s.failed = false;
        // `from('orders')`, `fetch('/api/orders')`
        let to = args.iter().find_map(|a| a.first()).and_then(text_of).unwrap_or_default();
        self.send(c, verb, is_fetch, gives, s, &to, env).map(Some)
    }

    fn send(&mut self, c: &'a CallExpression<'a>, verb: String, is_fetch: bool, gives: bool, s: Stain, to: &str, env: usize) -> Got<'a> {
        let m = &self.modules[self.scopes[env].module];
        let send = Send { file: m.path.clone(), line: m.line(c.callee.span().end.saturating_sub(1)), at: c.span.start, verb };
        if s.items == 0 || self.slot.not_its.contains(&send) {
            self.other_sent |= s.has(FAILS);
            // It failed here, was put in that other list, and goes on from there.
            if self.failed.is_some() && s.has(FAILS)
                && let State::Moved(k) = self.state_of(FAILS)
            {
                self.moved.get_or_insert(k);
            }
            return Ok(self.answer(is_fetch, gives, true, s));
        }
        self.other_sent &= !s.has(FAILS);
        if s.has(FAILS) && !self.sends.contains(&send) {
            self.sends.push(send.clone());
        }
        let this_one = match (&self.failed, self.fails) {
            (Some(f), _) => *f == send || self.mode == Mode::NoAnswer,
            (None, Some(f)) => *f == send,
            (None, None) => true,
        };
        // A second try, with less in it or in another way: it may go well, or fail like the first.
        let again = self.failed.is_some() && !this_one && s.has(FAILS) && !to.is_empty() && *to == *self.failed_at && !matches!(&*send.verb, "delete" | "DELETE");
        let well = again && self.choose(c.span, env, Stain { failed: true, items: s.items, ..Default::default() });
        self.arrived |= well;
        if well {
            self.sent |= s.items;
            return Ok(self.answer(is_fetch, gives, true, Stain { failed: false, ..s }));
        }
        if self.mode == Mode::Well || !s.has(FAILS) || !this_one && !again {
            // Somewhere else after it failed: `failed_orders`.
            self.handed |= self.failed.is_some() && s.whole && s.has(FAILS);
            self.sent |= s.items;
            return Ok(self.answer(is_fetch, gives, true, Stain { failed: false, ..s }));
        }
        if self.failed.is_none() {
            self.failed_at = to.to_string();
            self.failed = Some(send);
        }
        let bad = Stain { failed: true, items: bit(FAILS), ..Default::default() };
        let status = self.status();
        if gives && !(is_fetch && self.mode == Mode::NoAnswer) {
            let mut o = Obj::new(Kind::Plain);
            o.open = Some(bad);
            o.put("status", if status.is_nothing() { Val::Num(0.0) } else { status });
            if is_fetch {
                o.put("ok", Val::Bool(false));
                return Ok(self.put(o));
            }
            let mut e = Obj::new(Kind::Plain);
            e.open = Some(bad);
            e.class = vec!["Error".into()];
            match self.mode {
                Mode::NoAnswer => e.put("code", text("")),
                // No code of the database has this text.
                Mode::Server => e.put("code", text("a server error")),
                _ => {}
            }
            let e = self.put(e);
            o.put("error", e);
            o.put("data", Val::Null);
            o.class = vec![ANSWER.into()];
            return Ok(self.put(o));
        }
        let mut e = Obj::new(Kind::Plain);
        e.open = Some(bad);
        if is_fetch {
            e.class = vec!["TypeError".into(), "Error".into()];
            e.put("status", Val::Undef);
            e.put("response", Val::Undef);
            e.put("code", Val::Undef);
        } else {
            e.class = vec!["AxiosError".into(), "Error".into()];
            let response = if status.is_nothing() {
                Val::Undef
            } else {
                let mut r = Obj::new(Kind::Plain);
                r.open = Some(bad);
                r.put("status", status);
                self.put(r)
            };
            e.put("response", response);
        }
        let e = self.put(e);
        Ok(self.rejected(e))
    }

    /// The answer when all went well. What was asked for is not known; what was sent is there.
    fn answer(&mut self, is_fetch: bool, gives: bool, sent: bool, s: Stain) -> Val<'a> {
        let good = Stain { good: sent, truth: sent.then_some(true), failed: false, whole: false, ..s };
        if !gives {
            return Val::Unknown(good);
        }
        let mut o = Obj::new(Kind::Plain);
        o.open = Some(good);
        o.put("status", Val::Status(200, 299));
        if is_fetch {
            o.put("ok", Val::Bool(true));
        } else {
            o.put("error", Val::Null);
            o.put("data", Val::Unknown(good));
            o.class = vec![ANSWER.into()];
        }
        self.put(o)
    }

    /// `p.then(a, b)`, `p.catch(a)`, `p.finally(a)`.
    fn settled(&mut self, v: Val<'a>, how: &str, args: &[Val<'a>]) -> Got<'a> {
        let why = self.why(&v);
        let (f, given) = match (how, &why) {
            ("then", None) => (args.first(), vec![v.clone()]),
            ("then", Some(w)) => (args.get(1), vec![w.clone()]),
            ("catch", Some(w)) => (args.first(), vec![w.clone()]),
            ("finally", _) => (args.first(), vec![]),
            _ => (None, vec![]),
        };
        let Some(f) = f.filter(|f| !f.is_nothing()) else { return Ok(v) };
        match self.apply(f, given, None) {
            Err(Stop::Throw(w)) => Ok(self.rejected(w)),
            Ok(out) => Ok(if how == "finally" { v } else { out }),
            e => e,
        }
    }

    /// `set(partial)` of the store with the queue.
    pub(super) fn set_state(&mut self, args: &[Val<'a>]) -> Result<(), Stop<'a>> {
        let Some(old @ Val::Obj(at)) = self.state.clone() else { return Ok(()) };
        let mut arg = args.first().cloned().unwrap_or(Val::Undef);
        if matches!(arg, Val::Func(_) | Val::Native(_)) {
            let f = arg.clone();
            arg = self.updated(old, &f)?;
        }
        match &arg {
            Val::Obj(new) => {
                let mut o = self.heap[at].clone();
                let new = self.heap[*new].clone();
                // Whatever more it has may replace the queue.
                self.unsure |= new.open.is_some() && self.slot.key.as_ref().is_none_or(|k| new.get(k).is_none());
                for (k, v) in new.props {
                    o.put(&k, v);
                }
                self.state = Some(self.put(o));
            }
            Val::Unknown(_) | Val::Term(_) => self.unsure = true,
            _ => {}
        }
        self.wrote();
        Ok(())
    }

    /// What an updater makes of a state: what it returns, or what it changed (immer).
    pub(super) fn updated(&mut self, state: Val<'a>, f: &Val<'a>) -> Got<'a> {
        let draft = self.copy(&state);
        if let Val::Obj(at) = draft {
            let props: Vec<_> = self.heap[at].props.clone();
            for (k, v) in props {
                if matches!(&v, Val::Obj(o) if self.heap[*o].holds_many()) {
                    let v = self.copy(&v);
                    self.heap[at].put(&k, v);
                }
            }
        }
        let out = self.apply(f, vec![draft.clone()], None)?;
        Ok(if matches!(out, Val::Undef) { draft } else { out })
    }

    /// `useBag()`, `useBag((s) => s.rows)`.
    pub(super) fn selected(&mut self, args: &[Val<'a>]) -> Got<'a> {
        let state = self.state.clone().unwrap_or(Val::unknown());
        match args.first() {
            Some(f @ Val::Func(_)) => self.apply(f, vec![state], None),
            _ => Ok(state),
        }
    }

    pub(super) fn construct(&mut self, n: &'a NewExpression<'a>, env: usize) -> Got<'a> {
        let f = self.eval(&n.callee, env)?;
        let args = self.arguments(&n.arguments, env)?;
        let first = args.first().cloned().unwrap_or(Val::Undef);
        match &f {
            Val::Native(c) => match &**c {
                Native::Class(c, env) => {
                    let (c, env) = (*c, *env);
                    self.instance_of(c, env, args)
                }
                Native::Global(name @ ("Set" | "Map" | "WeakMap" | "WeakSet")) => {
                    let list = if first.is_nothing() { Vec::new() } else { self.each(&first) };
                    Ok(self.put(Obj::list(if name.ends_with("Set") { Kind::Set } else { Kind::Map }, list)))
                }
                Native::Global("Array") => Ok(self.list(Vec::new())),
                Native::Global("Promise") => {
                    let at = self.heap.len();
                    self.put(Obj::new(Kind::Plain));
                    let given = [false, true].map(|no| Val::Native(Rc::new(Native::Settle(at, no))));
                    match self.apply(&first, given.to_vec(), None) {
                        Err(Stop::Throw(w)) => return Ok(self.rejected(w)),
                        r => r?,
                    };
                    Ok(self.heap[at].get("value").cloned().unwrap_or(Val::unknown()))
                }
                Native::Global(name) if name.ends_with("Error") || *name == "DOMException" => {
                    let name = (*name).to_string();
                    Ok(self.error(vec![name, "Error".into()], &args))
                }
                Native::Global(name) if !matches!(*name, "Date" | "RegExp" | "Number" | "String" | "Boolean") => {
                    let mut o = Obj::new(Kind::Plain);
                    o.open = Some(args.iter().fold(Stain::default(), |s, v| s.join(self.stain(v))));
                    Ok(self.put(o))
                }
                _ => Ok(self.made_from(&args, n.span.start)),
            },
            _ => Ok(self.made_from(&args, n.span.start)),
        }
    }

    fn error(&mut self, class: Vec<String>, args: &[Val<'a>]) -> Val<'a> {
        let mut o = Obj::new(Kind::Plain);
        o.class = class;
        let s = Stain { failed: self.failed.is_some(), ..Default::default() };
        o.open = Some(s);
        // One the app made itself has no answer in it.
        for k in ["status", "response", "code"] {
            o.put(k, Val::Undef);
        }
        let m = args.first().cloned().unwrap_or(Val::Undef);
        o.put("message", if text_of(&m).is_some() { m } else { Val::Unknown(s) });
        self.put(o)
    }

    /// The names of a class and of what it extends, and those classes, the last one first.
    fn line_of(&mut self, c: &'a Class<'a>, env: usize) -> (Vec<String>, Vec<(&'a Class<'a>, usize)>) {
        let (mut names, mut all) = (Vec::new(), vec![(c, env)]);
        let mut at = (c, env);
        for _ in 0..4 {
            names.extend(at.0.id.as_ref().map(|i| i.name.to_string()));
            let Some(up) = at.0.heritage.as_ref().map(|h| &h.expression) else { break };
            match self.eval(up, at.1) {
                Ok(Val::Native(n)) => match &*n {
                    Native::Class(c, env) => {
                        at = (*c, *env);
                        all.push(at);
                    }
                    Native::Global(g) => {
                        names.push((*g).to_string());
                        names.push("Error".into());
                        break;
                    }
                    _ => break,
                },
                _ => break,
            }
        }
        all.reverse();
        (names, all)
    }

    fn instance_of(&mut self, c: &'a Class<'a>, env: usize, args: Vec<Val<'a>>) -> Got<'a> {
        let (names, all) = self.line_of(c, env);
        let is_error = names.iter().any(|n| n == "Error");
        let out = if is_error { self.error(names, &args) } else { self.put(Obj { class: names, ..Obj::new(Kind::Plain) }) };
        let Val::Obj(at) = out else { return Ok(out) };
        for &(c, env) in &all {
            self.members(c, env, at, false)?;
        }
        for (c, env) in all {
            let made = c.body.body.iter().find_map(|e| match e {
                ClassElement::MethodDefinition(m) if m.kind == MethodDefinitionKind::Constructor => Some(&m.value),
                _ => None,
            });
            if let Some(Val::Func(f)) = made.filter(|f| f.body.is_some()).map(|f| self.function(f, env)) {
                self.run(&f, args.clone(), Some(out.clone()))?;
            }
        }
        Ok(out)
    }

    /// Puts the methods and fields of a class in the object at `at`.
    fn members(&mut self, c: &'a Class<'a>, env: usize, at: usize, fixed: bool) -> Result<(), Stop<'a>> {
        let this = Val::Obj(at);
        let inside = self.inner(env);
        self.scopes[inside].vars.insert("this", this.clone());
        let name = |k: &PropertyKey<'a>| match k {
            PropertyKey::PrivateIdentifier(p) => Some(format!("#{}", p.name)),
            k => k.static_name().and_then(|n| n.as_str().map(String::from)),
        };
        for e in &c.body.body {
            if let ClassElement::MethodDefinition(m) = e
                && m.r#static == fixed
                && m.kind == MethodDefinitionKind::Method
                && let (Some(k), Val::Func(f)) = (name(&m.key), self.function(&m.value, env))
            {
                let f = Func { this: Some(this.clone()), ..Func::clone(&f) };
                self.heap[at].put(&k, Val::Func(Rc::new(f)));
            }
        }
        for e in &c.body.body {
            if let ClassElement::PropertyDefinition(p) = e
                && p.r#static == fixed
                && let Some(k) = name(&p.key)
            {
                let v = p.value.as_ref().map_or(Ok(Val::Undef), |e| self.eval(e, inside))?;
                self.heap[at].put(&k, v);
            }
        }
        Ok(())
    }

    /// A static member: `Queue.flush`.
    pub(super) fn fixed(&mut self, c: &'a Class<'a>, env: usize, name: &str) -> Val<'a> {
        let key = (self.scopes[env].module, format!("class {}", c.span.start));
        let at = match self.tops.get(&key) {
            Some(Val::Obj(at)) => *at,
            _ => {
                let at = self.heap.len();
                self.put(Obj::new(Kind::Plain));
                self.tops.insert(key, Val::Obj(at));
                if self.members(c, env, at, true).is_err() {
                    return Val::unknown();
                }
                at
            }
        };
        if name == "getInstance" && self.heap[at].get(name).is_none() {
            return Val::unknown();
        }
        self.heap[at].get(name).cloned().unwrap_or(Val::Undef)
    }
}
