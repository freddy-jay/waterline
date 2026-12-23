//! The tables a select joins: `select('id, lines(price), buyer:people!orders_buyer_fkey(name)')` reads `lines` and
//! `people` too, with the columns it names there.

/// One table joined in a select.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Join {
    /// What stands before the bracket: a table, a view, or a column of the outer table that references one.
    pub name: String,
    /// The place in the list of the table it is joined to. None: the table of the call, or not known.
    pub on: Option<usize>,
    /// The columns named in the bracket.
    pub columns: Vec<String>,
}

/// What a select reads.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Select {
    /// The columns it names of the table itself.
    pub columns: Vec<String>,
    /// The outer ones first.
    pub joins: Vec<Join>,
}

/// Part of a select will do: a bracket that opens or closes outside it is skipped.
pub fn read(select: &str) -> Select {
    let mut out = Select::default();
    // Per open bracket, the join it belongs to; None: a sum, `count()`.
    let mut open: Vec<Option<usize>> = Vec::new();
    let mut word = String::new();
    for c in select.chars().chain([',']) {
        match c {
            '(' => {
                let name = plain(&word);
                let on = open.last().copied().flatten();
                open.push(name.map(|name| {
                    out.joins.push(Join { name, on, columns: Vec::new() });
                    out.joins.len() - 1
                }));
                word.clear();
            }
            ')' | ',' => {
                if let Some(name) = plain(&word) {
                    match open.last() {
                        Some(Some(j)) => out.joins[*j].columns.push(name),
                        Some(None) => {}
                        None => out.columns.push(name),
                    }
                }
                word.clear();
                if c == ')' {
                    open.pop();
                }
            }
            c => word.push(c),
        }
    }
    out
}

impl Select {
    /// The same with what another part of the text, or another choice, reads.
    pub fn with(mut self, o: Select) -> Select {
        let n = self.joins.len();
        self.columns.extend(o.columns);
        self.joins.extend(o.joins.into_iter().map(|j| Join { on: j.on.map(|i| i + n), ..j }));
        self
    }
}

/// `buyer:people!inner` is `people`, `total::text` is `total`, `...people` is `people`. None for a sum and for `*`.
fn plain(word: &str) -> Option<String> {
    let w = word.trim().trim_start_matches("...");
    let w = w.split("::").next().unwrap_or(w);
    let w = w.rsplit(':').next().unwrap_or(w);
    let w = w.split(['!', '-']).next().unwrap_or(w).trim();
    (!w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then(|| w.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joins(s: &str) -> Vec<String> {
        read(s).joins.iter().map(|j| format!("{}{}({})", j.on.map(|o| format!("{o}>")).unwrap_or_default(), j.name, j.columns.join(" "))).collect()
    }

    #[test]
    fn the_tables_of_a_select() {
        assert_eq!(read("id, total::text, *, n:count, lines(price)").columns, ["id", "total", "count"]);
        assert_eq!(joins("id, lines(price, n:count)"), ["lines(price count)"]);
        assert_eq!(joins("id, buyer:people!orders_buyer_fkey!inner(name, address:addresses(city)), lines(*)"), ["people(name)", "0>addresses(city)", "lines()"]);
        assert_eq!(joins("...people(name::text)\n , lines ( price , total.sum() )"), ["people(name)", "lines(price)"]);
    }

    /// A part whose rest is not known.
    #[test]
    fn half_a_select() {
        assert_eq!(joins("price), people(name"), ["people(name)"]);
    }
}
