//! Requests that were not needed: the same read again although nothing was saved in between, and one request for each
//! item of a list where one could ask for all.

use std::collections::BTreeMap;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use globset::GlobSet;
use serde::Deserialize;
use serde_json::{Value, json};

use super::compare::{Count, What};
use super::database::{self, Database, Touches};
use super::stack::{self, Frame};
use super::{Event, Process, count};

/// The same read later than this is a refresh, not a repeat.
const AGAIN: f64 = 5_000.0;
/// This many alike, one after another, are a loop. Fewer are often a page that shows a few things.
const LOOP: usize = 5;
/// A loop goes on when the next one starts this soon after the last one ended.
const PAUSE: f64 = 1_000.0;
/// No save takes longer than this.
const LONG: f64 = 60_000.0;
/// Code that asks for this many different paths is a helper that others ask through.
const HELPER: usize = 3;

#[derive(Deserialize)]
pub struct Request {
    method: String,
    origin: String,
    path: String,
    query: Vec<String>,
    #[serde(default)]
    embeds: Vec<String>,
    key: Option<String>,
    #[serde(default)]
    lists: Vec<List>,
    #[serde(default)]
    graphql: bool,
    test: Option<String>,
    stack: Vec<String>,
    start: f64,
    end: f64,
    status: Option<u16>,
    /// Sent by a page, not by the process that opened it.
    #[serde(default)]
    page: bool,
}

/// Several values sent at once, such as ids.
#[derive(Deserialize, Clone)]
struct List {
    name: String,
    n: usize,
    hash: String,
}

impl Request {
    pub fn stack(&self) -> &[String] {
        &self.stack
    }
}

/// A kind of request and the code that sends it.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Kind {
    method: String,
    path: String,
    query: Vec<String>,
    code: Vec<Frame>,
}

#[derive(Default)]
struct Again {
    /// How many were not needed, and the most in one test or process.
    times: usize,
    most: usize,
    /// Of these, sent before the first one had its answer.
    together: usize,
    ms: f64,
}

#[derive(Default)]
struct Loop {
    runs: usize,
    most: usize,
    sent: usize,
    /// Whether the next one waited for the one before.
    one_by_one: bool,
    ms: f64,
}

pub struct Found {
    pub total: usize,
    /// Sent by the tests themselves, or by the script that opens the pages: these are not judged.
    by_tests: usize,
    /// Sent as POST and not known to only read, so they count as saves.
    unclear: usize,
    again: Vec<(Kind, Again)>,
    loops: Vec<(Kind, Loop)>,
}

/// One request with what is worked out once.
struct Seen<'a> {
    r: &'a Request,
    kind: Kind,
    read: bool,
    /// None: not known.
    touches: Option<Touches>,
}

/// Whether any request asks a database whose functions the migrations tell.
pub fn asks_database(processes: &[Process]) -> bool {
    processes.iter().flat_map(|p| &p.events).any(|e| matches!(e, Event::Request(r) if database::is_asked(&r.path)))
}

pub fn find(root: &Path, processes: &[Process], reads: &GlobSet, mut database: Option<Database>) -> Found {
    let (mut total, mut by_tests, mut unclear) = (0, 0, 0);
    let (mut again, mut loops) = (BTreeMap::new(), BTreeMap::new());
    let mut codes = callers(root, processes).into_iter();
    for p in processes {
        // Each test starts anew: what an earlier one asked for says nothing.
        let mut scopes: BTreeMap<Option<&str>, Vec<Seen>> = BTreeMap::new();
        let opens_pages = p.events.iter().any(|e| matches!(e, Event::Request(r) if r.page));
        for e in &p.events {
            let Event::Request(r) = e else { continue };
            total += 1;
            // What drives a browser is not the app, whatever its files are called.
            let Some(code) = codes.next().flatten().filter(|_| r.page || !opens_pages) else {
                by_tests += 1;
                continue;
            };
            let touches = database.as_mut().and_then(|d| d.touches(&r.method, &r.path, &r.embeds));
            let read = matches!(r.method.as_str(), "GET" | "HEAD" | "OPTIONS")
                || r.graphql
                || reads.is_match(&r.path)
                || touches.as_ref().is_some_and(|t| t.saves.is_empty());
            unclear += usize::from(!read && r.method == "POST" && touches.is_none());
            let kind = Kind { method: r.method.clone(), path: shape(&r.path), query: r.query.clone(), code };
            scopes.entry(r.test.as_deref()).or_default().push(Seen { r, kind, read, touches });
        }
        for mut seen in scopes.into_values() {
            seen.sort_by(|a, b| a.r.start.total_cmp(&b.r.start));
            find_again(&seen, &mut again);
            find_loops(&seen, &mut loops);
        }
    }
    let (mut again, mut loops): (Vec<_>, Vec<_>) = (again.into_iter().collect(), loops.into_iter().collect());
    again.sort_by_key(|(_, a): &(Kind, Again)| std::cmp::Reverse(a.times));
    loops.sort_by_key(|(_, l): &(Kind, Loop)| std::cmp::Reverse(l.most));
    Found { total, by_tests, unclear, again, loops }
}

/// The code behind each request, in their order, from the first function that is not a helper. None: a test sent it.
fn callers(root: &Path, processes: &[Process]) -> Vec<Option<Vec<Frame>>> {
    let requests = processes.iter().flat_map(|p| &p.events).filter_map(|e| if let Event::Request(r) = e { Some(r) } else { None });
    let (mut codes, paths): (Vec<_>, Vec<_>) = requests.map(|r| (stack::app(root, &r.stack), shape(&r.path))).unzip();
    let mut asked: HashMap<(&str, u32), HashSet<&str>> = HashMap::default();
    for (code, path) in codes.iter().zip(&paths) {
        for f in code.iter().flatten() {
            asked.entry((&f.file, f.line)).or_default().insert(path);
        }
    }
    let helpers: HashSet<(String, u32)> = asked.into_iter().filter(|(_, paths)| paths.len() >= HELPER).map(|((file, line), _)| (file.to_string(), line)).collect();
    for code in codes.iter_mut().flatten() {
        let first = code.iter().position(|f| !helpers.contains(&(f.file.clone(), f.line)));
        // With helpers alone, the outermost one says most.
        code.drain(..first.unwrap_or(code.len().saturating_sub(1)));
        code.truncate(4);
    }
    codes
}

fn find_again(seen: &[Seen], out: &mut BTreeMap<Kind, Again>) {
    let mut last: HashMap<&str, &Request> = HashMap::default();
    let mut here: HashMap<&Kind, usize> = HashMap::default();
    let mut saves: Vec<&Seen> = Vec::new();
    for s in seen {
        if !s.read {
            saves.push(s);
            continue;
        }
        let Some(before) = s.r.key.as_deref().and_then(|k| last.insert(k, s.r)) else { continue };
        // A request that failed is sent again for a reason.
        let failed = before.status.is_none_or(|s| s >= 400);
        let mut since = saves.iter().rev().take_while(|w| w.r.start > before.start - LONG).filter(|w| w.r.end > before.start);
        if failed || s.r.start - before.end > AGAIN || since.any(|w| explains(w, s)) {
            continue;
        }
        let a = out.entry(s.kind.clone()).or_default();
        a.times += 1;
        a.together += usize::from(s.r.start < before.end);
        a.ms += s.r.end - s.r.start;
        let n = here.entry(&s.kind).or_default();
        *n += 1;
        a.most = a.most.max(*n);
    }
}

/// Whether a read can have another answer after this save: always, unless both are known and share no table.
fn explains(save: &Seen, read: &Seen) -> bool {
    save.r.origin == read.r.origin
        && match (&save.touches, &read.touches) {
            (Some(s), Some(r)) => !s.saves.is_disjoint(&r.reads),
            _ => true,
        }
}

fn find_loops(seen: &[Seen], out: &mut BTreeMap<Kind, Loop>) {
    let mut kinds: BTreeMap<&Kind, Vec<&Request>> = BTreeMap::new();
    for s in seen {
        // One page after another has to wait: the next address is in the answer.
        let paged = s.kind.query.iter().any(|q| matches!(q.as_str(), "page" | "offset" | "cursor" | "after" | "before" | "page_token" | "pageToken"));
        if !paged {
            kinds.entry(&s.kind).or_default().push(s.r);
        }
    }
    for (kind, all) in kinds {
        let mut run: Vec<&Request> = Vec::new();
        let mut end = f64::MIN;
        for r in all.into_iter().map(Some).chain([None]) {
            if let Some(r) = r.filter(|r| run.is_empty() || r.start - end < PAUSE) {
                // The same one again is not the next item.
                if r.key.is_none() || run.iter().all(|x| x.key != r.key) {
                    run.push(r);
                }
                end = end.max(r.end);
                continue;
            }
            if run.len() >= LOOP && !in_batches(&run) {
                let l = out.entry(kind.clone()).or_default();
                l.runs += 1;
                l.sent += run.len();
                l.one_by_one |= run.windows(2).all(|w| w[1].start >= w[0].end);
                l.most = l.most.max(run.len());
                l.ms += end - run[0].start;
            }
            run.clear();
            if let Some(r) = r {
                end = r.end;
                run.push(r);
            }
        }
    }
}

/// Whether each asks for many others at once: that is how a long list should be loaded. The list has to change from one to the
/// next, since a fixed one, such as the columns, says nothing.
fn in_batches(run: &[&Request]) -> bool {
    let lists = |r: &Request| r.lists.iter().filter(|l| l.n >= LOOP).map(|l| (l.name.clone(), l.hash.clone())).collect::<Vec<_>>();
    run.windows(2).all(|w| {
        let next = lists(w[1]);
        // The last batch can be short.
        lists(w[0]).iter().any(|(name, hash)| next.iter().find(|n| n.0 == *name).is_none_or(|n| n.1 != *hash))
    })
}

/// `/orders/17/lines` as `/orders/:id/lines`.
fn shape(path: &str) -> String {
    let is_id = |s: &str| {
        let digits = s.bytes().filter(u8::is_ascii_digit).count();
        !s.is_empty() && (digits == s.len() || (s.len() >= 16 && digits >= 2 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))))
    };
    path.split('/').map(|s| if is_id(s) { ":id" } else { s }).collect::<Vec<_>>().join("/")
}

impl Kind {
    fn text(&self) -> String {
        let query = if self.query.is_empty() { String::new() } else { format!("?{}", self.query.join("&")) };
        format!("{} {}{query}", self.method, self.path)
    }

    fn json(&self) -> Value {
        json!({ "method": self.method, "path": self.path, "query": self.query, "code": self.code.iter().map(Frame::json).collect::<Vec<_>>() })
    }

    fn print_code(&self) {
        match &self.code[..] {
            [] => println!("      sent by code outside the repo's files"),
            code => code.iter().enumerate().for_each(|(i, f)| println!("      {}{}", if i == 0 { "" } else { "from " }, f.text())),
        }
    }
}

impl Found {
    pub fn json(&self) -> Value {
        let with = |k: &Kind, more: Value| {
            let mut v = k.json();
            v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            v
        };
        json!({
            "total": self.total,
            "by_tests": self.by_tests,
            "unclear": self.unclear,
            "again": self.again.iter().map(|(k, a)| with(k, json!({ "times": a.times, "most": a.most, "together": a.together, "ms": a.ms.round() }))).collect::<Vec<_>>(),
            "loops": self.loops.iter().map(|(k, l)| with(k, json!({ "runs": l.runs, "most": l.most, "one_by_one": l.one_by_one, "ms": l.ms.round() }))).collect::<Vec<_>>(),
        })
    }

    pub fn counts(&self) -> Vec<Count> {
        let one = |what, k: &Kind, n: usize| Count { what, name: k.text(), code: k.code.first().cloned(), used_at: false, n: n as f64 };
        let total = Count { what: What::TotalRequests, name: String::new(), code: None, used_at: false, n: (self.total - self.by_tests) as f64 };
        let again = self.again.iter().map(|(k, a)| one(What::Again, k, a.times));
        again.chain(self.loops.iter().map(|(k, l)| one(What::Loop, k, l.sent))).chain([total]).collect()
    }

    pub fn text(&self, all: bool) {
        let shown = if all { usize::MAX } else { 10 };
        let more = |n: usize| {
            if n > shown {
                println!("  {} more: --all", n - shown);
            }
        };
        if !self.again.is_empty() {
            println!("\nThe same read again, with nothing saved in between");
            for (k, a) in self.again.iter().take(shown) {
                let together = match a.together {
                    0 => String::new(),
                    n if n == a.times => ", before the first had its answer".to_string(),
                    n => format!(", {n} before the first had its answer"),
                };
                println!("  {}\n    {} not needed, up to {} in one go{together}, {:.0} ms", k.text(), a.times, a.most, a.ms);
                k.print_code();
            }
            more(self.again.len());
        }
        if !self.loops.is_empty() {
            println!("\nOne request for each item of a list");
            for (k, l) in self.loops.iter().take(shown) {
                let how = if l.one_by_one { "each waits for the one before" } else { "sent at the same time" };
                println!("  {}\n    up to {} in a row, {}, {how}, {:.0} ms", k.text(), l.most, count(l.runs, "time"), l.ms);
                k.print_code();
            }
            more(self.loops.len());
        }
        if self.again.is_empty() && self.loops.is_empty() && self.total > 0 {
            println!("No read was repeated without need, and none ran in a loop.");
        }
        if self.unclear > 0 {
            println!("\n{} sent as POST and taken for saves, which can hide repeats. If they only read, name their paths in `reads` of [watch].", count(self.unclear, "request"));
        }
        if self.by_tests > 0 {
            println!("\n{} sent by the tests themselves, or by the script that opens the pages: not judged.", count(self.by_tests, "request"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: &str, key: &str, start: f64, status: u16) -> Event {
        Event::Request(Request {
            method: method.into(), origin: "http://a".into(), path: "/orders".into(), query: vec!["id".into()], embeds: vec![], key: Some(key.into()), lists: vec![],
            graphql: false, test: None, stack: vec![], start, end: start + 10.0, status: Some(status), page: false,
        })
    }

    fn found(events: Vec<Event>) -> Found {
        find(Path::new("/"), &[Process { events }], &GlobSet::empty(), None)
    }

    #[test]
    fn a_read_again_counts_only_when_nothing_explains_it() {
        let times = |v: Vec<Event>| found(v).again.iter().map(|(_, a)| (a.times, a.together)).collect::<Vec<_>>();
        assert_eq!(times(vec![request("GET", "a", 0.0, 200), request("GET", "a", 20.0, 200)]), [(1, 0)]);
        assert_eq!(times(vec![request("GET", "a", 0.0, 200), request("GET", "a", 5.0, 200)]), [(1, 1)]);
        // Another address, a save in between or still going on, a failure, and a refresh much later.
        assert_eq!(times(vec![request("GET", "a", 0.0, 200), request("GET", "b", 20.0, 200)]), []);
        assert_eq!(times(vec![request("GET", "a", 0.0, 200), request("POST", "s", 12.0, 200), request("GET", "a", 30.0, 200)]), []);
        assert_eq!(times(vec![request("POST", "s", 0.0, 200), request("GET", "a", 5.0, 200), request("GET", "a", 20.0, 200)]), []);
        assert_eq!(times(vec![request("GET", "a", 0.0, 500), request("GET", "a", 20.0, 200)]), []);
        assert_eq!(times(vec![request("GET", "a", 0.0, 200), request("GET", "a", 9_000.0, 200)]), []);
        // A save that was done before the first read.
        assert_eq!(times(vec![request("POST", "s", 0.0, 200), request("GET", "a", 15.0, 200), request("GET", "a", 30.0, 200)]), [(1, 0)]);
    }

    #[test]
    fn a_script_that_opens_pages_is_not_judged() {
        let page = |key, start| match request("GET", key, start, 200) {
            Event::Request(r) => Event::Request(Request { page: true, test: Some("page 1".into()), ..r }),
            e => e,
        };
        let own = |start| request("GET", "own", start, 200);
        let f = found(vec![own(0.0), own(20.0), page("a", 30.0), page("a", 50.0)]);
        assert_eq!((f.total, f.by_tests, f.again.len(), f.again[0].1.times), (4, 2, 1, 1));
        // Without a page it is a program like any other.
        assert_eq!(found(vec![own(0.0), own(20.0)]).again.len(), 1);
    }

    #[test]
    fn five_alike_are_a_loop() {
        let row = |n: usize, step: f64| (0..n).map(|i| request("GET", &i.to_string(), i as f64 * step, 200)).collect::<Vec<_>>();
        let loops = |v| found(v).loops.iter().map(|(_, l)| (l.most, l.one_by_one)).collect::<Vec<_>>();
        assert_eq!(loops(row(4, 20.0)), []);
        assert_eq!(loops(row(5, 20.0)), [(5, true)]);
        assert_eq!(loops(row(6, 1.0)), [(6, false)]);
        assert_eq!(loops(row(6, 2_000.0)), []);
    }

    #[test]
    fn batches_are_not_a_loop() {
        // Batches of `sizes`, each with other ids, next to a list that stays the same.
        let run = |sizes: &[usize]| {
            let events = sizes.iter().enumerate().map(|(i, n)| match request("GET", &i.to_string(), i as f64 * 20.0, 200) {
                Event::Request(r) => {
                    let list = |name: &str, n, hash| List { name: name.into(), n, hash };
                    Event::Request(Request { lists: vec![list("select", 9, "same".into()), list("id", *n, i.to_string())], ..r })
                }
                e => e,
            });
            found(events.collect()).loops.len()
        };
        assert_eq!(run(&[50, 50, 50, 50, 50, 3]), 0);
        assert_eq!(run(&[1, 1, 1, 1, 1]), 1);
    }

    #[test]
    fn ids_leave_the_path() {
        assert_eq!(shape("/orders/17/lines"), "/orders/:id/lines");
        assert_eq!(shape("/o/3f2b8c1e-0000-4000-8000-1234567890ab"), "/o/:id");
        assert_eq!(shape("/rest/v1/order_lines"), "/rest/v1/order_lines");
    }
}
