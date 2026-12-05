//! Value interpretation: what a decoded number means.
//!
//! A decoded message says `ts: 1764547200000000000`. The interpreter says
//! what that is: `2025-12-01 00:00:00.000000000 UTC`, and how it worked that
//! out.

pub mod builtin;
pub mod rules;
#[cfg(feature = "cli")]
pub mod toml;

use std::collections::BTreeMap;
use std::sync::Arc;

use ergo_sbe_inspect::{Field, FieldSchema, Message, Reading, Value as ReadingValue};

pub use builtin::{
    bps, by_description, by_semantic_type, by_type_name, duration_ms, duration_ns, duration_us,
    enum_name, epoch_ms, epoch_ns, epoch_s, epoch_us, flags, hex, ipv4, percent, plain, scaled,
};
pub use rules::{NameRule, Unit};

/// A value a converter sees.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A signed integer.
    Int(i64),
    /// An unsigned integer.
    UInt(u64),
    /// A `float`.
    Float(f32),
    /// A `double`.
    Double(f64),
    /// An enum: its name, when the schema has one for its value, and its raw
    /// value.
    Enum {
        /// The valid value's name.
        name: Option<String>,
        /// The raw wire value.
        raw: u64,
    },
    /// A set: the names of the bits it has set, and its raw value.
    Flags {
        /// The names of the bits set, in bit order.
        names: Vec<String>,
        /// The raw wire value.
        raw: u64,
    },
}

impl Value {
    /// The value a decoded field holds, if it is one a converter can read.
    #[must_use]
    pub fn of(value: &ReadingValue<'_>) -> Option<Self> {
        match value {
            ReadingValue::Int(x) => Some(Self::Int(*x)),
            ReadingValue::UInt(x) => Some(Self::UInt(*x)),
            ReadingValue::Float(x) => Some(Self::Float(*x)),
            ReadingValue::Double(x) => Some(Self::Double(*x)),
            ReadingValue::Enum { name, raw } => Some(Self::Enum {
                name: name.clone(),
                raw: *raw,
            }),
            ReadingValue::Set { choices, raw, .. } => Some(Self::Flags {
                names: choices.clone(),
                raw: *raw,
            }),
            _ => None,
        }
    }

    /// True for the values that are sentinels, not values: `i64::MIN` and
    /// `u64::MAX`.
    #[must_use]
    pub const fn is_sentinel(&self) -> bool {
        matches!(self, Self::Int(x) if *x == i64::MIN)
            || matches!(self, Self::UInt(x) if *x == u64::MAX)
    }

    /// The value as a whole number, if it is one.
    #[must_use]
    pub const fn as_integer(&self) -> Option<i128> {
        match self {
            Self::Int(x) => Some(*x as i128),
            Self::UInt(x) => Some(*x as i128),
            _ => None,
        }
    }

    /// The value as it is shown beside what it means.
    #[must_use]
    pub fn raw_text(&self) -> String {
        match self {
            Self::Int(x) => x.to_string(),
            Self::UInt(x) => x.to_string(),
            Self::Float(x) => format!("{x:?}"),
            Self::Double(x) => format!("{x:?}"),
            Self::Enum { raw, .. } | Self::Flags { raw, .. } => raw.to_string(),
        }
    }
}

/// What kind of value an interpretation is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A point in time.
    Timestamp,
    /// A decimal number.
    Decimal,
    /// An enum's name.
    Enum,
    /// The bits a set has set.
    Flags,
    /// Basis points.
    Bps,
    /// A percentage.
    Percent,
    /// A hexadecimal number.
    Hex,
    /// A length of time.
    Duration,
    /// An IPv4 address.
    Ipv4,
    /// Text: what a converter of your own made of the value.
    Text,
}

impl Kind {
    /// The kind's name, as shown and as written to JSON.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timestamp => "timestamp",
            Self::Decimal => "decimal",
            Self::Enum => "enum",
            Self::Flags => "flags",
            Self::Bps => "bps",
            Self::Percent => "percent",
            Self::Hex => "hex",
            Self::Duration => "duration",
            Self::Ipv4 => "ipv4",
            Self::Text => "text",
        }
    }
}

/// How an interpretation was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// A converter was registered for the field, its type or its name.
    Converter,
    /// The schema says so: its `semanticType`, its type name or its
    /// description.
    Schema,
    /// The field's name says so.
    Name,
    /// The value says so: it lands in the years a timestamp can.
    Range,
}

impl How {
    /// The way's name, as shown and as written to JSON.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Converter => "converter",
            Self::Schema => "schema",
            Self::Name => "name",
            Self::Range => "range",
        }
    }

    /// True for the ways that are a guess: the name and the range.
    #[must_use]
    pub const fn is_guess(self) -> bool {
        matches!(self, Self::Name | Self::Range)
    }
}

/// An interpreted value: what a number means, and how that was worked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interpreted {
    /// The value as shown.
    pub value: String,
    /// What kind of value it is.
    pub kind: Kind,
    /// How it was derived.
    pub how: How,
    /// The unit or the scale beside the value (`ms`, `1e-8`), if any.
    pub unit: Option<String>,
}

impl Interpreted {
    /// The value as shown, with its unit and how it was derived.
    #[must_use]
    pub fn text(&self) -> String {
        let how = if self.how.is_guess() {
            format!("{}?", self.how.as_str())
        } else {
            self.how.as_str().to_string()
        };
        self.unit.as_ref().map_or_else(
            || format!("{} ({how})", self.value),
            |unit| format!("{} ({unit}, {how})", self.value),
        )
    }
}

/// A converter: what a raw value means.
///
/// A converter that does not apply to the value returns `None`.
pub type Converter = Arc<dyn Fn(Value) -> Option<Interpreted> + Send + Sync>;

/// Wrap a function as a [`Converter`].
#[must_use]
pub fn converter(f: impl Fn(Value) -> Option<Interpreted> + Send + Sync + 'static) -> Converter {
    Arc::new(f)
}

/// What a rule matches.
///
/// The precedence is the one ergo-sbe's conversions use: an exact field path,
/// then a `semanticType`, then a type name. A name suffix is a name rule, so
/// it comes after the schema has had its say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    /// One field of one message: the message's name and the field's path in
    /// it (`ts`, `engine.capacity`).
    Field {
        /// The message's name.
        message: String,
        /// The field's path in the message.
        path: String,
    },
    /// The name of a schema type: a composite, enum or set name, or a
    /// `<type>` alias.
    Type(String),
    /// An SBE `semanticType`.
    SemanticType(String),
    /// A field name ending with this suffix.
    NameSuffix(String),
}

/// One rule: what it matches, and what the value then means.
#[derive(Clone)]
struct Rule {
    selector: Selector,
    converter: Converter,
}

/// The rules that turn a decoded value into what it means.
///
/// The rules are tried in this order, and the first that matches wins:
///
/// 1. a converter registered for the field, its `semanticType` or its type
///    name;
/// 2. a scale the schema declares: the mantissa of a composite of exactly
///    a `mantissa` and an `exponent` (value = mantissa × 10^exponent) or a
///    `scale` (× 10^-scale), the exponent on the wire or a constant; or a
///    field with a foreign-namespace attribute whose local name is
///    `exponent` or `scale` and whose value names the field holding it,
///    looked up in the same group entry or composite first, then outwards to
///    the message root. An exponent that is missing, null or outside ±18
///    leaves the value raw: it is never guessed;
/// 3. the rest of the schema: its `semanticType`, the name of its type, or
///    the unit in its description;
/// 4. the field's name;
/// 5. the value itself: a plain integer that lands in the years a
///    timestamp can.
///
/// The last two are guesses, and every interpretation says which way it was
/// reached.
#[derive(Clone, Default)]
pub struct Interpreter {
    rules: Vec<Rule>,
    guessing: bool,
}

impl std::fmt::Debug for Interpreter {
    /// The rules it has and whether it guesses; a converter cannot be
    /// printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Interpreter")
            .field("rules", &self.rules.len())
            .field("guessing", &self.guessing)
            .finish()
    }
}

impl Interpreter {
    /// The standard rules: what the schema says, what the name says, and the
    /// range a timestamp lands in.
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            rules: Vec::new(),
            guessing: true,
        }
    }

    /// Start building an interpreter.
    ///
    /// ```rust
    /// use ergo_aeron_tools::interpret::{Interpreter, builtin::scaled};
    ///
    /// let interpreter = Interpreter::builder()
    ///     .convert_type("Price", scaled(-8))
    ///     .build();
    /// # let _ = interpreter;
    /// ```
    #[must_use]
    pub const fn builder() -> InterpreterBuilder {
        InterpreterBuilder {
            rules: Vec::new(),
            guessing: true,
        }
    }

    /// What the message's fields mean, by the path of the field in the
    /// reading.
    ///
    /// A message read inside var data is interpreted too, at any depth, by
    /// the paths the renderer's hook asks for
    /// ([`ergo_sbe_inspect::Reading::compact_with`]): `payload/ts` for a message
    /// in the data field `payload`, `payload/0/ts` for a framed record in
    /// it, `+/ts` for the message read after this one.
    #[must_use]
    pub fn interpret(&self, message: &Message<'_>) -> Interpretations {
        let mut out = Interpretations::new();
        self.message(message, "", &mut out);
        out
    }

    /// A message read at `base` (empty at the top), and the message after it.
    fn message(&self, message: &Message<'_>, base: &str, out: &mut Interpretations) {
        let place = Place {
            message: &message.name,
            base,
            parent: String::new(),
            scopes: vec![message.fields.as_slice()],
            decimal: None,
        };
        self.fields(&place, &message.fields, None, out);
        if let Some(next) = &message.trailing {
            self.reading(next, &format!("{base}+/"), out);
        }
    }

    /// A reading inside var data at `base`. An ambiguous one is not
    /// interpreted: none of its candidates is the reading.
    fn reading(&self, reading: &Reading<'_>, base: &str, out: &mut Interpretations) {
        match reading {
            Reading::Message(message) => self.message(message, base, out),
            Reading::Framed(framed) => {
                for (i, record) in framed.records.iter().enumerate() {
                    self.reading(&record.reading, &format!("{base}{i}/"), out);
                }
            }
            Reading::Text(_)
            | Reading::Ambiguous(_)
            | Reading::Padding(_)
            | Reading::Unknown(_) => {}
        }
    }

    /// The fields of a message, a composite or a group entry.
    fn fields<'r, 'a>(
        &self,
        place: &Place<'r, 'a>,
        fields: &'r [Field<'a>],
        inherited: Option<&Hints>,
        out: &mut Interpretations,
    ) {
        for field in fields {
            let path = format!("{}{}", place.parent, field.name);
            let mut hints = Hints::of(&field.schema, inherited);
            hints.scale = match &place.decimal {
                Some((mantissa, scale)) if *mantissa == field.name => Some(*scale),
                _ => declared_scale(&field.schema, &place.scopes),
            };
            match &field.value {
                ReadingValue::Composite(members) => {
                    // A composite with one member describes it: the member
                    // takes the composite's type name and description.
                    let inner = if members.len() == 1 {
                        Some(hints.clone())
                    } else {
                        None
                    };
                    let child = place.inside(format!("{path}."), members, decimal(members));
                    self.fields(&child, members, inner.as_ref(), out);
                }
                ReadingValue::Group(group) => {
                    for (i, entry) in group.entries.iter().enumerate() {
                        let child = place.inside(format!("{path}[{i}]."), entry, None);
                        self.fields(&child, entry, None, out);
                    }
                }
                ReadingValue::Data(data) => {
                    if let Some(nested) = &data.nested {
                        self.reading(nested, &format!("{}{path}/", place.base), out);
                    }
                }
                _ => {
                    if let Some(interpretation) = self.meaning(place.message, &path, field, &hints)
                    {
                        out.insert(format!("{}{path}", place.base), interpretation);
                    }
                }
            }
        }
    }

    /// What one field's value means, if anything.
    fn meaning(
        &self,
        message: &str,
        path: &str,
        field: &Field<'_>,
        hints: &Hints,
    ) -> Option<Interpretation> {
        let raw = Value::of(&field.value)?;
        if raw.is_sentinel() {
            // A null sentinel is not a value to interpret.
            return None;
        }
        let interpreted = self.conversion(message, path, &field.name, &raw, hints)?;
        Some(Interpretation { raw, interpreted })
    }

    /// The converter that applies to a field, and how it was reached.
    fn conversion(
        &self,
        message: &str,
        path: &str,
        name: &str,
        raw: &Value,
        hints: &Hints,
    ) -> Option<Interpreted> {
        // 1. a registered converter.
        if let Some(converter) = self.registered(message, path, hints) {
            return converter(raw.clone()).map(|mut i| {
                i.how = How::Converter;
                i
            });
        }
        if !self.guessing {
            return None;
        }
        // 2. a scale the schema declares: a decimal composite's exponent, or
        // an attribute naming the field that holds it. One that cannot be
        // read leaves the value raw: it is never guessed.
        if let Some(scale) = hints.scale {
            let Scale::Exponent(exponent) = scale else {
                return None;
            };
            return scaled(exponent)(raw.clone()).map(|mut i| {
                i.how = How::Schema;
                i
            });
        }
        // 3. the rest of the schema.
        if let Some(converter) = schema_converter(hints) {
            return converter(raw.clone()).map(|mut i| {
                i.how = How::Schema;
                i
            });
        }
        // 4. the name.
        if let Some((converter, how)) = self.name_converter(name, raw) {
            return converter(raw.clone()).map(|mut i| {
                i.how = how;
                i
            });
        }
        // 5. the range.
        let unit = rules::unit_for(raw.as_integer()?)?;
        epoch_of(unit)(raw.clone()).map(|mut i| {
            i.how = How::Range;
            i
        })
    }

    /// The registered converter that applies to a field, if any.
    fn registered(&self, message: &str, path: &str, hints: &Hints) -> Option<&Converter> {
        let mut best: Option<(u8, &Converter)> = None;
        for rule in &self.rules {
            let rank = match &rule.selector {
                Selector::Field {
                    message: m,
                    path: p,
                } => {
                    if m != message || p != path {
                        continue;
                    }
                    0
                }
                Selector::SemanticType(semantic_type) => {
                    if hints.semantic_type.as_deref() != Some(semantic_type.as_str()) {
                        continue;
                    }
                    1
                }
                Selector::Type(type_name) => {
                    if hints.type_name.as_deref() != Some(type_name.as_str()) {
                        continue;
                    }
                    3
                }
                Selector::NameSuffix(_) => continue,
            };
            if best.is_none_or(|(r, _)| rank < r) {
                best = Some((rank, &rule.converter));
            }
        }
        best.map(|(_, converter)| converter)
    }

    /// The converter the field's name asks for: a registered name rule
    /// first, then the standard ones.
    ///
    /// The way it was reached comes with it: a registered rule is a
    /// converter, the standard ones are a guess from the name.
    fn name_converter(&self, name: &str, raw: &Value) -> Option<(Converter, How)> {
        if let Some(converter) = self.rules.iter().find_map(|rule| match &rule.selector {
            Selector::NameSuffix(suffix) => {
                name.ends_with(suffix.as_str()).then_some(&rule.converter)
            }
            _ => None,
        }) {
            return Some((converter.clone(), How::Converter));
        }
        let converter = match rules::by_name(name)? {
            NameRule::Timestamp(Some(unit)) => epoch_of(unit),
            NameRule::Timestamp(None) => {
                // The name says it is a timestamp; the value says in what
                // unit.
                epoch_of(rules::unit_for(raw.as_integer()?)?)
            }
            NameRule::Bps => bps(),
            NameRule::Percent => percent(),
            // A price or a quantity needs its scale, which the schema has to
            // say; a count or an id is never interpreted.
            NameRule::Decimal | NameRule::Plain => return None,
        };
        Some((converter, How::Name))
    }
}

/// Builds an [`Interpreter`].
#[derive(Clone, Default)]
pub struct InterpreterBuilder {
    rules: Vec<Rule>,
    guessing: bool,
}

impl InterpreterBuilder {
    /// Convert one field of one message.
    ///
    /// The field is named by its path in the message (`ts`,
    /// `engine.capacity`).
    #[must_use]
    pub fn convert_field(mut self, message: &str, field: &str, converter: Converter) -> Self {
        self.rules.push(Rule {
            selector: Selector::Field {
                message: message.to_string(),
                path: field.to_string(),
            },
            converter,
        });
        self
    }

    /// Convert every field of a schema type: a composite, enum or set name,
    /// or a `<type>` alias.
    #[must_use]
    pub fn convert_type(mut self, type_name: &str, converter: Converter) -> Self {
        self.rules.push(Rule {
            selector: Selector::Type(type_name.to_string()),
            converter,
        });
        self
    }

    /// Convert every field with this SBE `semanticType`.
    #[must_use]
    pub fn convert_semantic_type(mut self, semantic_type: &str, converter: Converter) -> Self {
        self.rules.push(Rule {
            selector: Selector::SemanticType(semantic_type.to_string()),
            converter,
        });
        self
    }

    /// Convert every field whose name ends with this suffix.
    #[must_use]
    pub fn convert_name_suffix(mut self, suffix: &str, converter: Converter) -> Self {
        self.rules.push(Rule {
            selector: Selector::NameSuffix(suffix.to_string()),
            converter,
        });
        self
    }

    /// Leave out the guesses: only the converters registered here apply.
    #[must_use]
    pub const fn without_guessing(mut self) -> Self {
        self.guessing = false;
        self
    }

    /// The interpreter.
    #[must_use]
    pub fn build(self) -> Interpreter {
        Interpreter {
            rules: self.rules,
            guessing: self.guessing,
        }
    }
}

/// What the fields of one message mean, by the path of the field.
pub type Interpretations = BTreeMap<String, Interpretation>;

/// One field's value and what it means.
#[derive(Clone, Debug, PartialEq)]
pub struct Interpretation {
    /// The value as it is on the wire.
    pub raw: Value,
    /// What it means.
    pub interpreted: Interpreted,
}

impl Interpretation {
    /// The text shown beside the raw value: the raw, then what it means.
    #[must_use]
    pub fn text(&self) -> String {
        format!("{} -> {}", self.raw.raw_text(), self.interpreted.text())
    }
}

/// What the schema says about a field.
#[derive(Clone, Debug, Default)]
struct Hints {
    semantic_type: Option<String>,
    type_name: Option<String>,
    description: Option<String>,
    /// The scale the schema declares for the field, if it declares one.
    scale: Option<Scale>,
}

/// A scale the schema declares for a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scale {
    /// The value is the field times ten to this power.
    Exponent(i32),
    /// Declared, but missing, null or out of range: the value stays raw.
    Unreadable,
}

/// The widest exponent shown as a decimal ([`scaled`]'s range).
const MAX_EXPONENT: i64 = 18;

/// Where the fields being walked sit.
struct Place<'r, 'a> {
    /// The message's name, for the field rules.
    message: &'r str,
    /// Before every path: where the message sits in the whole reading
    /// (`payload/`), empty at the top.
    base: &'r str,
    /// The path in the message so far (`bids[0].`).
    parent: String,
    /// The field lists a scale attribute's field is looked up in, the
    /// message root first and the innermost last.
    scopes: Vec<&'r [Field<'a>]>,
    /// In a decimal composite: the mantissa's name and its scale.
    decimal: Option<(String, Scale)>,
}

impl<'r, 'a> Place<'r, 'a> {
    /// The place inside a composite or a group entry at `parent`.
    fn inside(
        &self,
        parent: String,
        fields: &'r [Field<'a>],
        decimal: Option<(String, Scale)>,
    ) -> Self {
        let mut scopes = Vec::with_capacity(self.scopes.len() + 1);
        scopes.extend_from_slice(&self.scopes);
        scopes.push(fields);
        Self {
            message: self.message,
            base: self.base,
            parent,
            scopes,
            decimal,
        }
    }
}

/// A whole number from a field's value: on the wire, or a constant.
/// `None` for anything else, and for a null.
fn whole(value: &ReadingValue<'_>) -> Option<i64> {
    match value {
        ReadingValue::Int(x) => (*x != i64::MIN).then_some(*x),
        ReadingValue::UInt(x) => i64::try_from(*x).ok(),
        ReadingValue::Constant {
            value,
            chars: false,
            ..
        } => value.trim().parse().ok(),
        _ => None,
    }
}

/// The scale of `exponent` (an `exponent` member or field: × 10^e) or of
/// `scale` (× 10^-s); unreadable outside ±18.
fn scale_of(value: Option<i64>, is_scale: bool) -> Scale {
    value
        .map(|v| if is_scale { v.saturating_neg() } else { v })
        // Not `abs`: a constant can be `i64::MIN`.
        .filter(|e| (-MAX_EXPONENT..=MAX_EXPONENT).contains(e))
        .and_then(|e| i32::try_from(e).ok())
        .map_or(Scale::Unreadable, Scale::Exponent)
}

/// A composite of exactly a whole-number `mantissa` and an `exponent` or
/// `scale`: the mantissa's name and its scale. Any other pair of integers (a
/// timestamp and a scale, say) is not a decimal.
fn decimal(members: &[Field<'_>]) -> Option<(String, Scale)> {
    let [a, b] = members else {
        return None;
    };
    let is_exponent = |f: &Field<'_>| matches!(f.name.as_str(), "exponent" | "scale");
    let (mantissa, exponent) = match (is_exponent(a), is_exponent(b)) {
        (false, true) => (a, b),
        (true, false) => (b, a),
        _ => return None,
    };
    if mantissa.name != "mantissa" {
        return None;
    }
    let integer = |v: &ReadingValue<'_>| {
        matches!(
            v,
            ReadingValue::Int(_)
                | ReadingValue::UInt(_)
                | ReadingValue::Null
                | ReadingValue::Absent
        )
    };
    let exponent_kind = matches!(exponent.value, ReadingValue::Constant { chars: false, .. })
        || integer(&exponent.value);
    if !integer(&mantissa.value) || !exponent_kind {
        return None;
    }
    let scale = scale_of(whole(&exponent.value), exponent.name == "scale");
    Some((mantissa.name.clone(), scale))
}

/// The scale a field's foreign-namespace `exponent` or `scale` attribute
/// declares: the field it names, looked up from the innermost scope out.
fn declared_scale(schema: &FieldSchema, scopes: &[&[Field<'_>]]) -> Option<Scale> {
    let attribute = schema
        .attributes
        .iter()
        .find(|a| a.namespace.is_some() && matches!(a.local_name.as_str(), "exponent" | "scale"))?;
    let named = scopes
        .iter()
        .rev()
        .find_map(|scope| scope.iter().find(|f| f.name == attribute.value));
    Some(scale_of(
        named.and_then(|f| whole(&f.value)),
        attribute.local_name == "scale",
    ))
}

impl Hints {
    /// The field's own hints, taking the inherited ones where it has none.
    fn of(schema: &FieldSchema, inherited: Option<&Self>) -> Self {
        fn take(own: Option<&String>, inherited: Option<&Option<String>>) -> Option<String> {
            own.cloned().or_else(|| inherited.cloned().flatten())
        }
        Self {
            semantic_type: take(
                schema.semantic_type.as_ref(),
                inherited.map(|h| &h.semantic_type),
            ),
            type_name: take(schema.type_name.as_ref(), inherited.map(|h| &h.type_name)),
            description: take(
                schema.description.as_ref(),
                inherited.map(|h| &h.description),
            ),
            scale: None,
        }
    }
}

/// The converter the schema asks for: its `semanticType`, the name of its
/// type, or the unit in its description.
fn schema_converter(hints: &Hints) -> Option<Converter> {
    if let Some(semantic_type) = &hints.semantic_type
        && let Some(converter) = by_semantic_type(semantic_type, hints.description.as_deref())
    {
        return Some(converter);
    }
    if let Some(type_name) = &hints.type_name
        && let Some(converter) = by_type_name(type_name, hints.description.as_deref())
    {
        return Some(converter);
    }
    by_description(hints.description.as_deref())
}

/// The timestamp converter for a unit.
fn epoch_of(unit: Unit) -> Converter {
    match unit {
        Unit::Seconds => epoch_s(),
        Unit::Millis => epoch_ms(),
        Unit::Micros => epoch_us(),
        Unit::Nanos => epoch_ns(),
    }
}

#[cfg(test)]
mod tests {
    use super::{How, Interpretation, Interpretations, Interpreter, Value, converter};
    use crate::interpret::builtin::{bps, epoch_ns, scaled};
    use ergo_sbe_inspect::{Catalogue, Framing, Inspector, Reading};
    use std::error::Error;

    /// A message with a timestamp, a price, a count and a plain number.
    const SCHEMA: &str = r#"<messageSchema package="demo" id="9" version="0">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <type name="Price" primitiveType="int64" semanticType="Price" description="price in 1e-4 USD"/>
  </types>
  <message name="Demo" id="1">
    <field name="ts" id="2" type="int64"/>
    <field name="price" id="3" type="Price"/>
    <field name="count" id="4" type="int64"/>
    <field name="plain" id="5" type="int64"/>
    <field name="tsNs" id="6" type="int64"/>
  </message>
</messageSchema>"#;

    /// The bytes of the message above: a timestamp, a price, a count, a
    /// plain number and a timestamp in nanoseconds.
    fn bytes(ts: i64, price: i64, count: i64, plain: i64, ts_ns: i64) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&40u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&9u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&ts.to_le_bytes());
        out.extend_from_slice(&price.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&plain.to_le_bytes());
        out.extend_from_slice(&ts_ns.to_le_bytes());
        out
    }

    fn interpret(
        interpreter: &Interpreter,
        bytes: &[u8],
    ) -> Result<Interpretations, Box<dyn Error>> {
        let catalogue = Catalogue::builder().xml("demo", SCHEMA)?.build()?;
        let reading = Inspector::new(&catalogue)
            .with_framing(Framing::Single)
            .inspect(bytes);
        let Reading::Message(message) = reading else {
            return Err("the bytes are not a message".into());
        };
        Ok(interpreter.interpret(&message))
    }

    fn value(interpretations: &Interpretations, path: &str) -> Option<String> {
        interpretations
            .get(path)
            .map(|i| i.interpreted.value.clone())
    }

    fn how(interpretations: &Interpretations, path: &str) -> Option<How> {
        interpretations.get(path).map(|i| i.interpreted.how)
    }

    #[test]
    fn a_registered_converter_wins_over_the_schema() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::builder()
            .convert_type("Price", scaled(-8))
            .build();
        let interpretations = interpret(&interpreter, &bytes(0, 123_450_000_000, 0, 0, 0))?;
        assert_eq!(value(&interpretations, "price"), Some("1234.5".into()));
        assert_eq!(how(&interpretations, "price"), Some(How::Converter));
        Ok(())
    }

    #[test]
    fn the_schema_wins_over_the_name() -> Result<(), Box<dyn Error>> {
        // The field is named `ts`, and the schema says it is a price in
        // hundredths: the schema has the say.
        let interpreter = Interpreter::standard();
        let interpretations = interpret(&interpreter, &bytes(0, 123_450_000_000, 0, 0, 0))?;
        assert_eq!(value(&interpretations, "price"), Some("12345000".into()));
        assert_eq!(how(&interpretations, "price"), Some(How::Schema));
        Ok(())
    }

    #[test]
    fn the_name_wins_over_the_range() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::standard();
        // `tsNs` says it is a timestamp in nanoseconds: the name has the
        // say, and the value is 0, which no range would read as a date.
        let interpretations = interpret(&interpreter, &bytes(0, 0, 0, 0, 0))?;
        assert_eq!(
            value(&interpretations, "tsNs"),
            Some("1970-01-01 00:00:00.000000000 UTC".into())
        );
        assert_eq!(how(&interpretations, "tsNs"), Some(How::Name));
        // `ts` says it is a timestamp, and the value says in what unit: 0
        // is in none of them.
        assert_eq!(value(&interpretations, "ts"), None);
        Ok(())
    }

    #[test]
    fn a_plain_integer_in_the_years_a_timestamp_can_is_read_as_one() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::standard();
        let interpretations = interpret(&interpreter, &bytes(0, 0, 0, 1_764_547_200_000, 0))?;
        assert_eq!(
            value(&interpretations, "plain"),
            Some("2025-12-01 00:00:00.000 UTC".into())
        );
        assert_eq!(how(&interpretations, "plain"), Some(How::Range));
        Ok(())
    }

    #[test]
    fn a_count_or_an_id_is_never_read_as_a_timestamp() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::standard();
        let interpretations = interpret(&interpreter, &bytes(0, 0, 0, 1_764_547_200_000, 0))?;
        assert_eq!(value(&interpretations, "count"), None);
        Ok(())
    }

    #[test]
    fn a_null_sentinel_is_never_interpreted() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::standard();
        // `tsNs` says nanoseconds: without the sentinel rule, `i64::MIN`
        // would be a date in 1677.
        let interpretations = interpret(&interpreter, &bytes(0, 0, 0, 0, i64::MIN))?;
        assert_eq!(value(&interpretations, "tsNs"), None);
        // And `u64::MAX` is not a timestamp either.
        let interpretations = interpret(&interpreter, &bytes(0, 0, 0, u64::MAX.cast_signed(), 0))?;
        assert_eq!(value(&interpretations, "plain"), None);
        Ok(())
    }

    #[test]
    fn a_registered_name_rule_applies_to_every_field_with_that_name() -> Result<(), Box<dyn Error>>
    {
        let interpreter = Interpreter::builder()
            .convert_name_suffix("plain", bps())
            .build();
        let interpretations = interpret(&interpreter, &bytes(0, 0, 0, 25, 0))?;
        assert_eq!(value(&interpretations, "plain"), Some("25 bps".into()));
        assert_eq!(how(&interpretations, "plain"), Some(How::Converter));
        Ok(())
    }

    #[test]
    fn a_field_rule_applies_to_that_field_of_that_message_only() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::builder()
            .convert_field("Demo", "count", bps())
            .build();
        let interpretations = interpret(&interpreter, &bytes(0, 0, 25, 0, 0))?;
        assert_eq!(value(&interpretations, "count"), Some("25 bps".into()));
        assert_eq!(value(&interpretations, "plain"), None);
        Ok(())
    }

    #[test]
    fn a_user_converter_can_be_any_function() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::builder()
            .convert_field(
                "Demo",
                "plain",
                converter(|value| match value {
                    Value::Int(x) => Some(super::Interpreted {
                        value: format!("{x} units"),
                        kind: super::Kind::Text,
                        how: How::Converter,
                        unit: None,
                    }),
                    _ => None,
                }),
            )
            .build();
        let interpretations = interpret(&interpreter, &bytes(0, 0, 0, 7, 0))?;
        assert_eq!(value(&interpretations, "plain"), Some("7 units".into()));
        Ok(())
    }

    #[test]
    fn the_guesses_can_be_left_out() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::builder().without_guessing().build();
        let interpretations = interpret(&interpreter, &bytes(0, 0, 0, 1_764_547_200_000, 0))?;
        assert!(interpretations.is_empty());
        Ok(())
    }

    #[test]
    fn an_interpretation_shows_the_raw_value_and_what_it_means() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::standard();
        let interpretations = interpret(&interpreter, &bytes(0, 0, 0, 1_764_547_200_000, 0))?;
        let Some(Interpretation { raw, interpreted }) = interpretations.get("plain") else {
            return Err("the plain number was not interpreted".into());
        };
        assert_eq!(*raw, Value::Int(1_764_547_200_000));
        assert_eq!(
            interpreted.text(),
            "2025-12-01 00:00:00.000 UTC (ms, range?)"
        );
        assert_eq!(
            interpretations
                .get("plain")
                .map(super::Interpretation::text),
            Some("1764547200000 -> 2025-12-01 00:00:00.000 UTC (ms, range?)".into())
        );
        Ok(())
    }

    /// An envelope whose var data holds a fill: decimals as composites (the
    /// exponent on the wire, or a constant), a price scaled by another field
    /// named in an attribute, and a group whose entries are scaled by a
    /// root field.
    const NESTED: &str = r#"<messageSchema package="nest" id="8" version="0" xmlns:q="urn:example:quote">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint16"/>
    </composite>
    <composite name="varDataEncoding">
      <type name="length" primitiveType="uint32"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
    <composite name="Dec">
      <type name="mantissa" primitiveType="int64"/>
      <type name="exponent" primitiveType="int8"/>
    </composite>
    <composite name="Milli">
      <type name="mantissa" primitiveType="int64"/>
      <type name="exponent" primitiveType="int8" presence="constant">-3</type>
    </composite>
  </types>
  <message name="Envelope" id="1">
    <field name="sentTs" id="1" type="uint64" semanticType="UTCTimestamp"/>
    <data name="payload" id="2" type="varDataEncoding"/>
  </message>
  <message name="Fill" id="2">
    <field name="ts" id="1" type="uint64" semanticType="UTCTimestamp"/>
    <field name="px" id="2" type="Dec"/>
    <field name="qty" id="3" type="Milli"/>
    <field name="last" id="4" type="int64" q:exponent="lastExp"/>
    <field name="lastExp" id="5" type="int8"/>
    <field name="digits" id="6" type="uint8"/>
    <field name="orphan" id="7" type="int64" q:exponent="nothing"/>
    <group name="legs" id="8" dimensionType="groupSizeEncoding">
      <field name="legPx" id="1" type="int64" q:scale="digits"/>
    </group>
  </message>
</messageSchema>"#;

    /// The fill, its decimals' exponents given.
    fn fill(px_exponent: i8, last_exponent: i8) -> Vec<u8> {
        let mut out = Vec::new();
        for v in [43u16, 2, 8, 0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&1_764_547_200_000_000_000u64.to_le_bytes());
        out.extend_from_slice(&12_345i64.to_le_bytes());
        out.push(px_exponent.cast_unsigned());
        out.extend_from_slice(&2_500i64.to_le_bytes());
        out.extend_from_slice(&987i64.to_le_bytes());
        out.push(last_exponent.cast_unsigned());
        out.push(2);
        out.extend_from_slice(&1_764_547_200_000i64.to_le_bytes());
        for v in [8u16, 2] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for leg in [10_050i64, 10_075] {
            out.extend_from_slice(&leg.to_le_bytes());
        }
        out
    }

    /// The envelope holding `inner` in its var data.
    fn envelope(inner: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for v in [8u16, 1, 8, 0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&1_764_547_200_000_000_000u64.to_le_bytes());
        out.extend_from_slice(&u32::try_from(inner.len()).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(inner);
        out
    }

    fn interpret_nested(
        interpreter: &Interpreter,
        bytes: &[u8],
    ) -> Result<Interpretations, Box<dyn Error>> {
        let catalogue = Catalogue::builder().xml("nest", NESTED)?.build()?;
        let reading = Inspector::new(&catalogue)
            .with_framing(Framing::Single)
            .inspect(bytes);
        let Reading::Message(message) = reading else {
            return Err(format!("the bytes are not a message: {reading:?}").into());
        };
        Ok(interpreter.interpret(&message))
    }

    #[test]
    fn a_message_nested_in_var_data_is_interpreted() -> Result<(), Box<dyn Error>> {
        let interpretations = interpret_nested(&Interpreter::standard(), &envelope(&fill(-2, -1)))?;
        assert_eq!(
            value(&interpretations, "sentTs"),
            Some("2025-12-01 00:00:00.000000000 UTC".into())
        );
        assert_eq!(
            value(&interpretations, "payload/ts"),
            Some("2025-12-01 00:00:00.000000000 UTC".into())
        );
        assert_eq!(how(&interpretations, "payload/ts"), Some(How::Schema));
        Ok(())
    }

    #[test]
    fn a_mantissa_and_exponent_composite_is_one_decimal() -> Result<(), Box<dyn Error>> {
        let interpretations = interpret_nested(&Interpreter::standard(), &envelope(&fill(-2, -1)))?;
        assert_eq!(
            value(&interpretations, "payload/px.mantissa"),
            Some("123.45".into())
        );
        assert_eq!(
            how(&interpretations, "payload/px.mantissa"),
            Some(How::Schema)
        );
        // A constant exponent is not on the wire, and still applies.
        assert_eq!(
            value(&interpretations, "payload/qty.mantissa"),
            Some("2.5".into())
        );
        // The exponent itself means nothing more.
        assert_eq!(value(&interpretations, "payload/px.exponent"), None);
        Ok(())
    }

    #[test]
    fn an_attribute_scales_a_field_by_the_field_it_names() -> Result<(), Box<dyn Error>> {
        let interpretations = interpret_nested(&Interpreter::standard(), &envelope(&fill(-2, -1)))?;
        assert_eq!(value(&interpretations, "payload/last"), Some("98.7".into()));
        // A group entry's field is scaled by a root field (`scale` 2 is
        // two decimal places).
        assert_eq!(
            value(&interpretations, "payload/legs[1].legPx"),
            Some("100.75".into())
        );
        Ok(())
    }

    #[test]
    fn an_exponent_that_cannot_be_read_leaves_the_value_raw() -> Result<(), Box<dyn Error>> {
        // Out of range, and a field the attribute names that is not there:
        // raw, and never guessed (`orphan` would read as a timestamp by
        // its range).
        let interpretations =
            interpret_nested(&Interpreter::standard(), &envelope(&fill(40, -100)))?;
        assert_eq!(value(&interpretations, "payload/px.mantissa"), None);
        assert_eq!(value(&interpretations, "payload/last"), None);
        assert_eq!(value(&interpretations, "payload/orphan"), None);
        Ok(())
    }

    #[test]
    fn a_user_converter_wins_over_a_declared_scale() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::builder()
            .convert_field("Fill", "px.mantissa", bps())
            .build();
        let interpretations = interpret_nested(&interpreter, &envelope(&fill(-2, -1)))?;
        assert_eq!(
            value(&interpretations, "payload/px.mantissa"),
            Some("12345 bps".into())
        );
        assert_eq!(
            how(&interpretations, "payload/px.mantissa"),
            Some(How::Converter)
        );
        Ok(())
    }

    /// A constant exponent is schema text, so it can say anything an `i64`
    /// holds; and a two-member composite is a decimal only when the other
    /// member is the mantissa.
    const ODD: &str = r#"<messageSchema package="odd" id="7" version="0" xmlns:q="urn:example:quote">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="Floor">
      <type name="mantissa" primitiveType="int64"/>
      <type name="exponent" primitiveType="int64" presence="constant">-9223372036854775808</type>
    </composite>
    <composite name="Stamp">
      <type name="ts" primitiveType="uint64" semanticType="UTCTimestamp"/>
      <type name="scale" primitiveType="uint8"/>
    </composite>
  </types>
  <message name="Odd" id="1">
    <field name="px" id="1" type="Floor"/>
    <field name="at" id="2" type="Stamp"/>
    <field name="last" id="3" type="int64" q:exponent="px"/>
  </message>
</messageSchema>"#;

    fn odd() -> Result<Interpretations, Box<dyn Error>> {
        let mut bytes = Vec::new();
        for v in [25u16, 1, 7, 0] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend_from_slice(&12_345i64.to_le_bytes());
        bytes.extend_from_slice(&1_764_547_200_000_000_000u64.to_le_bytes());
        bytes.push(2);
        bytes.extend_from_slice(&5i64.to_le_bytes());
        let catalogue = Catalogue::builder().xml("odd", ODD)?.build()?;
        let reading = Inspector::new(&catalogue)
            .with_framing(Framing::Single)
            .inspect(&bytes);
        let Reading::Message(message) = reading else {
            return Err(format!("the bytes are not a message: {reading:?}").into());
        };
        Ok(Interpreter::standard().interpret(&message))
    }

    #[test]
    fn a_constant_exponent_of_the_lowest_i64_leaves_the_value_raw() -> Result<(), Box<dyn Error>> {
        assert_eq!(value(&odd()?, "px.mantissa"), None);
        Ok(())
    }

    #[test]
    fn a_timestamp_beside_a_scale_is_not_a_decimal() -> Result<(), Box<dyn Error>> {
        let interpretations = odd()?;
        assert_eq!(
            value(&interpretations, "at.ts"),
            Some("2025-12-01 00:00:00.000000000 UTC".into())
        );
        Ok(())
    }

    #[test]
    fn a_nanosecond_timestamp_is_read_as_one() -> Result<(), Box<dyn Error>> {
        let interpreter = Interpreter::standard();
        let interpretations =
            interpret(&interpreter, &bytes(1_764_547_200_000_000_000, 0, 0, 0, 0))?;
        assert_eq!(
            value(&interpretations, "ts"),
            Some("2025-12-01 00:00:00.000000000 UTC".into())
        );
        assert_eq!(how(&interpretations, "ts"), Some(How::Name));
        let _ = epoch_ns();
        Ok(())
    }
}
