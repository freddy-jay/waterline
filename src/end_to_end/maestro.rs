//! The links that Maestro flows open: `openLink`, also in the flows a `runFlow` runs, with the variables each passes.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use ignore::WalkBuilder;
use saphyr_parser::{Event, Parser};

use crate::config::Config;
use crate::resolve::join;

/// How deep `runFlow` is followed.
const DEPTH: usize = 10;

pub struct Link {
    pub line: u32,
    /// With the known variables filled in, the others as written: `shop:///post/${ID}`.
    pub url: String,
    /// The same, with `~` for the others: an id takes the place of `[id]`, not of a sibling's name (`/post/new`).
    pub path: String,
    pub via: Option<String>,
    pub conditional: bool,
}

struct Node {
    line: u32,
    value: Yaml,
}

enum Yaml {
    Text(String),
    List(Vec<Node>),
    Map(Vec<(Node, Node)>),
}

impl Node {
    fn get(&self, key: &str) -> Option<&Node> {
        let Yaml::Map(m) = &self.value else { return None };
        m.iter().find(|(k, _)| k.text() == Some(key)).map(|(_, v)| v)
    }

    fn text(&self) -> Option<&str> {
        match &self.value {
            Yaml::Text(t) => Some(t),
            _ => None,
        }
    }
}

/// The documents of a file. None when it is not YAML. An alias reads as an empty text.
fn documents(text: &str) -> Option<Vec<Node>> {
    fn close(stack: &mut [Node], docs: &mut Vec<Node>, n: Node) {
        match stack.last_mut().map(|s| &mut s.value) {
            Some(Yaml::List(l)) => l.push(n),
            // A key waits as the value of a pair with itself until its value comes.
            Some(Yaml::Map(m)) => match m.last_mut() {
                Some((_, v)) if v.line == 0 => *v = n,
                _ => m.push((n, Node { line: 0, value: Yaml::Text(String::new()) })),
            },
            _ => docs.push(n),
        }
    }
    let (mut stack, mut docs) = (Vec::new(), Vec::new());
    for e in Parser::new_from_str(text) {
        let (e, span) = e.ok()?;
        let line = span.start.line() as u32;
        match e {
            Event::Scalar(t, ..) => close(&mut stack, &mut docs, Node { line, value: Yaml::Text(t.into_owned()) }),
            Event::Alias(_) => close(&mut stack, &mut docs, Node { line, value: Yaml::Text(String::new()) }),
            Event::SequenceStart(..) => stack.push(Node { line, value: Yaml::List(Vec::new()) }),
            Event::MappingStart(..) => stack.push(Node { line, value: Yaml::Map(Vec::new()) }),
            Event::SequenceEnd | Event::MappingEnd => {
                let n = stack.pop()?;
                close(&mut stack, &mut docs, n);
            }
            _ => {}
        }
    }
    Some(docs)
}

type Env = HashMap<String, String>;

/// Fills in the variables: `${LINK}`. With `hole`, one that is not known becomes that.
fn fill(text: &str, env: &Env, hole: Option<&str>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        let Some((name, tail)) = after.split_once('}') else { break };
        out += before;
        match (env.get(name.trim()), hole) {
            (Some(v), _) => out += v,
            (None, Some(h)) => out += h,
            (None, None) => out += &format!("${{{name}}}"),
        }
        rest = tail;
    }
    out + rest
}

fn with_env(mut env: Env, node: Option<&Node>) -> Env {
    if let Some(Yaml::Map(m)) = node.map(|n| &n.value) {
        let set: Vec<(String, String)> = m.iter().filter_map(|(k, v)| Some((k.text()?.to_string(), fill(v.text()?, &env, None)))).collect();
        env.extend(set);
    }
    env
}

struct Reader<'a> {
    root: &'a Path,
    links: Vec<Link>,
    /// The flows run from another.
    ran: HashSet<String>,
}

/// Where a command is: the flow, the line in the first flow, and what holds around it.
#[derive(Clone, Copy)]
struct At<'a> {
    file: &'a str,
    first: Option<u32>,
    conditional: bool,
    depth: usize,
}

impl Reader<'_> {
    fn flow(&mut self, at: At, env: &Env) {
        let Ok(text) = std::fs::read_to_string(self.root.join(at.file)) else { return };
        // Most flows only tap: no need to parse them.
        if !text.contains("openLink") && !text.contains("runFlow") && !text.contains("retry") {
            return;
        }
        let Some(docs) = documents(&text) else { return };
        let head = docs.first().filter(|d| matches!(d.value, Yaml::Map(_)));
        // What the caller passes wins over the flow's own.
        let mut all = with_env(Env::default(), head.and_then(|h| h.get("env")));
        all.extend(env.iter().map(|(k, v)| (k.clone(), v.clone())));
        for list in head.and_then(|h| h.get("onFlowStart")).into_iter().chain(docs.iter().rfind(|d| matches!(d.value, Yaml::List(_)))) {
            self.commands(list, at, &all);
        }
    }

    fn commands(&mut self, list: &Node, at: At, env: &Env) {
        let Yaml::List(list) = &list.value else { return };
        for c in list {
            let Yaml::Map(m) = &c.value else { continue };
            let Some((k, v)) = m.first() else { continue };
            match k.text() {
                Some("openLink") => {
                    let Some(url) = v.text().or_else(|| v.get("link").and_then(Node::text)) else { continue };
                    self.links.push(Link {
                        line: at.first.unwrap_or(k.line),
                        url: fill(url, env, None),
                        path: fill(&fill(url, env, None), &Env::default(), Some("~")),
                        via: at.first.map(|_| at.file.to_string()),
                        conditional: at.conditional,
                    });
                }
                Some("runFlow" | "repeat" | "retry") => {
                    let env = with_env(env.clone(), v.get("env"));
                    let at = At { conditional: at.conditional || v.get("when").is_some() || v.get("while").is_some(), ..at };
                    if let Some(l) = v.get("commands") {
                        self.commands(l, at, &env);
                    }
                    let Some(file) = v.text().or_else(|| v.get("file").and_then(Node::text)) else { continue };
                    let file = join(at.file.rsplit_once('/').map_or("", |(d, _)| d), &fill(file, &env, None));
                    self.ran.insert(file.clone());
                    if at.depth < DEPTH {
                        self.flow(At { file: &file, first: at.first.or(Some(k.line)), depth: at.depth + 1, ..at }, &env);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The flows of the app with the links each opens, by file. One that another runs is left to that one.
pub fn read(cfg: &Config) -> Vec<(String, Vec<Link>)> {
    let dirs = cfg.end_to_end.maestro.clone().unwrap_or_else(|| vec![".maestro".to_string(), join(&cfg.app, ".maestro")]);
    let mut files: Vec<String> = Vec::new();
    for d in dirs {
        let dir = cfg.root.join(&d);
        if !dir.exists() {
            continue;
        }
        let walker = WalkBuilder::new(dir).require_git(false).build();
        for e in walker.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())) {
            if e.path().extension().is_some_and(|x| x == "yaml" || x == "yml")
                && let Ok(rel) = e.path().strip_prefix(&cfg.root)
            {
                files.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    files.sort();
    files.dedup();
    let mut r = Reader { root: &cfg.root, links: Vec::new(), ran: HashSet::default() };
    let mut out = Vec::new();
    for f in files {
        r.flow(At { file: &f, first: None, conditional: false, depth: 0 }, &Env::default());
        out.push((f, std::mem::take(&mut r.links)));
    }
    out.retain(|(f, links)| !links.is_empty() && !r.ran.contains(f));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_with_lines() {
        let d = documents("appId: a\nenv:\n  X: 1\n---\n- launchApp\n- openLink: \"a:///b\" # why\n- openLink: { link: 'c' }\n").unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].get("env").and_then(|e| e.get("X")).and_then(Node::text), Some("1"));
        let Yaml::List(l) = &d[1].value else { panic!() };
        assert_eq!((l.len(), l[1].line, l[1].get("openLink").unwrap().text()), (3, 6, Some("a:///b")));
        assert!(documents("a: [").is_none());
    }

    #[test]
    fn variables() {
        let env = Env::from_iter([("A".to_string(), "x".to_string())]);
        assert_eq!(fill("s://${A}/${ B }/${A}", &env, None), "s://x/${ B }/x");
        assert_eq!(fill("s://${A}/${B}", &env, Some("*")), "s://x/*");
        assert_eq!(fill("s://${A", &env, Some("*")), "s://${A");
    }
}
