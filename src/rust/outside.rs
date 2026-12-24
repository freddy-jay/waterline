//! What common functions of the standard library give back, so a value can be followed through them:
//! `carts.iter().map(|c| c.total())` calls `Cart::total` only when `c` is known to be a `Cart`.

use super::names::Ty;

/// Names that so many types share that a match by name alone says nothing.
pub const COMMON: &[&str] = &[
    "abs", "all", "and", "and_then", "any", "append", "as_bytes", "as_mut", "as_ref", "as_slice", "as_str", "borrow", "borrow_mut", "build", "bytes", "chain", "chars", "clear", "clone", "close", "cmp", "collect", "commit", "contains", "contains_key", "count",
    "default", "deref", "drain", "drop", "end", "ends_with", "entry", "enumerate", "eq", "err", "execute", "exists", "expect", "extend", "filter", "filter_map", "find", "first", "flat_map", "flatten", "flush", "fmt", "fold", "for_each", "from", "get", "get_mut",
    "get_or_insert_with", "hash", "id", "insert", "into", "into_iter", "is_empty", "is_err", "is_none", "is_ok", "is_some", "iter", "iter_mut", "join", "key", "keys", "kind", "last", "len", "lines", "load", "lock", "map", "map_err", "max", "min", "name", "next",
    "ok", "open", "parse", "path", "poll", "pop", "position", "push", "push_str", "read", "recv", "remove", "replace", "reserve", "resize", "retain", "rev", "run", "send", "set", "skip", "sort", "spawn", "split", "start", "starts_with", "status", "store", "sum",
    "take", "to_owned", "to_string", "trim", "unwrap", "update", "value", "values", "with", "write", "zip",
];

fn first(args: &[Ty]) -> Ty {
    args.first().cloned().unwrap_or_default()
}

fn of(name: &str, t: Ty) -> Ty {
    Ty::Outside(name.into(), vec![t])
}

fn pair(a: Ty, b: Ty) -> Ty {
    Ty::Tuple(vec![a, b])
}

fn is_map(t: &str) -> bool {
    t.ends_with("Map")
}

/// What a `for` loop, an iterator chain or an index takes out of a value, one at a time.
pub fn item(t: &Ty) -> Ty {
    match t {
        Ty::Outside(n, a) if is_map(n) && a.len() >= 2 => pair(a[0].clone(), a[1].clone()),
        Ty::Outside(n, a) if matches!(n.as_str(), "Box" | "Rc" | "Arc" | "Cow") => a.first().map(item).unwrap_or_default(),
        Ty::Outside(n, _) if n == "String" => Ty::Other,
        Ty::Outside(_, a) => first(a),
        Ty::Other => Ty::Other,
        _ => Ty::Unknown,
    }
}

/// What `x[..]` gives.
pub fn index(t: &Ty) -> Ty {
    match t {
        Ty::Outside(n, a) if is_map(n) && a.len() >= 2 => a[1].clone(),
        t => item(t),
    }
}

/// What an operator `?`, `.await` or `unwrap` leaves: the good case.
pub fn good(t: &Ty) -> Ty {
    match t {
        Ty::Outside(n, a) if matches!(n.as_str(), "Option" | "Result" | "LockResult" | "Poll") => first(a),
        Ty::Other => Ty::Other,
        _ => Ty::Unknown,
    }
}

/// What the closure given to `on.method(..)` takes, by argument.
pub fn closure_takes(on: &Ty, method: &str) -> Vec<Ty> {
    let Ty::Outside(n, a) = on else { return Vec::new() };
    let x = match n.as_str() {
        "Option" | "Result" => match method {
            "map_err" | "or_else" | "unwrap_or_else" | "inspect_err" => a.get(1).cloned().unwrap_or_default(),
            "map_or" | "map_or_else" => first(a),
            _ => first(a),
        },
        _ => item(on),
    };
    match method {
        "fold" | "try_fold" | "scan" => vec![Ty::Unknown, x],
        "retain" if is_map(n) => a.clone(),
        "reduce" | "max_by" | "min_by" | "sort_by" | "sort_unstable_by" | "is_sorted_by" | "dedup_by" => vec![x.clone(), x],
        _ => vec![x],
    }
}

/// What `on.method(..)` gives back. `closure`: the result of the first closure given to it. `arg`: the type of its first
/// argument.
pub fn method(on: &Ty, name: &str, closure: Option<&Ty>, arg: Option<&Ty>) -> Ty {
    // These keep the value, whatever it is.
    if matches!(name, "clone" | "to_owned" | "borrow" | "borrow_mut" | "as_ref" | "as_mut" | "as_deref" | "as_deref_mut" | "by_ref" | "cloned" | "copied" | "deref" | "deref_mut" | "to_vec" | "into_boxed_slice" | "into_inner" | "as_slice" | "as_mut_slice" | "inspect" | "context" | "with_context" | "inspect_err")
        && !matches!((on, name), (Ty::Outside(..), "borrow" | "borrow_mut" | "into_inner"))
    {
        return match (on, name) {
            // `Option<Box<T>>::as_deref` is `Option<&T>`: the box is seen through anyway.
            (Ty::Outside(n, a), "context" | "with_context") if n == "Option" => of("Result", first(a)),
            _ => on.clone(),
        };
    }
    let Ty::Outside(n, a) = on else {
        return match on {
            Ty::Other if !matches!(name, "into" | "parse") => Ty::Other,
            _ => Ty::Unknown,
        };
    };
    let made = || closure.cloned().unwrap_or_default();
    match n.as_str() {
        "Box" | "Rc" | "Arc" if !matches!(name, "into" | "downgrade") => method(&first(a), name, closure, arg),
        "RefCell" | "Mutex" | "RwLock" | "Cell" | "OnceCell" | "OnceLock" => match name {
            "borrow" | "borrow_mut" | "into_inner" | "get_mut" if n == "RefCell" => first(a),
            "lock" | "read" | "write" | "try_lock" | "into_inner" => of("Result", first(a)),
            "get" if n == "Cell" => first(a),
            "get" => of("Option", first(a)),
            "get_or_init" => first(a),
            _ => Ty::Unknown,
        },
        "Option" | "Result" => match name {
            "unwrap" | "expect" | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default" | "get_or_insert_with" | "insert" | "get_or_insert" => first(a),
            "ok" => of("Option", first(a)),
            "ok_or" | "ok_or_else" => of("Result", first(a)),
            "err" | "unwrap_err" | "expect_err" => a.get(1).cloned().unwrap_or_default(),
            "map" => Ty::Outside(n.clone(), vec![made()].into_iter().chain(a.get(1).cloned()).collect()),
            "and_then" | "map_or_else" | "map_or" => made(),
            "zip" => of("Option", pair(first(a), arg.map(good).unwrap_or_default())),
            "transpose" => match first(a) {
                Ty::Outside(m, b) => of(&m, of(n, first(&b))),
                _ => Ty::Unknown,
            },
            "flatten" => first(a),
            "iter" | "iter_mut" | "into_iter" => of("Iterator", first(a)),
            "is_some" | "is_none" | "is_ok" | "is_err" | "is_some_and" | "is_none_or" | "is_ok_and" => Ty::Other,
            _ => on.clone(),
        },
        "String" | "str" | "PathBuf" | "Path" | "OsString" | "OsStr" => match name {
            "parse" => Ty::Unknown,
            _ => Ty::Other,
        },
        _ => {
            let x = item(on);
            match name {
                "iter" | "iter_mut" | "into_iter" | "drain" | "par_iter" | "into_par_iter" | "par_iter_mut" | "filter" | "rev" | "skip" | "take" | "skip_while" | "take_while" | "step_by" | "peekable" | "fuse" | "cycle" | "chain" | "union" | "intersection" | "difference" | "sorted" | "sorted_by" | "sorted_by_key" | "unique" | "dedup" => of("Iterator", x),
                "collect" | "sum" | "product" => Ty::Unknown,
                "keys" | "into_keys" if is_map(n) => of("Iterator", first(a)),
                "values" | "values_mut" | "into_values" if is_map(n) => of("Iterator", a.get(1).cloned().unwrap_or_default()),
                "get" | "get_mut" | "remove" | "insert" if is_map(n) => of("Option", index(on)),
                "entry" if is_map(n) => Ty::Outside("Entry".into(), vec![index(on)]),
                "or_insert" | "or_default" | "or_insert_with" => first(a),
                "and_modify" => on.clone(),
                "get" | "get_mut" | "first" | "first_mut" | "last" | "last_mut" | "pop" | "pop_front" | "pop_back" | "front" | "back" | "next" | "next_back" | "nth" | "peek" | "find" | "max_by_key" | "min_by_key" | "max_by" | "min_by" | "max" | "min" | "reduce" | "pop_first" | "pop_last" => of("Option", x),
                "remove" | "swap_remove" => x,
                "map" => of("Iterator", made()),
                "filter_map" | "flat_map" | "find_map" | "map_while" => {
                    let made = made();
                    let inner = if good(&made) == Ty::Unknown { item(&made) } else { good(&made) };
                    of(if name == "find_map" { "Option" } else { "Iterator" }, inner)
                }
                "flatten" => of("Iterator", item(&x)),
                "enumerate" => of("Iterator", pair(Ty::Other, x)),
                "zip" => of("Iterator", pair(x, arg.map(item).unwrap_or_default())),
                "windows" | "chunks" | "chunks_exact" => of("Iterator", of("Vec", x)),
                "recv" | "try_recv" => of("Result", x),
                "fold" => arg.cloned().unwrap_or_default(),
                "try_fold" => made(),
                "partition" | "split_at" => pair(of("Vec", x.clone()), of("Vec", x)),
                "len" | "is_empty" | "contains" | "contains_key" | "count" | "any" | "all" | "position" | "starts_with" => Ty::Other,
                _ => Ty::Unknown,
            }
        }
    }
}

/// `Name::function(arg)` for a type outside the repo.
pub fn function(path: &[String], written: Vec<Ty>, arg: Option<&Ty>) -> Ty {
    let Some((last, before)) = path.split_last() else { return Ty::Unknown };
    match last.as_str() {
        "Some" => return of("Option", arg.cloned().unwrap_or_default()),
        "Ok" => return of("Result", arg.cloned().unwrap_or_default()),
        "Err" => return Ty::Outside("Result".into(), vec![Ty::Unknown, arg.cloned().unwrap_or_default()]),
        "take" | "replace" | "swap" | "black_box" if before.last().is_some_and(|b| b == "mem" || b == "hint") => return arg.cloned().unwrap_or_default(),
        _ => {}
    }
    let Some(t) = before.last().filter(|t| t.starts_with(char::is_uppercase) && *t != "Default") else { return Ty::Unknown };
    let args = match (written.is_empty(), last.as_str(), arg) {
        // `Arc::new(cart)`, `Arc::clone(&cart)`.
        (true, "new" | "from" | "pin", Some(a)) if !matches!(t.as_str(), "Vec" | "HashMap" | "BTreeMap") => vec![a.clone()],
        (true, "clone", Some(a)) => return a.clone(),
        _ => written,
    };
    match last.as_str() {
        "new" | "from" | "with_capacity" | "default" | "from_iter" | "pin" => Ty::Outside(t.clone(), args),
        _ => Ty::Unknown,
    }
}
