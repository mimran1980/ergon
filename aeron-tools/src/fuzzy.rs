//! The list filter (spec D14): the query's characters appear in the line in
//! order. Smart case: a query with no capital ignores case. Lists stay in
//! their own order, so this filters and never ranks.

/// The char indices of `line` that spell `query`, leftmost first, or `None`
/// when `query` is not a subsequence of `line`. An empty query matches with
/// no positions.
#[must_use]
pub fn matches(query: &str, line: &str) -> Option<Vec<usize>> {
    let fold = !query.chars().any(char::is_uppercase);
    let mut want = query.chars().peekable();
    let mut hits = Vec::with_capacity(query.len());
    for (i, c) in line.chars().enumerate() {
        let Some(&q) = want.peek() else { break };
        let same = if fold {
            c == q || (c.is_uppercase() && c.to_lowercase().eq(q.to_lowercase()))
        } else {
            c == q
        };
        if same {
            hits.push(i);
            want.next();
        }
    }
    want.peek().is_none().then_some(hits)
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn characters_in_order_match_and_out_of_order_do_not() {
        assert_eq!(matches("bid", "best bid 101"), Some(vec![0, 6, 7]));
        assert_eq!(matches("dib", "best bid 101"), None);
    }

    #[test]
    fn smart_case() {
        assert_eq!(
            matches("aeron", "Aeron software"),
            Some(vec![0, 1, 2, 3, 4])
        );
        assert_eq!(matches("Aeron", "aeron software"), None);
        assert_eq!(matches("A", "Aeron"), Some(vec![0]));
    }

    #[test]
    fn multi_byte_text_and_empty_query() {
        assert_eq!(matches("éb", "café bar"), Some(vec![3, 5]));
        assert_eq!(matches("", "anything"), Some(vec![]));
        assert_eq!(matches("x", ""), None);
    }
}
