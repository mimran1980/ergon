//! The converters file: rules that say what a value means, in TOML.
//!
//! The file is a list of rules. Each rule says what it matches and what the
//! value then means:
//!
//! ```toml
//! [[rule]]
//! type = "Price"
//! converter = "scaled"
//! exponent = -8
//!
//! [[rule]]
//! message = "Trade"
//! field = "ts"
//! converter = "epoch"
//! unit = "ns"
//!
//! [[rule]]
//! suffix = "_bps"
//! converter = "bps"
//! ```
//!
//! The rules are the same ones the builder API takes, and give the same
//! answers. The file is read with [`from_file`], which says where a bad rule
//! is.

use std::ops::RangeInclusive;
use std::path::Path;

use crate::interpret::{
    Converter, Interpreter, InterpreterBuilder, Selector,
    builtin::{
        bps, duration_ms, duration_ns, duration_us, enum_name, epoch_ms, epoch_ns, epoch_s,
        epoch_us, flags, hex, ipv4, percent, plain, scaled,
    },
    rules::Unit,
};

/// The environment variable that names a converters file.
pub const ENV: &str = "ERGO_AERON_CONVERTERS";

/// Why a converters file could not be read.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The file could not be read.
    #[error("{path}: {reason}")]
    Io {
        /// The file.
        path: String,
        /// Why it could not be read.
        reason: String,
    },
    /// A rule is not valid.
    #[error("{path}:{line}: {field}: {reason}")]
    Invalid {
        /// The file.
        path: String,
        /// The line the rule is on.
        line: usize,
        /// The field the rule is about.
        field: String,
        /// What is wrong with it.
        reason: String,
    },
}

/// Read the converters in a file.
///
/// # Errors
///
/// [`Error::Io`] when the file cannot be read, and [`Error::Invalid`] when a
/// rule is not valid: the error says the file, the line and the field.
pub fn from_file(path: &Path) -> Result<Interpreter, Error> {
    let name = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|e| Error::Io {
        path: name.clone(),
        reason: e.to_string(),
    })?;
    from_str(&name, &text)
}

/// Read the converters in TOML text. `path` says where the text came from.
///
/// # Errors
///
/// [`Error::Invalid`] when a rule is not valid: the error says the file, the
/// line and the field.
pub fn from_str(path: &str, text: &str) -> Result<Interpreter, Error> {
    let mut builder = Interpreter::builder();
    for rule in parse(path, text)? {
        builder = rule.apply(builder, path)?;
    }
    Ok(builder.build())
}

/// One rule as the file gives it, before it is checked.
struct Raw {
    /// The line the rule starts on.
    line: usize,
    /// Its keys, in the order they were written.
    keys: Vec<(String, RawValue, usize)>,
}

/// A value as the file gives it.
enum RawValue {
    /// A string.
    Text(String),
    /// An integer.
    Integer(i64),
}

impl Raw {
    /// The rule as a builder step.
    fn apply(self, builder: InterpreterBuilder, path: &str) -> Result<InterpreterBuilder, Error> {
        let converter = self.converter(path)?;
        let selector = self.selector(path)?;
        Ok(match selector {
            Selector::Field {
                message,
                path: field,
            } => builder.convert_field(&message, &field, converter),
            Selector::Type(type_name) => builder.convert_type(&type_name, converter),
            Selector::SemanticType(semantic_type) => {
                builder.convert_semantic_type(&semantic_type, converter)
            }
            Selector::NameSuffix(suffix) => builder.convert_name_suffix(&suffix, converter),
        })
    }

    /// What the rule matches.
    fn selector(&self, path: &str) -> Result<Selector, Error> {
        let type_name = self.text("type");
        let semantic_type = self.text("semantic_type");
        let message = self.text("message");
        let field = self.text("field");
        let suffix = self.text("suffix");
        let selectors = usize::from(type_name.is_some())
            + usize::from(semantic_type.is_some())
            + usize::from(message.is_some() || field.is_some())
            + usize::from(suffix.is_some());
        if selectors == 0 {
            return Err(self.error(
                path,
                "rule",
                "no selector: type, semantic_type, message and field, or suffix",
            ));
        }
        if selectors > 1 {
            return Err(self.error(path, "rule", "two selectors"));
        }
        match (type_name, semantic_type, message, field, suffix) {
            (Some(type_name), _, _, _, _) => Ok(Selector::Type(type_name)),
            (_, Some(semantic_type), _, _, _) => Ok(Selector::SemanticType(semantic_type)),
            (_, _, Some(message), Some(field), _) => Ok(Selector::Field {
                message,
                path: field,
            }),
            (_, _, Some(_), None, _) => Err(self.error(path, "field", "a message needs a field")),
            (_, _, None, Some(_), _) => Err(self.error(path, "message", "a field needs a message")),
            (_, _, _, _, Some(suffix)) => Ok(Selector::NameSuffix(suffix)),
            _ => Err(self.error(path, "rule", "no selector")),
        }
    }

    /// What the value then means.
    fn converter(&self, path: &str) -> Result<Converter, Error> {
        let Some((name, line)) = self.text_at("converter") else {
            return Err(self.error(path, "converter", "no converter"));
        };
        Ok(match name.as_str() {
            "epoch" => epoch_of(self.unit(path, "ns")?),
            "scaled" => scaled(self.power(path, "exponent", -18..=18)?),
            "plain" => plain(self.power(path, "decimals", 0..=18)?.unsigned_abs()),
            "enum" => enum_name(),
            "flags" => flags(),
            "bps" => bps(),
            "percent" => percent(),
            "hex" => hex(),
            "duration" => duration_of(self.unit(path, "ms")?),
            "ipv4" => ipv4(),
            _ => {
                return Err(Error::Invalid {
                    path: path.to_string(),
                    line,
                    field: "converter".to_string(),
                    reason: format!("unknown converter '{name}'"),
                });
            }
        })
    }

    /// The unit a rule names: `s`, `ms`, `us` or `ns`.
    fn unit(&self, path: &str, default: &str) -> Result<Unit, Error> {
        let name = self.text("unit").unwrap_or_else(|| default.to_string());
        match name.as_str() {
            "s" => Ok(Unit::Seconds),
            "ms" => Ok(Unit::Millis),
            "us" => Ok(Unit::Micros),
            "ns" => Ok(Unit::Nanos),
            _ => Err(self.error(path, "unit", format!("unknown unit '{name}'"))),
        }
    }

    /// A string the rule gives.
    fn text(&self, key: &str) -> Option<String> {
        self.text_at(key).map(|(text, _)| text)
    }

    /// A string the rule gives, with the line it is on.
    fn text_at(&self, key: &str) -> Option<(String, usize)> {
        self.keys
            .iter()
            .find_map(|(name, value, line)| match value {
                RawValue::Text(text) if name == key => Some((text.clone(), *line)),
                _ => None,
            })
    }

    /// An integer the rule gives.
    fn integer(&self, path: &str, key: &str) -> Result<i64, Error> {
        match self.keys.iter().find(|(name, _, _)| name == key) {
            Some((_, RawValue::Integer(value), _)) => Ok(*value),
            Some((_, _, line)) => Err(Error::Invalid {
                path: path.to_string(),
                line: *line,
                field: key.to_string(),
                reason: "not an integer".to_string(),
            }),
            None => Err(self.error(path, key, "no value")),
        }
    }

    /// A power of ten the rule gives, refused (not clamped) outside `range`.
    fn power(&self, path: &str, key: &str, range: RangeInclusive<i32>) -> Result<i32, Error> {
        let value = self.integer(path, key)?;
        i32::try_from(value)
            .ok()
            .filter(|v| range.contains(v))
            .ok_or_else(|| Error::Invalid {
                path: path.to_string(),
                line: self
                    .keys
                    .iter()
                    .find(|(name, _, _)| name == key)
                    .map_or(self.line, |k| k.2),
                field: key.to_string(),
                reason: format!("{value} is outside {} to {}", range.start(), range.end()),
            })
    }

    /// An error about this rule.
    fn error(&self, path: &str, field: &str, reason: impl Into<String>) -> Error {
        Error::Invalid {
            path: path.to_string(),
            line: self.line,
            field: field.to_string(),
            reason: reason.into(),
        }
    }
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

/// The duration converter for a unit.
fn duration_of(unit: Unit) -> Converter {
    match unit {
        Unit::Millis | Unit::Seconds => duration_ms(),
        Unit::Micros => duration_us(),
        Unit::Nanos => duration_ns(),
    }
}

/// The rules in the text: `[[rule]]` tables with `key = value` lines.
fn parse(path: &str, text: &str) -> Result<Vec<Raw>, Error> {
    let mut rules: Vec<Raw> = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let number = number + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(name) = trimmed
            .strip_prefix("[[")
            .and_then(|rest| rest.strip_suffix("]]"))
        {
            if name.trim() != "rule" {
                return Err(Error::Invalid {
                    path: path.to_string(),
                    line: number,
                    field: "table".to_string(),
                    reason: format!("unknown table '{}'", name.trim()),
                });
            }
            rules.push(Raw {
                line: number,
                keys: Vec::new(),
            });
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            return Err(Error::Invalid {
                path: path.to_string(),
                line: number,
                field: "line".to_string(),
                reason: "not a `key = value` line".to_string(),
            });
        };
        let Some(rule) = rules.last_mut() else {
            return Err(Error::Invalid {
                path: path.to_string(),
                line: number,
                field: "line".to_string(),
                reason: "a key before any `[[rule]]`".to_string(),
            });
        };
        let key = key.trim();
        let value = parse_value(path, number, key, value.trim())?;
        rule.keys.push((key.to_string(), value, number));
    }
    Ok(rules)
}

/// One value: a string, an integer or a boolean.
fn parse_value(path: &str, line: usize, field: &str, text: &str) -> Result<RawValue, Error> {
    let invalid = |reason: String| Error::Invalid {
        path: path.to_string(),
        line,
        field: field.to_string(),
        reason,
    };
    if let Some(rest) = text.strip_prefix('"') {
        let Some(inner) = rest.strip_suffix('"') else {
            return Err(invalid("the string is not closed".to_string()));
        };
        return Ok(RawValue::Text(
            inner.replace("\\\"", "\"").replace("\\\\", "\\"),
        ));
    }
    if let Some(rest) = text.strip_prefix('\'') {
        let Some(inner) = rest.strip_suffix('\'') else {
            return Err(invalid("the string is not closed".to_string()));
        };
        return Ok(RawValue::Text(inner.to_string()));
    }
    if let Ok(value) = text.parse::<i64>() {
        return Ok(RawValue::Integer(value));
    }
    Err(invalid(format!("'{text}' is not a string or an integer")))
}

#[cfg(test)]
mod tests {
    use super::{Error, from_str};
    use crate::interpret::{Interpreter, builtin::bps, builtin::epoch_ns, builtin::scaled};
    use ergo_sbe_inspect::{Catalogue, Framing, Inspector, Reading};
    use std::error::Error as StdError;

    /// The message the rules are tried on: a price, a timestamp and a rate.
    const SCHEMA: &str = r#"<messageSchema package="demo" id="9" version="0">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <type name="Price" primitiveType="int64"/>
  </types>
  <message name="Trade" id="1">
    <field name="ts" id="2" type="int64"/>
    <field name="price" id="3" type="Price"/>
    <field name="spread_bps" id="4" type="int64"/>
  </message>
</messageSchema>"#;

    fn answers(interpreter: &Interpreter) -> Result<Vec<String>, Box<dyn StdError>> {
        let catalogue = Catalogue::builder().xml("demo", SCHEMA)?.build()?;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&24u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&9u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&1_764_547_200_000_000_000i64.to_le_bytes());
        bytes.extend_from_slice(&123_450_000_000i64.to_le_bytes());
        bytes.extend_from_slice(&25i64.to_le_bytes());
        let reading = Inspector::new(&catalogue)
            .with_framing(Framing::Single)
            .inspect(&bytes);
        let Reading::Message(message) = reading else {
            return Err("the bytes are not a message".into());
        };
        Ok(interpreter
            .interpret(&message)
            .values()
            .map(crate::interpret::Interpretation::text)
            .collect())
    }

    #[test]
    fn a_file_gives_the_same_answers_as_the_builder() -> Result<(), Box<dyn StdError>> {
        let text = r#"
# The price is in hundredths of a cent.
[[rule]]
type = "Price"
converter = "scaled"
exponent = -8

[[rule]]
message = "Trade"
field = "ts"
converter = "epoch"
unit = "ns"

[[rule]]
suffix = "_bps"
converter = "bps"
"#;
        let from_file = from_str("converters.toml", text)?;
        let from_builder = Interpreter::builder()
            .convert_type("Price", scaled(-8))
            .convert_field("Trade", "ts", epoch_ns())
            .convert_name_suffix("_bps", bps())
            .build();
        assert_eq!(answers(&from_file)?, answers(&from_builder)?);
        Ok(())
    }

    #[test]
    fn a_bad_rule_says_the_file_the_line_and_the_field() -> Result<(), Box<dyn StdError>> {
        let text = "[[rule]]\nconverter = \"nope\"\n";
        let Err(error) = from_str("converters.toml", text) else {
            return Err("the file should not have loaded".into());
        };
        assert_eq!(
            error.to_string(),
            "converters.toml:2: converter: unknown converter 'nope'"
        );
        assert!(matches!(error, Error::Invalid { line: 2, .. }));
        Ok(())
    }

    #[test]
    fn a_scale_out_of_range_is_refused_not_clamped() -> Result<(), Box<dyn StdError>> {
        for (converter, key, value) in [
            ("scaled", "exponent", "-30"),
            ("scaled", "exponent", "4294967296"),
            ("plain", "decimals", "19"),
            ("plain", "decimals", "-1"),
        ] {
            let text = format!(
                "[[rule]]\ntype = \"Price\"\nconverter = \"{converter}\"\n{key} = {value}\n"
            );
            let Err(error) = from_str("converters.toml", &text) else {
                return Err(format!("{key} = {value} should not have loaded").into());
            };
            assert!(
                error
                    .to_string()
                    .starts_with(&format!("converters.toml:4: {key}: ")),
                "{error}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_rule_without_a_converter_says_so() -> Result<(), Box<dyn StdError>> {
        let text = "[[rule]]\ntype = \"Price\"\n";
        let Err(error) = from_str("converters.toml", text) else {
            return Err("the file should not have loaded".into());
        };
        assert_eq!(
            error.to_string(),
            "converters.toml:1: converter: no converter"
        );
        Ok(())
    }

    #[test]
    fn a_rule_without_a_selector_says_so() -> Result<(), Box<dyn StdError>> {
        let text = "[[rule]]\nconverter = \"bps\"\n";
        let Err(error) = from_str("converters.toml", text) else {
            return Err("the file should not have loaded".into());
        };
        assert_eq!(
            error.to_string(),
            "converters.toml:1: rule: no selector: type, semantic_type, message and field, or suffix"
        );
        Ok(())
    }

    #[test]
    fn a_rule_with_two_selectors_is_refused() -> Result<(), Box<dyn StdError>> {
        let text = "[[rule]]\ntype = \"Price\"\nsuffix = \"_bps\"\nconverter = \"bps\"\n";
        let Err(error) = from_str("converters.toml", text) else {
            return Err("the file should not have loaded".into());
        };
        assert_eq!(error.to_string(), "converters.toml:1: rule: two selectors");
        Ok(())
    }

    #[test]
    fn a_rule_with_a_message_but_no_field_is_refused() -> Result<(), Box<dyn StdError>> {
        let text = "[[rule]]\nmessage = \"Trade\"\nconverter = \"bps\"\n";
        let Err(error) = from_str("converters.toml", text) else {
            return Err("the file should not have loaded".into());
        };
        assert_eq!(
            error.to_string(),
            "converters.toml:1: field: a message needs a field"
        );
        Ok(())
    }

    #[test]
    fn a_value_that_is_not_a_string_an_integer_or_a_boolean_is_refused()
    -> Result<(), Box<dyn StdError>> {
        let text = "[[rule]]\ntype = 1.5\nconverter = \"bps\"\n";
        let Err(error) = from_str("converters.toml", text) else {
            return Err("the file should not have loaded".into());
        };
        assert_eq!(
            error.to_string(),
            "converters.toml:2: type: '1.5' is not a string or an integer"
        );
        Ok(())
    }

    #[test]
    fn a_line_that_is_neither_a_table_nor_a_pair_is_refused() -> Result<(), Box<dyn StdError>> {
        let text = "oops\n";
        let Err(error) = from_str("converters.toml", text) else {
            return Err("the file should not have loaded".into());
        };
        assert_eq!(
            error.to_string(),
            "converters.toml:1: line: not a `key = value` line"
        );
        Ok(())
    }
}
