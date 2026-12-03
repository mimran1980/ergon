//! What a field's name, and the value itself, say about what it means.
//!
//! These are the guesses: the last word of a name says what the value is
//! (`exchangeTimestamp` is a timestamp, `order_id` is an id), and a plain
//! integer is a timestamp only if it lands in the years a timestamp can.

/// The unit a timestamp counts in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// Seconds.
    Seconds,
    /// Milliseconds.
    Millis,
    /// Microseconds.
    Micros,
    /// Nanoseconds.
    Nanos,
}

impl Unit {
    /// The unit's name, as shown beside a value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Seconds => "s",
            Self::Millis => "ms",
            Self::Micros => "us",
            Self::Nanos => "ns",
        }
    }

    /// How many of this unit make a second.
    #[must_use]
    pub const fn per_second(self) -> i64 {
        match self {
            Self::Seconds => 1,
            Self::Millis => 1_000,
            Self::Micros => 1_000_000,
            Self::Nanos => 1_000_000_000,
        }
    }

    /// How many of this unit make a millisecond.
    #[must_use]
    pub const fn per_millisecond(self) -> i64 {
        match self {
            Self::Seconds | Self::Micros => 1_000,
            Self::Millis => 1,
            Self::Nanos => 1_000_000,
        }
    }

    /// The digits the unit's fraction has.
    #[must_use]
    pub const fn digits(self) -> usize {
        match self {
            Self::Seconds => 0,
            Self::Millis => 3,
            Self::Micros => 6,
            Self::Nanos => 9,
        }
    }
}

/// What a field's name says about its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameRule {
    /// A timestamp; the unit the name gives, when it gives one.
    Timestamp(Option<Unit>),
    /// A price or a quantity: a decimal, when the schema says the scale.
    Decimal,
    /// Basis points.
    Bps,
    /// A percentage.
    Percent,
    /// A plain number: an id or a count, never a timestamp.
    Plain,
}

/// 2000-01-01T00:00:00Z, in milliseconds since the epoch.
const FROM_MS: i64 = 946_684_800_000;

/// 2030-12-31T23:59:59.999Z, in milliseconds since the epoch.
const TO_MS: i64 = 1_924_991_999_999;

/// The words of a name, split on `_`, `-`, `.` and on camel-case boundaries.
#[must_use]
pub fn words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    for c in name.chars() {
        if c == '_' || c == '-' || c == '.' || c.is_whitespace() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        if c.is_uppercase() && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        word.push(c.to_ascii_lowercase());
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// The last word of a name: `exchangeTimestamp` is `timestamp`,
/// `timestamp_count` is `count`.
#[must_use]
pub fn last_word(name: &str) -> String {
    words(name).pop().unwrap_or_default()
}

/// The words that say the value is a count or an id, never a timestamp.
const COUNTS: [&str; 9] = [
    "id", "count", "counter", "num", "number", "len", "length", "size", "index",
];

/// What the field's name says, if anything.
///
/// The last word of the name decides, so `timestamp_count` is a count and
/// `order_id` an id: neither is ever read as a timestamp.
#[must_use]
pub fn by_name(name: &str) -> Option<NameRule> {
    let words = words(name);
    if words.iter().any(|w| COUNTS.contains(&w.as_str())) {
        // A count or an id is a number, never a timestamp: `timestamp_count`
        // and `order_id` are never read as dates.
        return Some(NameRule::Plain);
    }
    match words.last().map(String::as_str).unwrap_or_default() {
        "ts" | "time" | "timestamp" => Some(NameRule::Timestamp(None)),
        "ns" | "nanos" | "nanoseconds" => Some(NameRule::Timestamp(Some(Unit::Nanos))),
        "us" | "micros" | "microseconds" => Some(NameRule::Timestamp(Some(Unit::Micros))),
        "ms" | "millis" | "milliseconds" => Some(NameRule::Timestamp(Some(Unit::Millis))),
        "price" | "qty" | "quantity" | "amount" => Some(NameRule::Decimal),
        "bps" | "basispoints" => Some(NameRule::Bps),
        "pct" | "percent" | "percentage" => Some(NameRule::Percent),
        _ => None,
    }
}

/// The unit whose date `raw` (counted in that unit) lands between 2000-01-01
/// and 2030-12-31 UTC, if any.
///
/// The three windows do not overlap, so at most one unit fits a value.
#[must_use]
pub fn unit_for(raw: i128) -> Option<Unit> {
    for unit in [Unit::Millis, Unit::Micros, Unit::Nanos] {
        let ms = raw / i128::from(unit.per_millisecond());
        if (i128::from(FROM_MS)..=i128::from(TO_MS)).contains(&ms) {
            return Some(unit);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{NameRule, Unit, by_name, last_word, unit_for};

    #[test]
    fn the_last_word_of_a_name_is_its_meaning() {
        assert_eq!(last_word("exchangeTimestamp"), "timestamp");
        assert_eq!(last_word("timestamp_count"), "count");
        assert_eq!(last_word("order_id"), "id");
        assert_eq!(last_word("tradePrice"), "price");
        assert_eq!(last_word("price_bps"), "bps");
        assert_eq!(last_word("size"), "size");
        assert_eq!(last_word(""), "");
    }

    #[test]
    fn a_timestamp_name_says_so_and_gives_its_unit_when_it_has_one() {
        assert_eq!(
            by_name("exchangeTimestamp"),
            Some(NameRule::Timestamp(None))
        );
        assert_eq!(by_name("eventTs"), Some(NameRule::Timestamp(None)));
        assert_eq!(
            by_name("eventTimeNs"),
            Some(NameRule::Timestamp(Some(Unit::Nanos)))
        );
        assert_eq!(
            by_name("event_time_us"),
            Some(NameRule::Timestamp(Some(Unit::Micros)))
        );
        assert_eq!(
            by_name("eventTimeMillis"),
            Some(NameRule::Timestamp(Some(Unit::Millis)))
        );
    }

    #[test]
    fn a_price_or_a_quantity_is_a_decimal_and_a_rate_has_its_own_rule() {
        assert_eq!(by_name("tradePrice"), Some(NameRule::Decimal));
        assert_eq!(by_name("orderQty"), Some(NameRule::Decimal));
        assert_eq!(by_name("notionalAmount"), Some(NameRule::Decimal));
        assert_eq!(by_name("spreadBps"), Some(NameRule::Bps));
        assert_eq!(by_name("fillPct"), Some(NameRule::Percent));
    }

    #[test]
    fn an_id_or_a_count_is_never_a_timestamp() {
        assert_eq!(by_name("order_id"), Some(NameRule::Plain));
        assert_eq!(by_name("instrumentId"), Some(NameRule::Plain));
        assert_eq!(by_name("timestamp_count"), Some(NameRule::Plain));
        assert_eq!(by_name("size"), Some(NameRule::Plain));
        assert_eq!(by_name("numInGroup"), Some(NameRule::Plain));
    }

    #[test]
    fn a_name_that_says_nothing_is_no_rule() {
        assert_eq!(by_name("speed"), None);
        assert_eq!(by_name("manufacturer"), None);
    }

    #[test]
    fn the_range_a_timestamp_lands_in_is_2000_to_2030() {
        assert_eq!(unit_for(946_684_800_000), Some(Unit::Millis));
        assert_eq!(unit_for(1_924_991_999_999), Some(Unit::Millis));
        assert_eq!(unit_for(946_684_799_999), None);
        assert_eq!(unit_for(1_924_992_000_000), None);
        assert_eq!(unit_for(0), None);
        assert_eq!(unit_for(-1), None);
    }

    #[test]
    fn the_unit_in_range_is_the_one_the_value_counts_in() {
        assert_eq!(unit_for(946_684_800_000_000), Some(Unit::Micros));
        assert_eq!(unit_for(946_684_800_000_000_000), Some(Unit::Nanos));
        assert_eq!(unit_for(1_764_547_200_000), Some(Unit::Millis));
        assert_eq!(unit_for(1_764_547_200_000_000), Some(Unit::Micros));
        assert_eq!(unit_for(1_764_547_200_000_000_000), Some(Unit::Nanos));
    }
}
