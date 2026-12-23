//! `#[cfg(...)]`: which builds hold a piece of code. A condition is read from the source, checked against a build, and
//! when the build does not meet it, turned into what a build must add.

use std::collections::BTreeSet;

use syn::punctuated::Punctuated;
use syn::{Attribute, Expr, Lit, Meta, Token};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Cfg {
    #[default]
    Always,
    Feature(String),
    /// `test`: a unit-test build.
    Test,
    /// Anything else, as `name` or `name = "value"`: a platform, or a flag set with `--cfg`.
    Flag(String, Option<String>),
    Not(Box<Cfg>),
    All(Vec<Cfg>),
    Any(Vec<Cfg>),
}

/// What a build has.
#[derive(Debug, Clone, Default)]
pub struct Build {
    pub features: BTreeSet<String>,
    pub test: bool,
}

/// What a build must change to hold some code.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Need {
    pub features: BTreeSet<String>,
    /// A default feature must be off.
    pub without: BTreeSet<String>,
    /// A platform or a `--cfg` flag, as written.
    pub flags: BTreeSet<String>,
    pub test: bool,
}

impl Need {
    pub fn is_empty(&self) -> bool {
        *self == Need::default()
    }

    fn and(mut self, o: Need) -> Need {
        self.features.extend(o.features);
        self.without.extend(o.without);
        self.flags.extend(o.flags);
        self.test |= o.test;
        self
    }

    fn cost(&self) -> usize {
        self.features.len() + self.without.len() + 4 * self.flags.len() + self.test as usize
    }
}

impl Cfg {
    pub fn and(self, o: Cfg) -> Cfg {
        match (self, o) {
            (Cfg::Always, c) | (c, Cfg::Always) => c,
            (a, b) if a == b => a,
            (Cfg::All(mut v), b) => {
                if !v.contains(&b) {
                    v.push(b);
                }
                Cfg::All(v)
            }
            (a, b) => Cfg::All(vec![a, b]),
        }
    }

    /// The conditions on one item, from its attributes.
    pub fn of(attrs: &[Attribute]) -> Cfg {
        attrs.iter().filter(|a| a.path().is_ident("cfg")).filter_map(|a| a.parse_args::<Meta>().ok()).fold(Cfg::Always, |c, m| c.and(Cfg::read(&m)))
    }

    fn read(m: &Meta) -> Cfg {
        let name = |p: &syn::Path| p.get_ident().map(|i| i.to_string()).unwrap_or_default();
        match m {
            Meta::Path(p) if p.is_ident("test") => Cfg::Test,
            Meta::Path(p) if p.is_ident("true") => Cfg::Always,
            Meta::Path(p) => Cfg::Flag(name(p), None),
            Meta::NameValue(nv) => {
                let value = match &nv.value {
                    Expr::Lit(l) => match &l.lit {
                        Lit::Str(s) => s.value(),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                if nv.path.is_ident("feature") { Cfg::Feature(value) } else { Cfg::Flag(name(&nv.path), Some(value)) }
            }
            Meta::List(l) => {
                let inner: Vec<Cfg> = l.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated).map(|p| p.iter().map(Cfg::read).collect()).unwrap_or_default();
                if l.path.is_ident("not") {
                    inner.into_iter().next().map_or(Cfg::Always, |c| Cfg::Not(Box::new(c)))
                } else if l.path.is_ident("any") {
                    Cfg::Any(inner)
                } else {
                    inner.into_iter().fold(Cfg::Always, Cfg::and)
                }
            }
        }
    }

    pub fn holds(&self, b: &Build) -> bool {
        self.need(b, true).is_some_and(|n| n.is_empty())
    }

    /// What `b` must change for the condition to be `want`. None: no change of features, platform or flags does it.
    pub fn need(&self, b: &Build, want: bool) -> Option<Need> {
        let is = |ok: bool, n: Need| if ok { Need::default() } else { n };
        let one = |s: &String| BTreeSet::from([s.clone()]);
        match self {
            Cfg::Always => want.then(Need::default),
            Cfg::Test if b.test == want => Some(Need::default()),
            Cfg::Test => want.then(|| Need { test: true, ..Need::default() }),
            Cfg::Feature(f) => {
                let n = if want { Need { features: one(f), ..Need::default() } } else { Need { without: one(f), ..Need::default() } };
                Some(is(b.features.contains(f) == want, n))
            }
            Cfg::Flag(k, v) => {
                let text = v.as_ref().map_or(k.clone(), |v| format!("{k} = {v:?}"));
                let text = if want { text } else { format!("not({text})") };
                Some(is(flag(k, v.as_deref()) == want, Need { flags: one(&text), ..Need::default() }))
            }
            Cfg::Not(c) => c.need(b, !want),
            // `not(all(a, b))` is `any(not(a), not(b))`.
            Cfg::All(v) if want => all(v, b, want),
            Cfg::Any(v) if !want => all(v, b, want),
            Cfg::All(v) | Cfg::Any(v) => v.iter().filter_map(|c| c.need(b, want)).min_by_key(Need::cost),
        }
    }
}

fn all(v: &[Cfg], b: &Build, want: bool) -> Option<Need> {
    let n = v.iter().map(|c| c.need(b, want)).try_fold(Need::default(), |a, n| Some(a.and(n?)))?;
    // A feature both on and off: no build has it.
    let mut then = b.clone();
    then.features.extend(n.features.iter().cloned());
    then.features.retain(|f| !n.without.contains(f));
    let met = v.iter().all(|c| c.need(&then, want).is_some_and(|m| m.features.is_empty() && m.without.is_empty()));
    met.then_some(n)
}

/// Whether the machine waterline runs on sets a flag. Cargo builds for it by default.
fn flag(name: &str, value: Option<&str>) -> bool {
    use std::env::consts::{ARCH, FAMILY, OS};
    match (name, value) {
        ("unix" | "windows", None) => FAMILY == name,
        ("debug_assertions", None) | ("panic", Some("unwind")) => true,
        ("target_family", Some(v)) => FAMILY == v,
        ("target_os", Some(v)) => OS == v,
        ("target_vendor", Some(v)) => (OS == "macos") == (v == "apple"),
        ("target_arch", Some(v)) => ARCH == v,
        ("target_pointer_width", Some(v)) => v == "64",
        ("target_endian", Some(v)) => v == "little",
        ("target_has_atomic", _) => true,
        ("target_env", Some(v)) => OS == "linux" && v == "gnu",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &str) -> Cfg {
        Cfg::read(&syn::parse_str(s).unwrap())
    }

    fn need(s: &str) -> Option<Need> {
        read(s).need(&Build { features: ["std".to_string()].into(), test: false }, true)
    }

    #[test]
    fn what_a_build_must_add() {
        assert!(need("feature = \"std\"").unwrap().is_empty());
        assert_eq!(need("feature = \"net\"").unwrap().features, ["net".to_string()].into());
        assert_eq!(need("not(feature = \"std\")").unwrap().without, ["std".to_string()].into());
        assert_eq!(need("all(feature = \"net\", feature = \"tls\")").unwrap().features.len(), 2);
        assert!(need("any(feature = \"net\", feature = \"std\")").unwrap().is_empty());
        assert!(need("not(any(feature = \"net\", feature = \"tls\"))").unwrap().is_empty());
        assert_eq!(need("all(feature = \"net\", not(feature = \"net\"))"), None);
        assert_eq!(need("target_os = \"wasi\"").unwrap().flags, ["target_os = \"wasi\"".to_string()].into());
        assert!(need("test").unwrap().test);
    }
}
