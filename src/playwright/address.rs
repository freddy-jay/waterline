//! The address a spec checks after a click: the argument of `toHaveURL` or `waitForURL`. A path is read as in a `goto`.
//! A glob or a simple regular expression is read into segments and held against every screen, since `/\/cart/` fits
//! `/cart` and `/cart/[id]` alike: only one that fits a single route says where the spec was.

use crate::routes::rank;

use super::read::{HOLE, app_path};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Address {
    /// A path or URL written out, with `~` for each value known only at runtime.
    Path(String),
    Pattern(Pattern),
    /// A function, a variable, or an expression that is not followed.
    Unread,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Seg {
    Text(String),
    /// Some value: it takes the place of `[id]`, not of a sibling's name, as in a `goto`.
    One,
    /// One segment or more.
    Many,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Pattern {
    segs: Vec<Seg>,
    /// Segments may come before these.
    open_start: bool,
    /// The first text may be the end of a segment (`/cart$/`).
    cut_start: bool,
    /// Segments may come after these.
    open_end: bool,
    /// The last text may be the start of a segment (`/\/cart/`).
    cut_end: bool,
    ignore_case: bool,
}

/// `toHaveURL('/cart')`, or with `glob`, `waitForURL('**/cart')`.
pub fn string(s: &str, glob: bool) -> Address {
    if !glob || !s.contains(['*', '{']) {
        return Address::Path(s.to_string());
    }
    read_glob(s).map_or(Address::Unread, Address::from)
}

/// The source of a regular expression.
pub fn regex(source: &str, ignore_case: bool) -> Address {
    match read_regex(source) {
        Some(p) => Address::from(Pattern { ignore_case, ..p }),
        None => Address::Unread,
    }
}

impl From<Pattern> for Address {
    fn from(p: Pattern) -> Address {
        match (p.segs.is_empty(), p.open_end) {
            (true, true) => Address::Unread,
            // `**/` and `/\/$/`: the home page.
            (true, false) => Address::Path("/".into()),
            _ => Address::Pattern(p),
        }
    }
}

/// Whether a host, as written before the path, can be the app's own.
fn own_host(host: &str) -> bool {
    host.contains(['*', '[', '+']) || app_path(&format!("http://{}/", host.replace('\\', ""))).is_some()
}

fn read_glob(s: &str) -> Option<Pattern> {
    if s.contains(['{', '[']) {
        return None;
    }
    // A query is no part of the route.
    let (s, query) = s.find(['?', '#']).map_or((s, false), |i| (s[..i].trim_end_matches('\\'), true));
    let mut p = Pattern::default();
    let rest = if let Some(r) = s.strip_prefix("**") {
        p.open_start = true;
        p.cut_start = !r.starts_with('/');
        r
    } else if let Some((scheme, r)) = s.split_once("://") {
        let at = r.find('/').unwrap_or(r.len());
        if !(scheme.starts_with("http") || scheme.contains('*')) || !own_host(&r[..at]) {
            return None;
        }
        &r[at..]
    } else {
        s.starts_with('/').then_some(s)?
    };
    let parts: Vec<&str> = rest.split('/').filter(|x| !x.is_empty()).collect();
    for (i, x) in parts.iter().enumerate() {
        let last = i + 1 == parts.len() && !query && !rest.ends_with('/');
        let head = x.trim_end_matches('*');
        p.segs.push(match *x {
            "*" | HOLE => Seg::One,
            "**" => Seg::Many,
            _ if x.contains(HOLE) => return None,
            _ if !x.contains('*') => Seg::Text(x.to_string()),
            // `/cart*` takes a query, and `/cart**` a page below it too.
            _ if last && !head.contains('*') => {
                p.cut_end = true;
                p.open_end = x.ends_with("**");
                Seg::Text(head.to_string())
            }
            _ if x.contains("**") => Seg::Many,
            _ => Seg::One,
        });
    }
    Some(p)
}

/// A quantifier at the start of `s`, and what follows it.
fn quantifier(s: &str) -> (&str, &str) {
    let n = match s.as_bytes().first() {
        Some(b'+' | b'*' | b'?') => 1,
        Some(b'{') => s.find('}').map_or(0, |i| i + 1),
        _ => 0,
    };
    let lazy = usize::from(n > 0 && s[n..].starts_with('?'));
    (&s[..n], &s[n + lazy..])
}

/// The length of the `[...]` or `(...)` that `s` starts with. None for a group in a group.
fn bracketed(s: &str) -> Option<usize> {
    let class = s.starts_with('[');
    let (mut escaped, mut inner) = (false, false);
    for (i, c) in s.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            ']' if class => return Some(i + 1),
            ']' => inner = false,
            _ if class || inner => {}
            '[' => inner = true,
            '(' => return None,
            ')' => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// What a group after the path says of its end, as in `(\?.*)?$` or `(\/|$)`: whether more segments may follow.
fn ending(group: &str, after: &str) -> Option<bool> {
    let (q, rest) = quantifier(after);
    if !(q.is_empty() || (q == "?" && rest == "$")) {
        return None;
    }
    let inner = group[1..group.len() - 1].trim_start_matches("?:").trim_start_matches("?=");
    // A `|` in a class is not looked for: such a group is not read.
    let mut more = false;
    for alt in inner.split('|') {
        if matches!(alt, "/" | "\\/") {
            more = true;
        } else if !(alt == "$" || ["\\?", "[?#]", "[#?]", "[?]", "#"].iter().any(|x| alt.starts_with(x))) {
            return None;
        }
    }
    Some(more)
}

/// Whether what a class or a wildcard takes can run over a `/`. None for a class of the characters themselves (`[/?]`).
fn crosses(token: &str) -> Option<bool> {
    match token {
        "\\d" | "\\w" => Some(false),
        "\\D" | "\\W" | "\\S" | "." => Some(true),
        _ => match token.strip_prefix("[^") {
            Some(not) => Some(!not.contains('/')),
            None => (!token.contains('/') && !token.contains("\\S") && !token.contains("\\D") && !token.contains("\\W")).then_some(false),
        },
    }
}

#[derive(Default)]
struct Segment {
    text: String,
    one: bool,
    many: bool,
}

impl Segment {
    fn is_empty(&self) -> bool {
        self.text.is_empty() && !self.one && !self.many
    }

    fn done(&mut self) -> Option<Seg> {
        let s = std::mem::take(self);
        Some(match s {
            Segment { many: true, .. } => Seg::Many,
            // A runtime value is a whole segment, or it is not known what it names.
            Segment { ref text, .. } if text == HOLE => Seg::One,
            Segment { ref text, .. } if text.contains(HOLE) => return None,
            Segment { one: true, .. } => Seg::One,
            Segment { text, .. } => Seg::Text(text),
        })
    }
}

fn read_regex(source: &str) -> Option<Pattern> {
    let mut s = source.strip_prefix('^').unwrap_or(source);
    let anchored = s.len() < source.len();
    let mut p = Pattern { open_start: !anchored, open_end: true, ..Pattern::default() };
    if let Some(r) = ["https?:", "https:", "http:"].iter().find_map(|x| s.strip_prefix(x)) {
        let r = r.strip_prefix("\\/\\/").or_else(|| r.strip_prefix("//"))?;
        // The first slash outside a class ends the host.
        let mut class = false;
        let at = r.char_indices().find(|&(_, c)| {
            class = (class || c == '[') && c != ']';
            c == '/' && !class
        });
        let at = at.map(|(i, _)| i - usize::from(r[..i].ends_with('\\')))?;
        let host = &r[..at];
        let any = host.contains(".*") || host.contains(".+");
        if !any && !own_host(host) {
            return None;
        }
        p.open_start = any;
        s = &r[at..];
    } else if let Some(r) = s.strip_prefix(".*").or_else(|| s.strip_prefix(".+")) {
        p.open_start = true;
        s = r;
    }
    let mut cur = Segment::default();
    // Between a slash and the next, or before the first.
    let mut slash = s.starts_with('/') || s.starts_with("\\/");
    p.cut_start = !slash;
    if p.cut_start && !p.open_start {
        return None;
    }
    while let Some(c) = s.chars().next() {
        let n = if c == '\\' { 1 + s[1..].chars().next()?.len_utf8() } else { c.len_utf8() };
        let token = &s[..n];
        match token {
            "$" => {
                if s.len() > 1 {
                    return None;
                }
                p.open_end = false;
                break;
            }
            "/" | "\\/" => {
                let (q, rest) = quantifier(&s[n..]);
                if !cur.is_empty() {
                    p.segs.push(cur.done()?);
                }
                slash = true;
                s = rest;
                match q {
                    "" => {}
                    // `\/?$`: a trailing slash or none.
                    "?" if s == "$" => {}
                    "?" if s.starts_with('(') && bracketed(s).and_then(|n| ending(&s[..n], &s[n..])).is_some() => {}
                    _ => return None,
                }
                continue;
            }
            "\\?" | "#" => {
                if !quantifier(&s[n..]).0.is_empty() {
                    return None;
                }
                p.open_end = false;
                break;
            }
            "\\b" => {
                if s.len() > n || cur.is_empty() {
                    return None;
                }
                p.segs.push(cur.done()?);
                return Some(p);
            }
            "(" | "[" => {
                let n = bracketed(s)?;
                let (group, after) = s.split_at(n);
                if matches!(group, "[?#]" | "[#?]" | "[?]") && quantifier(after).0.is_empty() {
                    p.open_end = false;
                    break;
                }
                if c == '('
                    && let Some(more) = ending(group, after)
                {
                    p.open_end = more;
                    if !cur.is_empty() {
                        p.segs.push(cur.done()?);
                    }
                    return Some(p);
                }
                let (q, rest) = quantifier(after);
                if matches!(q, "?" | "*") {
                    return None;
                }
                let over = if c == '[' { crosses(group)? } else { inside(group)? };
                cur.one = true;
                cur.many |= over && !(c == '[' && q.is_empty());
                s = rest;
            }
            "\\d" | "\\w" | "\\D" | "\\W" | "\\S" | "." => {
                let (q, rest) = quantifier(&s[n..]);
                // `/cart.*`: what follows is not said.
                if q == "*" && matches!(rest, "" | "$") && !cur.text.is_empty() && !cur.one && crosses(token)? {
                    break;
                }
                if q == "*" && !cur.is_empty() || q == "?" {
                    return None;
                }
                cur.one = true;
                cur.many |= !q.is_empty() && crosses(token)?;
                s = rest;
            }
            "|" | ")" | "^" | "*" | "+" | "?" | "{" => return None,
            _ => {
                let c = token.chars().last()?;
                // `\s`, `\1`, `\p{...}`.
                if n > c.len_utf8() && c.is_alphanumeric() || !quantifier(&s[n..]).0.is_empty() {
                    return None;
                }
                cur.text.push(c);
                s = &s[n..];
            }
        }
    }
    if !cur.is_empty() {
        // Without an end, the last text may go on.
        p.cut_end = p.open_end;
        p.segs.push(cur.done()?);
    } else if p.open_end && slash && !p.segs.is_empty() {
        // `/\/cart\//`: something below it.
        p.segs.push(Seg::Many);
    }
    Some(p)
}

/// The same for a group that stands for a value: `(\d+)`, `(?<id>[^/]+)`. None when it holds text of its own.
fn inside(group: &str) -> Option<bool> {
    let mut s = &group[1..group.len() - 1];
    if let Some(r) = s.strip_prefix("?<").filter(|r| !r.starts_with(['=', '!'])) {
        s = r.split_once('>')?.1;
    }
    s = s.strip_prefix("?:").unwrap_or(s);
    let n = match s.chars().next()? {
        '[' => bracketed(s)?,
        '\\' => 2,
        '.' => 1,
        _ => return None,
    };
    let (q, rest) = (s.get(n..)?.trim_end_matches('?'), s.get(..n)?);
    let (q, after) = quantifier(q);
    if !after.is_empty() || matches!(q, "?" | "*") || (rest.starts_with('\\') && !matches!(rest, "\\d" | "\\w" | "\\S")) {
        return None;
    }
    crosses(rest).map(|over| over && !q.is_empty())
}

impl Pattern {
    /// Which of these routes it fits: those that match the most of its text. Several when it does not tell them apart,
    /// none when no text of it is in a route.
    /// A route is its segments.
    pub fn fits(&self, routes: &[Vec<&str>]) -> Vec<usize> {
        let all: Vec<(usize, usize)> = routes.iter().enumerate().filter_map(|(i, u)| Some((i, self.score(u)?))).collect();
        let best = all.iter().map(|&(_, n)| n).max().unwrap_or(0);
        if best == 0 { Vec::new() } else { all.into_iter().filter(|&(_, n)| n == best).map(|(i, _)| i).collect() }
    }

    /// How many segments of its text a route has written out. None when it does not match.
    fn score(&self, route: &[&str]) -> Option<usize> {
        let starts = if self.open_start { route.len() } else { 1 };
        (0..starts).filter_map(|j| self.from(0, route, j)).max()
    }

    fn from(&self, i: usize, route: &[&str], j: usize) -> Option<usize> {
        let Some(seg) = self.segs.get(i) else { return (self.open_end || j == route.len()).then_some(0) };
        let at = route.get(j)?;
        let kind = rank(at);
        if kind == 0 {
            return Some(0);
        }
        match seg {
            Seg::Text(t) if kind == 2 => self.same(t, at, i).then(|| self.from(i + 1, route, j + 1))?.map(|n| n + 1),
            Seg::One if kind == 2 => None,
            Seg::Text(_) | Seg::One => self.from(i + 1, route, j + 1),
            Seg::Many => (j + 1..=route.len()).filter_map(|j| self.from(i + 1, route, j)).max(),
        }
    }

    fn same(&self, text: &str, name: &str, i: usize) -> bool {
        if self.ignore_case && !(text.is_ascii() && name.is_ascii()) {
            return false;
        }
        let (a, b);
        let (text, name) = if self.ignore_case {
            (a, b) = (text.to_ascii_lowercase(), name.to_ascii_lowercase());
            (a.as_str(), b.as_str())
        } else {
            (text, name)
        };
        match (self.cut_start && i == 0, self.cut_end && i + 1 == self.segs.len()) {
            (true, true) => name.contains(text),
            (true, false) => name.ends_with(text),
            (false, true) => name.starts_with(text),
            (false, false) => name == text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTES: [&str; 11] =
        ["/", "/(shop)/cart", "/post/[id]", "/post/[id]/edit", "/post/new", "/orders", "/orders/[id]", "/shop/items", "/items", "/docs/[...rest]", "/checkout"];

    fn fits(a: Address) -> Option<Vec<&'static str>> {
        match a {
            Address::Pattern(p) => Some(p.fits(&ROUTES.map(crate::routes::segments)).into_iter().map(|i| ROUTES[i]).collect()),
            Address::Path(p) => Some(vec![if p == "/" { "/" } else { "a path" }]),
            Address::Unread => None,
        }
    }

    #[test]
    fn regular_expressions() {
        let of = |s: &str| fits(regex(s, false));
        for one in [
            r"\/cart$", "/cart$", "cart$", "cart", r"\/cart", r".*\/cart", r"\/cart\/?$", r"\/cart(\?.*)?$", r"\/cart(\?|$)", r"\/cart(?:[?#]|$)",
            r"\/cart\?step=2", r"\/cart[?#]", r"\/cart\b", r"\/cart.*", r"\/cart(\/|$)", r"^https?:\/\/[^/]+\/cart$", r"^http:\/\/localhost:3000\/cart$",
            r"\/cart\/?(\?.*)?$",
        ] {
            assert_eq!(of(one), Some(vec!["/(shop)/cart"]), "{one}");
        }
        for one in [r"\/post\/\d+$", r"\/post\/[^/]+$", r"\/post\/[\w-]+$", r"\/post\/[0-9a-f-]{36}$", r"\/post\/(\d+)$", r"\/post\/(?<id>[^/]+)$", r"\/post\/p7$", r"\/post\/item-\d+$", "/post/~$"] {
            assert_eq!(of(one), Some(vec!["/post/[id]"]), "{one}");
        }
        assert_eq!(of(r"\/post\/new$"), Some(vec!["/post/new"]));
        assert_eq!(of(r"\/post\/\d+\/edit"), Some(vec!["/post/[id]/edit"]));
        assert_eq!(of(r"\/$"), Some(vec!["/"]));
        // Not one route.
        assert_eq!(of(r"\/orders"), Some(vec!["/orders", "/orders/[id]"]));
        assert_eq!(of(r"\/orders$"), Some(vec!["/orders"]));
        assert_eq!(of(r"\/orders(\/|$)"), Some(vec!["/orders", "/orders/[id]"]));
        assert_eq!(of(r"\/orders\/"), Some(vec!["/orders/[id]"]));
        assert_eq!(of(r"\/items$"), Some(vec!["/shop/items", "/items"]));
        assert_eq!(of(r"^https?:\/\/[^/]+\/items$"), Some(vec!["/items"]));
        assert_eq!(of(r"\/post\/\d+"), Some(vec!["/post/[id]", "/post/[id]/edit"]));
        assert_eq!(of(r"\/post\/.+"), Some(vec!["/post/[id]", "/post/[id]/edit", "/post/new"]));
        // No route has it.
        assert_eq!(of(r"\/login$"), Some(vec![]));
        assert_eq!(of(r"\/Cart$"), Some(vec![]));
        assert_eq!(fits(regex(r"\/Cart$", true)), Some(vec!["/(shop)/cart"]));
        for unread in [r"\/(cart|orders)$", r"cart|orders", r"\/car+t", r"\/cart(?!\/)", "", ".*", r"\/", r"\/post\/~x$", r"^https:\/\/example\.com\/cart$", r"\/cart(s)?$", r"\/post(\/\d+)?$"] {
            assert_eq!(of(unread), None, "{unread}");
        }
    }

    #[test]
    fn strings_and_globs() {
        let of = |s: &str| fits(string(s, true));
        for one in ["**/cart", "**/cart?**", "**/cart*", "**/cart**", "http://localhost:*/cart", "*://*/cart", "/cart*", "**cart"] {
            assert_eq!(of(one), Some(vec!["/(shop)/cart"]), "{one}");
        }
        assert_eq!(of("/cart"), Some(vec!["a path"]));
        assert_eq!(of("**/"), Some(vec!["/"]));
        assert_eq!(of("**/post/*"), Some(vec!["/post/[id]"]));
        assert_eq!(of("**/post/~"), Some(vec!["/post/[id]"]));
        assert_eq!(of("**/orders/**"), Some(vec!["/orders/[id]"]));
        assert_eq!(of("**/orders*"), Some(vec!["/orders"]));
        assert_eq!(of("**/orders**"), Some(vec!["/orders", "/orders/[id]"]));
        assert_eq!(of("**/{cart,orders}"), None);
        assert_eq!(of("https://example.com/**"), None);
        // `toHaveURL` takes a string as it is.
        assert_eq!(string("**/cart", false), Address::Path("**/cart".into()));
    }
}
