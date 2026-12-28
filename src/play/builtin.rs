//! What JavaScript has built in, and the few packages that hand on what they are given.

use std::rc::Rc;

use oxc_span::Span;

use super::eval::text_of;
use super::value::*;
use super::{Got, Play, Stop};

impl<'a> Play<'a, '_, '_> {
    fn call_with(&mut self, f: &Val<'a>, args: Vec<Val<'a>>) -> Got<'a> {
        self.apply(f, args, None)
    }

    /// Whether a callback says yes to one item. A condition on what waits holds before anything was sent: the ones that
    /// wait were picked by it.
    fn says_yes(&mut self, f: &Val<'a>, v: Val<'a>, i: usize) -> Result<bool, Stop<'a>> {
        let s = self.stain(&v);
        let out = match f {
            Val::Native(n) if matches!(&**n, Native::Global("Boolean")) => v,
            f => self.call_with(f, vec![v, Val::Num(i as f64)])?,
        };
        Ok(match self.truth(&out) {
            Ok(b) => b,
            Err(o) => {
                if self.failed.is_none() && !self.asks {
                    true
                } else if s.has(FAILS) || self.asks {
                    // The callback says where; a method given by its name has no place of its own.
                    let (span, env) = match f {
                        Val::Func(f) => (self.span_of(f), f.env),
                        _ => return Ok(true),
                    };
                    self.choose(span, env, Stain { failed: !self.asks, ..o })
                } else {
                    true
                }
            }
        })
    }

    fn span_of(&self, f: &Func<'a>) -> Span {
        use oxc_span::GetSpan;
        match f.body {
            Body::Expr(e) => e.span(),
            Body::Block(b) => b.first().map_or(f.params.span, |s| s.span()),
            Body::None => f.params.span,
        }
    }

    /// `of.name(args)`
    pub(super) fn built_in(&mut self, of: &Val<'a>, name: &str, args: Vec<Val<'a>>, pos: u32) -> Got<'a> {
        let first = args.first().cloned().unwrap_or(Val::Undef);
        match of {
            Val::Obj(at) if self.heap[*at].class.iter().any(|c| c == "RegExp") => {
                if let ("test", Some(t)) = (name, text_of(&first))
                    && let Some(yes) = self.matches(*at, &t)
                {
                    return Ok(Val::Bool(yes));
                }
                let s = self.stain(&first);
                let given = [of.clone()];
                Ok(self.about_network(name, &given, s.failed).map_or_else(|| self.made_from(&[first], pos), Val::Bool))
            }
            Val::Obj(at) => self.of_list(*at, name, args, pos),
            Val::Native(n) => match &**n {
                Native::Global(g) => {
                    let g = *g;
                    self.of_global(g, name, args, pos)
                }
                Native::Store => match name {
                    "getState" => Ok(self.state.clone().unwrap_or(Val::unknown())),
                    "setState" => {
                        self.set_state(&args)?;
                        Ok(Val::Undef)
                    }
                    _ => Ok(Val::Undef),
                },
                _ => Ok(self.made_from(&args, pos)),
            },
            Val::Str(s) => Ok(match name {
                "toLowerCase" => text(&s.to_lowercase()),
                "toUpperCase" => text(&s.to_uppercase()),
                "trim" => text(s.trim()),
                "toString" => of.clone(),
                "includes" | "startsWith" | "endsWith" => match text_of(&first) {
                    Some(w) => Val::Bool(match name {
                        "includes" => s.contains(&*w),
                        "startsWith" => s.starts_with(&*w),
                        _ => s.ends_with(&*w),
                    }),
                    None => self.made_from(&args, pos),
                },
                _ => self.made_from(&args, pos),
            }),
            _ => {
                let all: Vec<Val<'a>> = [of.clone()].into_iter().chain(args).collect();
                Ok(self.made_from(&all, pos))
            }
        }
    }

    /// Whether the regular expression at `at` matches a text. None when it has something that only JavaScript knows.
    fn matches(&self, at: usize, t: &str) -> Option<bool> {
        use regex_automata::{meta::Regex, util::syntax};
        let of = |k: &str| self.heap[at].get(k).and_then(text_of);
        let (source, flags) = (of("source")?, of("flags")?);
        let how = syntax::Config::new().unicode(false).utf8(false).case_insensitive(flags.contains('i')).multi_line(flags.contains('m')).dot_matches_new_line(flags.contains('s'));
        Some(Regex::builder().syntax(how).configure(Regex::config().utf8_empty(false)).build(&source).ok()?.is_match(t))
    }

    /// Where in a list a value is: itself, or for a map the pair with it as the key.
    fn place(&mut self, at: usize, v: &Val<'a>) -> Result<Option<usize>, ()> {
        let kind = self.heap[at].kind;
        for i in 0..self.heap[at].list.len() {
            let mut x = self.heap[at].list[i].clone();
            if kind == Kind::Map {
                x = self.each(&x).into_iter().next().unwrap_or(Val::Undef);
            }
            // What is kept under its id.
            let kept = kind == Kind::Kept && matches!((&x, v), (Val::Obj(_), Val::Term(t)) if t.id && self.is_of(&x, t.item));
            match self.same(&x, v) {
                _ if kept => return Ok(Some(i)),
                Some(true) => return Ok(Some(i)),
                Some(false) => {}
                None => return Err(()),
            }
        }
        Ok(None)
    }

    fn of_list(&mut self, at: usize, name: &str, args: Vec<Val<'a>>, pos: u32) -> Got<'a> {
        let first = args.first().cloned().unwrap_or(Val::Undef);
        let second = args.get(1).cloned();
        let list = self.heap[at].list.clone();
        let kind = self.heap[at].kind;
        let len = list.len();
        let bound = |v: &Val<'a>, or: usize| match v {
            Val::Num(n) if *n < 0.0 => len.saturating_sub(-*n as usize),
            Val::Num(n) => (*n as usize).min(len),
            _ => or,
        };
        Ok(match name {
            "push" => {
                self.heap[at].list.extend(args);
                Val::Num(self.heap[at].list.len() as f64)
            }
            "unshift" => {
                self.heap[at].list.splice(0..0, args);
                Val::Num(self.heap[at].list.len() as f64)
            }
            "pop" => self.heap[at].list.pop().unwrap_or(Val::Undef),
            "shift" if len > 0 => self.heap[at].list.remove(0),
            "shift" => Val::Undef,
            "splice" => {
                // From a place that is not known.
                if !matches!(first, Val::Num(_)) {
                    self.unsure = true;
                    return Ok(Val::unknown());
                }
                let from = bound(&first, 0);
                let to = match &second {
                    Some(Val::Num(n)) => (from + *n as usize).min(len),
                    _ => len,
                };
                let gone: Vec<_> = self.heap[at].list.splice(from..to, args.into_iter().skip(2)).collect();
                self.list(gone)
            }
            "slice" => {
                let (a, b) = (bound(&first, 0), second.map_or(len, |v| bound(&v, len)));
                self.list(list[a.min(b)..b].to_vec())
            }
            "concat" => {
                let mut out = list;
                for a in args {
                    if matches!(&a, Val::Obj(at) if self.heap[*at].holds_many()) || matches!(a, Val::Unknown(_)) { out.extend(self.each(&a)) } else { out.push(a) }
                }
                self.list(out)
            }
            "filter" => {
                let mut out = Vec::new();
                for (i, v) in list.into_iter().enumerate() {
                    if self.says_yes(&first, v.clone(), i)? {
                        out.push(v);
                    }
                }
                self.list(out)
            }
            "map" | "flatMap" => {
                let mut out = Vec::new();
                for (i, v) in list.into_iter().enumerate() {
                    let v = self.call_with(&first, vec![v, Val::Num(i as f64)])?;
                    if name == "flatMap" && matches!(v, Val::Obj(_)) { out.extend(self.each(&v)) } else { out.push(v) }
                }
                self.list(out)
            }
            "forEach" => {
                for (i, v) in list.into_iter().enumerate() {
                    let args = if kind == Kind::Map { self.each(&v).into_iter().rev().collect() } else { vec![v, Val::Num(i as f64)] };
                    self.call_with(&first, args)?;
                }
                Val::Undef
            }
            "find" | "findIndex" | "findLast" | "some" | "every" => {
                let mut hit = None;
                let mut open = None;
                for (i, v) in list.into_iter().enumerate() {
                    // `[...others].some((o) => o.id === id)`: what is in another list is not known, so nor is the answer.
                    if matches!(name, "some" | "every") && matches!(v, Val::Unknown(s) if s.items == 0 && !s.failed) {
                        let v = self.call_with(&first, vec![v, Val::Num(i as f64)])?;
                        match self.truth(&v) {
                            Ok(yes) if yes != (name == "every") => return Ok(Val::Bool(yes)),
                            Ok(_) => {}
                            Err(_) => open = Some(v),
                        }
                        continue;
                    }
                    let yes = self.says_yes(&first, v.clone(), i)?;
                    if yes != (name == "every") {
                        hit = Some((i, v));
                        break;
                    }
                }
                match name {
                    "some" | "every" if hit.is_none() && open.is_some() => open.unwrap_or(Val::Undef),
                    "some" => Val::Bool(hit.is_some()),
                    "every" => Val::Bool(hit.is_none()),
                    "findIndex" => Val::Num(hit.map_or(-1.0, |h| h.0 as f64)),
                    _ => hit.map_or(Val::Undef, |h| h.1),
                }
            }
            "includes" | "has" | "indexOf" => match self.place(at, &first) {
                Ok(p) if name == "indexOf" => Val::Num(p.map_or(-1.0, |p| p as f64)),
                Ok(p) => Val::Bool(p.is_some()),
                Err(()) => Val::Unknown(self.stain(&first)),
            },
            "add" => {
                if !matches!(self.place(at, &first), Ok(Some(_))) {
                    self.heap[at].list.push(first);
                }
                Val::Obj(at)
            }
            "delete" => match self.place(at, &first) {
                Ok(p) => {
                    p.map(|p| self.heap[at].list.remove(p));
                    Val::Bool(p.is_some())
                }
                Err(()) => {
                    self.unsure = true;
                    Val::unknown()
                }
            },
            "clear" => {
                self.heap[at].list.clear();
                Val::Undef
            }
            "get" => match self.place(at, &first) {
                Ok(Some(p)) if kind == Kind::Map => self.each(&list[p]).get(1).cloned().unwrap_or(Val::Undef),
                Ok(Some(p)) => list[p].clone(),
                Ok(None) => Val::Undef,
                Err(()) => Val::Unknown(self.stain(&first)),
            },
            "set" => {
                let old = self.place(at, &first);
                let pair = self.pair(first, second.unwrap_or(Val::Undef));
                match old {
                    Ok(Some(p)) => self.heap[at].list[p] = pair,
                    _ => self.heap[at].list.push(pair),
                }
                Val::Obj(at)
            }
            "sort" | "reverse" | "with" => {
                if name == "reverse" {
                    self.heap[at].list.reverse();
                }
                Val::Obj(at)
            }
            "toSorted" => self.list(list),
            "flat" => {
                let mut out = Vec::new();
                for v in list {
                    if matches!(v, Val::Obj(_)) { out.extend(self.each(&v)) } else { out.push(v) }
                }
                self.list(out)
            }
            "at" => list.get(bound(&first, 0)).cloned().unwrap_or(Val::Undef),
            "reduce" => {
                let mut items = list.into_iter().enumerate();
                let mut so_far = match second {
                    Some(v) => v,
                    None => items.next().map_or(Val::Undef, |v| v.1),
                };
                for (i, v) in items {
                    so_far = self.call_with(&first, vec![so_far, v, Val::Num(i as f64)])?;
                }
                so_far
            }
            "entries" if kind == Kind::Map => self.list(list),
            "entries" => {
                let mut out = Vec::new();
                for (i, v) in list.into_iter().enumerate() {
                    out.push(self.pair(Val::Num(i as f64), v));
                }
                self.list(out)
            }
            "keys" => {
                let keys = self.keys(&Val::Obj(at));
                self.list(keys)
            }
            "values" if kind == Kind::Map => {
                let mut out = Vec::new();
                for p in list {
                    out.extend(self.each(&p).into_iter().nth(1));
                }
                self.list(out)
            }
            "values" => self.list(list),
            _ => {
                let all: Vec<Val<'a>> = [Val::Obj(at)].into_iter().chain(args).collect();
                self.made_from(&all, pos)
            }
        })
    }

    /// `JSON.parse(x)`, `Promise.all(list)`, `localStorage.key(0)`.
    fn of_global(&mut self, g: &'a str, name: &str, args: Vec<Val<'a>>, pos: u32) -> Got<'a> {
        let first = args.first().cloned().unwrap_or(Val::Undef);
        Ok(match (g, name) {
            ("JSON", "parse") => match &first {
                Val::Obj(at) if self.heap[*at].kind == Kind::Json => {
                    let v = self.heap[*at].list[0].clone();
                    self.copy(&v)
                }
                Val::Str(s) if s.trim() == "[]" => self.list(Vec::new()),
                Val::Str(s) if s.trim() == "{}" => self.put(Obj::new(Kind::Plain)),
                Val::Null => Val::Null,
                v => self.made_from(std::slice::from_ref(v), pos),
            },
            ("JSON", "stringify") => {
                let v = self.copy(&first);
                self.put_json(v)
            }
            ("Object", "keys") => {
                let keys = self.keys(&first);
                self.list(keys)
            }
            ("Object", "values" | "entries") => {
                let Val::Obj(at) = first else {
                    let v = self.each(&first);
                    return Ok(self.list(v));
                };
                let o = self.heap[at].clone();
                let mut out = Vec::new();
                for v in o.list {
                    // One that was put under its own key is a pair already.
                    let k = self.key_of(&v);
                    out.push(if name == "values" { v } else { self.pair(k, v) });
                }
                for (k, v) in o.props {
                    out.push(if name == "values" { v } else { self.pair(Val::Str(k), v) });
                }
                self.list(out)
            }
            ("Object", "fromEntries") => {
                let out = self.put(Obj::new(Kind::Plain));
                for p in self.each(&first) {
                    let mut p = self.each(&p).into_iter();
                    let (k, v) = (p.next().unwrap_or(Val::Undef), p.next().unwrap_or(Val::Undef));
                    self.set(&out, &k, v);
                }
                out
            }
            ("Object", "assign") => {
                if let Val::Obj(at) = first {
                    for v in args.iter().skip(1) {
                        self.spread(at, v);
                    }
                }
                first
            }
            ("Object", "freeze") => first,
            ("Array", "from") => {
                // `{ length: Math.ceil(list.length / 50) }`: how many batches there are is not known, so all is in the first.
                let long = if let Val::Obj(at) = &first { self.heap[*at].get("length").cloned() } else { None };
                let list = match long {
                    Some(Val::Num(n)) => vec![Val::Undef; (n.max(0.0) as usize).min(ITEMS.len())],
                    Some(_) => vec![Val::Undef],
                    None => self.each(&first),
                };
                let list = self.list(list);
                match args.get(1) {
                    Some(f) => self.built_in(&list, "map", vec![f.clone()], pos)?,
                    None => list,
                }
            }
            ("Array", "isArray") => match &first {
                Val::Obj(at) => Val::Bool(self.heap[*at].holds_many()),
                v @ (Val::Unknown(_) | Val::Term(_)) => self.made_from(std::slice::from_ref(v), pos),
                _ => Val::Bool(false),
            },
            ("Promise", "all") => {
                let list = self.each(&first);
                match list.iter().find(|v| self.why(v).is_some()) {
                    Some(v) => v.clone(),
                    None => self.list(list),
                }
            }
            ("Promise", "allSettled") => {
                let mut out = Vec::new();
                for v in self.each(&first) {
                    let mut o = Obj::new(Kind::Plain);
                    match self.why(&v) {
                        Some(w) => {
                            o.put("status", text("rejected"));
                            o.put("reason", w);
                        }
                        None => {
                            o.put("status", text("fulfilled"));
                            o.put("value", v);
                        }
                    }
                    out.push(self.put(o));
                }
                self.list(out)
            }
            ("Promise", "race" | "any") => self.each(&first).into_iter().next().unwrap_or(Val::Undef),
            ("Promise", "resolve") => first,
            ("Promise", "reject") => self.rejected(first),
            ("console" | "Math" | "Date" | "performance", _) => Val::Unknown(Stain::is(true)),
            ("window" | "document" | "navigator", _) => Val::unknown(),
            _ => {
                // A name no file declares: `Sentry.captureException(item)` keeps nothing, others may.
                let names = [g.to_string(), name.to_string()];
                self.outside_of(args, &names, pos)?
            }
        })
    }

    /// A function that no file declares.
    pub(super) fn global(&mut self, g: &'a str, args: Vec<Val<'a>>, pos: u32) -> Got<'a> {
        let first = args.first().cloned().unwrap_or(Val::Undef);
        Ok(match g {
            "structuredClone" => self.copy(&first),
            "Boolean" => self.truth(&first).map_or_else(Val::Unknown, Val::Bool),
            "String" if matches!(first, Val::Str(_)) => first,
            // `String(error)`
            "String" if self.stain(&first).failed => sure(Val::Unknown(self.stain(&first))),
            "String" | "Number" | "parseInt" | "parseFloat" | "Date" | "Error" => match (g, &first) {
                (_, Val::Num(_)) => first,
                (_, v) => self.made_from(std::slice::from_ref(v), pos),
            },
            "setTimeout" | "setInterval" | "clearTimeout" | "clearInterval" | "queueMicrotask" => Val::unknown(),
            _ => {
                let names = [g.to_string()];
                self.outside_of(args, &names, pos)?
            }
        })
    }

    /// Hooks of React and helpers that run or hand on what they are given. None: another one.
    pub(super) fn package(&mut self, name: &str, args: &[Val<'a>], _pos: u32) -> Result<Option<Val<'a>>, Stop<'a>> {
        let first = args.first().cloned().unwrap_or(Val::Undef);
        Ok(Some(match name {
            "useCallback" | "useEffectEvent" | "memo" | "debounce" | "throttle" => first,
            "useMemo" => self.call_with(&first, vec![])?,
            "useEffect" | "useLayoutEffect" => {
                self.call_with(&first, vec![])?;
                Val::Undef
            }
            "useRef" => {
                let mut o = Obj::new(Kind::Plain);
                o.put("current", first);
                self.put(o)
            }
            "useState" => {
                let v = if matches!(first, Val::Func(_)) { self.call_with(&first, vec![])? } else { first };
                self.list(vec![v, Val::Native(Rc::new(Native::Global("setTimeout")))])
            }
            "useStore" | "useShallow" if matches!(&first, Val::Native(n) if matches!(&**n, Native::Store)) => self.selected(&args[1..])?,
            "useShallow" => first,
            "produce" => match args.get(1) {
                Some(f) => {
                    let f = f.clone();
                    self.updated(first, &f)?
                }
                None => Val::Native(Rc::new(Native::Update(first))),
            },
            _ => return Ok(None),
        }))
    }
}
