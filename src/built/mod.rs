//! `--built OLD NEW`: what a visitor gets differently between two builds of a site. It reads only the two folders, so
//! it works with any generator and sees what no import shows: text a script wrote from a data file, a template, a
//! translation. The same change on many pages is one change, and a few pages are picked that show them all.
//!
//! A page's file name or `?v=` that changes while the file's bytes do not is no change. Anything else that differs is
//! reported: what the lists of text and tags cannot show (a new order) has a kind of its own.

mod html;
mod site;

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use rustc_hash::FxHashMap as HashMap;
use std::path::Path;

use anyhow::{Result, bail};
use rayon::prelude::*;
use serde_json::{Value, json};

use crate::report::{BUILD, SCHEMA, VERSION};
use html::{Page, Ref, Role};
use site::Site;

/// What part of the page a change is in, in the order a reader wants them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Kind {
    Title,
    Description,
    Address,
    ShareText,
    ShareImage,
    Text,
    Image,
    Data,
    Order,
    Markup,
    InlineStyle,
    InlineScript,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Title => "title",
            Kind::Description => "description",
            Kind::Address => "address",
            Kind::ShareText => "share_text",
            Kind::ShareImage => "share_image",
            Kind::Text => "text",
            Kind::Image => "image",
            Kind::Data => "structured_data",
            Kind::Order => "order",
            Kind::Markup => "markup",
            Kind::InlineStyle => "inline_style",
            Kind::InlineScript => "inline_script",
        }
    }
}

/// One difference on a page. `before` and `after` are both set only when one took the place of the other.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Piece {
    kind: Kind,
    /// Which head value: `og:title`, `canonical`.
    name: Option<String>,
    before: Option<String>,
    after: Option<String>,
}

/// A stylesheet, script or other file the page names, whose bytes changed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct FileChange {
    role: Role,
    before: Option<String>,
    after: Option<String>,
}

/// Pieces found on exactly the same pages.
struct Change {
    pages: Vec<usize>,
    pieces: Vec<Piece>,
}

struct Compared {
    /// The page's file in the new build.
    file: String,
    url: String,
    pieces: Vec<Piece>,
    files: Vec<FileChange>,
}

struct Moved {
    from: String,
    to: String,
    title: String,
}

pub struct Built {
    old: String,
    new: String,
    compared: Vec<Compared>,
    changes: Vec<Change>,
    /// A page to open and the changes it is there for, as indexes into `changes`.
    check: Vec<(usize, Vec<usize>)>,
    added: Vec<String>,
    removed: Vec<String>,
    moved: Vec<Moved>,
    /// Each changed file with the pages that name it.
    files: Vec<(FileChange, Vec<usize>)>,
    /// Changed files that no page names.
    unnamed: Vec<String>,
}

pub fn run(old: &Path, new: &Path) -> Result<Built> {
    if let (Ok(a), Ok(b)) = (old.canonicalize(), new.canonicalize())
        && a == b
    {
        bail!("--built: {} and {} are the same folder", old.display(), new.display());
    }
    let (a, b) = (Site::read(old)?, Site::read(new)?);
    let load = |s: &Site| -> Result<BTreeMap<String, Page>> { s.pages.par_iter().map(|p| Ok((p.clone(), s.page(p)?))).collect() };
    let (mut before, after) = (load(&a)?, load(&b)?);
    let named: BTreeSet<String> = before.values().chain(after.values()).flat_map(|p| &p.refs).map(|r| r.label.clone()).collect();

    let gone: Vec<String> = before.keys().filter(|p| !after.contains_key(*p)).cloned().collect();
    let fresh: Vec<String> = after.keys().filter(|p| !before.contains_key(*p)).cloned().collect();
    let pairs = same_title(&gone, &before, &fresh, &after);
    let moved: Vec<Moved> = pairs
        .iter()
        .map(|(to, from)| Moved { from: url(from, &before[from]), to: url(to, &after[to]), title: after[to].title.clone().unwrap_or_default() })
        .collect();
    let left = |files: &[String], pages: &BTreeMap<String, Page>, taken: &dyn Fn(&String) -> bool| -> Vec<String> {
        files.iter().filter(|f| !taken(f)).map(|f| url(f, &pages[f])).collect()
    };
    let added = left(&fresh, &after, &|f| pairs.contains_key(f));
    let removed = left(&gone, &before, &|f| pairs.values().any(|v| v == f));

    let mut both: Vec<(String, Page, Page)> = Vec::new();
    for (file, new_page) in after {
        let old_file = pairs.get(&file).unwrap_or(&file);
        if let Some(old_page) = before.remove(old_file) {
            both.push((file, old_page, new_page));
        }
    }
    let compared: Vec<Compared> = both
        .par_iter()
        .map(|(file, x, y)| {
            let (pieces, files) = compare(x, y);
            Compared { file: file.clone(), url: url(file, y), pieces, files }
        })
        .collect();

    let changes = group(&compared);
    let check = pick(&changes, compared.len());
    let mut files: BTreeMap<FileChange, Vec<usize>> = BTreeMap::new();
    for (i, p) in compared.iter().enumerate() {
        for f in &p.files {
            files.entry(f.clone()).or_default().push(i);
        }
    }
    let unnamed = b
        .files
        .iter()
        .filter(|(f, h)| a.files.get(*f).is_some_and(|x| x != *h))
        .map(|(f, _)| format!("/{f}"))
        .filter(|f| !named.contains(f))
        .collect();
    Ok(Built {
        old: old.display().to_string(),
        new: new.display().to_string(),
        compared,
        changes,
        check,
        added,
        removed,
        moved,
        files: files.into_iter().collect(),
        unnamed,
    })
}

/// The address a page is opened at. `about.html` is `/about` on a host that drops the ending and `/about.html` on one
/// that does not: the page's own canonical link says which.
fn url(file: &str, page: &Page) -> String {
    let file = format!("/{file}");
    if let Some(dir) = file.strip_suffix("index.html") {
        let canonical = canonical_path(page);
        let bare = dir.trim_end_matches('/');
        return if !bare.is_empty() && canonical.as_deref() == Some(bare) { bare.to_string() } else { dir.to_string() };
    }
    let bare = file.rsplit_once('.').map_or(file.as_str(), |(b, _)| b);
    match canonical_path(page) {
        Some(c) if c.trim_end_matches('/') == bare => c,
        _ => file,
    }
}

fn canonical_path(page: &Page) -> Option<String> {
    let href = &page.head.iter().find(|(k, _)| k == "canonical")?.1;
    let path = match html::host_of(href) {
        Some(_) => href.split_once("//").and_then(|(_, r)| r.find('/').map(|i| &r[i..])).unwrap_or("/"),
        None => href,
    };
    Some(path.split(['?', '#']).next().unwrap_or(path).to_string())
}

/// New page to old page, where one page gone and one new have the same title and no other page of theirs has it.
fn same_title(gone: &[String], before: &BTreeMap<String, Page>, fresh: &[String], after: &BTreeMap<String, Page>) -> BTreeMap<String, String> {
    fn by_title<'a>(files: &'a [String], pages: &'a BTreeMap<String, Page>) -> HashMap<&'a str, Option<&'a String>> {
        let mut m = HashMap::default();
        for f in files {
            if let Some(t) = pages[f].title.as_deref().filter(|t| !t.is_empty()) {
                m.entry(t).and_modify(|v| *v = None).or_insert(Some(f));
            }
        }
        m
    }
    let old = by_title(gone, before);
    by_title(fresh, after)
        .into_iter()
        .filter_map(|(t, f)| Some((f?.clone(), (*old.get(t)?)?.clone())))
        .collect()
}

fn compare(x: &Page, y: &Page) -> (Vec<Piece>, Vec<FileChange>) {
    let mut out = Vec::new();
    if x.title != y.title {
        out.push(Piece { kind: Kind::Title, name: None, before: x.title.clone(), after: y.title.clone() });
    }
    let head = |p: &Page| -> BTreeMap<String, String> { p.head.iter().cloned().collect() };
    let (hx, hy) = (head(x), head(y));
    for name in hx.keys().chain(hy.keys()).collect::<BTreeSet<_>>() {
        let (before, after) = (hx.get(name).cloned(), hy.get(name).cloned());
        if before != after {
            let kind = match name.as_str() {
                "description" => Kind::Description,
                "canonical" | "og:url" => Kind::Address,
                n if n.starts_with("alternate") => Kind::Address,
                _ => Kind::ShareText,
            };
            out.push(Piece { kind, name: Some(name.clone()), before, after });
        }
    }
    let lists = [
        (Kind::Text, &x.texts, &y.texts),
        (Kind::Data, &x.data, &y.data),
        (Kind::Markup, &x.tags, &y.tags),
        (Kind::InlineStyle, &x.styles, &y.styles),
        (Kind::InlineScript, &x.scripts, &y.scripts),
    ];
    for (kind, a, b) in lists {
        out.extend(delta(a, b, |s| s).into_iter().map(|(before, after)| Piece { kind, name: None, before: before.cloned(), after: after.cloned() }));
    }
    let mut files = Vec::new();
    // The same file named twice on a page is one change.
    let mut seen = BTreeSet::new();
    for role in [Role::ShareImage, Role::Image, Role::Style, Role::Script, Role::File] {
        let of = |p: &Page| -> Vec<Ref> { p.refs.iter().filter(|r| r.role == role).cloned().collect() };
        for (before, after) in delta(&of(x), &of(y), |r| &r.key) {
            let f = FileChange { role, before: before.map(|r| r.label.clone()), after: after.map(|r| r.label.clone()) };
            if !seen.insert(f.clone()) {
                continue;
            }
            let kind = match role {
                Role::ShareImage => Kind::ShareImage,
                Role::Image => Kind::Image,
                _ => {
                    files.push(f);
                    continue;
                }
            };
            out.push(Piece { kind, name: None, before: f.before, after: f.after });
        }
    }
    if out.is_empty() && files.is_empty() {
        let keys = |p: &Page| -> Vec<String> { p.refs.iter().map(|r| r.key.clone()).collect() };
        for (a, b) in [(&x.stream, &y.stream), (&keys(x), &keys(y))] {
            if a != b {
                let (a, b) = middle(a, b);
                out.push(Piece { kind: Kind::Order, name: None, before: Some(a.join(" ")), after: Some(b.join(" ")) });
                break;
            }
        }
    }
    (out, files)
}

/// Two lists without the start and the end they share.
fn middle<'a, T: PartialEq>(a: &'a [T], b: &'a [T]) -> (&'a [T], &'a [T]) {
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[start..], &b[start..]);
    let end = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    (&a[..a.len() - end], &b[..b.len() - end])
}

/// What one list has and the other does not, counting repeats. Items in the same place between what both have, and as
/// many on each side, are pairs: one took the place of the other.
fn delta<'a, T>(a: &'a [T], b: &'a [T], key: impl Fn(&T) -> &String) -> Vec<(Option<&'a T>, Option<&'a T>)> {
    let mut count: HashMap<&str, (usize, usize)> = HashMap::default();
    a.iter().for_each(|x| count.entry(key(x)).or_default().0 += 1);
    b.iter().for_each(|x| count.entry(key(x)).or_default().1 += 1);
    // The place of an item is how many shared items come before it.
    let mut places: BTreeMap<usize, (Vec<&T>, Vec<&T>)> = BTreeMap::new();
    for (list, new) in [(a, false), (b, true)] {
        let mut shared: HashMap<&str, usize> = HashMap::default();
        let mut place = 0;
        for x in list {
            let (n, m) = count[key(x).as_str()];
            let used = shared.entry(key(x)).or_default();
            if *used < n.min(m) {
                *used += 1;
                place += 1;
            } else {
                let at = places.entry(place).or_default();
                if new { at.1.push(x) } else { at.0.push(x) }
            }
        }
    }
    let mut out = Vec::new();
    for (gone, fresh) in places.into_values() {
        if gone.len() == fresh.len() {
            out.extend(gone.into_iter().zip(fresh).map(|(x, y)| (Some(x), Some(y))));
        } else {
            out.extend(gone.into_iter().map(|x| (Some(x), None)));
            out.extend(fresh.into_iter().map(|y| (None, Some(y))));
        }
    }
    out
}

/// One change per set of pages: a menu entry and its link changed on the same pages are read together.
fn group(pages: &[Compared]) -> Vec<Change> {
    let mut on: HashMap<&Piece, Vec<usize>> = HashMap::default();
    let mut order: Vec<&Piece> = Vec::new();
    for (i, p) in pages.iter().enumerate() {
        for piece in &p.pieces {
            match on.entry(piece) {
                Entry::Vacant(e) => {
                    order.push(piece);
                    e.insert(vec![i]);
                }
                Entry::Occupied(mut e) => {
                    // The same line twice on one page.
                    if e.get().last() != Some(&i) {
                        e.get_mut().push(i);
                    }
                }
            }
        }
    }
    let mut changes: Vec<Change> = Vec::new();
    let mut by_pages: HashMap<Vec<usize>, usize> = HashMap::default();
    for piece in order {
        let set = on.remove(piece).unwrap_or_default();
        let at = *by_pages.entry(set).or_insert_with_key(|set| {
            changes.push(Change { pages: set.clone(), pieces: Vec::new() });
            changes.len() - 1
        });
        changes[at].pieces.push(piece.clone());
    }
    for c in &mut changes {
        c.pieces.sort_by_key(|p| p.kind);
    }
    changes.sort_by(|a, b| b.pages.len().cmp(&a.pages.len()).then_with(|| a.pages.cmp(&b.pages)));
    changes
}

/// A small set of pages that shows every change: first the pages that alone show one, then the page that shows most of
/// what is left.
fn pick(changes: &[Change], pages: usize) -> Vec<(usize, Vec<usize>)> {
    let mut on: Vec<Vec<usize>> = vec![Vec::new(); pages];
    for (c, change) in changes.iter().enumerate() {
        change.pages.iter().for_each(|&p| on[p].push(c));
    }
    let mut left: BTreeSet<usize> = (0..changes.len()).collect();
    let mut out: Vec<(usize, Vec<usize>)> = Vec::new();
    let take = |p: usize, left: &mut BTreeSet<usize>, out: &mut Vec<(usize, Vec<usize>)>| {
        let new: Vec<usize> = on[p].iter().copied().filter(|c| left.remove(c)).collect();
        if !new.is_empty() {
            out.push((p, new));
        }
    };
    for c in changes.iter().filter(|c| c.pages.len() == 1) {
        take(c.pages[0], &mut left, &mut out);
    }
    while let Some(&first) = left.first() {
        // The widest change left is on the page picked next, so only its pages are weighed.
        let best = changes[first].pages.iter().copied().max_by_key(|&p| (on[p].iter().filter(|c| left.contains(c)).count(), usize::MAX - p));
        take(best.unwrap_or(changes[first].pages[0]), &mut left, &mut out);
    }
    out.sort();
    out
}

/// The part of a long value that differs, with some of what is around it.
fn excerpt(before: Option<&str>, after: Option<&str>, max: usize) -> (Option<String>, Option<String>) {
    const AROUND: usize = 24;
    let start = match (before, after) {
        (Some(a), Some(b)) => a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count(),
        _ => 0,
    };
    let cut = |s: &str| {
        let n = s.chars().count();
        if n <= max {
            return s.to_string();
        }
        let from = start.saturating_sub(AROUND).min(n - max);
        let mid: String = s.chars().skip(from).take(max).collect();
        format!("{}{mid}{}", if from > 0 { "…" } else { "" }, if from + max < n { "…" } else { "" })
    };
    (before.map(cut), after.map(cut))
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// The first few of a list, and how many more there are.
fn some(list: &[&str], max: usize) -> String {
    let more = list.len().saturating_sub(max);
    let shown = list[..list.len() - more].join(", ");
    if more > 0 { format!("{shown} +{more} more") } else { shown }
}

fn role(r: Role) -> &'static str {
    match r {
        Role::Style => "style",
        Role::Script => "script",
        Role::Image | Role::ShareImage => "image",
        Role::File => "file",
    }
}

impl Built {
    fn urls(&self, pages: &[usize]) -> Vec<&str> {
        pages.iter().map(|&p| self.compared[p].url.as_str()).collect()
    }

    fn changed(&self) -> usize {
        self.compared.iter().filter(|p| !p.pieces.is_empty()).count()
    }

    fn files_only(&self) -> usize {
        self.compared.iter().filter(|p| p.pieces.is_empty() && !p.files.is_empty()).count()
    }

    pub fn text(&self, all: bool) {
        let cap = |n: usize| if all { usize::MAX } else { n };
        println!("Built pages · {} compared · {} changed", self.compared.len(), self.changed());
        let nothing = self.changes.is_empty() && self.files.is_empty() && self.unnamed.is_empty();
        if nothing && self.added.is_empty() && self.removed.is_empty() && self.moved.is_empty() {
            println!("\nNo page changed.");
            return;
        }
        if !self.changes.is_empty() {
            println!("\nWhat changed: {}", plural(self.changes.len(), "change"));
            for (i, c) in self.changes.iter().take(cap(12)).enumerate() {
                println!("  {}. {}: {}", i + 1, plural(c.pages.len(), "page"), some(&self.urls(&c.pages), cap(3)));
                for p in c.pieces.iter().take(cap(3)) {
                    let (before, after) = excerpt(p.before.as_deref(), p.after.as_deref(), 110);
                    println!("     {}{}", p.kind.label().replace('_', " "), p.name.as_ref().map_or(String::new(), |n| format!(" ({n})")));
                    for (sign, v) in [('-', before), ('+', after)] {
                        if let Some(v) = v {
                            println!("       {sign} {}", v.replace('\n', " "));
                        }
                    }
                }
                more(c.pieces.len(), cap(3), "     ");
            }
            more(self.changes.len(), cap(12), "  ");
            println!("\nWhat to check: {}", if self.check.len() == 1 { "1 page shows every change".into() } else { format!("{} pages show every change", self.check.len()) });
            for (p, covers) in self.check.iter().take(cap(20)) {
                let covers: Vec<String> = covers.iter().map(|c| (c + 1).to_string()).collect();
                let covers: Vec<&str> = covers.iter().map(String::as_str).collect();
                println!("  {}  shows {}", self.compared[*p].url, some(&covers, cap(8)));
            }
            more(self.check.len(), cap(20), "  ");
        }
        for (title, list) in [("New pages", &self.added), ("Removed pages", &self.removed)] {
            if !list.is_empty() {
                println!("\n{title}: {}", list.len());
                list.iter().take(cap(10)).for_each(|u| println!("  {u}"));
                more(list.len(), cap(10), "  ");
            }
        }
        if !self.moved.is_empty() {
            println!("\nNew address: {} (matched by title)", plural(self.moved.len(), "page"));
            self.moved.iter().take(cap(10)).for_each(|m| println!("  {} -> {}  {}", m.from, m.to, m.title));
            more(self.moved.len(), cap(10), "  ");
        }
        if !self.files.is_empty() {
            println!("\nChanged files the pages name: a page may look or work differently, and which ones is not known");
            for (f, pages) in self.files.iter().take(cap(10)) {
                let name = match (&f.before, &f.after) {
                    (Some(a), Some(b)) if a != b => format!("{a} -> {b}"),
                    (_, Some(b)) if f.before.is_some() => b.clone(),
                    (None, Some(b)) => format!("{b} (now named)"),
                    (a, _) => format!("{} (no longer named)", a.clone().unwrap_or_default()),
                };
                println!("  {} {name}  on {}: {}", role(f.role), plural(pages.len(), "page"), some(&self.urls(pages), cap(3)));
            }
            more(self.files.len(), cap(10), "  ");
            if self.files_only() > 0 {
                println!("  {} changed in no other way", plural(self.files_only(), "page"));
            }
        }
        if !self.unnamed.is_empty() {
            println!("\nChanged files no page names: {}", self.unnamed.len());
            self.unnamed.iter().take(cap(10)).for_each(|f| println!("  {f}"));
            more(self.unnamed.len(), cap(10), "  ");
        }
    }

    pub fn json(&self, all: bool) {
        let cap = |n: usize| if all { usize::MAX } else { n };
        let changes: Vec<Value> = self
            .changes
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let kinds: BTreeSet<Kind> = c.pieces.iter().map(|p| p.kind).collect();
                let pieces: Vec<Value> = c
                    .pieces
                    .iter()
                    .take(cap(10))
                    .map(|p| {
                        let (before, after) = excerpt(p.before.as_deref(), p.after.as_deref(), cap(300));
                        json!({ "kind": p.kind.label(), "name": p.name, "before": before, "after": after })
                    })
                    .collect();
                let urls = self.urls(&c.pages);
                json!({
                    "id": i + 1,
                    "kinds": kinds.into_iter().map(Kind::label).collect::<Vec<_>>(),
                    "page_count": urls.len(),
                    "urls": &urls[..urls.len().min(cap(10))],
                    "urls_more": urls.len().saturating_sub(cap(10)),
                    "pieces_more": c.pieces.len() - pieces.len(),
                    "pieces": pieces,
                })
            })
            .collect();
        let check: Vec<Value> = self
            .check
            .iter()
            .map(|(p, covers)| {
                let p = &self.compared[*p];
                json!({ "url": p.url, "file": p.file, "covers": covers.iter().map(|c| c + 1).collect::<Vec<_>>() })
            })
            .collect();
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|(f, pages)| {
                let urls = self.urls(pages);
                json!({
                    "kind": role(f.role), "before": f.before, "after": f.after, "page_count": urls.len(),
                    "urls": &urls[..urls.len().min(cap(10))], "urls_more": urls.len().saturating_sub(cap(10)),
                })
            })
            .collect();
        let v = json!({
            "schema": SCHEMA, "waterline": VERSION, "build": BUILD,
            "old": self.old, "new": self.new,
            "compared": self.compared.len(),
            "changed": self.changed(),
            "files_only": self.files_only(),
            "changes": changes,
            "check": check,
            "added": self.added,
            "removed": self.removed,
            "moved": self.moved.iter().map(|m| json!({ "from": m.from, "to": m.to, "title": m.title })).collect::<Vec<_>>(),
            "files": files,
            "unnamed_files": self.unnamed,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    }
}

fn more(len: usize, cap: usize, indent: &str) {
    if len > cap {
        println!("{indent}+{} more (--all)", len - cap);
    }
}
