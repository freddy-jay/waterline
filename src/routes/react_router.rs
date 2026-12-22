//! React Router (framework mode, v7): routes come from `app/routes.ts` (`index`, `route`, `layout`, `prefix`), or
//! from file conventions when it calls `flatRoutes()` (`app/routes/concerts.$city.tsx`). `app/root.tsx` wraps every
//! route. A route with children wraps them too.

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_span::SourceType;

use super::{Adapter, RouteLayout, RouteScreen, RouteTable, segments};
use crate::resolve::{CODE_EXT, join};

pub struct ReactRouter {
    /// The app directory (where `routes.ts` and `root.tsx` live), repo-relative.
    pub app_dir: String,
    pub root: std::path::PathBuf,
}

/// One route from the config: its URL, file, and the routes nested under it.
#[derive(Debug, Default)]
struct Entry {
    url: String,
    file: Option<String>,
    is_layout: bool,
    children: Vec<Entry>,
}

fn string(e: &Expression) -> Option<String> {
    match e {
        Expression::StringLiteral(s) => s.value.as_str().map(String::from),
        Expression::TemplateLiteral(t) if t.expressions.is_empty() => {
            t.quasis.first().map(|q| q.value.raw.to_string())
        }
        _ => None,
    }
}

fn join_url(base: &str, path: &str) -> String {
    let p = path.trim_matches('/');
    let b = base.trim_end_matches('/');
    if p.is_empty() {
        if b.is_empty() {
            "/".into()
        } else {
            b.to_string()
        }
    } else {
        format!("{b}/{p}")
    }
}

impl ReactRouter {
    fn file(&self, rel: &str) -> String {
        join(&self.app_dir, rel)
    }

    /// Entries of an array literal of route calls.
    fn array(&self, e: &Expression, base: &str, flat: &mut bool) -> Vec<Entry> {
        let mut out = Vec::new();
        match e {
            Expression::ArrayExpression(a) => {
                for el in &a.elements {
                    match el {
                        ArrayExpressionElement::SpreadElement(s) => {
                            out.extend(self.array(&s.argument, base, flat))
                        }
                        el => {
                            if let Some(x) = el.as_expression() {
                                out.extend(self.array(x, base, flat));
                            }
                        }
                    }
                }
            }
            Expression::AwaitExpression(a) => out.extend(self.array(&a.argument, base, flat)),
            Expression::TSSatisfiesExpression(s) => {
                out.extend(self.array(&s.expression, base, flat))
            }
            Expression::TSAsExpression(s) => out.extend(self.array(&s.expression, base, flat)),
            Expression::CallExpression(c) => {
                let Expression::Identifier(id) = &c.callee else {
                    return out;
                };
                let args: Vec<&Expression> = c
                    .arguments
                    .iter()
                    .filter_map(|a| a.as_expression())
                    .collect();
                let children = |i: usize, base: &str, flat: &mut bool| {
                    args.get(i)
                        .filter(|a| matches!(a, Expression::ArrayExpression(_)))
                        .map(|a| self.array(a, base, flat))
                        .unwrap_or_default()
                };
                match id.name.as_str() {
                    "index" => out.push(Entry {
                        url: join_url(base, ""),
                        file: args.first().and_then(|a| string(a)).map(|f| self.file(&f)),
                        ..Default::default()
                    }),
                    "route" => {
                        let url = join_url(
                            base,
                            &args.first().and_then(|a| string(a)).unwrap_or_default(),
                        );
                        let file = args.get(1).and_then(|a| string(a)).map(|f| self.file(&f));
                        let mut kids = children(2, &url, flat);
                        kids.extend(children(3, &url, flat));
                        out.push(Entry {
                            url,
                            file,
                            is_layout: false,
                            children: kids,
                        });
                    }
                    "layout" => {
                        let file = args.first().and_then(|a| string(a)).map(|f| self.file(&f));
                        let mut kids = children(1, base, flat);
                        kids.extend(children(2, base, flat));
                        out.push(Entry {
                            url: base.to_string(),
                            file,
                            is_layout: true,
                            children: kids,
                        });
                    }
                    "prefix" => {
                        let url = join_url(
                            base,
                            &args.first().and_then(|a| string(a)).unwrap_or_default(),
                        );
                        out.extend(children(1, &url, flat));
                    }
                    "flatRoutes" => *flat = true,
                    _ => {}
                }
            }
            _ => {}
        }
        out
    }

    fn config(&self) -> (Vec<Entry>, bool) {
        let mut flat = false;
        for ext in CODE_EXT {
            let path = self.root.join(&self.app_dir).join(format!("routes.{ext}"));
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let alloc = Allocator::default();
            let ret = Parser::new(
                &alloc,
                &text,
                SourceType::from_path(&path).unwrap_or_default(),
            )
            .parse();
            for st in &ret.program.body {
                if let Statement::ExportDefaultDeclaration(d) = st {
                    if let Some(e) = d.declaration.as_expression() {
                        let entries = self.array(e, "", &mut flat);
                        return (entries, flat);
                    }
                }
            }
        }
        (Vec::new(), flat)
    }

    /// File-convention routes under `app/routes/`: (route id, url, file).
    fn flat_routes(&self, files: &[String]) -> Vec<(String, String, String)> {
        let prefix = format!("{}/routes/", self.app_dir);
        let mut out = Vec::new();
        for f in files.iter().filter(|f| f.starts_with(&prefix)) {
            let rel = &f[prefix.len()..];
            let stem = rel.rsplit_once('.').map_or(rel, |(s, _)| s);
            let id = match stem.split_once('/') {
                None => stem,
                Some((dir, "route")) => dir,
                Some(_) => continue, // a module beside a folder route, not a route
            };
            let mut segs = Vec::new();
            for seg in id.split('.') {
                let seg = seg.trim_end_matches('_');
                if seg == "_index" || seg.starts_with('_') || seg.is_empty() {
                    continue;
                }
                let seg = seg.trim_start_matches('(').trim_end_matches(')');
                segs.push(if seg == "$" {
                    "*".to_string()
                } else if let Some(p) = seg.strip_prefix('$') {
                    format!(":{p}")
                } else {
                    seg.to_string()
                });
            }
            out.push((id.to_string(), format!("/{}", segs.join("/")), f.clone()));
        }
        out
    }
}

fn collect(
    e: &Entry,
    parents: &[usize],
    screens: &mut Vec<RouteScreen>,
    layouts: &mut Vec<(RouteLayout, Vec<usize>)>,
) {
    let Some(file) = &e.file else { return };
    let mut mine = parents.to_vec();
    if !e.is_layout {
        screens.push(RouteScreen {
            id: e.url.clone(),
            url: e.url.clone(),
            section: String::new(),
            tabs: Vec::new(),
            files: vec![file.clone()],
        });
        for &p in parents {
            layouts[p].1.push(screens.len() - 1);
        }
    }
    if !e.children.is_empty() {
        layouts.push((
            RouteLayout {
                file: file.clone(),
                dir: String::new(),
                wraps: None,
            },
            Vec::new(),
        ));
        mine.push(layouts.len() - 1);
        for c in &e.children {
            collect(c, &mine, screens, layouts);
        }
    }
}

impl Adapter for ReactRouter {
    fn routes(&self, files: &[String]) -> RouteTable {
        let (entries, flat) = self.config();
        let mut screens: Vec<RouteScreen> = Vec::new();
        let mut layouts: Vec<(RouteLayout, Vec<usize>)> = Vec::new();
        for e in &entries {
            collect(e, &[], &mut screens, &mut layouts);
        }
        if flat {
            let routes = self.flat_routes(files);
            for (_, url, file) in &routes {
                screens.push(RouteScreen {
                    id: url.clone(),
                    url: url.clone(),
                    section: String::new(),
                    tabs: Vec::new(),
                    files: vec![file.clone()],
                });
            }
            // A route whose id is a dot-prefix of others renders them in its <Outlet />.
            for (id, _, file) in &routes {
                let kids: Vec<usize> = routes
                    .iter()
                    .enumerate()
                    .filter(|(_, (cid, _, _))| cid.starts_with(&format!("{id}.")))
                    .map(|(i, _)| screens.len() - routes.len() + i)
                    .collect();
                if !kids.is_empty() {
                    layouts.push((
                        RouteLayout {
                            file: file.clone(),
                            dir: String::new(),
                            wraps: None,
                        },
                        kids,
                    ));
                }
            }
        }
        let all: Vec<usize> = (0..screens.len()).collect();
        for ext in CODE_EXT {
            let root = format!("{}/root.{ext}", self.app_dir);
            if files.contains(&root) {
                layouts.push((
                    RouteLayout {
                        file: root,
                        dir: String::new(),
                        wraps: None,
                    },
                    all.clone(),
                ));
                break;
            }
        }
        let layouts = layouts
            .into_iter()
            .map(|(mut l, w)| {
                l.wraps = Some(w);
                l
            })
            .collect();
        RouteTable { screens, layouts, ..Default::default() }
    }

    fn opens(&self, link: &str, url: &str) -> bool {
        let a = segments(link);
        let b = segments(url);
        if a.is_empty() {
            return false;
        }
        for (i, seg) in b.iter().enumerate() {
            if *seg == "*" {
                return a.len() > i;
            }
            let Some(l) = a.get(i) else { return false };
            if !(l == seg || l.contains('*') || seg.starts_with(':')) {
                return false;
            }
        }
        a.len() == b.len()
    }
}
