//! `--test-plan` as text and JSON.

use serde_json::{Value, json};

use super::coverage::State;
use super::paths::{Form, Kind as Point, PathPoint};
use super::{Item, Level, Meet, Plan, Seam, Test};
use crate::report::{BUILD, Changed, Report, SCHEMA, Skipped, VERSION};
use crate::scenarios::Need;
use crate::test_reach::Kind;

const GUIDE: &str = "Evidence from the source, not a list of tests to write. Take each expected result from the requirement, not from the code. \
A test that reaches a declaration may not take every path in it";
const NOT_KNOWN: &str = ": which ones it takes is not known without --coverage.";
const COVERED: &str = ". Coverage says that a path ran in some test, not that a test checked its result.";

impl Level {
    fn word(self) -> &'static str {
        match self {
            Level::Unit => "unit",
            Level::Component => "component",
            Level::Database => "database",
        }
    }
}

impl Form {
    fn word(self) -> &'static str {
        match self {
            Form::Component => "component",
            Form::Hook => "hook",
            Form::Code => "code",
            Form::Value => "value",
            Form::Sql => "sql",
            Form::Data => "data",
        }
    }
}

impl Seam {
    fn word(self) -> &'static str {
        match self {
            Seam::State => "shared state",
            Seam::Context => "context",
            Seam::Database(_) => "database",
            Seam::Endpoint => "endpoint",
            Seam::Code => "code",
        }
    }
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The first `limit`, and how many more there are.
pub(crate) fn some<S: AsRef<str>>(list: &[S], limit: usize) -> String {
    let mut out: Vec<String> = list.iter().take(limit).map(|s| s.as_ref().to_string()).collect();
    if list.len() > limit {
        out.push(format!("+{} more", list.len() - limit));
    }
    out.join(", ")
}

impl PathPoint {
    /// `if to < 0 returns`, `loop over items`.
    pub(super) fn label(&self) -> String {
        let t = &self.text;
        let given = self.gives.as_ref().map_or(String::new(), |g| format!(" {g}"));
        let ends = self.ends.map_or(String::new(), |e| format!("  → {e}{given}"));
        match self.kind {
            Point::If => format!("if {t}{ends}"),
            Point::Switch => format!("switch {t}: {}{}", self.cases.join(", "), if self.default_at.is_some() { ", default" } else { "; no default" }),
            Point::Loop => format!("loop {t}: none, one, several"),
            Point::Catch => format!("catch, when this fails: {t}{ends}"),
            Point::Default => format!("default {t}: given, left out"),
            Point::Ternary | Point::And => format!("when {t}"),
            Point::Or => format!("unless {t}"),
            Point::Fallback | Point::Compare => t.clone(),
        }
    }

    pub(super) fn json(&self) -> Value {
        json!({
            "kind": self.kind.word(),
            "text": self.text,
            "line": self.line,
            "parts": self.parts,
            "cases": self.cases,
            "has_default": (self.kind == Point::Switch).then_some(self.default_at.is_some()),
            "bounds": self.bounds.iter().map(|b| json!({ "left": b.left, "op": b.op, "right": b.right })).collect::<Vec<_>>(),
            "ends": self.ends,
            "returns": self.gives,
            "changed": self.changed,
            "coverage": self.taken.as_ref().map(|t| json!({ "state": t.state.word(), "missing": t.missing })),
        })
    }
}

impl Item {
    pub(super) fn id(&self, rep: &Report) -> String {
        let id = rep.decl_id(self.node);
        self.action.as_ref().map_or(id.clone(), |a| format!("{id}.{a}"))
    }

    /// Top-level code of a file.
    fn is_top(&self, rep: &Report) -> bool {
        rep.built.graph.node_name[self.node as usize] == waterline_core::INIT && self.form != Some(Form::Sql)
    }

    fn of(&self, k: Kind) -> impl Iterator<Item = &Test> {
        self.tests.iter().filter(move |t| t.kind == k)
    }

    fn text(&self, rep: &Report, all: bool) {
        let g = &rep.built.graph;
        let limit = |n: usize| if all { usize::MAX } else { n };
        let file = rep.file(g.node_file[self.node as usize]);
        let name = match &self.action {
            Some(a) => format!("{}.{a}", g.node_name[self.node as usize]),
            None if self.is_top(rep) => "(top-level code)".to_string(),
            None => g.node_name[self.node as usize].clone(),
        };
        println!("\n{}  {}", rep.b(&name), rep.d(&format!("{file}{}", self.line.map_or(String::new(), |l| format!(":{l}")))));
        let how = match self.form {
            None => "the source could not be read",
            _ if self.is_top(rep) => "it runs when the file loads: import the file",
            Some(Form::Component) => "a component: draw it",
            Some(Form::Hook) => "a hook: call it from a component",
            Some(Form::Code) => "plain code: call it",
            Some(Form::Value | Form::Data) => "a value",
            Some(Form::Sql) => "SQL: its paths are not read; run it in a database test",
        };
        println!("  {}  {}", rep.b(match self.level() {
            Some(Level::Component) => "Component",
            Some(Level::Database) => "Database",
            _ => "Unit",
        }), rep.d(how));
        if !self.parts.is_empty() {
            let names: Vec<&str> = self.parts.iter().map(|&p| g.node_name[p as usize].as_str()).collect();
            println!("    {}{}", rep.d(if self.parts_only { "changed only: " } else { "with " }), some(&names, limit(8)));
        }
        // With a diff, the paths in unchanged code are only counted.
        let shown: Vec<&PathPoint> = self.paths.iter().filter(|p| all || p.changed != Some(false)).collect();
        for p in shown.iter().take(limit(20)) {
            let taken = match &p.taken {
                None => String::new(),
                // For these the report knows one side only.
                Some(t) if t.state == State::Run => rep.d(match p.kind {
                    Point::Loop => "  ✓ entered",
                    Point::Catch => "  ✓ it failed",
                    Point::Default => "  ✓ left out",
                    _ => "  ✓ run",
                }),
                Some(t) if t.state == State::Not => rep.b("  ✗ not run"),
                Some(t) => rep.b(&format!("  ✗ never: {}", t.missing.join(", "))),
            };
            println!("    {}  {}{taken}", rep.d(&format!(":{}", p.line)), p.label());
            // A comparison that is the whole condition says its own edge.
            if !p.bounds.is_empty() {
                let edges: Vec<String> = p.bounds.iter().map(|b| format!("{} = {}", b.left, b.right)).collect();
                println!("         {}", rep.d(&format!("edge: {}", edges.join(", "))));
            }
        }
        if shown.len() > limit(20) {
            println!("    {}", rep.d(&format!("+{} more (--all lists them)", shown.len() - 20)));
        }
        if shown.len() < self.paths.len() {
            println!("    {}", rep.d(&format!("+{} in unchanged lines (--all lists them)", self.paths.len() - shown.len())));
        } else if self.paths.is_empty() && self.form != Some(Form::Sql) && self.level().is_some() {
            println!("    {}", rep.d(if self.helpers.is_empty() { "no condition: one way through" } else { "no condition of its own" }));
        }
        super::callbacks::text(rep, &self.helpers, all);
        for p in self.by_position.iter().filter(|p| all || p.changed != Some(false)).take(limit(4)) {
            println!("    {}  {}", rep.d(&format!(":{}", p.line)), p.text());
        }
        let own = g.node_file[self.node as usize];
        for l in super::returns::lines(rep, own, self.returns.iter(), limit(8), all) {
            println!("    {l}");
        }
        self.tests_text(rep, Kind::Direct, "tested by", limit(4), limit(8));
        if self.of(Kind::Direct).next().is_none() {
            let at = match self.beside.as_slice() {
                [] => String::new(),
                [f, ..] => format!("; {} tests other code of this file", rep.file(*f)),
            };
            println!("    {}", rep.b(&format!("no test uses it directly{at}")));
        }
        self.saves.text(rep, g.node_file[self.node as usize], all);
        super::saved_by::text(rep, &self.saved_by, all);
        super::overwrites::text(rep, self.node, &self.overwrites, all);
        crate::actions::results::late::text(rep, &self.late, all);
        super::merges::text(rep, &self.mixed, all);
        if self.tests.iter().any(|t| t.kind != Kind::Direct) || !self.meets.is_empty() || self.further > 0 {
            println!("  {}", rep.b("Integration"));
            for m in self.meets.iter().take(limit(8)) {
                println!("    {}", self.meet_text(rep, m));
            }
            if self.meets.len() > limit(8) {
                println!("    {}", rep.d(&format!("+{} more (--all lists them)", self.meets.len() - 8)));
            }
            self.tests_text(rep, Kind::Integration, "reached by", limit(3), limit(3));
            let mocked: Vec<&str> = self.of(Kind::Mocked).map(|t| rep.file(t.file)).collect();
            if !mocked.is_empty() {
                println!("    replaced by a mock in {}", some(&mocked, limit(3)));
            }
            if self.further > 0 {
                println!("    {}", rep.d(&format!("{} further away (--all looks at them)", count(self.further, "test file"))));
            }
        }
    }

    fn tests_text(&self, rep: &Report, k: Kind, head: &str, limit: usize, cases: usize) {
        // A test further away than one step has no cases to show: its name is enough.
        let (tests, far): (Vec<&Test>, Vec<&Test>) = self.of(k).partition(|t| k == Kind::Direct || t.cases.is_some());
        for t in tests.iter().take(limit) {
            let via = t.via.map_or(String::new(), |v| format!("  via {}", rep.decl_id(v)));
            // A long way has a condition at every step: the first ones are enough to see that it hangs on some.
            let needs: Vec<String> = t.needs.iter().map(Need::text).collect();
            let needs = if needs.is_empty() { String::new() } else { format!("  only {}", some(&needs, 2)) };
            println!("    {head} {}{}", rep.file(t.file), rep.d(&format!("{via}{needs}")));
            let Some(list) = &t.cases else { continue };
            for c in list.iter().take(cases) {
                println!("      {}  {}{}", rep.d(&format!(":{}", c.line)), c.title, if c.skipped { rep.d("  (skipped)") } else { String::new() });
            }
            if list.len() > cases {
                println!("      {}", rep.d(&format!("+{}", count(list.len() - cases, "more case"))));
            }
            if list.is_empty() && k == Kind::Direct {
                println!("      {}", rep.d(&match &self.action {
                    Some(a) => format!("no case names {a}"),
                    None => "no case that uses it was found".to_string(),
                }));
            }
        }
        if tests.len() > limit {
            println!("    {}", rep.d(&format!("+{} (--all lists them)", count(tests.len() - limit, "more test file"))));
        }
        if !far.is_empty() {
            println!("    {head} {}  {}", some(&far.iter().map(|t| rep.file(t.file)).collect::<Vec<_>>(), limit), rep.d("through more code"));
        }
    }

    fn meet_text(&self, rep: &Report, m: &Meet) -> String {
        let near = |n: usize| if n == 1 { "the 1 test looked at".to_string() } else { format!("all {n} tests looked at") };
        let state = match m.seam {
            Seam::Database(_) | Seam::Endpoint if m.own_tests.is_empty() => rep.b("no test uses it itself"),
            Seam::Database(_) | Seam::Endpoint => {
                format!("its own tests are {}", some(&m.own_tests.iter().map(|&f| rep.file(f)).collect::<Vec<_>>(), 2))
            }
            _ => {
                let mocked = some(&m.mocked.iter().map(|&i| rep.file(self.tests[i].file)).collect::<Vec<_>>(), 2);
                let packages: std::collections::BTreeSet<&String> = m.without.iter().flat_map(|(_, p)| p).collect();
                let packages = some(&packages.into_iter().collect::<Vec<_>>(), 2);
                match (m.unmocked.len(), m.mocked.len()) {
                    (0, 0) if m.without.is_empty() => rep.b("no test reaches both"),
                    (0, 0) => format!("run by {}, with {packages} mocked", near(m.without.len())),
                    (n, k) if !m.without.is_empty() => {
                        let mut parts = Vec::new();
                        if k > 0 {
                            parts.push(format!("mocked in {mocked}"));
                        }
                        parts.push(format!("run with {packages} mocked by {}", m.without.len()));
                        if n > 0 {
                            parts.push(format!("left real by {n}"));
                        }
                        parts.join("; ")
                    }
                    (n, 0) => format!("left real by {}", near(n)),
                    (0, n) => rep.b(&format!("mocked by {}: {mocked}", near(n))),
                    (n, _) => format!("mocked in {mocked}; left real by {n}"),
                }
            }
        };
        format!("meets {}  {}", rep.decl_id(m.node), rep.d(&format!("{}: ", m.seam.word())) + &state)
    }

    fn json(&self, rep: &Report, all: bool) -> Value {
        let limit = |n: usize| if all { usize::MAX } else { n };
        // As in the text: with a diff, the paths in unchanged code are only counted.
        let paths: Vec<&PathPoint> = self.paths.iter().filter(|p| all || p.changed != Some(false)).collect();
        let file = |t: usize| json!(rep.file(self.tests[t].file));
        json!({
            "id": self.id(rep),
            "file": rep.file(rep.built.graph.node_file[self.node as usize]),
            "line": self.line,
            "parts": self.parts.iter().map(|&p| rep.decl_id(p)).collect::<Vec<_>>(),
            "parts_only": self.parts_only,
            "form": self.form.map(Form::word),
            "level": self.level().map(Level::word),
            "paths": paths.iter().map(|p| p.json()).collect::<Vec<_>>(),
            "paths_unchanged": self.paths.len() - paths.len(),
            "callbacks": super::callbacks::json(rep, &self.helpers),
            "by_position": self.by_position.iter().filter(|p| all || p.changed != Some(false)).map(|p| p.json()).collect::<Vec<_>>(),
            "saves": self.saves.json(rep),
            "downloads": self.saves.downloads_json(),
            "skips": self.saves.skips_json(),
            "overwrites": super::overwrites::json(rep, &self.overwrites),
            "late_answers": crate::actions::results::late::json(rep, &self.late),
            "mixed_by_merge": super::merges::json(rep, &self.mixed),
            "saved_by": super::saved_by::json(rep, &self.saved_by.list),
            "saved_by_stopped": self.saved_by.far.iter().map(|k| super::saved_by::id(rep, k)).collect::<Vec<_>>(),
            "returns_unsaved": super::returns::json(rep, &self.returns),
            "tests": self.tests.iter().map(|t| json!({
                "file": rep.file(t.file),
                "reach": match t.kind { Kind::Direct => "direct", Kind::Integration => "integration", Kind::Mocked => "mocked" },
                "via": t.via.map(|v| rep.decl_id(v)),
                "mock": t.mock.map(|m| rep.decl_id(m)),
                "needs": t.needs.iter().take(limit(3)).map(Need::json).collect::<Vec<_>>(),
                "needs_more": t.needs.len().saturating_sub(limit(3)),
                "cases": t.cases.as_ref().map(|l| l.iter().take(limit(20)).map(|c| json!({ "title": c.title, "line": c.line, "skipped": c.skipped })).collect::<Vec<_>>()),
                "cases_more": t.cases.as_ref().map_or(0, |l| l.len().saturating_sub(limit(20))),
            })).collect::<Vec<_>>(),
            "further": self.further,
            "beside": self.beside.iter().map(|&f| rep.file(f)).collect::<Vec<_>>(),
            "meets": self.meets.iter().map(|m| json!({
                "id": rep.decl_id(m.node),
                "kind": m.seam.word(),
                "object": match m.seam { Seam::Database(k) => Some(k.word()), _ => None },
                "unmocked": m.unmocked.iter().map(|&t| file(t)).collect::<Vec<_>>(),
                "mocked": m.mocked.iter().map(|&t| file(t)).collect::<Vec<_>>(),
                "without": m.without.iter().map(|(t, p)| json!({ "file": file(*t), "packages": p })).collect::<Vec<_>>(),
                "own_tests": m.own_tests.iter().map(|&f| rep.file(f)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }
}

impl Plan {
    fn guide(&self) -> String {
        format!("{GUIDE}{}", if self.covered.is_some() { COVERED } else { NOT_KNOWN })
    }

    /// The declarations that save over the network.
    fn run_twice(&self, rep: &Report) -> Vec<String> {
        self.items.iter().filter(|i| i.saves.network).map(|i| i.id(rep)).collect()
    }

    pub fn text(&self, rep: &Report, all: bool) {
        println!("{}", rep.b(&format!("Test plan · {}", count(self.items.len(), "declaration"))));
        let few = if all { usize::MAX } else { 5 };
        let values: Vec<&Item> = self.items.iter().filter(|i| i.form == Some(Form::Value)).collect();
        let data: Vec<&Item> = self.items.iter().filter(|i| i.form == Some(Form::Data)).collect();
        for it in self.items.iter().filter(|i| !matches!(i.form, Some(Form::Value | Form::Data))) {
            it.text(rep, all);
        }
        if !values.is_empty() {
            let ids: Vec<String> = values.iter().map(|i| i.id(rep)).collect();
            println!("\n{}  {}", rep.b("Values: nothing in them runs, so test what uses them"), some(&ids, few));
        }
        if !data.is_empty() {
            let ids: Vec<String> = data.iter().map(|i| i.id(rep)).collect();
            println!("\n{}  {}", rep.b("Data: a JSON file has no paths, so test what reads it"), some(&ids, few));
        }
        if !self.types.is_empty() {
            let ids: Vec<String> = self.types.iter().map(|&n| rep.decl_id(n)).collect();
            println!("\n{}  {}", rep.b("Types only: run the type check"), some(&ids, few));
        }
        if self.items.is_empty() && self.types.is_empty() {
            println!("  Nothing here to test: no declaration changed.");
            return;
        }
        super::same_answer::text(rep, &self.same_answer, all);
        super::same_answer::gained_text(rep, &self.new_answer, all);
        crate::data_view::same::text(rep, &self.same_data, all);
        self.private.text(rep, all);
        println!("\n{}", rep.b("End to end"));
        if self.screens.is_empty() && self.layouts == 0 {
            println!("  runs on no screen that waterline can see");
        }
        if !self.screens.is_empty() {
            let urls: Vec<String> = self.screens.iter().map(|&(s, later)| {
                let url = &rep.built.graph.screens[s as usize].url;
                if later { format!("{url} (on an event)") } else { url.clone() }
            }).collect();
            println!("  runs on {}: {}", count(self.screens.len(), "screen"), some(&urls, few));
        }
        if self.layouts > 0 {
            println!("  drawn by {}", count(self.layouts, "shared layout"));
        }
        self.playwright.text(rep, all, "  ", few);
        self.end_to_end.text(rep, all, self.screens.len());
        self.guards.text(rep, all);
        println!("\n{}", rep.b("Before you rely on the tests"));
        self.risk.text(rep, &self.items, few);
        super::steps::run_twice(rep, &self.run_twice(rep), few);
        crate::data_view::later::text(rep, &self.sent_later, all);
        if let Some(r) = &self.removed {
            crate::data_view::removed::text(rep, r, all);
        }
        super::packages::text(rep, &self.packages, &self.items, few);
        super::device::text(rep, &self.device, few);
        super::old_copies::text(rep, &self.old_copies, few);
        super::realtime::text(rep, &self.realtime, few);
        if let Some(c) = &self.covered {
            println!("\n{}  {}", rep.b("Coverage"), rep.d(&format!("known for {} of {}", c.files.len(), count(c.files.len() + c.missing.len() + c.stale.len(), "file"))));
            if !c.missing.is_empty() {
                println!("  not in the report: {}", some(&c.missing, few));
            }
            if !c.stale.is_empty() {
                println!("  changed after the report, so not used: {}. Run the tests with coverage again", some(&c.stale, few));
            }
        }
        println!("\n{}", rep.d(&self.guide()));
    }

    pub fn json(&self, rep: &Report, changed: &[Changed], skipped: &[Skipped], all: bool) -> Value {
        let g = &rep.built.graph;
        json!({
            "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
            "commit": rep.commit,
            "changed": changed.iter().map(|c| json!({ "file": c.file, "names": c.names, "note": c.note })).collect::<Vec<_>>(),
            "plan": self.items.iter().map(|i| i.json(rep, all)).collect::<Vec<_>>(),
            "types": self.types.iter().map(|&n| rep.decl_id(n)).collect::<Vec<_>>(),
            "screens": self.screens.iter().map(|&(s, later)| json!({ "url": g.screens[s as usize].url, "later": later })).collect::<Vec<_>>(),
            "layouts": self.layouts,
            "playwright": self.playwright.json(rep),
            "end_to_end": self.end_to_end.json(rep),
            "guards": self.guards.json(rep),
            "same_answer": super::same_answer::json(rep, &self.same_answer),
            "new_answer": super::same_answer::gained_json(rep, &self.new_answer),
            "same_data": crate::data_view::same::json(rep, &self.same_data),
            "sent_later": crate::data_view::later::json(rep, &self.sent_later),
            "removes": self.removed.as_ref().map_or(json!([]), |r| crate::data_view::removed::json(rep, r)),
            "private": self.private.json(rep),
            "risk": self.risk.json(rep, &self.items),
            "run_twice": self.run_twice(rep),
            "mocked_packages": self.packages.iter().map(|p| p.json(rep)).collect::<Vec<_>>(),
            "device_checks": self.device.iter().map(|c| c.json(rep)).collect::<Vec<_>>(),
            "old_copies": super::old_copies::json(rep, &self.old_copies),
            "realtime": super::realtime::json(rep, &self.realtime),
            "skipped": skipped.iter().map(|s| json!({ "file": s.file, "reason": s.reason })).collect::<Vec<_>>(),
            "coverage": self.covered.as_ref().map(|c| json!({ "files": c.files, "missing": c.missing, "stale": c.stale })),
            "guide": self.guide(),
        })
    }
}
