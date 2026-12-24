//! Render states for `--review`: when one screen is picked to check two changes, but the screen draws them in
//! branches that never render together (`if (wide) return <Table/>` then `return <Compact/>`, `wide ? <A/> : <B/>`,
//! `{wide && <A/>}` beside `{!wide && <B/>}`), one visit shows only one of them. The review then says that the screen
//! needs more than one state, and names the test and the line of each branch.
//!
//! The split is read from the source of the declaration where the two chains part: the last declaration both chains
//! pass through. Each reference there to the next declaration of a chain gets the branches around it: the arm of an
//! `if`, `? :`, `&&` or `||` it sits in, and the `if`s before it in its block that always return. Two changes need two
//! states when every reference to one sits on one side of a test and every reference to the other on the other side.
//! A chain is only one path, though: before a split is reported, every other drawn path from the screen is checked too,
//! and one place that draws both changes (`Compact` draws the shared part as well) means one state is enough.
//! An element stored first (`const panel = <Compact/>`, or a property of what a hook returns) counts where it is used, not
//! where it is made (see `stored`).
//! Tests are matched by their text, with `!` read as the other side. Which value a platform or a width gives is not
//! known: the review does not say which state a platform shows. Literal platform checks (`Platform.OS`) already split
//! the verify lists by platform.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_semantic::{AstNodes, NodeId, Scoping, SemanticBuilder};
use oxc_span::{GetSpan, SourceType, Span};
use rustc_hash::{FxHashMap, FxHashSet};
use waterline_core::{INIT, LATER, PLATFORM_BITS, SIDE_EFFECT, TYPE_ONLY, mask_of_name};

use crate::report::Report;
use crate::resolve::Resolver;
use crate::scenarios::{Flag, Need};
use crate::stored::KeyPath;

/// One test that splits the changes a screen covers into two states.
pub struct Split {
    /// The declaration that holds the test.
    pub site: u32,
    /// The test as written, without a leading `!`.
    pub test: String,
    /// 1-based line of the test.
    pub line: u32,
    /// Items drawn when the test holds, with the line of the reference.
    pub yes: Vec<(usize, u32)>,
    /// Items drawn when it does not.
    pub no: Vec<(usize, u32)>,
}

/// For each declaration a screen draws, the ones that lead to it.
type Users = FxHashMap<u32, Vec<u32>>;

/// A branch a reference sits in: (test text, the side, the test's line).
type Arm = (String, bool, u32);

/// One place in a declaration that uses a name, or the element made from it.
#[derive(Clone)]
struct Use {
    arms: Vec<Arm>,
    /// The name is called there: what it returns may hold an element that is drawn elsewhere.
    called: bool,
    /// Where the element is in the value the declaration returns, when it is returned.
    returned: Option<KeyPath>,
}

/// For each name a declaration refers to: the places that use it.
struct Refs {
    by_name: HashMap<String, Vec<Use>>,
    /// Local name to (specifier, imported name), for imports.
    imports: HashMap<String, (String, String)>,
}

/// What one review has read: each declaration's references, and each import's files.
pub struct Seen<'r> {
    resolver: Resolver<'r>,
    /// By declaration, and by where the functions it calls return an element (None: not looked at).
    refs: Mutex<HashMap<(u32, Option<KeyPath>), Arc<OnceLock<Option<Refs>>>>>,
    /// (screen node, change, change, platform bit) to whether one state draws both.
    together: Mutex<HashMap<(u32, u32, u32, u8), bool>>,
    /// The build flags a test reads through constants, by its declaration, text and line.
    flags: Mutex<HashMap<(u32, String, u32), Vec<Flag>>>,
    /// By declaration and the one it uses, what `named_once` found.
    named: Mutex<HashMap<(u32, u32), Option<Vec<Use>>>>,
    /// By screen and platform (its bit), what `drawn_from` found.
    drawn: Mutex<HashMap<(u32, u8), Arc<Users>>>,
}

impl<'r> Seen<'r> {
    pub fn new(rep: &Report<'r>) -> Seen<'r> {
        Seen {
            resolver: Resolver::over(rep.cfg, &rep.built.graph.files),
            refs: Mutex::default(),
            together: Mutex::default(),
            flags: Mutex::default(),
            named: Mutex::default(),
            drawn: Mutex::default(),
        }
    }
}

impl Report<'_> {
    /// The splits among `items` (index, chain from screen to change) on one screen, on any of `platforms`. Empty when
    /// one state shows them all, or when it cannot be told.
    pub(crate) fn splits(&self, seen: &Seen, items: &[(usize, &[u32])], platforms: &[&str]) -> Vec<Split> {
        let mut out: BTreeMap<(u32, String), Split> = BTreeMap::new();
        for (a, &(i, ca)) in items.iter().enumerate() {
            for &(j, cb) in &items[a + 1..] {
                let common = ca.iter().zip(cb).take_while(|(x, y)| x == y).count();
                if common == 0 || common >= ca.len() || common >= cb.len() {
                    continue;
                }
                let site = ca[common - 1];
                let (na, nb) = (ca[common], cb[common]);
                let (Some(ra), Some(rb)) = (self.arms_of(seen, site, na, &along(ca)), self.arms_of(seen, site, nb, &along(cb))) else {
                    continue;
                };
                let Some((test, side, line)) = opposed(&ra, &rb) else { continue };
                // The chains are one path each: another path may draw both in one state.
                let (ta, tb) = (ca[ca.len() - 1], cb[cb.len() - 1]);
                if platforms.iter().all(|p| self.drawn_together(seen, ca[0], ta, tb, mask_of_name(p))) {
                    continue;
                }
                let s = out.entry((site, test.clone())).or_insert_with(|| Split { site, test, line, yes: Vec::new(), no: Vec::new() });
                // The first reference's line: the last arm of each list holds it.
                let at = |r: &[Vec<Arm>]| r.iter().filter_map(|arms| arms.last().map(|a| a.2)).min().unwrap_or(line);
                let (la, lb) = (at(&ra), at(&rb));
                let (yes, no) = if side { ((i, la), (j, lb)) } else { ((j, lb), (i, la)) };
                if !s.yes.iter().any(|x| x.0 == yes.0) {
                    s.yes.push(yes);
                }
                if !s.no.iter().any(|x| x.0 == no.0) {
                    s.no.push(no);
                }
            }
        }
        let mut v: Vec<Split> = out.into_values().collect();
        for s in &mut v {
            s.yes.sort_unstable();
            s.no.sort_unstable();
        }
        v
    }

    /// What must hold for the last declaration of a chain to draw on its screen, whichever use draws it: the tests that
    /// every use of the next declaration sits behind, on one side, where no other way leads from the screen to the change.
    pub(crate) fn needs(&self, seen: &Seen, chain: &[u32]) -> Vec<Need> {
        let mut out = Vec::new();
        for w in chain.windows(2) {
            let tests = self.behind(seen, w[0], w[1], &along(chain));
            if !tests.is_empty() && !self.reaches_without(chain[0], chain[chain.len() - 1], (w[0], w[1])) {
                out.extend(tests);
            }
        }
        out
    }

    /// The same for a visit, which has to pick a use: a step per declaration that draws the next one behind a test. A
    /// step has one way per use: the tests around it, all of which must hold.
    pub(crate) fn steps(&self, seen: &Seen, chain: &[u32]) -> Vec<crate::scenarios::Step> {
        let mut out = Vec::new();
        let mut always = None;
        for w in chain.windows(2) {
            let Some(uses) = self.arms_of(seen, w[0], w[1], &along(chain)) else { continue };
            // An arm without a test is the reference's own line.
            if uses.iter().any(|u| u.iter().all(|a| a.0.is_empty())) {
                continue;
            }
            let (root, change) = (chain[0], chain[chain.len() - 1]);
            let only = !self.reaches_without(root, change, (w[0], w[1]));
            if !only && *always.get_or_insert_with(|| self.drawn_always(seen, root, change)) {
                continue;
            }
            let mut ways: Vec<Vec<Need>> = Vec::new();
            for u in &uses {
                let way = u.iter().filter(|a| !a.0.is_empty()).map(|a| self.need(seen, w[0], a)).collect();
                if !ways.contains(&way) {
                    ways.push(way);
                }
            }
            out.push(crate::scenarios::Step { ways, only });
        }
        out
    }

    /// True when some way from `from` to `to` has no test on it. Looks at the first declarations only, so false can also
    /// mean not found.
    fn drawn_always(&self, seen: &Seen, from: u32, to: u32) -> bool {
        const MOST: usize = 64;
        let free = |n: u32, t: u32, on: &dyn Fn(u32) -> Vec<u32>| {
            self.arms_of(seen, n, t, on).is_some_and(|uses| uses.iter().any(|u| u.iter().all(|a| a.0.is_empty())))
        };
        let mut before = HashMap::from_iter([(from, from)]);
        let mut queue = VecDeque::from([from]);
        let mut read = 0;
        while let Some(n) = queue.pop_front() {
            if n == to {
                let mut way = vec![to];
                while way[way.len() - 1] != from {
                    way.push(before[&way[way.len() - 1]]);
                }
                way.reverse();
                // With the way known, an element that a function returns is looked at where it is used.
                return way.windows(2).all(|w| free(w[0], w[1], &along(&way)));
            }
            if self.engine.is_hub(n) || read >= MOST {
                continue;
            }
            read += 1;
            for (t, flags) in self.engine.deps(n) {
                if flags & (TYPE_ONLY | LATER | SIDE_EFFECT | PLATFORM_BITS) == 0 && !before.contains_key(&t) && free(n, t, &|_| Vec::new()) {
                    before.insert(t, n);
                    queue.push_back(t);
                }
            }
        }
        false
    }

    /// The tests that every use of `next` in `site` sits behind, on one side. Empty when there is none, or when the
    /// uses cannot be read. `on` as in `arms_of`.
    pub(crate) fn behind(&self, seen: &Seen, site: u32, next: u32, on: &dyn Fn(u32) -> Vec<u32>) -> Vec<Need> {
        let Some(uses) = self.arms_of(seen, site, next, on) else { return Vec::new() };
        let Some((first, rest)) = uses.split_first() else { return Vec::new() };
        first
            .iter()
            .filter(|a| !a.0.is_empty() && rest.iter().all(|u| u.iter().any(|b| b.0 == a.0 && b.1 == a.1)))
            .map(|a| self.need(seen, site, a))
            .collect()
    }

    fn need(&self, seen: &Seen, site: u32, (test, holds, line): &Arm) -> Need {
        Need {
            test: test.clone(),
            holds: *holds,
            file: self.file(self.built.graph.node_file[site as usize]).to_string(),
            line: *line,
            site,
            flags: seen.flags.lock().unwrap().get(&(site, test.clone(), *line)).cloned().unwrap_or_default(),
        }
    }

    /// True when `from` still draws `to` with the edge `cut` taken away.
    fn reaches_without(&self, from: u32, to: u32, cut: (u32, u32)) -> bool {
        let mut seen = HashSet::from_iter([from]);
        let mut stack = vec![from];
        while let Some(n) = stack.pop() {
            if n == to {
                return true;
            }
            if self.engine.is_hub(n) {
                continue;
            }
            for (t, flags) in self.engine.deps(n) {
                if flags & (waterline_core::TYPE_ONLY | waterline_core::LATER) == 0 && (n, t) != cut && seen.insert(t) {
                    stack.push(t);
                }
            }
        }
        false
    }

    /// Empty when the source cannot be read. Read once, also when several threads ask for it.
    fn refs_of(&self, seen: &Seen, site: u32, path: Option<&KeyPath>) -> Arc<OnceLock<Option<Refs>>> {
        let of = seen.refs.lock().unwrap().entry((site, path.cloned())).or_default().clone();
        of.get_or_init(|| self.refs_in(seen, site, path));
        of
    }

    /// True when one state of the screen at `root` can draw both `a` and `b` on a platform (its bit): some declaration
    /// it draws has a reference on the way to `a` and another on the way to `b` that no test keeps apart, or is itself
    /// one of the two and draws the other. A reference whose branches cannot be read counts as always drawn.
    fn drawn_together(&self, seen: &Seen, root: u32, a: u32, b: u32, platform: u8) -> bool {
        let key = (root, a.min(b), a.max(b), platform);
        if let Some(&known) = seen.together.lock().unwrap().get(&key) {
            return known;
        }
        let found = self.find_together(seen, root, a, b, platform);
        seen.together.lock().unwrap().insert(key, found);
        found
    }

    /// What the screen at `root` draws on a platform, as in the draws tier: not through a store, a side-effect import, a
    /// type, or an event handler. Kept backwards, to find what leads to each change. Every pair of changes on a screen
    /// asks for it.
    fn drawn_from(&self, seen: &Seen, root: u32, platform: u8) -> Arc<Users> {
        if let Some(known) = seen.drawn.lock().unwrap().get(&(root, platform)) {
            return known.clone();
        }
        let mut users = Users::default();
        let mut reached = FxHashSet::from_iter([root]);
        let mut queue = VecDeque::from([root]);
        while let Some(n) = queue.pop_front() {
            if n != root && self.engine.is_hub(n) {
                continue;
            }
            for (to, flags) in self.engine.deps(n) {
                let on = ((flags & PLATFORM_BITS) >> 3) as u8;
                if flags & (TYPE_ONLY | SIDE_EFFECT | LATER) != 0 || (on != 0 && on & platform == 0) {
                    continue;
                }
                users.entry(to).or_default().push(n);
                if reached.insert(to) {
                    queue.push_back(to);
                }
            }
        }
        let users = Arc::new(users);
        seen.drawn.lock().unwrap().insert((root, platform), users.clone());
        users
    }

    fn find_together(&self, seen: &Seen, root: u32, a: u32, b: u32, platform: u8) -> bool {
        let users = self.drawn_from(seen, root, platform);
        let leads_to = |target: u32| {
            let mut set = FxHashSet::from_iter([target]);
            let mut stack = vec![target];
            while let Some(n) = stack.pop() {
                for &u in users.get(&n).into_iter().flatten() {
                    if set.insert(u) {
                        stack.push(u);
                    }
                }
            }
            set
        };
        let (to_a, to_b) = (leads_to(a), leads_to(b));
        if !to_a.contains(&root) || !to_b.contains(&root) {
            return false;
        }
        let next = |n: u32, set: &FxHashSet<u32>| -> BTreeSet<u32> {
            self.engine.deps(n).map(|(to, _)| to).filter(|to| set.contains(to) && users[to].contains(&n)).collect()
        };
        // Down from the screen, through the declarations that lead to both.
        let mut visited = HashSet::from_iter([root]);
        let mut queue = VecDeque::from([root]);
        while let Some(n) = queue.pop_front() {
            if n == a || n == b {
                return true;
            }
            let (na, nb) = (next(n, &to_a), next(n, &to_b));
            let arms = |to: u32, set: &FxHashSet<u32>, target: u32| {
                let on = |m: u32| if m == target { Vec::new() } else { next(m, set).into_iter().collect() };
                self.arms_of(seen, n, to, &on).unwrap_or_else(|| vec![Vec::new()])
            };
            let arms_b: Vec<(u32, Vec<Vec<Arm>>)> = nb.iter().map(|&y| (y, arms(y, &to_b, b))).collect();
            for &x in &na {
                let ax = arms(x, &to_a, a);
                for (_, ay) in arms_b.iter().filter(|(y, _)| *y != x) {
                    if ax.iter().any(|p| ay.iter().any(|q| opposed(std::slice::from_ref(p), std::slice::from_ref(q)).is_none())) {
                        return true;
                    }
                }
            }
            queue.extend(na.intersection(&nb).copied().filter(|&c| visited.insert(c)));
        }
        false
    }

    /// The arms of every use in `site` of the next node of a chain, or None when none is found. `on` gives the nodes
    /// that lead on from a node to the change.
    fn arms_of(&self, seen: &Seen, site: u32, next: u32, on: &dyn Fn(u32) -> Vec<u32>) -> Option<Vec<Vec<Arm>>> {
        Some(self.uses_of(seen, site, next, on, MAX_CALLS)?.into_iter().map(|u| u.arms).collect())
    }

    /// The uses in `site` of `next`. When `next` is a function called there that only returns the elements on the way
    /// to the change, these are the uses of those elements.
    fn uses_of(&self, seen: &Seen, site: u32, next: u32, on: &dyn Fn(u32) -> Vec<u32>, calls: u32) -> Option<Vec<Use>> {
        let uses = self.named_once(seen, site, next)?;
        if calls == 0 || !uses.iter().any(|u| u.called) {
            return Some(uses);
        }
        let mut paths = BTreeSet::new();
        for to in on(next) {
            let Some(inner) = self.uses_of(seen, next, to, on, calls - 1) else { return Some(uses) };
            for u in inner {
                match u.returned {
                    Some(p) => paths.insert(p),
                    // Used in the function itself: calling it is what matters.
                    None => return Some(uses),
                };
            }
        }
        if paths.is_empty() {
            return Some(uses);
        }
        let mut out = Vec::new();
        for p in &paths {
            out.extend(self.named(seen, self.refs_of(seen, site, Some(p)).get()?.as_ref()?, site, next)?);
        }
        Some(out)
    }

    /// `named`, looked up once: every pair of changes on a screen asks for the same declarations.
    fn named_once(&self, seen: &Seen, site: u32, next: u32) -> Option<Vec<Use>> {
        if let Some(known) = seen.named.lock().unwrap().get(&(site, next)) {
            return known.clone();
        }
        let found = self.refs_of(seen, site, None).get()?.as_ref().and_then(|refs| self.named(seen, refs, site, next));
        seen.named.lock().unwrap().insert((site, next), found.clone());
        found
    }

    /// The uses in `refs` (of `site`) of the names that stand for `next`.
    fn named(&self, seen: &Seen, refs: &Refs, site: u32, next: u32) -> Option<Vec<Use>> {
        let g = &self.built.graph;
        let (sf, nf) = (g.node_file[site as usize], g.node_file[next as usize]);
        let name = &g.node_name[next as usize];
        let from = self.file(sf);
        let mut found: Vec<Use> = Vec::new();
        for (local, uses) in &refs.by_name {
            let hit = match refs.imports.get(local) {
                Some((spec, imported)) => {
                    (imported == name || imported == "default" || imported == "*")
                        && seen.resolver.resolve(from, spec).iter().any(|f| f == self.file(nf))
                }
                None => sf == nf && local == name,
            };
            if hit {
                found.extend(uses.iter().cloned());
            }
        }
        (!found.is_empty()).then_some(found)
    }

    /// Parse the file of `site` and collect, per top-level name, its uses inside the declaration. `path` is where the
    /// functions it calls return an element.
    fn refs_in(&self, seen: &Seen, site: u32, path: Option<&KeyPath>) -> Option<Refs> {
        let g = &self.built.graph;
        let file = self.file(g.node_file[site as usize]);
        let text = std::fs::read_to_string(self.cfg.root.join(file)).ok()?;
        let name = &g.node_name[site as usize];
        // The declaration's lines; the screen's top-level code is the whole file.
        let lines = if name == INIT { None } else { Some(self.built.ranges.get(file)?.iter().find(|r| &r.0 == name).map(|r| (r.1, r.2))?) };
        let alloc = Allocator::default();
        let st = SourceType::from_path(Path::new(file)).unwrap_or_default();
        let ret = Parser::new(&alloc, &text, st).parse();
        if ret.fatal_error {
            return None;
        }
        let line_starts: Vec<u32> =
            std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i as u32 + 1)).collect();
        let line = |pos: u32| line_starts.partition_point(|&s| s <= pos) as u32;
        let sem = SemanticBuilder::new().with_build_nodes(true).build(&ret.program).semantic;
        let (scoping, nodes) = (sem.scoping(), sem.nodes());
        let mut imports = HashMap::default();
        for st in &ret.program.body {
            if let Statement::ImportDeclaration(d) = st {
                for s in d.specifiers.iter().flatten() {
                    let (local, imported) = match s {
                        ImportDeclarationSpecifier::ImportSpecifier(s) => (s.local.name.to_string(), s.imported.name().to_string()),
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (s.local.name.to_string(), "default".into()),
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (s.local.name.to_string(), "*".into()),
                    };
                    imports.insert(local, (crate::parse::js_text(d.source.value), imported));
                }
            }
        }
        let of_env = env_reads(scoping, nodes, &text, &line);
        // A test's own text shows a flag it reads itself, not one behind a constant.
        let saw = |e: &Expression, arm: &Arm| {
            let read: BTreeSet<Flag> = of_env.iter().filter(|(pos, _)| (e.span().start..e.span().end).contains(pos)).map(|(_, f)| f.clone()).collect();
            if !read.is_empty() {
                seen.flags.lock().unwrap().insert((site, arm.0.clone(), arm.2), read.into_iter().collect());
            }
        };
        let mut by_name: HashMap<String, Vec<Use>> = HashMap::default();
        for sym in scoping.iter_bindings_in(scoping.root_scope_id()) {
            for &rid in scoping.get_resolved_reference_ids(sym) {
                let at = scoping.get_reference(rid).node_id();
                let pos = nodes.get_node(at).span().start;
                let l = line(pos);
                if lines.is_some_and(|(a, b)| l < a || l > b) {
                    continue;
                }
                let uses = by_name.entry(scoping.symbol_name(sym).to_string()).or_default();
                for place in crate::stored::places(nodes, scoping, at, path) {
                    let mut arms: Vec<Arm> = place.nodes.iter().flat_map(|&n| arms(nodes, n, &text, &line, &saw)).collect();
                    // The reference's own line, last: `splits` reads it from there.
                    arms.push((String::new(), true, l));
                    uses.push(Use { arms, called: crate::stored::is_called(nodes, at), returned: place.returned });
                }
            }
        }
        Some(Refs { by_name, imports })
    }
}

/// Functions followed one through the other to where an element they return is used.
const MAX_CALLS: u32 = 4;

/// The way on along one chain: from each node, the one after it.
fn along(chain: &[u32]) -> impl Fn(u32) -> Vec<u32> + '_ {
    |n| chain.windows(2).find(|w| w[0] == n).map(|w| vec![w[1]]).unwrap_or_default()
}

/// A test that every reference of `a` sits on one side of and every reference of `b` on the other: (test, the side
/// of `a`, the test's line).
fn opposed(a: &[Vec<Arm>], b: &[Vec<Arm>]) -> Option<(String, bool, u32)> {
    let common = |r: &[Vec<Arm>]| -> BTreeSet<(String, bool, u32)> {
        let sets: Vec<BTreeSet<(String, bool, u32)>> =
            r.iter().map(|arms| arms.iter().filter(|x| !x.0.is_empty()).cloned().collect()).collect();
        let mut it = sets.into_iter();
        let first = it.next().unwrap_or_default();
        it.fold(first, |acc, s| {
            // Lines can differ for the same test (`wide && <A/>`, `!wide && <B/>`): match on test and side.
            acc.into_iter().filter(|x| s.iter().any(|y| y.0 == x.0 && y.1 == x.1)).collect()
        })
    };
    let (ca, cb) = (common(a), common(b));
    ca.into_iter().find(|x| cb.iter().any(|y| y.0 == x.0 && y.1 != x.1))
}

/// Every use of a constant set from the build's environment (`process.env.X`, `import.meta.env.X`): its position, and
/// the constant. Only what the source says; no environment is read.
fn env_reads(scoping: &Scoping, nodes: &AstNodes, text: &str, line: &dyn Fn(u32) -> u32) -> Vec<(u32, Flag)> {
    let mut out = Vec::new();
    if !text.contains("process.env") && !text.contains("import.meta.env") {
        return out;
    }
    for d in nodes.iter() {
        let AstKind::VariableDeclarator(v) = d.kind() else { continue };
        let (BindingPattern::BindingIdentifier(id), Some(init)) = (&v.id, &v.init) else { continue };
        // A function or an object only holds the flag somewhere inside.
        let whole = !matches!(
            init.without_parentheses(),
            Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) | Expression::ObjectExpression(_) | Expression::ArrayExpression(_)
        );
        let (value, flip) = test_text(init, text);
        if !scoping.symbol_flags(id.symbol_id()).is_const_variable() || !whole || value.len() > 120 || !(value.contains("process.env") || value.contains("import.meta.env")) {
            continue;
        }
        let flag = Flag { name: id.name.to_string(), value: if flip { format!("!({value})") } else { value }, line: line(d.span().start) };
        for r in scoping.get_resolved_references(id.symbol_id()) {
            out.push((nodes.get_node(r.node_id()).span().start, flag.clone()));
        }
    }
    out
}

/// The branches around a reference, innermost first. `saw` is told each test.
fn arms(nodes: &AstNodes, at: NodeId, text: &str, line: &dyn Fn(u32) -> u32, saw: &dyn Fn(&Expression, &Arm)) -> Vec<Arm> {
    let mut out = Vec::new();
    branches(nodes, at, &mut |e, side| {
        let (t, flip) = test_text(e, text);
        let arm = (t, side != flip, line(e.span().start));
        saw(e, &arm);
        out.push(arm);
    });
    out
}

/// Each test around a node, innermost first, with the side of it the node is on: the arm of an `if`, `? :`, `&&` or
/// `||`, and the `if`s before it in its block that always return.
pub(crate) fn branches(nodes: &AstNodes, at: NodeId, found: &mut dyn FnMut(&Expression, bool)) {
    let mut prev = nodes.get_node(at).span();
    for a in nodes.ancestor_ids(at) {
        match nodes.kind(a) {
            AstKind::IfStatement(s) => {
                if s.consequent.span() == prev {
                    found(&s.test, true);
                } else if s.alternate.as_ref().is_some_and(|x| x.span() == prev) {
                    found(&s.test, false);
                }
            }
            AstKind::ConditionalExpression(c) => {
                if c.consequent.span() == prev {
                    found(&c.test, true);
                } else if c.alternate.span() == prev {
                    found(&c.test, false);
                }
            }
            AstKind::LogicalExpression(l) if l.right.span() == prev => match l.operator {
                LogicalOperator::And => found(&l.left, true),
                LogicalOperator::Or => found(&l.left, false),
                _ => {}
            },
            AstKind::BlockStatement(b) => returned_before(&b.body, prev, found),
            AstKind::FunctionBody(b) => returned_before(&b.statements, prev, found),
            _ => {}
        }
        prev = nodes.get_node(a).span();
    }
}

/// What the statements before the one at `prev` in a block say of the code after them: past `if (x) return ...`, `x` has
/// failed.
fn returned_before(body: &[Statement], prev: Span, found: &mut dyn FnMut(&Expression, bool)) {
    let Some(i) = body.iter().position(|s| s.span() == prev) else { return };
    for s in &body[..i] {
        passed(s, found);
    }
}

/// What holds once a statement is passed: in `if (a) return ...; else if (b) return ...`, neither test.
fn passed(s: &Statement, found: &mut dyn FnMut(&Expression, bool)) {
    let Statement::IfStatement(s) = s else { return };
    if returns(&s.consequent) {
        found(&s.test, false);
        if let Some(a) = &s.alternate {
            passed(a, found);
        }
    } else if s.alternate.as_ref().is_some_and(returns) {
        found(&s.test, true);
    }
}

/// A statement that always returns: `return`, or a block that ends in one.
fn returns(s: &Statement) -> bool {
    match s {
        Statement::ReturnStatement(_) => true,
        Statement::BlockStatement(b) => b.body.last().is_some_and(returns),
        _ => false,
    }
}

/// A test as text without spaces or parentheses, and whether an odd number of `!` was stripped from it.
pub(crate) fn test_text(e: &Expression, text: &str) -> (String, bool) {
    let mut e = e.without_parentheses();
    let mut flip = false;
    while let Expression::UnaryExpression(u) = e {
        if u.operator != UnaryOperator::LogicalNot {
            break;
        }
        flip = !flip;
        e = u.argument.without_parentheses();
    }
    let s = e.span();
    let t: String = text[s.start as usize..s.end as usize].split_whitespace().collect::<Vec<_>>().join(" ");
    (t, flip)
}
