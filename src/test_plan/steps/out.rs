//! The steps of a save as text and JSON.

use serde_json::{Value, json};

use super::{Save, Saves, Sequence, Step};
use crate::report::Report;
use crate::test_plan::out::some;
use crate::test_plan::returns;
use crate::test_plan::saves::How;

impl Save {
    /// `update orders`, `POST /api/pay`, `setItem cart on the device`.
    fn text(&self) -> String {
        let w = &self.write;
        let to = w.target.as_deref();
        match &w.how {
            How::Rpc(_) => format!("call {}{}", to.unwrap_or("a database function"), if self.sure { "" } else { ", which may save" }),
            How::Invoke(_) => format!("call {}, which may save", to.unwrap_or("an endpoint")),
            How::Device => format!("{}{} on the device", w.verb, to.map_or(String::new(), |t| format!(" {t}"))),
            How::Database => format!("{} {}", w.verb, to.unwrap_or("the database")),
            How::Send => to.map_or(w.verb.clone(), |t| format!("{} {t}", w.verb)),
        }
    }

    /// `upsert orders by id`.
    fn by_key(&self) -> String {
        format!("{} by {}", self.text(), self.key.as_deref().unwrap_or("its key"))
    }

    /// The same as a thing that stays: `the update of orders`.
    fn noun(&self) -> Option<String> {
        let to = self.write.target.as_deref().filter(|_| self.write.how == How::Database)?;
        let word = match self.write.verb.as_str() {
            v @ ("update" | "upsert") => format!("{v} of"),
            v @ "insert" => format!("{v} into"),
            v @ "delete" => format!("{v} from"),
            _ => return None,
        };
        Some(format!("the {word} {to}"))
    }
}

fn lines(steps: &[Step], of: impl Iterator<Item = usize>) -> String {
    let mut all: Vec<u32> = of.map(|i| steps[i].line).collect();
    all.dedup();
    let all: Vec<String> = all.iter().map(|l| format!(":{l}")).collect();
    match all.as_slice() {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        l => l.concat(),
    }
}

impl Step {
    fn what(&self, rep: &Report, own: u32) -> String {
        let mut names: Vec<String> = Vec::new();
        for s in &self.saves {
            let t = s.text();
            if !names.contains(&t) {
                names.push(t);
            }
        }
        let what = some(&names, if self.transaction { 4 } else { 2 });
        let Some(f) = &self.through else { return if self.transaction { format!("{what}  (one transaction)") } else { what } };
        let first = &self.saves[0];
        let at = if first.file == own { format!(":{}", first.line) } else { format!("{}:{}", rep.file(first.file), first.line) };
        format!("{f}: {what} ({at})")
    }

    /// What is left behind when this step fails.
    fn left(&self, rep: &Report, own: u32, steps: &[Step]) -> Option<String> {
        if self.after_failure {
            return Some("only after a failure".into());
        }
        let mut stay = Vec::new();
        if self.looped {
            stay.push("what was saved for earlier items".to_string());
        }
        if let [(i, sure)] = self.stays.as_slice() {
            let s = &steps[*i];
            let noun = match s.saves.as_slice() {
                [one] => one.noun(),
                _ => None,
            };
            let at = s.line;
            stay.push(noun.map_or(format!("what :{at} saved"), |n| format!("{n} at :{at}")) + if *sure { "" } else { ", if it ran," });
        } else if self.stays.len() > 3 {
            stay.push(format!("what {} earlier steps saved", self.stays.len()));
        } else if !self.stays.is_empty() {
            stay.push(format!("what {} saved", lines(steps, self.stays.iter().map(|s| s.0))));
        }
        let mut out = Vec::new();
        if !stay.is_empty() {
            let verb = if stay.len() == 1 { "stays" } else { "stay" };
            let undo = if self.undone_by.is_empty() { String::new() } else { format!(", unless {} {} it", lines(steps, self.undone_by.iter().copied()), if self.undone_by.len() == 1 { "undoes" } else { "undo" }) };
            let on = self.goes_on.as_ref().map_or(String::new(), |g| {
                let still = if g.sure { ", and the later items are still sent" } else { ", and the later items may still be sent" };
                match (&g.by, g.line) {
                    (Some((f, _)), None) => format!("{still}, as nothing in {f} checks its result"),
                    (Some((f, file)), Some(l)) => {
                        let at = if *file == own { format!(":{l}") } else { format!("{}:{l}", rep.file(*file)) };
                        format!("{still} ({f} {} after a failure, {at})", if g.sure { "returns" } else { "can return" })
                    }
                    (None, _) if g.unchecked => format!("{still}, as nothing checks its result"),
                    (None, Some(l)) => format!("{still} (:{l})"),
                    (None, None) if !g.sure => format!("; whether the later items are still sent is not clear from {}", self.through.as_deref().unwrap_or("the source")),
                    (None, None) => still.into(),
                }
            });
            out.push(format!("if this fails, {} {verb}{undo}{on}", stay.join(" and ")));
        }
        if !self.together.is_empty() {
            // Two on one line are told apart by what they do.
            let same = self.together.iter().any(|&i| steps[i].line == self.line);
            let others = if same { some(&self.together.iter().map(|&i| steps[i].saves[0].text()).collect::<Vec<_>>(), 2) } else { lines(steps, self.together.iter().copied()) };
            out.push(format!("runs at the same time as {others}: one can fail and the other stay"));
        }
        (!out.is_empty()).then(|| out.join("; "))
    }
}

impl Sequence {
    fn text(&self, rep: &Report, own: u32, limit: usize) {
        let n = self.steps.iter().filter(|s| !s.after_failure).count();
        let name = match (&self.name, self.nested) {
            (_, false) => String::new(),
            (Some(n), _) => format!("  {n} :{}", self.line),
            (None, _) => format!("  the function at :{}", self.line),
        };
        let head = match n {
            1 if self.steps.iter().any(|s| s.looped) => "Saves once per item".to_string(),
            1 => "Saves".into(),
            _ => format!("Saves in {n} steps"),
        };
        println!("  {}{}", rep.b(&head), rep.d(&name));
        for s in self.steps.iter().take(limit) {
            let left = s.left(rep, own, &self.steps);
            let mut returns: Vec<String> = Vec::new();
            // Of several calls in one step, which one.
            let of = |c: &Save| c.write.target.as_ref().filter(|_| s.saves.len() > 1).map_or(String::new(), |t| format!("{t} "));
            for r in s.saves.iter().flat_map(|c| c.returns.iter().map(move |r| of(c) + &r.text(rep, own))) {
                if !returns.contains(&r) {
                    returns.push(r);
                }
            }
            // A single remark stands on the line of the step.
            let beside = match (&left, returns.as_slice()) {
                (None, [_]) => returns.pop(),
                _ => left,
            };
            println!("    {}  {}{}", rep.d(&format!(":{}", s.line)), s.what(rep, own), beside.map_or(String::new(), |l| format!("   {}", rep.d(&l))));
            let few = limit.min(3);
            for r in returns.iter().take(few) {
                println!("         {}", rep.d(r));
            }
            if returns.len() > few {
                println!("         {}", rep.d(&format!("+{} more returns without saving (--all lists them)", returns.len() - few)));
            }
        }
        if self.steps.len() > limit {
            println!("    {}", rep.d(&format!("+{} more (--all lists them)", self.steps.len() - limit)));
        }
    }
}

impl Saves {
    pub fn text(&self, rep: &Report, own: u32, all: bool) {
        let limit = |n: usize| if all { usize::MAX } else { n };
        for d in self.downloads.iter().take(limit(3)) {
            let name = d.function.as_ref().map_or(String::new(), |f| format!("  {f}"));
            println!("  {}{}", rep.b("Loads page by page"), rep.d(&name));
            println!("    {}  {}", rep.d(&format!(":{}", d.line)), rep.d(&format!("nothing is kept until :{}, so a failure on a later page starts again from the first", d.kept)));
        }
        if self.downloads.len() > limit(3) {
            println!("    {}", rep.d(&format!("+{} more downloads (--all lists them)", self.downloads.len() - 3)));
        }
        for s in self.sequences.iter().take(limit(3)) {
            s.text(rep, own, limit(8));
        }
        if self.sequences.len() > limit(3) {
            println!("    {}", rep.d(&format!("+{} more functions that save in steps (--all lists them)", self.sequences.len() - 3)));
        }
    }

    pub fn downloads_json(&self) -> Value {
        json!(self.downloads.iter().map(|d| json!({ "function": d.function, "line": d.line, "kept_at": d.kept })).collect::<Vec<_>>())
    }

    pub fn json(&self, rep: &Report) -> Value {
        let steps = |s: &Sequence| {
            s.steps
                .iter()
                .map(|t| {
                    json!({
                        "line": t.line,
                        "through": t.through,
                        "saves": t.saves.iter().map(|s| json!({
                            "what": s.text(), "target": s.write.target, "file": rep.file(s.file), "line": s.line, "sure": s.sure,
                            "returns_unsaved": returns::json(rep, &s.returns),
                        })).collect::<Vec<_>>(),
                        "stays": t.stays.iter().map(|&(i, sure)| json!({ "line": s.steps[i].line, "sure": sure })).collect::<Vec<_>>(),
                        "looped": t.looped,
                        "goes_on": t.goes_on.as_ref().map(|g| json!({
                            "line": g.line, "unchecked": g.unchecked, "sure": g.sure,
                            "by": g.by.as_ref().map(|(f, file)| json!({ "function": f, "file": rep.file(*file) })),
                        })),
                        "together": t.together.iter().map(|&i| s.steps[i].line).collect::<Vec<_>>(),
                        "transaction": t.transaction,
                        "after_failure": t.after_failure,
                        "undone_by": t.undone_by.iter().map(|&i| s.steps[i].line).collect::<Vec<_>>(),
                    })
                })
                .collect::<Vec<_>>()
        };
        json!(self.sequences.iter().map(|s| json!({ "function": s.name, "line": s.line, "steps": steps(s) })).collect::<Vec<_>>())
    }
}

/// One line for the whole change: the declarations (by id) that save over the network without a key that comes from
/// outside. Then the ones whose saves all have one.
pub fn run_twice(rep: &Report, ids: &[String], safe: &[(String, &Saves)], few: usize) {
    if !ids.is_empty() {
        println!("  Safe to run twice? {}", some(ids, few));
        println!("    {}", rep.d("a save over the network can succeed while its answer is lost, and is then tried again"));
    }
    if !safe.is_empty() {
        let safe: Vec<String> = safe.iter().map(|(id, s)| format!("{id} ({})", some(&s.keyed.iter().map(Save::by_key).collect::<Vec<_>>(), 2))).collect();
        println!("  Safe to run twice: {}", some(&safe, few));
        println!("    {}", rep.d("the key comes from outside, so a second run with the same input adds nothing"));
    }
}

pub fn run_twice_json(rep: &Report, safe: &[(String, &Saves)]) -> Value {
    let keys = |s: &Saves| s.keyed.iter().map(|k| json!({ "what": k.text(), "target": k.write.target, "key": k.key, "file": rep.file(k.file), "line": k.line })).collect::<Vec<_>>();
    json!(safe.iter().map(|(id, s)| json!({ "id": id, "saves": keys(s) })).collect::<Vec<_>>())
}
