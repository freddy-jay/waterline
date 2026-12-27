//! The ways out of a plpgsql function that save nothing: `if v.closed_at is not null then return v.id; end if;` above
//! its first save. The caller gets an answer as if it had worked. A `raise` is none of these: the caller sees an error.
//!
//! It follows the statements of the body in order, both sides of an `if` and the handlers of a block. A statement that
//! it cannot tell (`execute`) counts as a save, so that it names too few returns, not wrong ones.

use serde_json::{Value, json};

use super::why::{Facts, Why};
use crate::report::Report;
use crate::system::sql::{Tok, Token, is_keyword, save_at, tokens, word};

/// Longest condition kept.
const MAX: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Return {
    /// What must hold for it, as written.
    pub when: String,
    pub why: Why,
    pub file: u32,
    pub line: u32,
}

impl Return {
    /// `own`: the file the plan is on.
    pub fn text(&self, rep: &Report, own: u32) -> String {
        let at = if self.file == own { format!(":{}", self.line) } else { format!("{}:{}", rep.file(self.file), self.line) };
        let why = match self.why {
            Why::Unsaid => "",
            Why::Told => ", tells the caller",
            Why::Done => ", done already",
            Why::Nothing => ", given nothing",
        };
        format!("returns without saving when {} ({at}){why}", self.when)
    }
}

/// The ones that nothing explains, and how many there are of the others.
pub fn lines<'r>(rep: &Report, own: u32, list: impl Iterator<Item = &'r Return>, few: usize, all: bool) -> Vec<String> {
    let mut seen: Vec<&Return> = Vec::new();
    for r in list {
        if !seen.contains(&r) {
            seen.push(r);
        }
    }
    let (first, rest): (Vec<&Return>, Vec<&Return>) = seen.into_iter().partition(|r| all || r.why == Why::Unsaid);
    let mut out: Vec<String> = first.iter().take(few).map(|r| r.text(rep, own)).collect();
    if first.len() > few {
        out.push(format!("+{} more returns without saving (--all lists them)", first.len() - few));
    }
    let more = if first.is_empty() { "" } else { "more " };
    if let [r] = rest.as_slice() {
        let why = match r.why {
            Why::Told => "tells the caller",
            Why::Done => "done already",
            _ => "given nothing",
        };
        out.push(format!("1 {more}return without saving: {why} (--all lists it)"));
    } else if !rest.is_empty() {
        let of = |(why, said): &(Why, &str)| match rest.iter().filter(|r| r.why == *why).count() {
            0 => None,
            1 => Some(format!("1 {}", said.replace("tell ", "tells "))),
            n if n == rest.len() => Some(format!("all {said}")),
            n => Some(format!("{n} {said}")),
        };
        let said: Vec<String> = [(Why::Told, "tell the caller"), (Why::Done, "done already"), (Why::Nothing, "given nothing")].iter().filter_map(of).collect();
        out.push(format!("{} {more}returns without saving: {} (--all lists them)", rest.len(), said.join(", ")));
    }
    out
}

pub fn json(rep: &Report, list: &[Return]) -> Value {
    json!(list.iter().map(|r| json!({ "when": r.when, "why": r.why.word(), "file": rep.file(r.file), "line": r.line })).collect::<Vec<_>>())
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Body {
    /// Condition, line, and why it does.
    pub returns: Vec<(String, u32, Why)>,
    /// Functions that save, whose answer it returns before it saved anything itself: their returns are its own.
    pub hands_to: Vec<String>,
}

/// `writes`: whether a function saves, by its name. Nothing for a body in another language, or one that saves nothing.
pub fn read(text: &str, first_line: u32, writes: &dyn Fn(&str) -> bool) -> Body {
    let t = tokens(text, first_line);
    if !matches!(word(&t, 0), "declare" | "begin") && t.first().is_none_or(|x| x.tok != Tok::Punct('<')) {
        return Body::default();
    }
    let mut r = Reader { t: &t, text, writes, i: 0, unsaved: true, when: Vec::new(), saves: 0, facts: Facts::of(&t), made: Vec::new(), out: Body::default() };
    while r.i < t.len() {
        r.statement();
    }
    if r.saves == 0 { Body::default() } else { r.out }
}

struct Reader<'a> {
    t: &'a [Token],
    text: &'a str,
    writes: &'a dyn Fn(&str) -> bool,
    i: usize,
    /// Some way leads here on which nothing was saved.
    unsaved: bool,
    /// The conditions around this place.
    when: Vec<String>,
    saves: usize,
    facts: Facts,
    /// What was set so far, `v := false`, and the rows given back with `return next`; without a name for those.
    made: Vec<(String, Part)>,
    out: Body,
}

/// Tokens from the first to before the second.
type Part = (usize, usize);

impl Reader<'_> {
    fn word(&self) -> &str {
        word(self.t, self.i)
    }

    /// Up to `end` or the end of the statement, and past it. A `case ... end` inside is part of it.
    fn until(&mut self, end: &str) -> Part {
        let from = self.i;
        let mut cases = 0;
        while self.i < self.t.len() {
            match &self.t[self.i].tok {
                Tok::Punct(';') => break,
                Tok::Ident(w) if cases == 0 && w == end => break,
                Tok::Ident(w) if w == "case" => cases += 1,
                Tok::Ident(w) if w == "end" && cases > 0 => cases -= 1,
                _ => {}
            }
            self.i += 1;
        }
        let part = (from, self.i);
        self.i += 1;
        part
    }

    /// As written, on one line and without comments.
    fn said(&self, (from, to): Part) -> String {
        if from >= to {
            return String::new();
        }
        let end = self.t.get(to).map_or(self.text.len(), |x| x.at);
        let lines = self.text[self.t[from].at..end].lines().map(|l| l.split("--").next().unwrap_or_default());
        lines.flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ")
    }

    /// The functions that save among what it calls, and whether it saves otherwise.
    fn saving(&self, (from, to): Part) -> (Vec<String>, bool) {
        let mut calls = Vec::new();
        let mut own = false;
        for k in from..to.min(self.t.len()) {
            let Tok::Ident(n) = &self.t[k].tok else { continue };
            if n == "execute" || (!is_keyword(n) && save_at(self.t, k).is_some()) {
                own = true;
            } else if self.t.get(k + 1).is_some_and(|x| x.tok == Tok::Punct('(')) && (self.writes)(n) {
                calls.push(n.clone());
            }
        }
        (calls, own)
    }

    /// Code that runs and goes on.
    fn runs(&mut self, part: Part) {
        let t = &self.t[part.0..part.1.min(self.t.len()).max(part.0)];
        self.facts.reads(t);
        if [1, 2].iter().any(|&i| t.get(i).is_some_and(|x| x.tok == Tok::Punct('='))) || word(t, 0) == "return" {
            let name = if word(t, 0) == "return" { "" } else { word(t, 0) };
            self.made.push((name.to_string(), (part.0 + 1, part.1)));
        }
        let (calls, own) = self.saving(part);
        if own || !calls.is_empty() {
            self.saves += 1;
            self.unsaved = false;
        }
    }

    /// The statements up to one of these words.
    fn block(&mut self, ends: &[&str]) {
        while self.i < self.t.len() && !ends.contains(&self.word()) {
            self.statement();
        }
    }

    /// The statements of one side of a condition, entered with `unsaved`.
    fn side(&mut self, when: String, unsaved: bool, ends: &[&str]) -> bool {
        self.unsaved = unsaved;
        self.when.push(when);
        let made = self.made.len();
        self.block(ends);
        self.made.truncate(made);
        self.when.pop();
        self.unsaved
    }

    fn statement(&mut self) {
        match self.word() {
            "declare" => {
                self.i += 1;
                while self.i < self.t.len() && self.word() != "begin" {
                    let part = self.until(";");
                    self.runs(part);
                }
            }
            "begin" => self.begin(),
            "if" => self.condition(),
            "case" => self.case(),
            "loop" | "for" | "while" | "foreach" => {
                let head = self.until("loop");
                self.runs(head);
                self.repeat();
            }
            "return" => self.leaves(),
            "raise" => {
                let part = self.until(";");
                if !matches!(word(self.t, part.0 + 1), "notice" | "warning" | "info" | "log" | "debug") {
                    self.unsaved = false;
                }
            }
            // The code after it runs on another way, or not at all.
            "exit" | "continue" => {
                let (from, to) = self.until(";");
                if !(from..to).any(|k| word(self.t, k) == "when") {
                    self.unsaved = false;
                }
            }
            // <<label>>
            "" if self.t[self.i].tok == Tok::Punct('<') => {
                while self.i < self.t.len() && self.t[self.i].tok != Tok::Punct('>') {
                    self.i += 1;
                }
                self.i += 2;
            }
            _ => {
                let part = self.until(";");
                self.runs(part);
            }
        }
    }

    fn begin(&mut self) {
        self.i += 1;
        let before = self.unsaved;
        self.block(&["exception", "end"]);
        let mut after = self.unsaved;
        if self.word() == "exception" {
            self.i += 1;
            while self.word() == "when" {
                self.i += 1;
                let what = self.until("then");
                // What the block saved is taken back.
                after |= self.side(format!("{} is raised", self.said(what)), before, &["when", "end"]);
            }
        }
        self.unsaved = after;
        self.until(";");
    }

    fn condition(&mut self) {
        let mut not: Vec<String> = Vec::new();
        let mut after = false;
        loop {
            self.i += 1;
            let test = self.until("then");
            self.runs(test);
            let before = self.unsaved;
            let test = self.said(test);
            let when = not.iter().map(|n| format!("not ({n})")).chain([test.clone()]).collect::<Vec<_>>().join(" and ");
            after |= self.side(when, before, &["elsif", "elseif", "else", "end"]);
            not.push(test);
            self.unsaved = before;
            match self.word() {
                "elsif" | "elseif" => {}
                "else" => {
                    self.i += 1;
                    let when = not.iter().map(|n| format!("not ({n})")).collect::<Vec<_>>().join(" and ");
                    after |= self.side(when, before, &["end"]);
                    break;
                }
                _ => {
                    after |= before;
                    break;
                }
            }
        }
        self.unsaved = after;
        self.until(";");
    }

    fn case(&mut self) {
        self.i += 1;
        let from = self.i;
        while self.i < self.t.len() && self.word() != "when" {
            self.i += 1;
        }
        let of = (from, self.i);
        self.runs(of);
        let (of, before) = (self.said(of), self.unsaved);
        let mut after = false;
        while self.word() == "when" {
            self.i += 1;
            let test = self.until("then");
            let test = self.said(test);
            after |= self.side(if of.is_empty() { test } else { format!("{of} is {test}") }, before, &["when", "else", "end"]);
        }
        // Without an `else`, no match is an error.
        if self.word() == "else" {
            self.i += 1;
            after |= self.side(if of.is_empty() { "no case holds".into() } else { format!("{of} is none of the cases") }, before, &["end"]);
        }
        self.unsaved = after;
        self.until(";");
    }

    fn repeat(&mut self) {
        let (before, saves) = (self.unsaved, self.saves);
        let (returns, hands_to) = (self.out.returns.len(), self.out.hands_to.len());
        self.block(&["end"]);
        // An earlier round may have saved.
        if self.saves > saves {
            self.out.returns.truncate(returns);
            self.out.hands_to.truncate(hands_to);
        }
        self.unsaved = before && self.saves == saves;
        self.until(";");
    }

    fn why(&self, (from, to): Part) -> Why {
        let of = |p: Part| &self.t[p.0..p.1.min(self.t.len()).max(p.0)];
        let mut answers = vec![of((from + 1, to))];
        match answers[0] {
            // `return;` gives back the rows and the `out` parameters.
            [] => answers.extend(self.made.iter().filter(|(n, _)| !self.facts.is_declared(n)).map(|m| of(m.1))),
            [_] => answers.extend(self.made.iter().rev().find(|(n, _)| n == word(answers[0], 0)).map(|m| of(m.1))),
            _ => {}
        }
        self.facts.why(&self.when, &answers)
    }

    fn leaves(&mut self) {
        let part = self.until(";");
        // These add rows to the answer, and go on.
        if matches!(word(self.t, part.0 + 1), "next" | "query") {
            return self.runs(part);
        }
        let (calls, own) = self.saving(part);
        self.saves += usize::from(own || !calls.is_empty());
        if self.unsaved && !own {
            match calls.as_slice() {
                [] if !self.when.is_empty() => {
                    let why = self.why(part);
                    let when = self.when.join(" and ");
                    let when = if when.chars().count() <= MAX { when } else { when.chars().take(MAX - 1).chain(['…']).collect() };
                    self.out.returns.push((when, self.t[part.0].line, why));
                }
                [one] => self.out.hands_to.push(one.clone()),
                _ => {}
            }
        }
        self.unsaved = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(body: &str) -> Body {
        read(body, 1, &|n| n == "close_order")
    }

    fn returns(body: &str) -> Vec<String> {
        all(&format!("declare v orders;\nbegin\n{body}\nend")).returns.into_iter().map(|(w, l, _)| format!("{} {w}", l - 2)).collect()
    }

    const SAVE: &str = "insert into lines (id) values (p);";

    #[test]
    fn before_the_first_save() {
        assert_eq!(returns(&format!("select * into v from orders where id = p for update;\nif v.closed_at\n  is not null then -- done\nreturn v.id; end if;\n{SAVE}\nreturn v.id;")), ["4 v.closed_at is not null"]);
        assert_eq!(returns(&format!("if not found then return null; end if;\n{SAVE}\nif v.old then return 1; end if;")), ["1 not found"]);
        assert_eq!(returns(&format!("if a then\n{SAVE}\nelsif b then\nreturn 1;\nelse\nreturn 2;\nend if;")), ["4 not (a) and b", "6 not (a) and not (b)"]);
        assert_eq!(returns(&format!("if a then\nif b then return 1; end if;\nreturn 2;\nend if;\n{SAVE}")), ["2 a and b", "3 a"]);
        // The save of one side is not done on the other.
        assert_eq!(returns(&format!("if a then {SAVE} return 1; end if;\nif b then return 2; end if;\n{SAVE}")), ["2 b"]);
        assert_eq!(returns(&format!("if a then {SAVE} end if;\nif b then return 2; end if;")), ["2 b"]);
        assert_eq!(returns(&format!("case v.state when 'paid' then return 1; else null; end case;\n{SAVE}")), ["1 v.state is 'paid'"]);
        assert_eq!(returns(&format!("if (case when a then 1 else 2 end) = 1 then return 1; end if;\n{SAVE}")), ["1 (case when a then 1 else 2 end) = 1"]);
        assert_eq!(returns(&format!("begin\n{SAVE}\nexception when unique_violation then\nreturn null;\nend;\nreturn 1;")), ["4 unique_violation is raised"]);
        assert_eq!(returns(&format!("for r in select 1 loop if r.a then return 1; end if; end loop;\n<<l>>\nloop exit l when b; end loop l;\n{SAVE}")), ["1 r.a"]);
        assert_eq!(returns(&format!("if a then raise notice 'x'; return 1; end if;\n{SAVE}")), ["1 a"]);
    }

    #[test]
    fn why_it_returns() {
        let why = |body: &str| all(&format!("declare v orders; n int;\nbegin\n{body}\n{SAVE}\nend")).returns.into_iter().map(|r| r.2).collect::<Vec<_>>();
        for body in [
            "if a then return false; end if;",
            "if a then return 'closed'; end if;",
            "if a then return 0; end if;",
            "if a then return jsonb_build_object('id', p, 'reason', v.state); end if;",
            "if a then return '{\"ok\": false}'::jsonb; end if;",
            "if a then v := jsonb_build_object('ok', false); return v; end if;",
            "if a then return query select false, 'closed'; return; end if;",
            "if a then ok := false; return; end if;",
        ] {
            assert_eq!(why(body), [Why::Told], "{body}");
        }
        for body in [
            "select * into v from lines where id = p; if found then return v.id; end if;",
            "select id into v from lines where id = p; if v is not null then return v; end if;",
            "select count(*) into n from lines; if n > 0 then return; end if;",
            "if exists (select 1 from lines where id = p) then return; end if;",
            "if v.paid_at is not null then return v.id; end if; update orders set total = 1, paid_at = now();",
            "if v.state = 'paid' then return v.id; end if; update orders set state = 'paid';",
            "if v.name is not distinct from p_name then return v.id; end if; update orders set name = p_name;",
        ] {
            assert_eq!(why(body), [Why::Done], "{body}");
        }
        for body in ["if p_id is null then return; end if;", "if coalesce(array_length(p_ids, 1), 0) = 0 then return; end if;"] {
            assert_eq!(why(body), [Why::Nothing], "{body}");
        }
        for body in [
            "if auth.uid() is null then return; end if;",
            "if n is null then return null; end if;",
            "if a then return v.id; end if;",
            "if a then return jsonb_build_object('ok', true, 'state', 'open'); end if;",
            "select * into v from orders where id = p; if found then return v.id; end if;",
            "if v.state = 'lost' or v.state = 'paid' then return v.id; end if; update orders set state = 'paid';",
            "if v.state <> 'open' then return v.id; end if; update orders set state = 'paid';",
            "if a then ok := true; return; end if;",
            "if a then ok := false; end if; if b then return; end if;",
        ] {
            assert_eq!(why(body), [Why::Unsaid], "{body}");
        }
    }

    #[test]
    fn no_silent_return() {
        for body in [
            "if a then raise exception 'closed'; end if;\ninsert into lines values (1);",
            "if a then return 1; end if;\nreturn 2;",
            "update orders set a = 1;\nif not found then return null; end if;",
            "perform close_order(p);\nif a then return 1; end if;",
            "execute q;\nif a then return 1; end if;",
            "for r in select 1 loop\nif r.a then return 1; end if;\ninsert into lines values (1);\nend loop;",
            "if a then return next r; end if;\ninsert into lines values (1);",
            "insert into lines values (1);\nreturn 1;",
        ] {
            assert_eq!(returns(body), Vec::<String>::new(), "{body}");
        }
        assert_eq!(all("select 1; insert into lines values (1);"), Body::default());
    }

    #[test]
    fn hands_over_to_another_function() {
        let b = all("begin\nif a then return close_order(p); end if;\nif b then return 1; end if;\ninsert into lines values (1);\nend");
        assert_eq!((b.returns, b.hands_to), (vec![("b".to_string(), 3, Why::Told)], vec!["close_order".to_string()]));
        assert_eq!(all("begin\ninsert into lines values (1);\nreturn close_order(p);\nend").hands_to, Vec::<String>::new());
    }
}
