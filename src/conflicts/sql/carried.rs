//! Whether a later definition holds what an earlier one changed. Words are compared, not lines, so a new layout or a
//! comment is no change.

use super::acts::{Word, words};

/// What one definition changed and a later one leaves out.
#[derive(Default)]
pub struct Left {
    /// Lines it added (the text, and the line in its file) that are not in the later one.
    pub missing: Vec<(String, u32)>,
    /// Text it took out that the later one still has.
    pub again: Vec<String>,
}

impl Left {
    pub fn is_empty(&self) -> bool {
        self.missing.is_empty() && self.again.is_empty()
    }
}

/// More cells than this are not filled: everything between the common start and end counts as changed.
const CELLS: usize = 16 << 20;

/// What changed from `was` to `now` and is not in `later`. `line` is the line `now` starts on.
pub fn left(was: &str, now: &str, later: &str, line: u32) -> Left {
    let (was_w, now_w, later_w) = (body(was), body(now), body(later));
    let mut out = Left::default();
    for (a, b) in hunks(&was_w, &now_w) {
        let (old, new) = (&was_w[a.0..a.1], &now_w[b.0..b.1]);
        if !new.is_empty() && !has(&later_w, new, &now_w[b.0.saturating_sub(1)..b.0], &now_w[b.1..(b.1 + 1).min(now_w.len())]) {
            for l in new.iter().map(|w| w.line).collect::<std::collections::BTreeSet<_>>() {
                let text = now.lines().nth(l as usize).unwrap_or("").trim();
                // A line that only closes a block says nothing.
                if text.chars().any(char::is_alphanumeric) && !out.missing.iter().any(|(_, n)| *n == line + l) {
                    out.missing.push((cut(text), line + l));
                }
            }
        } else if new.is_empty() {
            let says = old.iter().any(|w| w.text.chars().any(char::is_alphanumeric));
            let (before, after) = (&was_w[a.0.saturating_sub(1)..a.0], &was_w[a.1..(a.1 + 1).min(was_w.len())]);
            if says && has(&later_w, old, before, after) && !has(&now_w, old, before, after) {
                out.again.push(cut(&old.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")));
            }
        }
    }
    out
}

/// The words, without the `or replace` after `create`: that says how it is defined, not what.
fn body(text: &str) -> Vec<Word> {
    let mut all = words(text);
    if matches!(&all[..], [a, b, c, ..] if a.text == "create" && b.text == "or" && c.text == "replace") {
        all.drain(1..3);
    }
    all
}

/// Whether `all` holds `part` next to the word before it or the one after it (or anywhere, when it is long enough to be
/// told from other code).
fn has(all: &[Word], part: &[Word], before: &[Word], after: &[Word]) -> bool {
    if part.len() >= 4 {
        return find(all, part);
    }
    find(all, &[before, part].concat()) || find(all, &[part, after].concat())
}

fn find(all: &[Word], part: &[Word]) -> bool {
    part.is_empty() || all.windows(part.len()).any(|w| w.iter().zip(part).all(|(a, b)| a.text == b.text))
}

fn cut(text: &str) -> String {
    const MOST: usize = 100;
    if text.chars().count() <= MOST { text.to_string() } else { format!("{}…", text.chars().take(MOST).collect::<String>()) }
}

type Span = (usize, usize);

/// The spans of `a` and `b` that differ, from a longest common subsequence.
fn hunks(a: &[Word], b: &[Word]) -> Vec<(Span, Span)> {
    let same = |i: usize, j: usize| a[i].text == b[j].text;
    let start = (0..a.len().min(b.len())).take_while(|&i| same(i, i)).count();
    let end = (0..a.len().min(b.len()) - start).take_while(|&k| same(a.len() - 1 - k, b.len() - 1 - k)).count();
    let (n, m) = (a.len() - start - end, b.len() - start - end);
    if n == 0 && m == 0 {
        return Vec::new();
    }
    if n == 0 || m == 0 || n * m > CELLS {
        return vec![((start, start + n), (start, start + m))];
    }
    // `long[i][j]`: the longest for what is left from i and j on.
    let w = m + 1;
    let mut long = vec![0u32; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            long[i * w + j] = if same(start + i, start + j) { long[(i + 1) * w + j + 1] + 1 } else { long[(i + 1) * w + j].max(long[i * w + j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out: Vec<(Span, Span)> = Vec::new();
    while i < n || j < m {
        if i < n && j < m && same(start + i, start + j) {
            i += 1;
            j += 1;
            continue;
        }
        let (i0, j0) = (i, j);
        while (i < n || j < m) && !(i < n && j < m && same(start + i, start + j)) {
            if j == m || (i < n && long[(i + 1) * w + j] >= long[i * w + j + 1]) { i += 1 } else { j += 1 }
        }
        out.push(((start + i0, start + i), (start + j0, start + j)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAS: &str = "create function f(p int) as $$\nbegin\n  insert into orders values (p);\nend $$";

    fn lines(now: &str, later: &str) -> Vec<String> {
        left(WAS, now, later, 1).missing.into_iter().map(|m| m.0).collect()
    }

    #[test]
    fn a_line_that_the_later_body_leaves_out() {
        let gift = WAS.replace("end", "  perform wrap(p);\nend");
        let coupon = WAS.replace("end", "  perform discount(p);\nend");
        assert_eq!(lines(&gift, &coupon), ["perform wrap(p);"]);
        let both = gift.replace("end", "  PERFORM  discount(p); -- new\nend");
        assert!(left(WAS, &gift, &both, 1).is_empty(), "the later body started from the other's");
    }

    #[test]
    fn a_comment_or_a_layout_is_no_change() {
        let now = WAS.replace("  insert into orders", "  -- save it\n  insert\n  into orders");
        assert!(left(WAS, &now, WAS, 1).is_empty());
    }

    #[test]
    fn a_line_taken_out_that_comes_back() {
        let now = WAS.replace("  insert into orders values (p);\n", "  null;\n");
        let gone = left(WAS, &now.replace("  null;\n", ""), &WAS.replace("end", "  perform discount(p);\nend"), 1);
        assert_eq!(gone.again, ["insert into orders values ( p ) ;"]);
    }

    #[test]
    fn or_replace_is_no_change() {
        let again = WAS.replace("create", "create or replace");
        assert!(left(&again, WAS, &again, 1).is_empty() && left(WAS, &again, WAS, 1).is_empty());
    }

    #[test]
    fn one_word_in_a_list() {
        let was = "check (status in ('new', 'paid'))";
        let (a, b) = ("check (status in ('new', 'paid', 'sent'))", "check (status in ('new', 'paid', 'void'))");
        assert_eq!(left(was, a, b, 1).missing.len(), 1);
        assert!(left(was, a, "check (status in ('new', 'paid', 'sent', 'void'))", 1).is_empty());
    }
}
