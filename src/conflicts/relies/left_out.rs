//! One branch makes a function leave a field out of what it gives back; the other newly saves or sends that result as if
//! it were complete. Git and the types are content, and the field never arrives.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder};
use oxc_span::{GetSpan, SourceType, Span};

use super::{At, File, Found, Why, named, starts};

mod needs;
mod omits;
mod sends;

pub use needs::{Definitions, Need};
pub use sends::Sent;

/// A function that now leaves a field out of its result.
pub struct Left {
    function: String,
    field: String,
    at: At,
    /// The part of the result that the field was in, where the code tells: `lines` in `{ ...o, lines: withoutLater(o.lines) }`.
    inside: Option<String>,
    /// The files of the function and of the helpers that do it.
    files: BTreeSet<String>,
}

/// What a side makes functions leave out.
pub fn read(files: &[File]) -> Vec<Left> {
    let may = |l: &str| ["...", "delete ", "omit(", "undefined"].iter().any(|w| l.contains(w));
    let fresh: Vec<Vec<&str>> = files
        .iter()
        .map(|f| {
            let old: BTreeSet<&str> = f.was.iter().flat_map(|t| t.lines()).map(str::trim).collect();
            f.now.lines().map(str::trim).filter(|l| !old.contains(l)).collect()
        })
        .collect();
    // Parsing is slow: only a file with a new line that can leave a field out is read, and then those that newly name a
    // function of it that does.
    let some = |on: &[bool], now: bool| -> Vec<(&str, &str)> {
        let with = files.iter().zip(on).filter(|(_, on)| **on);
        with.filter_map(|(f, _)| Some((f.name.as_str(), if now { &f.now } else { f.was.as_deref()? }))).collect()
    };
    let mut on: Vec<bool> = fresh.iter().map(|l| l.iter().any(|l| may(l))).collect();
    if !on.contains(&true) {
        return Vec::new();
    }
    let mut now = omits::all(&some(&on, true));
    let helpers: BTreeSet<&str> = now.iter().filter(|(_, l)| !l.is_empty()).map(|((_, n), _)| n.as_str()).collect();
    let more: Vec<bool> = fresh.iter().zip(&on).map(|(l, on)| !on && l.iter().any(|l| helpers.iter().any(|h| has_word(l, h)))).collect();
    if more.contains(&true) {
        on.iter_mut().zip(more).for_each(|(on, m)| *on |= m);
        now = omits::all(&some(&on, true));
    }
    if now.values().all(BTreeMap::is_empty) {
        return Vec::new();
    }
    let was = omits::all(&some(&on, false));
    let mut out = Vec::new();
    for ((file, function), fields) in now {
        // A new function has no caller that expects all of it.
        let Some(before) = was.get(&(file.clone(), function.clone())) else { continue };
        for (field, o) in fields.into_iter().filter(|(k, _)| !before.contains_key(k)) {
            out.push(Left { function: function.clone(), field, at: At(file.clone(), o.line), inside: o.inside, files: o.files });
        }
    }
    out
}

/// The functions that leave something out.
pub fn names(left: &[Left]) -> impl Iterator<Item = &str> {
    left.iter().map(|l| l.function.as_str())
}

/// Where `files` newly pass on the result of a function of `names`. Read once for a side, for the functions of all others.
pub fn sent(files: &[File], names: &BTreeSet<&str>) -> Vec<Sent> {
    let mut out = Vec::new();
    for f in files {
        let said: BTreeSet<&str> = names.iter().copied().filter(|n| has_word(&f.now, n)).collect();
        if said.is_empty() {
            continue;
        }
        let now = sends::read(&f.name, &f.now, &said);
        if now.is_empty() {
            continue;
        }
        let old = f.was.as_deref().map(|t| sends::read(&f.name, t, &said)).unwrap_or_default();
        out.extend(now.into_iter().filter(|s| !old.iter().any(|o| o.by == s.by && o.same(s))));
    }
    out
}

/// Where `mine` passes on what a function of `theirs` no longer holds.
pub fn clash(set: usize, mine: &[Sent], on: usize, theirs: &[Left]) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    for s in mine {
        for l in theirs.iter().filter(|l| l.function == s.src.function && s.src.holds(l.inside.as_deref())) {
            // It takes the field from elsewhere.
            if has_word(&s.text, &l.field) {
                continue;
            }
            let why = Why::LeftOut { function: l.function.clone(), to: s.to.clone(), part: s.src.slot.clone(), files: l.files.clone(), needs: s.needs() };
            out.push(Found { set, on, field: l.field.clone(), changed: l.at.clone(), relies: s.at.clone(), why });
        }
    }
    out
}

/// Whether the side that sends the result leaves the field out too, or the other sends the result there as well.
/// `changed` has the files where it is left out as the first side has them.
pub fn known(f: &Found, changed: &[(&str, &str)], relies: Option<&str>) -> bool {
    let Why::LeftOut { function, to, part, .. } = &f.why else { return false };
    let names = BTreeSet::from([function.as_str()]);
    omits::all(changed).get(&(f.changed.0.clone(), function.clone())).is_some_and(|l| l.contains_key(&f.field))
        || relies.is_some_and(|t| t.contains(function) && sends::read(&f.relies.0, t, &names).iter().any(|s| s.to == *to && s.src.slot == *part))
}

fn has_word(text: &str, word: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    text.match_indices(word).any(|(i, _)| !text[..i].chars().next_back().is_some_and(part) && !text[i + word.len()..].chars().next().is_some_and(part))
}

/// The functions at the top of a file, each with its span.
fn functions<'a, 'b>(p: &'b Program<'a>) -> Vec<(String, Function2<'a, 'b>)> {
    let mut out = Vec::new();
    for s in &p.body {
        let d = match s {
            Statement::ExportDeclaration(e) => Some(&e.declaration),
            Statement::ExportDefaultDeclaration(e) => {
                if let ExportDefaultDeclarationKind::FunctionDeclaration(f) = &e.declaration
                    && let Some(id) = &f.id
                {
                    out.push((id.name.to_string(), Function2::Plain(f)));
                }
                None
            }
            s => s.as_declaration(),
        };
        match d {
            Some(Declaration::FunctionDeclaration(f)) => {
                if let Some(id) = &f.id {
                    out.push((id.name.to_string(), Function2::Plain(f)));
                }
            }
            Some(Declaration::VariableDeclaration(v)) => {
                for d in &v.declarations {
                    let (Some(id), Some(init)) = (d.id.get_binding_identifier(), &d.init) else { continue };
                    out.push((id.name.to_string(), Function2::Value(init)));
                }
            }
            _ => {}
        }
    }
    out
}

/// A function at the top of a file: a declaration, or the value of a constant (an arrow function, a hook's result).
enum Function2<'a, 'b> {
    Plain(&'b Function<'a>),
    Value(&'b Expression<'a>),
}

impl<'a> Function2<'a, '_> {
    fn walk(&self, v: &mut impl Visit<'a>) {
        match self {
            Function2::Plain(f) => v.visit_function(f, oxc_semantic::ScopeFlags::Function),
            Function2::Value(e) => v.visit_expression(e),
        }
    }

    fn span(&self) -> Span {
        match self {
            Function2::Plain(f) => f.span,
            Function2::Value(e) => e.span(),
        }
    }
}

/// Reads each function at the top of a file with its names resolved.
fn each(path: &str, text: &str, mut read: impl for<'a> FnMut(String, Function2<'a, '_>, &Scoping, &[u32])) {
    let alloc = Allocator::default();
    let ret = Parser::new(&alloc, text, SourceType::from_path(Path::new(path)).unwrap_or_default()).parse();
    if ret.fatal_error {
        return;
    }
    let sem = SemanticBuilder::new().build(&ret.program).semantic;
    let starts = starts(text);
    for (name, f) in functions(&ret.program) {
        read(name, f, sem.scoping(), &starts);
    }
}

fn line(starts: &[u32], at: Span) -> u32 {
    starts.partition_point(|&s| s <= at.start) as u32
}

/// The name of something declared or imported at the top of the file.
fn at_top<'b>(scoping: &Scoping, i: &'b IdentifierReference) -> Option<&'b str> {
    let s = scoping.get_reference(i.reference_id.get()?).symbol_id()?;
    (scoping.symbol_scope_id(s) == scoping.root_scope_id()).then_some(i.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAS: &str = "export function stamped(o: Order) {\n  return { ...o, at: 1 };\n}\n";
    const NOW: &str = "export function stamped({ later, ...o }: Order) {\n  return { ...o, at: 1 };\n}\n";

    fn file(now: &str, was: &str) -> Vec<File> {
        vec![File { name: "a.ts".into(), now: now.into(), was: Some(was.into()) }]
    }

    fn clashes(mine: &[File], left: &[Left]) -> Vec<Found> {
        clash(0, &sent(mine, &names(left).collect()), 1, left)
    }

    fn found(change: &str, code: &str, was: &str) -> Vec<(String, u32)> {
        clashes(&file(code, was), &read(&file(change, WAS))).into_iter().map(|f| (f.field, f.relies.1)).collect()
    }

    #[test]
    fn a_result_that_is_saved_as_if_complete() {
        let later = vec![("later".to_string(), 2)];
        assert_eq!(found(NOW, "export async function close(o) {\n  await db.from('h').insert(stamped(o)); }", ""), later);
        assert_eq!(found(NOW, "export async function close(o) { const whole = stamped(o);\n  await db.from('h').insert({ lines: whole.lines }); }", ""), later);
        assert_eq!(found(NOW, "export const close = (o) =>\n  fetch('/h', { method: 'POST', body: JSON.stringify(stamped(o)) });", ""), later);
        for change in [
            WAS.replace("at: 1", "at: 1, later: undefined"),
            WAS.replace("return {", "const c = {").replace("};\n}", "};\n  delete c.later;\n  return c;\n}"),
            WAS.replace("...o", "...omit(o, ['later'])"),
            WAS.replace("return { ...o", "return { ...o, lines: o.lines.map(({ later, ...l }) => l)"),
        ] {
            assert_eq!(found(&change, "export const close = (o) =>\n  save(stamped(o));", ""), later, "{change}");
        }
    }

    #[test]
    fn a_helper_that_takes_it_out() {
        let later = vec![("later".to_string(), 2)];
        let whole = WAS.replace("...o,", "...o, lines: withoutLater(o.lines),");
        let code = "export const close = (o) => { const whole = stamped(o);\n  return db.from('h').insert({ open: whole.lines }); }";
        for helper in [
            "const withoutLater = (lines: Line[]): Line[] => lines.map(({ later: _later, ...l }) => l);",
            "const endedLine = (l) => without(l, 'later');\nconst withoutLater = (lines) => lines.map(endedLine);\nfunction without(row, ...keys) { const out = { ...row }; for (const k of keys) delete out[k]; return out; }",
        ] {
            assert_eq!(found(&format!("{whole}{helper}"), code, ""), later, "{helper}");
            let mut change = file(&whole.replace("};\n}", "};\n}\nimport { withoutLater } from './lines';"), WAS);
            change.push(File { name: "lines.ts".into(), now: format!("export {helper}"), was: None });
            let left = read(&change);
            assert_eq!(left.len(), 1, "{helper}");
            assert_eq!((left[0].at.clone(), left[0].inside.as_deref(), left[0].files.len()), (At("a.ts".into(), 2), Some("lines"), 2));
        }
        let helper = "const withoutLater = (lines) => lines.map(({ later, ...l }) => l);";
        assert_eq!(found(&format!("{whole}{helper}"), "export const close = (o) => db.from('h').insert({ id: stamped(o).id });", ""), [], "another part");
        let asked = WAS.replace("at: 1", "at: withoutLater(o.lines).length ? 1 : 2");
        assert_eq!(found(&format!("{asked}{helper}"), code, ""), [], "only asked");
    }

    #[test]
    fn a_store_and_what_a_selector_takes() {
        let store = "export const useAccount = create<Account>()(persist(() => ({ id: '1', prefs: {} }), { name: 'a', migrate: (o) => { return o; } }));";
        let tidy = store.replace("{ return o;", "{ delete o.prefs.later; return o;");
        let by = |change: &str, was: &str, code: &str| clashes(&file(code, ""), &read(&file(change, was))).len();
        let save = |pick: &str| format!("export function useSend() {{ const user = useAccount({pick}); return () => save(user); }}");
        assert_eq!(by(&tidy, store, &save("")), 0, "migrate gives nothing back");
        let hook = "export function useAccount(pick) { const all = useAll(); return pick({ ...all }); }";
        let less = hook.replace("const all", "const { later, ...all }");
        assert_eq!((by(&less, hook, &save("")), by(&less, hook, &save("(s) => s.name"))), (1, 0));
        let inside = hook.replace("...all }", "...all, prefs: all.prefs.map(({ later, ...p }) => p) }");
        assert_eq!((by(&inside, hook, &save("(s) => s.prefs.list")), by(&inside, hook, &save("(s) => s.name"))), (1, 0));
    }

    #[test]
    fn a_function_that_hands_on_and_leaves_out_too() {
        // `clean` is one of the functions asked for, because of another branch: what it is given still counts.
        let names = BTreeSet::from(["clean", "stamped"]);
        let sent = sent(&file("import { clean } from './clean';\nexport const close = (o) => save(clean(stamped(o)));", ""), &names);
        let mut from: Vec<&str> = sent.iter().map(|s| s.src.function.as_str()).collect();
        from.sort_unstable();
        assert_eq!(from, ["clean", "stamped"]);
    }

    #[test]
    fn a_new_part_of_what_is_sent() {
        let was = "export const close = (o) => { const whole = stamped(o);\n  return save({ order: whole.lines }); }";
        let now = was.replace("lines }", "lines, open: whole.lines }");
        assert_eq!(found(NOW, &now, was), [("later".to_string(), 2)]);
        assert_eq!(found(NOW, &now, &now), []);
    }

    #[test]
    fn what_arrives_whole_is_quiet() {
        let code = "export const close = (o) => save(stamped(o));";
        for change in [
            WAS.replace("at: 1", "at: 2"),
            WAS.replace("(o: Order)", "({ later, ...o }: Order)").replace("at: 1", "at: 1, waiting: later"),
            WAS.replace("(o: Order)", "({ later: _l, ...o }: Order)").replace("at: 1", "at: 1, later: []"),
        ] {
            assert_eq!(found(&change, code, ""), [], "{change}");
        }
        assert_eq!(found(NOW, "export const close = (o) => save({ ...stamped(o), later: o.later });", ""), [], "taken from elsewhere");
        assert_eq!(found(NOW, "export const close = (o) => show(stamped(o));", ""), [], "not saved");
        assert_eq!(found(NOW, &format!("// moved\n{code}"), code), [], "it did so before");
    }
}
