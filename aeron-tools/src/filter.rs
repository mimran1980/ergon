//! The list filter (spec D14): a regular expression over the whole row.
//!
//! As the preview search, smart case: a pattern with no capital ignores
//! case. A pattern that is not a regular expression (half typed, or a stray
//! bracket) is matched as the text it is, and says so. Lists stay in their
//! own order, so this filters and never ranks.

use std::ops::Range;

use regex::{Regex, RegexBuilder};

/// The compiled regular expression's size limit, as the preview search's.
const SIZE_LIMIT: usize = 1 << 20;

/// A list cell is marked in its first this many columns: no screen is wider,
/// and `.` over a long line would otherwise cost a word per char.
/// [`ListFilter::matches`] gives no position at or past this char.
pub const MARK_LIMIT: usize = 1024;

/// The char ranges of `re`'s matches in `line`.
pub(crate) fn char_spans<'a>(
    re: &'a Regex,
    line: &'a str,
) -> impl Iterator<Item = (usize, usize)> + 'a {
    // Chars are counted from the last match on, once over the line.
    let (mut byte, mut at) = (0, 0);
    re.find_iter(line).map(move |m| {
        let from = at + line[byte..m.start()].chars().count();
        at = from + m.as_str().chars().count();
        byte = m.end();
        (from, at)
    })
}

/// A list filter, compiled once when its text changes and matched against
/// every row.
#[derive(Clone, Debug, Default)]
pub struct ListFilter {
    query: String,
    /// `None` for the empty filter, which keeps every row.
    re: Option<Regex>,
    literal: bool,
}

/// The same query gives the same filter.
impl PartialEq for ListFilter {
    fn eq(&self, other: &Self) -> bool {
        self.query == other.query
    }
}

impl Eq for ListFilter {}

impl ListFilter {
    /// The filter `query` asks for: a regular expression, or, when it is
    /// not one, its text matched literally.
    #[must_use]
    pub fn new(query: &str) -> Self {
        if query.is_empty() {
            return Self::default();
        }
        let build = |pattern: &str| {
            RegexBuilder::new(pattern)
                .case_insensitive(!query.chars().any(char::is_uppercase))
                .size_limit(SIZE_LIMIT)
                .build()
        };
        let (re, literal) = build(query).map_or_else(
            |_| (build(&regex::escape(query)).ok(), true),
            |re| (Some(re), false),
        );
        Self {
            query: query.to_owned(),
            re,
            literal,
        }
    }

    /// The text as typed.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// True when the query is not a regular expression and is matched as
    /// the text it is.
    #[must_use]
    pub const fn literal(&self) -> bool {
        self.literal
    }

    /// Whether the filter keeps `line`, without finding where.
    #[must_use]
    pub fn is_match(&self, line: &str) -> bool {
        // Empty keeps every row; a literal too long to compile keeps none.
        self.re
            .as_ref()
            .map_or(!self.literal, |re| re.is_match(line))
    }

    /// The char indices of `line` below [`MARK_LIMIT`] that the filter
    /// matches, in order, or `None` when it matches nowhere. The empty
    /// filter, a match of no text (`^`) and one only past the limit keep the
    /// line with no positions.
    #[must_use]
    pub fn matches(&self, line: &str) -> Option<Vec<usize>> {
        self.matches_in(line, std::slice::from_ref(&(0..MARK_LIMIT)))
    }

    /// [`Self::matches`] with the positions kept to the char ranges `shown`,
    /// which are in order and apart.
    pub(crate) fn matches_in(&self, line: &str, shown: &[Range<usize>]) -> Option<Vec<usize>> {
        let Some(re) = &self.re else {
            return (!self.literal).then(Vec::new);
        };
        let mut hits = Vec::new();
        let mut found = false;
        // The ranges before `next` end before the match in hand.
        let mut next = 0;
        for (from, to) in char_spans(re, line) {
            found = true;
            while shown.get(next).is_some_and(|r| r.end <= from) {
                next += 1;
            }
            let rest = shown.get(next..).unwrap_or_default();
            if rest.is_empty() {
                break;
            }
            for r in rest.iter().take_while(|r| r.start < to) {
                hits.extend(from.max(r.start)..to.min(r.end));
            }
        }
        found.then_some(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::ListFilter;

    fn matches(query: &str, line: &str) -> Option<Vec<usize>> {
        ListFilter::new(query).matches(line)
    }

    #[test]
    fn a_word_matches_only_where_it_stands_together() {
        assert_eq!(matches("bid", "best bid 101"), Some(vec![5, 6, 7]));
        assert_eq!(matches("bd", "best bid 101"), None);
        assert_eq!(matches("1796", "1 7 9 6 1796"), Some(vec![8, 9, 10, 11]));
    }

    #[test]
    fn a_pattern_is_a_regular_expression() {
        assert_eq!(matches("b.d", "best bid"), Some(vec![5, 6, 7]));
        assert_eq!(matches("^best", "best bid"), Some(vec![0, 1, 2, 3]));
        assert!(!ListFilter::new("b.d").literal());
    }

    #[test]
    fn smart_case() {
        assert_eq!(
            matches("aeron", "Aeron software"),
            Some(vec![0, 1, 2, 3, 4])
        );
        assert_eq!(matches("Aeron", "aeron software"), None);
    }

    #[test]
    fn a_half_typed_pattern_is_matched_as_written() {
        let filter = ListFilter::new("bid(");
        assert!(filter.literal());
        assert_eq!(filter.matches("a bid(x)"), Some(vec![2, 3, 4, 5]));
        assert_eq!(filter.matches("a bid x"), None);
    }

    #[test]
    fn a_match_of_no_text_keeps_the_row_and_marks_nothing() {
        for query in ["^", "$", r"\b", "z*"] {
            assert_eq!(matches(query, "best bid"), Some(vec![]), "{query}");
        }
        assert_eq!(matches("^z", "best bid"), None);
    }

    #[test]
    fn a_long_line_matching_everywhere_is_marked_only_up_to_the_limit() {
        let line = "é".repeat(1 << 20);
        assert_eq!(matches(".", &line), Some((0..super::MARK_LIMIT).collect()));
        // A match that starts below the limit is cut at it; one past it
        // still keeps the line.
        assert_eq!(
            matches("é+", &line).map(|h| h.len()),
            Some(super::MARK_LIMIT)
        );
        let far = format!("{line}z");
        assert_eq!(matches("z", &far), Some(vec![]));
        assert!(ListFilter::new("z").is_match(&far));
    }

    #[test]
    fn the_spans_of_a_long_line_matching_everywhere_are_counted_once_over_it() {
        // The filter and the preview search both count chars this way.
        let line = "é".repeat(1 << 20);
        let started = std::time::Instant::now();
        let spans = regex::Regex::new(".").map(|re| super::char_spans(&re, &line).last());
        assert_eq!(spans, Ok(Some(((1 << 20) - 1, 1 << 20))));
        // A rescan from the line's start per match is over 10^12 bytes here.
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn multi_byte_text_and_empty_query() {
        assert_eq!(matches("é b", "café bar"), Some(vec![3, 4, 5]));
        assert_eq!(matches("", "anything"), Some(vec![]));
        assert_eq!(matches("x", ""), None);
    }
}
