//! Compile a parsed [`Ir`] into a flat walk plan, once, at load.
//!
//! Layout follows the code generator (`structured_ir`): message-level field
//! offsets and block lengths come from `ergo_sbe::resolve_schema`; a composite,
//! group dimension or var-data type is laid out from the **top-level**
//! composite of that name, whose member offsets `resolve_schema` fills (the
//! copies inlined into a message keep the registry's unresolved offsets).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use ergo_sbe::{ByteOrder, Encoding, ExtensionAttr, Ir, Presence, PrimitiveType, Signal, Token};

use crate::reading::{FieldSchema, SchemaRef, Value};

/// Deepest group or composite nesting accepted. A schema is untrusted input,
/// and the walker recurses once per level.
const MAX_NESTING: usize = 32;

/// One loaded schema, ready to walk.
#[derive(Debug)]
pub struct SchemaPlan {
    pub schema: SchemaRef,
    pub byte_order: ByteOrder,
    pub header: HeaderPlan,
    pub messages: Vec<MessagePlan>,
}

/// An unsigned integer member at a fixed offset (header, dimension, length).
#[derive(Clone, Copy, Debug)]
pub struct Scalar {
    pub offset: usize,
    pub prim: PrimitiveType,
    /// A `presence="constant"` member (a header may declare one): its value,
    /// with no wire bytes.
    pub constant: Option<u64>,
}

/// The message header composite's layout.
#[derive(Debug)]
pub struct HeaderPlan {
    pub size: usize,
    pub block_length: Scalar,
    pub template_id: Scalar,
    pub schema_id: Scalar,
    pub version: Scalar,
    /// Bytes of members other than the four above (constants aside), which
    /// the reading does not keep.
    pub unkept: usize,
}

/// One message: its root block length and body.
#[derive(Debug)]
pub struct MessagePlan {
    pub name: String,
    pub id: u16,
    pub block_length: usize,
    pub body: BlockPlan,
}

/// A root block or a group entry: fixed fields, then groups, then var data.
#[derive(Debug, Default)]
pub struct BlockPlan {
    pub fields: Vec<FieldPlan>,
    pub groups: Vec<GroupPlan>,
    pub data: Vec<DataPlan>,
}

/// A fixed field or composite member at its offset in the block.
#[derive(Debug)]
pub struct FieldPlan {
    pub name: String,
    pub offset: usize,
    pub since_version: u16,
    /// The SBE `semanticType` of the field, if it declares one.
    pub semantic_type: Option<String>,
    /// The name of the field's type: a composite, enum or set name, or the
    /// `<type>` alias of a primitive field.
    pub type_name: Option<String>,
    /// The field's description, if it has one.
    pub description: Option<String>,
    /// The attributes the SBE grammar does not define, as the schema writes
    /// them on the field. Shared, so reading a field copies none.
    pub attributes: Arc<[ExtensionAttr]>,
    pub kind: FieldKind,
}

impl FieldPlan {
    /// What the schema says about the field.
    pub fn schema(&self) -> FieldSchema {
        FieldSchema {
            semantic_type: self.semantic_type.clone(),
            type_name: self.type_name.clone(),
            description: self.description.clone(),
            attributes: self.attributes.clone(),
        }
    }
}

#[derive(Debug)]
pub enum FieldKind {
    /// `presence="constant"`: no wire bytes.
    Constant {
        value: String,
        chars: bool,
        typed: Box<Value<'static>>,
    },
    Primitive {
        prim: PrimitiveType,
        /// `Some` for a fixed-length array (`length` attribute).
        length: Option<usize>,
        optional: bool,
        null: Option<u64>,
        /// Declared `minValue`/`maxValue` only; the primitive defaults are
        /// not evidence.
        min: Option<u64>,
        max: Option<u64>,
        utf8: bool,
    },
    Enum {
        prim: PrimitiveType,
        null: Option<u64>,
        values: Vec<(String, u64)>,
    },
    Set {
        prim: PrimitiveType,
        choices: Vec<(String, u32)>,
    },
    Composite {
        size: usize,
        members: Vec<FieldPlan>,
    },
}

impl FieldKind {
    /// Wire bytes the field occupies.
    pub fn size(&self) -> usize {
        match self {
            Self::Constant { .. } => 0,
            Self::Primitive { prim, length, .. } => prim.size().saturating_mul(length.unwrap_or(1)),
            Self::Enum { prim, .. } | Self::Set { prim, .. } => prim.size(),
            Self::Composite { size, .. } => *size,
        }
    }
}

/// A repeating group: its dimension layout and entry body.
#[derive(Debug)]
pub struct GroupPlan {
    pub name: String,
    pub since_version: u16,
    /// The schema's entry block length.
    pub block_length: usize,
    pub dim_size: usize,
    pub dim_block_length: Scalar,
    pub dim_count: Scalar,
    /// Bytes of dimension members other than the two above, constants aside.
    pub dim_unkept: usize,
    pub body: BlockPlan,
}

/// A var-data field: its length prefix and where its bytes start.
#[derive(Debug)]
pub struct DataPlan {
    pub name: String,
    pub since_version: u16,
    pub length: Scalar,
    /// Declared `maxValue` of the length member.
    pub max_length: Option<u64>,
    /// Offset of the bytes after the length prefix.
    pub data_offset: usize,
    pub encoding: Option<String>,
}

/// Index one past the token closing `tokens[start]`, matching nested pairs of
/// the same signals; `None` when the stream ends first.
fn closing(tokens: &[Token], start: usize) -> Option<usize> {
    let open = tokens.get(start)?.signal;
    let close = match open {
        Signal::BeginMessage => Signal::EndMessage,
        Signal::BeginField => Signal::EndField,
        Signal::BeginComposite => Signal::EndComposite,
        Signal::BeginEnum => Signal::EndEnum,
        Signal::BeginSet => Signal::EndSet,
        Signal::BeginGroup => Signal::EndGroup,
        Signal::BeginVarData => Signal::EndVarData,
        _ => return Some(start + 1),
    };
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate().skip(start) {
        if token.signal == open {
            depth += 1;
        } else if token.signal == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
    }
    None
}

/// Compiles one schema; holds the top-level composites by name.
struct Compiler<'t> {
    composites: HashMap<&'t str, &'t [Token]>,
    /// Each enum valid value's literal, by (enum, value) name.
    enum_values: HashMap<(&'t str, &'t str), &'t str>,
}

fn enum_values(tokens: &[Token]) -> HashMap<(&str, &str), &str> {
    let mut values = HashMap::new();
    let mut name = None;
    for token in tokens {
        match token.signal {
            Signal::BeginEnum => name = Some(token.name.as_str()),
            Signal::EndEnum => name = None,
            Signal::Encoding => {
                if let (Some(name), Some(text)) = (name, token.encoding.constant_value.as_deref()) {
                    values.insert((name, token.name.as_str()), text);
                }
            }
            _ => {}
        }
    }
    values
}

fn characters(text: &str) -> Value<'static> {
    Value::Chars(Cow::Owned(text.as_bytes().to_vec()))
}

type Plan<T> = Result<T, String>;

/// Compile `ir` into a plan.
///
/// # Errors
///
/// A reason when the token stream has a shape the walker does not accept:
/// a missing composite, a non-integer dimension or length member, or nesting
/// deeper than [`MAX_NESTING`].
pub fn compile(ir: &Ir) -> Plan<SchemaPlan> {
    let tokens = ir.tokens.as_slice();
    let mut composites = HashMap::new();
    let mut messages_at = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let end = closing(tokens, i).ok_or("unbalanced token stream")?;
        match tokens[i].signal {
            Signal::BeginComposite => {
                composites
                    .entry(tokens[i].name.as_str())
                    .or_insert_with(|| &tokens[i..end]);
            }
            Signal::BeginMessage => messages_at.push(i..end),
            _ => {}
        }
        i = end;
    }
    let compiler = Compiler {
        composites,
        enum_values: enum_values(tokens),
    };
    let header = compiler.header(&ir.header_type)?;
    let mut messages = Vec::with_capacity(messages_at.len());
    for range in messages_at {
        let msg = &tokens[range];
        let begin = &msg[0];
        let inner = msg.get(1..msg.len() - 1).unwrap_or(&[]);
        messages.push(MessagePlan {
            name: begin.name.clone(),
            id: begin.id.ok_or("message without an id")?,
            block_length: begin.encoding.offset.unwrap_or(0),
            body: compiler.block(inner, 0)?,
        });
    }
    Ok(SchemaPlan {
        schema: SchemaRef {
            package: ir.package.clone(),
            id: ir.id,
            version: ir.version,
        },
        byte_order: ir.byte_order,
        header,
        messages,
    })
}

impl<'t> Compiler<'t> {
    fn composite(&self, name: &str) -> Plan<&'t [Token]> {
        self.composites
            .get(name)
            .copied()
            .ok_or_else(|| format!("composite {name} is not a top-level type"))
    }

    /// Size of a top-level composite, as `resolve_schema` recorded it.
    fn composite_size(&self, name: &str) -> Plan<usize> {
        Ok(self.composite(name)?[0].encoding.offset.unwrap_or(0))
    }

    /// The direct members of a top-level composite, as (name, token slice).
    fn members(&self, name: &str) -> Plan<Vec<&'t [Token]>> {
        let tokens = self.composite(name)?;
        let mut out = Vec::new();
        let mut j = 1;
        while j + 1 < tokens.len() {
            let end = closing(tokens, j).ok_or("unbalanced composite")?;
            if tokens[j].signal == Signal::BeginField {
                out.push(&tokens[j..end]);
            }
            j = end;
        }
        Ok(out)
    }

    /// An unsigned scalar member of a top-level composite.
    fn scalar(&self, composite: &str, member: &str) -> Plan<Scalar> {
        let found = self
            .members(composite)?
            .into_iter()
            .find(|m| m[0].name == member)
            .ok_or_else(|| format!("{composite} has no {member}"))?;
        let enc = &found[0].encoding;
        match enc.primitive_type {
            Some(
                prim @ (PrimitiveType::UInt8
                | PrimitiveType::UInt16
                | PrimitiveType::UInt32
                | PrimitiveType::UInt64),
            ) => {
                let constant = if enc.presence == Presence::Constant {
                    let text = enc.constant_value.as_deref().unwrap_or_default();
                    Some(literal(text, prim).ok_or_else(|| {
                        format!("{composite}.{member} has constant {text:?}, not an integer")
                    })?)
                } else {
                    None
                };
                Ok(Scalar {
                    offset: enc.offset.unwrap_or(0),
                    prim,
                    constant,
                })
            }
            _ => Err(format!("{composite}.{member} is not an unsigned integer")),
        }
    }

    /// Bytes of a top-level composite's members other than `kept`, constants
    /// aside: values the reading does not keep, so no output shows them.
    fn unkept(&self, name: &str, kept: &[&str]) -> Plan<usize> {
        let mut total = 0usize;
        for member in self.members(name)? {
            if !kept.contains(&member[0].name.as_str()) {
                total = total.saturating_add(self.field(member, 0)?.kind.size());
            }
        }
        Ok(total)
    }

    fn header(&self, name: &str) -> Plan<HeaderPlan> {
        Ok(HeaderPlan {
            size: self.composite_size(name)?,
            block_length: self.scalar(name, "blockLength")?,
            template_id: self.scalar(name, "templateId")?,
            schema_id: self.scalar(name, "schemaId")?,
            version: self.scalar(name, "version")?,
            unkept: self.unkept(name, &["blockLength", "templateId", "schemaId", "version"])?,
        })
    }

    /// A root block or group entry body: `tokens` holds its members only.
    fn block(&self, tokens: &[Token], depth: usize) -> Plan<BlockPlan> {
        if depth > MAX_NESTING {
            return Err(format!("groups nest deeper than {MAX_NESTING}"));
        }
        let mut block = BlockPlan::default();
        let mut j = 0;
        while j < tokens.len() {
            let end = closing(tokens, j).ok_or("unbalanced message")?;
            let item = &tokens[j..end];
            match tokens[j].signal {
                Signal::BeginField => block.fields.push(self.field(item, 0)?),
                Signal::BeginGroup => block.groups.push(self.group(item, depth)?),
                Signal::BeginVarData => block.data.push(self.data(item)?),
                _ => {}
            }
            j = end;
        }
        Ok(block)
    }

    /// A field (`BeginField` .. `EndField`), at message level or inside a
    /// top-level composite.
    fn field(&self, item: &[Token], depth: usize) -> Plan<FieldPlan> {
        if depth > MAX_NESTING {
            return Err(format!("composites nest deeper than {MAX_NESTING}"));
        }
        let begin = &item[0];
        let enc = &begin.encoding;
        let inner = item.get(1).filter(|_| item.len() > 2);
        // What the schema says about the field: its semantic type, the name
        // of its type and its description. A composite, enum or set carries
        // its own semantic type and description, which the field takes when
        // it declares none.
        let (semantic_type, type_name, description) = match inner.map(|t| t.signal) {
            Some(Signal::BeginComposite | Signal::BeginEnum | Signal::BeginSet) => {
                let ty = &item[1];
                (
                    enc.semantic_type
                        .clone()
                        .or_else(|| ty.encoding.semantic_type.clone()),
                    Some(ty.name.clone()),
                    enc.description
                        .clone()
                        .or_else(|| ty.encoding.description.clone()),
                )
            }
            _ => (
                enc.semantic_type.clone(),
                enc.referenced_type.clone(),
                enc.description.clone(),
            ),
        };
        let kind = if enc.presence == Presence::Constant {
            self.constant(enc, inner)
        } else {
            match inner.map(|t| t.signal) {
                Some(Signal::BeginComposite) => {
                    let name = &item[1].name;
                    let mut members = Vec::new();
                    for member in self.members(name)? {
                        members.push(self.field(member, depth + 1)?);
                    }
                    FieldKind::Composite {
                        size: self.composite_size(name)?,
                        members,
                    }
                }
                Some(Signal::BeginEnum) => {
                    let e = &item[1].encoding;
                    let prim = e.primitive_type.ok_or("enum without an encoding type")?;
                    let values = item
                        .iter()
                        .filter(|t| t.signal == Signal::Encoding)
                        .filter_map(|t| {
                            let text = t.encoding.constant_value.as_deref()?;
                            Some((t.name.clone(), literal(text, prim)?))
                        })
                        .collect();
                    FieldKind::Enum {
                        prim,
                        null: to_width(e.null_value, prim),
                        values,
                    }
                }
                Some(Signal::BeginSet) => {
                    let prim = item[1]
                        .encoding
                        .primitive_type
                        .ok_or("set without an encoding type")?;
                    let choices = item
                        .iter()
                        .filter(|t| t.signal == Signal::Encoding)
                        .filter_map(|t| {
                            let bit = t.encoding.constant_value.as_deref()?.trim().parse().ok()?;
                            Some((t.name.clone(), bit))
                        })
                        .collect();
                    FieldKind::Set { prim, choices }
                }
                _ => {
                    let prim = enc
                        .primitive_type
                        .ok_or_else(|| format!("{} has no type", begin.name))?;
                    FieldKind::Primitive {
                        prim,
                        // As codegen: a length left by `resolve_schema` makes an array.
                        length: enc.length,
                        optional: enc.presence == Presence::Optional,
                        null: to_width(enc.null_value, prim),
                        min: enc.min_value.filter(|_| enc.min_value_declared),
                        max: enc.max_value.filter(|_| enc.max_value_declared),
                        utf8: is_utf8(enc.character_encoding.as_deref()),
                    }
                }
            }
        };
        Ok(FieldPlan {
            name: begin.name.clone(),
            offset: enc.offset.unwrap_or(0),
            since_version: enc.since_version,
            semantic_type,
            type_name,
            description,
            attributes: begin.extensions.attributes.as_slice().into(),
            kind,
        })
    }

    /// A `presence="constant"` field; `inner` is its type's own token, if
    /// it has one.
    fn constant(&self, enc: &Encoding, inner: Option<&Token>) -> FieldKind {
        let value = enc.constant_value.clone().unwrap_or_default();
        let chars = enc.primitive_type == Some(PrimitiveType::Char);
        let typed = Box::new(match inner {
            Some(ty) if ty.signal == Signal::BeginEnum => self.constant_enum(&value, ty),
            // The parser has already put the named char in place of a `valueRef`.
            _ if chars => characters(&value),
            _ => self.constant_primitive(&value, enc.primitive_type),
        });
        FieldKind::Constant {
            value,
            chars,
            typed,
        }
    }

    /// A constant enum field's `valueRef` as the reading of an enum: the
    /// valid value it names.
    fn constant_enum(&self, value_ref: &str, ty: &Token) -> Value<'static> {
        let found = value_ref.split_once('.').and_then(|r| {
            let raw = literal(self.enum_values.get(&r)?, ty.encoding.primitive_type?)?;
            Some((r.1.to_string(), raw))
        });
        match found {
            Some((name, raw)) => Value::Enum {
                name: Some(name),
                raw,
            },
            None => characters(value_ref),
        }
    }

    /// A constant of a primitive field, as a wire value of `prim` reads.
    fn constant_primitive(&self, text: &str, prim: Option<PrimitiveType>) -> Value<'static> {
        let text = text
            .split_once('.')
            .and_then(|r| self.enum_values.get(&r).copied())
            .unwrap_or(text);
        let number = match prim {
            None | Some(PrimitiveType::Char) => None,
            Some(PrimitiveType::Float) => text.parse().ok().map(Value::Float),
            Some(PrimitiveType::Double) => text.parse().ok().map(Value::Double),
            Some(
                PrimitiveType::Int8
                | PrimitiveType::Int16
                | PrimitiveType::Int32
                | PrimitiveType::Int64,
            ) => text.parse().ok().map(Value::Int),
            Some(
                PrimitiveType::UInt8
                | PrimitiveType::UInt16
                | PrimitiveType::UInt32
                | PrimitiveType::UInt64,
            ) => text.parse().ok().map(Value::UInt),
        };
        number.unwrap_or_else(|| characters(text))
    }

    fn group(&self, item: &[Token], depth: usize) -> Plan<GroupPlan> {
        let begin = &item[0];
        let dim = item
            .get(1)
            .filter(|t| t.signal == Signal::BeginComposite)
            .ok_or_else(|| format!("group {} has no dimension", begin.name))?;
        let dim_end = closing(item, 1).ok_or("unbalanced group")?;
        let body = item.get(dim_end..item.len() - 1).unwrap_or(&[]);
        Ok(GroupPlan {
            name: begin.name.clone(),
            since_version: begin.encoding.since_version,
            block_length: begin.encoding.offset.unwrap_or(0),
            dim_size: self.composite_size(&dim.name)?,
            dim_block_length: self.scalar(&dim.name, "blockLength")?,
            dim_count: self.scalar(&dim.name, "numInGroup")?,
            dim_unkept: self.unkept(&dim.name, &["blockLength", "numInGroup"])?,
            body: self.block(body, depth + 1)?,
        })
    }

    fn data(&self, item: &[Token]) -> Plan<DataPlan> {
        let begin = &item[0];
        let ty = item
            .get(1)
            .filter(|t| t.signal == Signal::BeginComposite)
            .ok_or_else(|| format!("data {} has no type", begin.name))?;
        let members = self.members(&ty.name)?;
        let member = |name: &str| members.iter().find(|m| m[0].name == name);
        let length_member = member("length").ok_or("var data without length")?;
        let bytes_member = member("varData").ok_or("var data without varData")?;
        let encoding = begin
            .encoding
            .character_encoding
            .clone()
            .or_else(|| bytes_member[0].encoding.character_encoding.clone());
        let length = self.scalar(&ty.name, "length")?;
        Ok(DataPlan {
            name: begin.name.clone(),
            since_version: begin.encoding.since_version,
            length,
            max_length: length_member[0]
                .encoding
                .max_value
                .filter(|_| length_member[0].encoding.max_value_declared),
            data_offset: bytes_member[0]
                .encoding
                .offset
                .unwrap_or_else(|| length.offset + length.prim.size()),
            encoding,
        })
    }
}

/// `value`'s low `prim.size()` bytes: the parser keeps a signed null such as
/// `-1` as 64-bit two's complement, the wire holds only the field's width.
fn to_width(value: Option<u64>, prim: PrimitiveType) -> Option<u64> {
    let bits = u32::try_from(prim.size().saturating_mul(8)).unwrap_or(64);
    value.map(|v| v & u64::MAX.checked_shr(64 - bits.min(64)).unwrap_or(u64::MAX))
}

/// True for the spellings of UTF-8 a `characterEncoding` uses.
pub fn is_utf8(encoding: Option<&str>) -> bool {
    encoding.is_some_and(|e| {
        let e = e.to_ascii_uppercase();
        e == "UTF-8" || e == "UTF8"
    })
}

/// An enum valid value's literal as raw wire bits: a number, or one `char`.
fn literal(text: &str, prim: PrimitiveType) -> Option<u64> {
    // Untrimmed: a lone space is a `char` value.
    if prim == PrimitiveType::Char
        && let [byte] = text.as_bytes()
    {
        return Some(u64::from(*byte));
    }
    let text = text.trim();
    if let Ok(v) = text.parse::<u64>() {
        return Some(v);
    }
    // Signed literals are stored as two's-complement bits of the wire width.
    let v = text.parse::<i64>().ok()?;
    to_width(Some(v.cast_unsigned()), prim)
}
