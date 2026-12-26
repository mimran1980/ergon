//! Type registry and named-type → token expansion.

use std::collections::{HashMap, HashSet};

use roxmltree::Node;

use super::attr::GrammarAttr;
use super::document::SchemaDoc;
use super::error::Fault;

use crate::ir::{Encoding, Ir, Presence, PrimitiveType, Signal, Token, TokenSpan};
use crate::schema_attrs::near_names;

pub(crate) struct TypeRegistry {
    pub(crate) registry: HashMap<String, Vec<Token>>,
    pub(crate) encodings: HashMap<String, Encoding>,
    /// The names in `registry` that came from another, already parsed schema.
    pub(crate) shared: HashSet<String>,
    /// Types waiting for one that a later `<types>` block or include declares;
    /// read once every block has been seen.
    pub(crate) pending: Vec<PendingType>,
}

/// A child of `<types>` that names a type not registered yet. sbe-tool looks a
/// name up across the whole (XIncluded) document, so this one waits for the
/// rest of the schema. The node is found again by its start offset in its own
/// document's text.
pub(crate) struct PendingType {
    pub(crate) doc: SchemaDoc,
    pub(crate) start: usize,
}

impl TypeRegistry {
    pub(crate) fn new() -> Self {
        let mut encodings = HashMap::new();
        for prim in &[
            PrimitiveType::Char,
            PrimitiveType::Int8,
            PrimitiveType::UInt8,
            PrimitiveType::Int16,
            PrimitiveType::UInt16,
            PrimitiveType::Int32,
            PrimitiveType::UInt32,
            PrimitiveType::Int64,
            PrimitiveType::UInt64,
            PrimitiveType::Float,
            PrimitiveType::Double,
        ] {
            let name = match prim {
                PrimitiveType::Char => "char",
                PrimitiveType::Int8 => "int8",
                PrimitiveType::UInt8 => "uint8",
                PrimitiveType::Int16 => "int16",
                PrimitiveType::UInt16 => "uint16",
                PrimitiveType::Int32 => "int32",
                PrimitiveType::UInt32 => "uint32",
                PrimitiveType::Int64 => "int64",
                PrimitiveType::UInt64 => "uint64",
                PrimitiveType::Float => "float",
                PrimitiveType::Double => "double",
            };
            encodings.insert(
                name.to_string(),
                Encoding {
                    primitive_type: Some(*prim),
                    presence: Presence::Required,
                    since_version: 0,
                    ..Encoding::default()
                },
            );
        }
        Self {
            registry: HashMap::new(),
            encodings,
            shared: HashSet::new(),
            pending: Vec::new(),
        }
    }

    /// Rebuild a registry from an already-parsed schema's flat token stream,
    /// so a second schema can resolve its composite/enum/set types without
    /// re-declaring or re-`<include>`-ing them. Bare top-level `<type>`
    /// typedefs do not round-trip through `Ir` (parsing inlines and drops
    /// them), so only composites, enums, and sets are recovered here.
    pub(crate) fn from_parsed_schema(ir: &Ir) -> Self {
        let mut registry = Self::new();
        let mut i = 0;
        while i < ir.tokens.len() {
            let (begin, end) = match ir.tokens[i].signal {
                Signal::BeginComposite => (Signal::BeginComposite, Signal::EndComposite),
                Signal::BeginEnum => (Signal::BeginEnum, Signal::EndEnum),
                Signal::BeginSet => (Signal::BeginSet, Signal::EndSet),
                _ => {
                    i += 1;
                    continue;
                }
            };
            let end_idx = crate::codegen::find_matching_end(&ir.tokens, i, begin, end);
            registry
                .registry
                .insert(ir.tokens[i].name.clone(), ir.tokens[i..=end_idx].to_vec());
            i = end_idx + 1;
        }
        registry.shared = registry.registry.keys().cloned().collect();
        registry
    }

    /// SBE needs a composite `name` with `members` for `node`, and the schema has
    /// none. `attribute` on `node` names another one.
    pub(crate) fn missing_composite(
        &self,
        node: Node<'_, '_>,
        name: &str,
        members: &str,
        attribute: &str,
    ) -> Fault {
        let is_composite = |tokens: &Vec<Token>| {
            tokens
                .first()
                .is_some_and(|t| t.signal == Signal::BeginComposite)
        };
        let composites = self.registry.iter().filter(|(_, t)| is_composite(t));
        let near = near_names(name, composites.map(|(name, _)| name.as_str()));
        let hint = near
            .first()
            .map_or_else(String::new, |near| format!(" (did you mean `{near}`?)"));
        let taken = self.encodings.contains_key(name);
        let add = if taken {
            "replace the `<type>` of that name by"
        } else {
            "add"
        };
        Fault::invalid(
            node,
            "schema",
            format!(
                "it has no composite {name}: expected a defined composite; {add} `<composite \
                 name=\"{name}\">` with {members} in `<types>`, or name yours with \
                 `{attribute}`{hint}"
            ),
        )
    }
}

/// Helper to parse optional u64 values from strings (like nullValue).
/// Returns `None` for empty strings; `Some` for valid values.
/// Prefer [`try_parse_u64_val`] when an attribute is present and must fail closed.
#[cfg(test)]
pub(crate) fn parse_u64_val(s: &str, prim_type: Option<PrimitiveType>) -> Option<u64> {
    try_parse_u64_val(s, prim_type).ok().flatten()
}

/// Parse a schema float literal the way sbe-tool's Java parser does: a decimal
/// number, `NaN`, or `Infinity` with an optional sign. Rust's `parse` also takes
/// `inf`, `infinity` and `nan` in any case; those are rejected so a schema ergo
/// accepts is one sbe-tool accepts.
pub(crate) fn parse_sbe_float<T: std::str::FromStr>(s: &str) -> Option<T> {
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    if unsigned.starts_with(|c: char| c.is_ascii_alphabetic())
        && unsigned != "NaN"
        && unsigned != "Infinity"
    {
        return None;
    }
    s.parse().ok()
}

/// Reject a float/double constant that [`parse_sbe_float`] cannot read, so it
/// fails at parse time rather than as an uncompilable generated module.
pub(crate) fn check_float_constant(prim: Option<PrimitiveType>, val: &str) -> Result<(), String> {
    let ok = match prim {
        Some(PrimitiveType::Float) => parse_sbe_float::<f32>(val).is_some(),
        Some(PrimitiveType::Double) => parse_sbe_float::<f64>(val).is_some(),
        _ => true,
    };
    if ok {
        Ok(())
    } else {
        Err(format!("'{val}' is not a valid float constant"))
    }
}

/// Check constant text the way sbe-tool's `PrimitiveValue.parse` does and
/// return the text codegen splices into Rust source: an integer in canonical
/// decimal (`+7` and `07` become `7`) and in range for `prim`. Char text is
/// returned unchanged; with `length="1"` it must be one ASCII character
/// (sbe-tool takes longer text without a `length` as a string constant).
pub(crate) fn canonical_constant(
    prim: Option<PrimitiveType>,
    length: Option<usize>,
    val: &str,
) -> Result<String, String> {
    match prim {
        Some(PrimitiveType::Float | PrimitiveType::Double) => {
            check_float_constant(prim, val).map(|()| val.to_string())
        }
        Some(PrimitiveType::Char) if length == Some(1) => {
            single_char_value(val).map(|_| val.to_string())
        }
        Some(PrimitiveType::Char) => Ok(val.to_string()),
        Some(p) => canonical_integer(p, val).map(|(_, text)| text),
        None => Ok(val.to_string()),
    }
}

/// A single-char value: exactly one ASCII character (sbe-tool rejects longer text).
pub(crate) fn single_char_value(val: &str) -> Result<u8, String> {
    match val.as_bytes() {
        [b] if b.is_ascii() => Ok(*b),
        _ => Err(format!("'{val}' is not a single ASCII character")),
    }
}

/// Parse integer text for `prim` (range-checked) and return its wire bits and
/// canonical decimal text.
pub(crate) fn canonical_integer(prim: PrimitiveType, val: &str) -> Result<(u64, String), String> {
    // sbe-tool refuses hex; ergon has always taken it, as it is a Rust literal.
    let hex = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X"));
    let decimal = match hex.filter(|hex| !hex.starts_with('+')) {
        Some(hex) => u64::from_str_radix(hex, 16)
            .map_err(|_| format!("'{val}' is not a valid hex integer"))?
            .to_string(),
        None => val.to_string(),
    };
    let bits = try_parse_u64_val(&decimal, Some(prim))?
        .ok_or_else(|| "empty value; expected an integer".to_string())?;
    let text = if prim.is_signed_int() {
        (bits as i64).to_string()
    } else {
        bits.to_string()
    };
    Ok((bits, text))
}

/// Fallible null/min/max parser. Empty → `Ok(None)`. Present-but-invalid → `Err`.
pub(crate) fn try_parse_u64_val(
    s: &str,
    prim_type: Option<PrimitiveType>,
) -> Result<Option<u64>, String> {
    if s.is_empty() {
        return Ok(None);
    }
    match prim_type {
        Some(PrimitiveType::Char) if s.len() == 1 => {
            return Ok(Some(s.chars().next().unwrap() as u64));
        }
        Some(PrimitiveType::Float) | Some(PrimitiveType::Double) => {
            // Reinterpret as bits: preserves infinity and negative zero. A NaN
            // (`-NaN` too) is Java's canonical quiet NaN, as sbe-tool writes it.
            let bits = if let Some(PrimitiveType::Float) = prim_type {
                parse_sbe_float::<f32>(s)
                    .map(|v| if v.is_nan() { f32::NAN } else { v })
                    .map(|v| u64::from(v.to_bits()))
            } else {
                parse_sbe_float::<f64>(s)
                    .map(|v| if v.is_nan() { f64::NAN } else { v })
                    .map(f64::to_bits)
            };
            return bits
                .map(Some)
                .ok_or_else(|| format!("'{s}' is not a valid float null/min/max value"));
        }
        Some(prim) if prim.is_unsigned_int() => {
            let v = s
                .parse::<u64>()
                .map_err(|_| format!("'{s}' is not a valid integer null/min/max value"))?;
            if let Some(max) = prim.unsigned_max()
                && v > max
            {
                return Err(format!("'{s}' is out of range for {prim:?}"));
            }
            return Ok(Some(v));
        }
        Some(prim) if prim.is_signed_int() => {
            let v = s
                .parse::<i64>()
                .map_err(|_| format!("'{s}' is not a valid integer null/min/max value"))?;
            if let Some((min, max)) = prim.signed_range()
                && !(min..=max).contains(&v)
            {
                return Err(format!("'{s}' is out of range for {prim:?}"));
            }
            return Ok(Some(v as u64));
        }
        _ => {}
    }
    if let Ok(v) = s.parse::<u64>() {
        Ok(Some(v))
    } else if let Ok(v) = s.parse::<i64>() {
        Ok(Some(v as u64))
    } else {
        Err(format!("'{s}' is not a valid integer null/min/max value"))
    }
}

/// Compare a parsed wire-bit pattern against declared min/max.
///
/// Signed values are stored as `v as u64` two's-complement bits. Comparing
/// those bits as unsigned rejects legal negatives (`int8` `-1` vs `maxValue=5`).
pub(crate) fn value_in_declared_range(
    prim: PrimitiveType,
    value_bits: u64,
    min_bits: Option<u64>,
    max_bits: Option<u64>,
) -> Result<(), String> {
    if prim.is_signed_int() {
        let v = value_bits as i64;
        if let Some(min) = min_bits {
            let min = min as i64;
            if v < min {
                return Err(format!("{v}: below encodingType minValue {min}"));
            }
        }
        if let Some(max) = max_bits {
            let max = max as i64;
            if v > max {
                return Err(format!("{v}: above encodingType maxValue {max}"));
            }
        }
        return Ok(());
    }
    if let Some(min) = min_bits
        && value_bits < min
    {
        return Err(format!("{value_bits}: below encodingType minValue {min}"));
    }
    if let Some(max) = max_bits
        && value_bits > max
    {
        return Err(format!("{value_bits}: above encodingType maxValue {max}"));
    }
    Ok(())
}

/// Resolve a type reference to a list of tokens.
pub(crate) fn resolve_type_to_tokens(
    field_name: &str,
    type_name: &str,
    id: Option<u16>,
    registry: &TypeRegistry,
    since_version: u16,
    span: Option<TokenSpan>,
    description: Option<String>,
) -> Option<Vec<Token>> {
    if let Some(encoding) = registry.encodings.get(type_name) {
        let mut field_enc = encoding.clone();
        // A stated version replaces the type's: sbe-tool does so for a `<ref>`.
        if since_version > 0 {
            field_enc.since_version = since_version;
        }
        if description.is_some() {
            field_enc.description = description;
        }
        Some(vec![
            Token {
                id,
                name: field_name.to_string(),
                signal: Signal::BeginField,
                encoding: field_enc,
                span: span.clone(),
                extensions: Default::default(),
            },
            Token {
                id: None,
                name: field_name.to_string(),
                signal: Signal::EndField,
                encoding: Encoding::default(),
                span,
                extensions: Default::default(),
            },
        ])
    } else if let Some(tokens) = registry.registry.get(type_name) {
        let mut inlined = Vec::new();
        inlined.push(Token {
            id,
            name: field_name.to_string(),
            signal: Signal::BeginField,
            encoding: Encoding {
                since_version,
                description,
                ..Encoding::default()
            },
            span: span.clone(),
            extensions: Default::default(),
        });
        for t in tokens {
            inlined.push(t.clone());
        }
        inlined.push(Token {
            id: None,
            name: field_name.to_string(),
            signal: Signal::EndField,
            encoding: Encoding::default(),
            span,
            extensions: Default::default(),
        });
        Some(inlined)
    } else {
        None
    }
}

/// Best-effort wire size for a composite member (for offset-overlap checks).
pub(crate) fn estimate_composite_member_size(
    node: Node<'_, '_>,
    registry: &TypeRegistry,
) -> Option<usize> {
    if let Some(prim) = node
        .grammar_attr("primitiveType")
        .or_else(|| node.grammar_attr("type"))
        .and_then(|s| match s {
            "char" => Some(PrimitiveType::Char),
            "int8" => Some(PrimitiveType::Int8),
            "uint8" => Some(PrimitiveType::UInt8),
            "int16" => Some(PrimitiveType::Int16),
            "uint16" => Some(PrimitiveType::UInt16),
            "int32" => Some(PrimitiveType::Int32),
            "uint32" => Some(PrimitiveType::UInt32),
            "int64" => Some(PrimitiveType::Int64),
            "uint64" => Some(PrimitiveType::UInt64),
            "float" => Some(PrimitiveType::Float),
            "double" => Some(PrimitiveType::Double),
            other => registry
                .encodings
                .get(other)
                .and_then(|e| e.primitive_type)
                .or_else(|| {
                    registry
                        .registry
                        .get(other)
                        .and_then(|toks| toks.first())
                        .and_then(|t| t.encoding.primitive_type)
                }),
        })
    {
        let len = node
            .grammar_attr("length")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(1);
        return Some(prim.size().saturating_mul(len));
    }
    let ref_name = node
        .grammar_attr("ref")
        .or_else(|| node.grammar_attr("type"))?;
    if let Some(enc) = registry.encodings.get(ref_name) {
        return Some(
            enc.primitive_type?
                .size()
                .saturating_mul(enc.length.unwrap_or(1)),
        );
    }
    compute_type_size(ref_name, registry)
}

pub(crate) fn compute_type_size(type_name: &str, registry: &TypeRegistry) -> Option<usize> {
    // Simple (primitive) encoding
    if let Some(enc) = registry.encodings.get(type_name) {
        return Some(
            enc.primitive_type?
                .size()
                .saturating_mul(enc.length.unwrap_or(1)),
        );
    }

    let tokens = registry.registry.get(type_name)?;
    let first = tokens.first()?;

    match first.signal {
        Signal::BeginEnum | Signal::BeginSet => {
            // Wire size is just the encoding type
            Some(first.encoding.primitive_type?.size())
        }
        Signal::BeginComposite => {
            let mut total = 0;
            for token in tokens.iter() {
                if token.signal == Signal::BeginField
                    && token.encoding.presence != Presence::Constant
                {
                    total = token
                        .encoding
                        .primitive_type?
                        .size()
                        .saturating_mul(token.encoding.length.unwrap_or(1))
                        .saturating_add(total);
                }
            }
            Some(total)
        }
        _ => None,
    }
}
