//! A file with only some of its declarations: the lines of the others are blank, with their names still declared. Every
//! line stays where it is. Parsing it takes a part of the time of the whole file.

use std::collections::BTreeMap;

/// What a statement that declares something starts with.
const STARTS: [&str; 13] = ["export", "const", "let", "var", "function", "async", "class", "abstract", "type", "interface", "enum", "declare", "namespace"];

/// `text` with the declarations `keep` and what no declaration holds, such as its imports. `ranges`: the name and the first
/// and last line of each declaration. None when the lines don't tell the declarations apart, or nothing is left out.
pub fn excerpt(text: &str, ranges: &[(String, u32, u32)], keep: &[&str]) -> Option<String> {
    let mut lines: Vec<(usize, usize)> = Vec::new();
    for l in text.split_inclusive('\n') {
        let start = lines.last().map_or(0, |l| l.1);
        lines.push((start, start + l.len()));
    }
    // Not `export { keep } from './keep'`: that declares no name here.
    let starts = |line: u32| {
        let t = lines.get((line as usize).wrapping_sub(1)).map_or("", |&(a, b)| &text[a..b]);
        let on = t.strip_prefix("export ").map_or(t, |r| r.trim_start().trim_start_matches("type ").trim_start());
        !on.starts_with(['{', '*']) && STARTS.iter().any(|s| t.strip_prefix(s).is_some_and(|r| r.starts_with(char::is_whitespace)))
    };
    let mut kept: Vec<(u32, u32)> = Vec::new();
    for name in keep {
        let before = kept.len();
        kept.extend(ranges.iter().filter(|r| r.0 == *name).map(|r| (r.1, r.2)));
        if kept.len() == before || !kept[before..].iter().all(|r| starts(r.0)) {
            return None;
        }
    }
    // One statement may declare several names, and one line may hold several statements.
    let mut rest: BTreeMap<(u32, u32), Vec<&str>> = BTreeMap::new();
    for (name, a, b) in ranges {
        rest.entry((*a, *b)).or_default().push(name);
    }
    let all: Vec<(u32, u32)> = rest.keys().copied().collect();
    let meets = |x: (u32, u32), y: (u32, u32)| x.0 <= y.1 && y.0 <= x.1;
    let mut out = text.as_bytes().to_vec();
    let mut less = false;
    // The last line of those before it.
    let mut last = 0;
    for (i, (at, names)) in rest.into_iter().enumerate() {
        let shared = at.0 <= last || all.get(i + 1).is_some_and(|&n| meets(n, at));
        last = last.max(at.1);
        if shared || kept.iter().any(|&k| meets(k, at)) || !starts(at.0) {
            continue;
        }
        let Some(&(_, end)) = lines.get(at.1 as usize - 1) else { return None };
        let (start, first_end) = lines[at.0 as usize - 1];
        let declared: String = names.iter().filter(|n| **n != "default").map(|n| format!("var {n};")).collect();
        let last_line = &text[lines[at.1 as usize - 1].0..end];
        if declared.len() >= first_end - start || last_line.contains("import ") {
            continue;
        }
        out[start..end].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
        out[start..start + declared.len()].copy_from_slice(declared.as_bytes());
        less = true;
    }
    if less { String::from_utf8(out).ok() } else { None }
}

#[cfg(test)]
mod tests {
    use super::excerpt;

    fn of(text: &str, ranges: &[(&str, u32, u32)], keep: &[&str]) -> Option<String> {
        let ranges: Vec<_> = ranges.iter().map(|r| (r.0.to_string(), r.1, r.2)).collect();
        excerpt(text, &ranges, keep)
    }

    /// Each line without the blanks at its end.
    fn lines(text: Option<String>) -> Vec<String> {
        text.unwrap().lines().map(|l| l.trim_end().to_string()).collect()
    }

    #[test]
    fn the_others_only_declare_their_name() {
        let src = "import { a } from './a';\nexport const load = () => {\n  return 'è';\n};\nfunction keep(o) {\n  return o;\n}\nstart();\n";
        let ranges = [("load", 2, 4), ("keep", 5, 7)];
        let out = of(src, &ranges, &["keep"]);
        assert_eq!(out.as_ref().unwrap().len(), src.len());
        assert_eq!(lines(out), ["import { a } from './a';", "var load;", "", "", "function keep(o) {", "  return o;", "}", "start();"]);
        assert_eq!(of(src, &ranges, &["load", "keep"]), None);
    }

    #[test]
    fn one_statement_of_several_names() {
        let src = "export const { load, keep } = make();\nconst one = 1;\n";
        let ranges = [("load", 1, 1), ("keep", 1, 1), ("one", 2, 2)];
        assert_eq!(lines(of(src, &ranges, &["one"])), ["var load;var keep;", "const one = 1;"]);
        assert_eq!(lines(of(src, &ranges, &["keep"])), ["export const { load, keep } = make();", "var one;"]);
    }

    #[test]
    fn what_the_lines_do_not_tell_apart_is_whole() {
        // The second name of one statement, and one that is not known.
        let src = "const one = 1,\n  two = 2;\nconst three = 3;\n";
        let ranges = [("one", 1, 1), ("two", 2, 2), ("three", 3, 3)];
        assert_eq!(of(src, &ranges, &["two"]), None);
        assert_eq!(of(src, &ranges, &["four"]), None);
        // Two on one line, and one after an import.
        let src = "const one = 1; const two =\n  2;\nimport a from 'a'; const b = a;\nconst c = 1;\n";
        let ranges = [("one", 1, 1), ("two", 1, 2), ("b", 3, 3), ("c", 4, 4)];
        assert_eq!(of(src, &ranges, &["c"]), None);
    }
}
