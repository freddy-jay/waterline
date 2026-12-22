//! Reads one built HTML page into what a visitor and a crawler get: its title and other head values, its text by
//! paragraph, its tags, its inline scripts and styles, and the files it names. Comments, whitespace, `nonce` and
//! `integrity` are left out: a build changes them with no change to the page.

use serde_json::Value;

use super::site::{Site, Target};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    ShareImage,
    Image,
    Style,
    Script,
    File,
}

/// A file the page names. Two references are the same when `key` is: the file's bytes, or the URL when the file is
/// not in the build.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ref {
    pub role: Role,
    pub key: String,
    pub label: String,
}

#[derive(Debug, Default)]
pub struct Page {
    pub title: Option<String>,
    /// Head values that hold one text each, by name: `description`, `og:title`, `canonical`, `alternate it`.
    pub head: Vec<(String, String)>,
    pub texts: Vec<String>,
    pub tags: Vec<String>,
    pub styles: Vec<String>,
    pub scripts: Vec<String>,
    /// JSON-LD, one line per value: `offers.price = 12`.
    pub data: Vec<String>,
    pub refs: Vec<Ref>,
    /// The text and tags in document order, to see a change of order that the lists above cannot show.
    pub stream: Vec<String>,
}

/// Tags inside a sentence: the text around them is one paragraph.
const INLINE: [&str; 24] = [
    "a", "abbr", "b", "bdi", "bdo", "cite", "code", "data", "del", "dfn", "em", "i", "ins", "kbd", "mark", "q", "s", "small", "span",
    "strong", "sub", "sup", "time", "u",
];

struct Tag<'a> {
    name: String,
    close: bool,
    attrs: Vec<(String, String)>,
    rest: &'a str,
}

/// The tag at the start of `s` (which begins with `<`), or `None` when the `<` is text.
fn tag(s: &str) -> Option<Tag<'_>> {
    let mut r = &s[1..];
    let close = r.starts_with('/');
    if close {
        r = &r[1..];
    }
    if !r.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let end = r.find(|c: char| c.is_whitespace() || c == '>' || c == '/').unwrap_or(r.len());
    let name = r[..end].to_ascii_lowercase();
    r = &r[end..];
    let mut attrs = Vec::new();
    loop {
        r = r.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if r.is_empty() {
            break;
        }
        if let Some(after) = r.strip_prefix('>') {
            r = after;
            break;
        }
        // The first character always belongs to the name, so a stray `=` cannot stop the loop.
        let first = r.chars().next().map_or(1, char::len_utf8);
        let end = r[first..].find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/')).map_or(r.len(), |i| i + first);
        let key = r[..end].to_ascii_lowercase();
        r = &r[end..];
        let mut value = String::new();
        if let Some(v) = r.trim_start().strip_prefix('=') {
            let v = v.trim_start();
            match v.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let body = &v[1..];
                    let end = body.find(q).unwrap_or(body.len());
                    value = decode(&body[..end]);
                    r = body.get(end + 1..).unwrap_or("");
                }
                _ => {
                    let end = v.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(v.len());
                    value = decode(&v[..end]);
                    r = &v[end..];
                }
            }
        }
        attrs.push((key, value));
    }
    Some(Tag { name, close, attrs, rest: r })
}

/// The character references that generators write in one build and not in the next. Others stay as written.
fn decode(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut r = s;
    while let Some(i) = r.find('&') {
        out.push_str(&r[..i]);
        r = &r[i..];
        let end = r.bytes().take(12).position(|b| b == b';');
        let c = end.and_then(|e| match &r[1..e] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            n => match n.strip_prefix("#x").or_else(|| n.strip_prefix("#X")) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => n.strip_prefix('#').and_then(|d| d.parse().ok()),
            }
            .and_then(char::from_u32),
        });
        match (c, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                r = &r[e + 1..];
            }
            _ => {
                out.push('&');
                r = &r[1..];
            }
        }
    }
    out.push_str(r);
    out
}

/// Runs of whitespace as one space, as a browser shows them. A non-breaking space stays.
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if !c.is_ascii_whitespace() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out
}

/// The URLs in a `srcset`. A URL may hold commas, so a candidate ends at a comma after its size or before a space.
fn srcset(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut r = s;
    loop {
        r = r.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if r.is_empty() {
            return out;
        }
        let end = r.find(char::is_whitespace).unwrap_or(r.len());
        let url = &r[..end];
        r = &r[end..];
        out.push(url.trim_end_matches(','));
        if !url.ends_with(',') {
            r = r.find(',').map_or("", |i| &r[i + 1..]);
        }
    }
}

struct Reader<'a> {
    site: &'a Site,
    /// The folder the page is in, from the root of the build.
    dir: &'a str,
    /// The site's own host, from the page's canonical link: an absolute URL to it is a file of the build.
    host: Option<String>,
    page: Page,
    text: String,
}

impl Reader<'_> {
    fn flush(&mut self) {
        let t = self.text.trim_matches(|c: char| c.is_ascii_whitespace());
        if !t.is_empty() {
            self.page.texts.push(t.to_string());
        }
        self.text.clear();
    }

    fn add(&mut self, role: Role, url: &str) {
        let url = url.trim();
        if url.is_empty() {
            return;
        }
        let (key, label) = match self.site.resolve(self.dir, url, self.host.as_deref()) {
            Target::File { path, hash, fragment } => (format!("{hash:x}{fragment}"), format!("/{path}{fragment}")),
            Target::Other => (url.to_string(), if url.starts_with("data:") { "inline data".into() } else { url.to_string() }),
        };
        self.page.refs.push(Ref { role, key, label });
    }

    /// The files a tag names. Their URLs leave the tag, so a new name for the same bytes is no change.
    fn files(&mut self, name: &str, attrs: &mut [(String, String)]) {
        let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_default();
        let rel = get("rel");
        let rels: Vec<&str> = rel.split_ascii_whitespace().collect();
        let link_role = match () {
            _ if name != "link" => None,
            _ if rels.contains(&"stylesheet") => Some(Role::Style),
            _ if rels.contains(&"modulepreload") => Some(Role::Script),
            _ if rels.contains(&"preload") || rels.contains(&"prefetch") => Some(match get("as").as_str() {
                "style" => Role::Style,
                "script" => Role::Script,
                "image" => Role::Image,
                _ => Role::File,
            }),
            _ if rels.iter().any(|r| r.ends_with("icon") || *r == "manifest") => Some(Role::File),
            _ => None,
        };
        for (k, v) in attrs.iter_mut() {
            let role = match (name, k.as_str()) {
                ("script", "src") => Role::Script,
                ("img" | "source" | "image" | "input", "src" | "srcset") | ("video", "poster") | ("link", "imagesrcset") => Role::Image,
                ("video" | "audio" | "track" | "embed", "src") | ("object", "data") => Role::File,
                ("image" | "use", "href" | "xlink:href") if !v.starts_with('#') => Role::Image,
                ("link", "href") => match link_role {
                    Some(r) => r,
                    None => continue,
                },
                // A download: the page is unchanged when only the file's name is.
                ("a", "href") if matches!(self.site.resolve(self.dir, v, self.host.as_deref()), Target::File { .. }) => Role::File,
                _ => continue,
            };
            let value = std::mem::take(v);
            if k.ends_with("srcset") {
                srcset(&value).into_iter().for_each(|u| self.add(role, u));
            } else {
                self.add(role, &value);
            }
        }
    }

    /// An inline script with the files it names in quotes (`import("/app.js?v=2")`) taken out and kept as references.
    fn named_in(&mut self, script: &str) -> String {
        let mut out = String::with_capacity(script.len());
        let mut r = script;
        while let Some(i) = r.find(['"', '\'', '`']) {
            let quote = &r[i..i + 1];
            out.push_str(&r[..=i]);
            r = &r[i + 1..];
            let end = r.find(['"', '\'', '`', '\n', '\\']).unwrap_or(r.len());
            let url = &r[..end];
            if !r[end..].starts_with(quote) || !url.contains('.') || url.contains(' ') {
                continue;
            }
            if let Target::File { path, .. } = self.site.resolve(self.dir, url, self.host.as_deref()) {
                let role = match path.rsplit_once('.').map_or("", |(_, e)| e) {
                    "js" | "mjs" => Role::Script,
                    "css" => Role::Style,
                    _ => Role::File,
                };
                self.add(role, url);
                out.push_str("(file)");
                r = &r[end..];
                // The closing quote opens nothing.
                out.push_str(quote);
                r = &r[1..];
            }
        }
        out.push_str(r);
        out
    }

    /// A head value held on its own; `false` when the tag is an ordinary one.
    fn head(&mut self, name: &str, attrs: &[(String, String)]) -> bool {
        let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        match name {
            "meta" => {
                let (Some(key), Some(content)) = (get("property").or(get("name")), get("content")) else { return false };
                let key = key.to_ascii_lowercase();
                match key.as_str() {
                    "og:image" | "og:image:url" | "og:image:secure_url" | "twitter:image" | "twitter:image:src" => self.add(Role::ShareImage, content),
                    "description" | "og:url" | "og:title" | "og:description" | "og:image:alt" | "og:site_name" | "twitter:title"
                    | "twitter:description" | "twitter:image:alt" => self.page.head.push((key, fold(content.trim()))),
                    _ => return false,
                }
                true
            }
            "link" => {
                let (Some(rel), Some(href)) = (get("rel"), get("href")) else { return false };
                let key = match (rel.to_ascii_lowercase().as_str(), get("hreflang")) {
                    ("canonical", _) => "canonical".to_string(),
                    ("alternate", Some(lang)) => format!("alternate {lang}"),
                    _ => return false,
                };
                self.page.head.push((key, href.to_string()));
                true
            }
            _ => false,
        }
    }
}

/// The values of a JSON document, one line each.
fn values(at: &str, v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => m.iter().for_each(|(k, v)| values(&if at.is_empty() { k.clone() } else { format!("{at}.{k}") }, v, out)),
        Value::Array(a) => a.iter().for_each(|v| values(&format!("{at}[]"), v, out)),
        v => out.push(format!("{at} = {v}")),
    }
}

/// Where `</name` starts, in any case.
fn end_of(s: &str, name: &str) -> usize {
    let b = s.as_bytes();
    let n = name.len();
    (0..b.len().saturating_sub(n + 1))
        .find(|&i| b[i] == b'<' && b[i + 1] == b'/' && b[i + 2..i + 2 + n].eq_ignore_ascii_case(name.as_bytes()))
        .unwrap_or(s.len())
}

/// The host of an absolute URL.
pub fn host_of(url: &str) -> Option<&str> {
    let r = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).or_else(|| url.strip_prefix("//"))?;
    Some(&r[..r.find(['/', '?', '#']).unwrap_or(r.len())])
}

/// The site's own host as the page names it, read first: the share image comes before or after the canonical link.
fn own_host(html: &str) -> Option<String> {
    let mut r = html;
    let mut found = None;
    while let Some(i) = r.find('<') {
        r = &r[i..];
        if let Some(after) = r.strip_prefix("<!--") {
            r = after.find("-->").map_or("", |e| &after[e + 3..]);
            continue;
        }
        let Some(t) = tag(r) else {
            r = &r[1..];
            continue;
        };
        r = t.rest;
        let get = |k: &str| t.attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        match t.name.as_str() {
            "body" => break,
            "script" | "style" if !t.close => r = &r[end_of(r, &t.name)..],
            "link" if get("rel").is_some_and(|v| v.eq_ignore_ascii_case("canonical")) => return get("href").and_then(host_of).map(String::from),
            "meta" if get("property") == Some("og:url") => found = get("content").and_then(host_of).map(String::from),
            _ => {}
        }
    }
    found
}

pub fn read(html: &str, dir: &str, site: &Site) -> Page {
    let mut x = Reader { site, dir, host: own_host(html), page: Page::default(), text: String::new() };
    let mut r = html;
    let mut in_body = false;
    // Inside `<pre>`, spaces and line breaks show.
    let mut pre = 0usize;
    let mut nav = 0usize;
    while !r.is_empty() {
        if let Some(after) = r.strip_prefix("<!--") {
            r = after.find("-->").map_or("", |e| &after[e + 3..]);
            continue;
        }
        if r.starts_with("<!") || r.starts_with("<?") {
            r = r.find('>').map_or("", |e| &r[e + 1..]);
            continue;
        }
        let Some(mut t) = r.starts_with('<').then(|| tag(r)).flatten() else {
            // Text up to the next `<`; a `<` that starts no tag is text too.
            let first = r.chars().next().map_or(1, char::len_utf8);
            let end = r[first..].find('<').map_or(r.len(), |i| i + first);
            let raw = decode(&r[..end]);
            let s = if pre > 0 { raw } else { fold(&raw) };
            x.text.push_str(if x.text.ends_with(' ') && pre == 0 { s.trim_start_matches(' ') } else { &s });
            let seen = if pre > 0 { s.as_str() } else { s.trim_matches(' ') };
            if !seen.is_empty() {
                x.page.stream.push(seen.to_string());
            }
            r = &r[end..];
            continue;
        };
        r = t.rest;
        let name = t.name.as_str();
        if name == "nav" {
            nav = if t.close { nav.saturating_sub(1) } else { nav + 1 };
        }
        // The links of a menu are items of their own, not one sentence.
        if !INLINE.contains(&name) || (nav > 0 && name == "a") {
            x.flush();
        }
        if name == "pre" {
            pre = if t.close { pre.saturating_sub(1) } else { pre + 1 };
        }
        if t.close {
            x.page.stream.push(format!("</{name}>"));
            continue;
        }
        in_body |= name == "body";
        let raw = matches!(name, "script" | "style" | "textarea" | "title").then(|| {
            let end = end_of(r, name);
            let body = &r[..end];
            r = &r[end..];
            body
        });
        if name == "title" && !in_body && x.page.title.is_none() {
            x.page.title = Some(fold(decode(raw.unwrap_or("")).trim()));
            continue;
        }
        if x.head(name, &t.attrs) {
            continue;
        }
        x.files(name, &mut t.attrs);
        let mut shown = format!("<{name}");
        for (k, v) in t.attrs.iter().filter(|(k, _)| k != "nonce" && k != "integrity") {
            shown.push(' ');
            shown.push_str(k);
            if !v.is_empty() {
                shown.push_str("=\"");
                shown.push_str(&if v.contains('\n') { fold(v) } else { v.clone() });
                shown.push('"');
            }
        }
        shown.push('>');
        x.page.stream.push(shown.clone());
        x.page.tags.push(shown);
        if let Some(body) = raw.map(str::trim).filter(|b| !b.is_empty()) {
            let json_ld = t.attrs.iter().any(|(k, v)| k == "type" && v.eq_ignore_ascii_case("application/ld+json"));
            match name {
                // By rule, so a rule changed on every page is one change.
                "style" => x.page.styles.extend(body.split_inclusive('}').map(|r| fold(r.trim())).filter(|r| !r.is_empty())),
                "script" => {
                    let body = x.named_in(body);
                    match json_ld.then(|| serde_json::from_str(&body)) {
                        Some(Ok(v)) => values("", &v, &mut x.page.data),
                        Some(Err(_)) => x.page.data.push(body),
                        None => x.page.scripts.push(body),
                    }
                }
                _ => {
                    x.page.stream.push(decode(body));
                    x.page.texts.push(decode(body));
                }
            }
        }
    }
    x.flush();
    x.page
}
