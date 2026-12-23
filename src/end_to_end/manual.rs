//! A written list of manual checks: a text file with one check per line, such as a TSV, a CSV or a Markdown table. Only
//! the paths a line names are read.

pub struct Row {
    pub line: u32,
    /// The cells, on one line.
    pub text: String,
    /// Paths and links in it, as written.
    pub paths: Vec<String>,
}

/// Longest text of a row kept.
const MAX: usize = 140;

/// `/s7`, `shop:///s7` in a cell. A lone `/` is the home page only when it is the whole cell: `yes / no` names nothing.
fn paths(cell: &str) -> Vec<String> {
    let whole = cell.trim().trim_matches(['`', '"']);
    if whole == "/" {
        return vec![whole.to_string()];
    }
    cell.split(|c: char| c.is_whitespace() || "`\"',;<>".contains(c))
        .map(|w| {
            let w = w.trim_end_matches(['.', ':', '!', '?']);
            // `(/s7)`, but not the group of `/(tabs)/s7`.
            w.strip_prefix('(').map_or(w, |w| w.strip_suffix(')').unwrap_or(w))
        })
        .filter(|w| (w.len() > 1 && w.starts_with('/')) || w.contains("://"))
        .map(String::from)
        .collect()
}

pub fn rows(text: &str) -> Vec<Row> {
    let mut out = Vec::new();
    for (line, l) in (1u32..).zip(text.lines()) {
        let split = if l.contains('\t') { '\t' } else if l.contains('|') { '|' } else { ',' };
        let cells: Vec<&str> = l.split(split).map(str::trim).filter(|c| !c.is_empty()).collect();
        let paths: Vec<String> = cells.iter().flat_map(|c| paths(c)).collect();
        if paths.is_empty() {
            continue;
        }
        let text = cells.join(if split == ',' { ", " } else { " · " });
        let text = if text.chars().count() > MAX { text.chars().take(MAX - 1).chain(['…']).collect() } else { text };
        out.push(Row { line, text, paths });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_that_name_a_path() {
        let of = |t: &str| rows(t).into_iter().map(|r| (r.line, r.paths.join(" "))).collect::<Vec<_>>();
        assert_eq!(of("flow\tscreen\tcheck\nPay\t/s7\tthe total\nHome\t/\tyes / no\n"), [(2, "/s7".to_string()), (3, "/".to_string())]);
        assert_eq!(of("| Pay | `/(tabs)/s7` |\n|---|---|\n| Old | see src/s7.tsx |"), [(1, "/(tabs)/s7".to_string())]);
        assert_eq!(of("Pay,\"open shop:///s7, then /post/[id] (/a).\""), [(1, "shop:///s7 /post/[id] /a".to_string())]);
        assert_eq!(rows("Pay\t/s7\t the total ")[0].text, "Pay · /s7 · the total");
    }
}
