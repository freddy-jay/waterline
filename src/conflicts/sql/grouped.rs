//! The findings as text: a pair on its own in full, and several pairs about one object as one block, with a line for
//! each thing that goes wrong.

use super::{Found, Problem, acts, more};

pub fn text(found: &[&Found], name: impl Fn(usize) -> String, base: &str) -> Vec<String> {
    // Directories can hold the migrations of different databases.
    let key = |f: &Found| (f.object.clone(), acts::place(&f.at[0].0));
    let mut groups: Vec<Vec<&Found>> = Vec::new();
    for f in found {
        match groups.iter_mut().find(|g| key(g[0]) == key(f)) {
            Some(g) => g.push(f),
            None => groups.push(vec![f]),
        }
    }
    groups.iter().flat_map(|g| if let [one] = g[..] { one.lines(&name, base) } else { block(g, &name, base) }).collect()
}

fn block(group: &[&Found], name: &impl Fn(usize) -> String, base: &str) -> Vec<String> {
    // Each definition once, with who holds it; each clash once, with whose change is lost.
    let (mut places, mut clashes): (Lists, Lists) = Default::default();
    for f in group {
        let who = f.who(name, base);
        for (set, (file, line)) in who.iter().zip(&f.at) {
            add(&mut places, format!("{file}:{line}"), set);
        }
        add(&mut clashes, f.says(&who[1]), &who[0]);
    }
    let mut out = vec![format!("  {}   {} pairs", group[0].object, group.len())];
    out.extend(places.iter().map(|(at, sets)| format!("      {at}  {}", sets.join(", "))));
    out.extend(clashes.iter().map(|(says, lost)| format!("      {}", says.replacen(LOST, &and(lost), 1))));
    let replaced = |of_base: bool| group.iter().any(|f| f.problem == Problem::Replaced && f.sets.contains(&None) == of_base);
    if replaced(false) {
        out.push("      each one to land must start from the text of the one before, in a file that runs after it".to_string());
    }
    if replaced(true) {
        out.push(format!("      where {base} is one of the two: start again from its text, in a file that runs after it"));
    }
    out
}

/// Texts, each with the names it holds for, in the order they came.
type Lists = Vec<(String, Vec<String>)>;

fn add(lists: &mut Lists, text: String, name: &str) {
    let at = lists.iter().position(|(t, _)| *t == text).unwrap_or_else(|| {
        lists.push((text, Vec::new()));
        lists.len() - 1
    });
    if !lists[at].1.iter().any(|n| n == name) {
        lists[at].1.push(name.to_string());
    }
}

/// Stands for the names of those whose change is lost.
const LOST: &str = "\0";

fn and(names: &[String]) -> String {
    match names {
        [all @ .., last] if !all.is_empty() => format!("{} and {last}", all.join(", ")),
        _ => names.concat(),
    }
}

impl Found {
    /// What goes wrong, in one line.
    fn says(&self, stays: &str) -> String {
        let late = if self.late { ", on a database that already has that one" } else { "" };
        match self.problem {
            Problem::Replaced => {
                let what = match (self.left.missing.first(), self.left.again.first()) {
                    (Some((text, line)), _) => format!(", without: {text}  ({}:{line}){}", self.at[0].0, more(self.left.missing.len())),
                    (None, Some(text)) => format!(", and brings back: {text}{}", more(self.left.again.len())),
                    (None, None) => String::new(),
                };
                if self.refused {
                    format!("{stays} redefines the one of {LOST}{late}, and Postgres refuses it, because it gives back something else{what}")
                } else {
                    format!("{stays} replaces the one of {LOST}{late}{what}")
                }
            }
            Problem::Back => format!("{stays} defines it again after the drop of {LOST}{late}"),
            Problem::Dropped => format!("{stays} drops the one of {LOST}{late}"),
            Problem::Twice => format!("{stays} adds it too, after {LOST}: the second one fails, or is skipped with `if not exists`"),
        }
    }
}
