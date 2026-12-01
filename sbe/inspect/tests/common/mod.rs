//! Shared fixtures for ergo-sbe-inspect's tests: the public schemas, the
//! oracle's encoders, and a parser for the `Name { key: value, .. }` text that
//! both the generated `Display` and the inspector's `compact` output print.
#![allow(dead_code)]

use std::error::Error;
use std::path::PathBuf;

use ergo_sbe_inspect::Catalogue;
use ergo_sbe_inspect_oracle::{be_order, car, cluster, normalized};

pub type TestResult = Result<(), Box<dyn Error>>;

/// The repository root.
pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The four public fixture schemas the oracle crate generates codecs for.
pub fn schema_paths() -> [PathBuf; 4] {
    let repo = repo();
    [
        repo.join("sbe/tests/fixtures/schemas/car.xml"),
        repo.join("cluster/schemas/aeron-cluster-codecs.xml"),
        repo.join("samples/exchange-example/schemas/normalized-app.xml"),
        repo.join("sbe/inspect/tests/fixtures/be-order.xml"),
    ]
}

/// A catalogue of the four oracle schemas.
pub fn catalogue() -> Result<Catalogue, Box<dyn Error>> {
    let mut builder = Catalogue::builder();
    for path in schema_paths() {
        builder = builder.path(path)?;
    }
    Ok(builder.build()?)
}

/// An encoded message and the generated decoder's `Display` of it.
pub struct Sample {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    pub display: String,
}

pub fn car_sample() -> Result<Sample, Box<dyn Error>> {
    use car::*;
    let len = CarEncoder::compute_length()
        .fuel_figures(2)?
        .performance_figures(1)
        .acceleration(2)?
        .manufacturer(5)?
        .model(9)?
        .encoded_length_with_header();
    let mut bytes = vec![0u8; len];
    let mut extras = OptionalExtras::default();
    extras.cruise_control(true).sports_pack(true);
    let written = CarEncoder::try_wrap_and_apply_header(&mut bytes, 0)?
        .fixed(&CarFixedFields {
            serial_number: 1234,
            model_year: 2013,
            available: BooleanType::T,
            code: Model::A,
            some_numbers: [10, 20, 30, 40, 50],
            vehicle_code: *b"ABCDEF",
            extras,
            engine: Engine::new(2000, 4, *b"123"),
        })
        .fuel_figures(2, |g| {
            g.add(|e| {
                e.speed(30).mpg(35.9);
                Ok(())
            })?;
            g.add(|e| {
                e.speed(60).mpg(25.0);
                Ok(())
            })
        })?
        .performance_figures(1, |g| {
            g.add(|mut e| {
                e.octane_rating(95);
                e.acceleration(2, |a| {
                    a.add(|x| {
                        x.mph(30).seconds(4.0);
                        Ok(())
                    })?;
                    a.add(|x| {
                        x.mph(60).seconds(7.5);
                        Ok(())
                    })
                })
            })
        })?
        .manufacturer(b"Honda")?
        .model(b"Civic VTi")?
        .encoded_length_with_header();
    assert_eq!(written, len);
    let display = CarDecoder::try_decode(&bytes, 0)?.to_string();
    Ok(Sample {
        name: "car",
        bytes,
        display,
    })
}

pub fn order_sample(qty: Option<i32>) -> Result<Sample, Box<dyn Error>> {
    use be_order::*;
    let len = OrderEncoder::compute_length()
        .fills_ragged(2, |f| {
            f.add()?.legs(|l| l.uniform(2).map(|_| ()))?.note(4)?;
            f.add()?.legs(|l| l.uniform(0).map(|_| ()))?.note(0)?;
            Ok(())
        })?
        .text("héllo".len())?
        .blob(3)?
        .encoded_length_with_header();
    let mut bytes = vec![0u8; len];
    let mut flags = Flags::default();
    flags.first(true).last(true);
    let written = OrderEncoder::try_wrap_and_apply_header(&mut bytes, 0)?
        .fixed(&OrderFixedFields {
            order_id: 9_000_000_001,
            side: Side::Sell,
            price: Price::new(-12_345, -2),
            qty,
            flags,
            tag: *b"AB\0\0",
            levels: [1, -2, 3],
            code: b'C',
            rating: Rating::High,
            venue: 7,
        })
        .fills(2, |g| {
            g.add(|mut e| {
                e.fill_qty(5);
                e.legs(2, |l| {
                    l.add(|x| {
                        x.leg_id(11);
                        Ok(())
                    })?;
                    l.add(|x| {
                        x.leg_id(12);
                        Ok(())
                    })
                })?
                .note_as_str("half")
            })?;
            g.add(|mut e| {
                e.fill_qty(-6);
                e.legs(0, |_| Ok(()))?.note_as_str("")
            })
        })?
        .text_as_str("héllo")?
        .blob(&[0xff, 0x00, 0x7f])?
        .encoded_length_with_header();
    assert_eq!(written, len);
    let display = OrderDecoder::try_decode(&bytes, 0)?.to_string();
    Ok(Sample {
        name: "be-order",
        bytes,
        display,
    })
}

pub fn l2_book_sample() -> Result<Sample, Box<dyn Error>> {
    use normalized::*;
    let len = L2BookEncoder::compute_encoded_length_with_message_header(2, 1, 7);
    let mut bytes = vec![0u8; len];
    let written = L2BookEncoder::try_wrap_and_apply_header(&mut bytes, 0)?
        .fixed(&L2BookFixedFields {
            source: Source::from_raw(1),
            exchange_timestamp: 1_700_000_000_000_000_000,
            receive_timestamp: 1_700_000_000_000_000_500,
            sequence: 42,
        })
        .bids(2, |g| {
            g.add(|e| {
                e.price(Decimal::new(10_025, -2)).size(Decimal::new(3, 0));
                Ok(())
            })?;
            g.add(|e| {
                e.price(Decimal::new(10_024, -2)).size(Decimal::new(7, 1));
                Ok(())
            })
        })?
        .asks(1, |g| {
            g.add(|e| {
                e.price(Decimal::new(10_026, -2)).size(Decimal::new(1, 0));
                Ok(())
            })
        })?
        .symbol_as_str("XYZ-USD")?
        .encoded_length_with_header();
    assert_eq!(written, len);
    let display = L2BookDecoder::try_decode(&bytes, 0)?.to_string();
    Ok(Sample {
        name: "l2-book",
        bytes,
        display,
    })
}

pub fn app_message_sample(payload: &[u8]) -> Result<Sample, Box<dyn Error>> {
    use normalized::*;
    let len = AppMessageEncoder::compute_encoded_length_with_message_header(8, payload.len());
    let mut bytes = vec![0u8; len];
    let written = AppMessageEncoder::try_wrap_and_apply_header(&mut bytes, 0)?
        .fixed(&AppMessageFixedFields {
            sent_ts: 1_700_000_000_000_000_001,
        })
        .app_name_as_str("inspects")?
        .payload(payload)?
        .encoded_length_with_header();
    assert_eq!(written, len);
    let display = AppMessageDecoder::try_decode(&bytes, 0)?.to_string();
    Ok(Sample {
        name: "app-message",
        bytes,
        display,
    })
}

pub fn session_event_sample() -> Result<Sample, Box<dyn Error>> {
    use cluster::*;
    let len = SessionEventEncoder::compute_encoded_length_with_message_header(5);
    let mut bytes = vec![0u8; len];
    let written = SessionEventEncoder::try_wrap_and_apply_header(&mut bytes, 0)?
        .fixed(&SessionEventFixedFields {
            cluster_session_id: 77,
            correlation_id: -1,
            leadership_term_id: 3,
            leader_member_id: 2,
            code: EventCode::REDIRECT,
            version: Some(0x0001_0203),
            leader_heartbeat_timeout_ns: None,
        })
        .detail_as_str("moved")?
        .encoded_length_with_header();
    assert_eq!(written, len);
    let display = SessionEventDecoder::try_decode(&bytes, 0)?.to_string();
    Ok(Sample {
        name: "session-event",
        bytes,
        display,
    })
}

/// Every oracle sample.
pub fn samples() -> Result<Vec<Sample>, Box<dyn Error>> {
    Ok(vec![
        car_sample()?,
        order_sample(Some(5))?,
        order_sample(None)?,
        l2_book_sample()?,
        app_message_sample(&[1, 2, 3])?,
        app_message_sample(&[0xff, 0xfe])?,
        session_event_sample()?,
    ])
}

/// A value parsed from `Display` or `compact` text.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    /// Unquoted text: a number, an enum name, `a|b`, `Some(5)`.
    Atom(String),
    /// A quoted string, unescaped.
    Str(String),
    /// `[a, b]`.
    List(Vec<Self>),
    /// `{ k: v, .. }`, with any leading type name dropped.
    Struct(Vec<(String, Self)>),
}

/// Parse `[Prefix..] Name { k: v, .. } [suffix]`: the first struct's pairs.
pub fn parse_message(text: &str) -> Result<Vec<(String, Node)>, String> {
    let start = text.find('{').ok_or_else(|| format!("no '{{' in {text}"))?;
    let mut p = Parser {
        s: text.as_bytes(),
        i: start,
    };
    match p.value()? {
        Node::Struct(pairs) => Ok(pairs),
        other => Err(format!("expected a struct, got {other:?}")),
    }
}

struct Parser<'s> {
    s: &'s [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn ws(&mut self) {
        while self.peek() == Some(b' ') {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> Result<(), String> {
        self.ws();
        if self.peek() == Some(c) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!(
                "expected '{}' at {} in {}",
                c as char,
                self.i,
                String::from_utf8_lossy(self.s)
            ))
        }
    }

    fn value(&mut self) -> Result<Node, String> {
        self.ws();
        match self.peek() {
            Some(b'"') => {
                let s = self.string()?;
                // A generated group entry's `Display` is quoted inside a Vec<String>.
                if s.starts_with("{ ") && s.ends_with('}') {
                    let mut inner = Parser {
                        s: s.as_bytes(),
                        i: 0,
                    };
                    return inner.value();
                }
                Ok(Node::Str(s))
            }
            Some(b'[') => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.peek() == Some(b']') {
                    self.i += 1;
                    return Ok(Node::List(items));
                }
                loop {
                    items.push(self.value()?);
                    self.ws();
                    match self.peek() {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(Node::List(items));
                        }
                        _ => return Err(format!("bad list at {}", self.i)),
                    }
                }
            }
            Some(b'{') => self.body(),
            _ => {
                let atom = self.atom();
                self.ws();
                // `TypeName { .. }`: drop the type name.
                if self.peek() == Some(b'{') && !atom.is_empty() && !atom.contains(' ') {
                    return self.body();
                }
                Ok(Node::Atom(atom))
            }
        }
    }

    fn body(&mut self) -> Result<Node, String> {
        self.eat(b'{')?;
        let mut pairs = Vec::new();
        loop {
            self.ws();
            if self.peek() == Some(b'}') {
                self.i += 1;
                return Ok(Node::Struct(pairs));
            }
            let key_start = self.i;
            while self.peek().is_some_and(|c| c != b':') {
                self.i += 1;
            }
            let key = String::from_utf8_lossy(&self.s[key_start..self.i])
                .trim()
                .to_string();
            self.eat(b':')?;
            pairs.push((key, self.value()?));
            self.ws();
            if self.peek() == Some(b',') {
                self.i += 1;
            }
        }
    }

    /// Text up to a top-level `,`, `]` or `}`; parentheses nest.
    fn atom(&mut self) -> String {
        let start = self.i;
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            match c {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b',' | b']' | b'}' | b'{' if depth == 0 => break,
                _ => {}
            }
            self.i += 1;
        }
        String::from_utf8_lossy(&self.s[start..self.i])
            .trim()
            .to_string()
    }

    /// A Rust `Debug` string literal, unescaped.
    fn string(&mut self) -> Result<String, String> {
        self.eat(b'"')?;
        let mut out = Vec::new();
        loop {
            let c = self.peek().ok_or("unterminated string")?;
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = self.peek().ok_or("bad escape")?;
                    self.i += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'0' => out.push(0),
                        b'u' => {
                            self.eat(b'{')?;
                            let start = self.i;
                            while self.peek().is_some_and(|c| c != b'}') {
                                self.i += 1;
                            }
                            let hex = std::str::from_utf8(&self.s[start..self.i])
                                .map_err(|e| e.to_string())?;
                            let code = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
                            self.i += 1;
                            let ch = char::from_u32(code).ok_or("bad code point")?;
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
        String::from_utf8(out).map_err(|e| e.to_string())
    }
}

/// Bytes of a `0x..` hex atom.
fn hex_bytes(atom: &str) -> Option<Vec<u8>> {
    let hex = atom.strip_prefix("0x")?;
    if hex.len() % 2 != 0 {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Whether the oracle's value `d` and the inspector's value `c` are the same
/// value. Leaves compare as exact text; only representation differs:
/// `Some(x)`/`None` (generated getters of optional fields) against `x`/`null`;
/// a generated `[49, 50]` byte list against a `"12"` char string (trailing
/// zero bytes are padding); a generated `"<n bytes>"` or a string of the raw
/// bytes against a `0x..` hex atom.
pub fn same(d: &Node, c: &Node) -> bool {
    match (d, c) {
        (Node::Atom(a), Node::Atom(b)) if a == b => true,
        (Node::Atom(a), _) if a.starts_with("Some(") && a.ends_with(')') => {
            let inner = &a[5..a.len() - 1];
            let mut p = Parser {
                s: inner.as_bytes(),
                i: 0,
            };
            p.value().is_ok_and(|v| same(&v, c))
        }
        (Node::Atom(a), Node::Atom(b)) => a == "None" && b == "null",
        (Node::Atom(a) | Node::Str(a), Node::Str(b)) => a == b,
        (Node::Str(a), Node::Atom(b)) => hex_bytes(b).is_some_and(|bytes| {
            bytes == a.as_bytes()
                || a.strip_prefix('<')
                    .and_then(|r| r.strip_suffix(" bytes>"))
                    .and_then(|n| n.parse::<usize>().ok())
                    == Some(bytes.len())
        }),
        (Node::List(xs), Node::Str(b)) => {
            let bytes: Option<Vec<u8>> = xs
                .iter()
                .map(|x| match x {
                    Node::Atom(a) => a.parse().ok(),
                    _ => None,
                })
                .collect();
            bytes.is_some_and(|mut v| {
                while v.last() == Some(&0) {
                    v.pop();
                }
                v == b.as_bytes()
            })
        }
        (Node::List(xs), Node::List(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same_item(x, y))
        }
        (Node::Struct(xs), Node::Struct(ys)) => contains_in_order(xs, ys).is_ok(),
        _ => false,
    }
}

/// A list item. A group entry's generated `Display` prints fixed fields, then
/// var data, then nested groups (`sbe/src/codegen/group_decoder.rs`), which is
/// not wire order, so entry pairs are matched by name; message and composite
/// pairs keep the order check.
fn same_item(d: &Node, c: &Node) -> bool {
    match (d, c) {
        (Node::Struct(xs), Node::Struct(ys)) => xs.iter().all(|(key, value)| {
            ys.iter()
                .find(|(k, _)| k == key)
                .is_some_and(|(_, got)| same(value, got))
        }),
        _ => same(d, c),
    }
}

/// Every pair of `display` appears in `compact`, with the same value and in
/// the same order; `compact` may hold more.
pub fn contains_in_order(
    display: &[(String, Node)],
    compact: &[(String, Node)],
) -> Result<(), String> {
    let mut at = 0;
    for (key, value) in display {
        let found = compact[at..].iter().position(|(k, _)| k == key);
        let Some(offset) = found else {
            return Err(format!("`{key}` missing or out of order"));
        };
        let (_, got) = &compact[at + offset];
        if !same(value, got) {
            return Err(format!("`{key}`: generated {value:?}, inspector {got:?}"));
        }
        at += offset + 1;
    }
    Ok(())
}

/// A schema with one header layout and the given messages (inline XML).
pub fn tiny_schema(package: &str, id: u16, messages: &str) -> String {
    format!(
        r#"<messageSchema package="{package}" id="{id}" version="0" byteOrder="littleEndian">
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
    <composite name="wideGroup">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint32"/>
    </composite>
    <composite name="varDataEncoding">
      <type name="length" primitiveType="uint32"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
  </types>
  {messages}
</messageSchema>"#
    )
}

/// An SBE header for `tiny_schema` layouts: blockLength, template, schema, version.
pub fn header(block_length: u16, template: u16, schema: u16, version: u16) -> Vec<u8> {
    [block_length, template, schema, version]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect()
}

/// Every message in a reading tree, depth first.
pub fn messages<'r, 'a>(
    reading: &'r ergo_sbe_inspect::Reading<'a>,
) -> Vec<&'r ergo_sbe_inspect::Message<'a>> {
    use ergo_sbe_inspect::{Reading, Value};
    fn values<'r, 'a>(v: &'r Value<'a>, out: &mut Vec<&'r ergo_sbe_inspect::Message<'a>>) {
        match v {
            Value::Data(d) => {
                if let Some(n) = &d.nested {
                    walk(n, out);
                }
            }
            Value::Composite(fs) => fs.iter().for_each(|f| values(&f.value, out)),
            Value::Group(g) => g
                .entries
                .iter()
                .flatten()
                .for_each(|f| values(&f.value, out)),
            _ => {}
        }
    }
    fn walk<'r, 'a>(r: &'r Reading<'a>, out: &mut Vec<&'r ergo_sbe_inspect::Message<'a>>) {
        match r {
            Reading::Message(m) => {
                out.push(m);
                m.fields.iter().for_each(|f| values(&f.value, out));
                if let Some(t) = &m.trailing {
                    walk(t, out);
                }
            }
            Reading::Framed(f) => f.records.iter().for_each(|rec| walk(&rec.reading, out)),
            Reading::Ambiguous(a) => a.candidates.iter().for_each(|c| walk(c, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(reading, &mut out);
    out
}

/// A field's value by name.
pub fn value<'f, 'a>(
    fields: &'f [ergo_sbe_inspect::Field<'a>],
    name: &str,
) -> Option<&'f ergo_sbe_inspect::Value<'a>> {
    fields.iter().find(|f| f.name == name).map(|f| &f.value)
}

/// One Aeron data or padding frame (`aeron_udp_protocol.h`): a 32-byte
/// little-endian header, the payload, then zeros to 32-byte alignment.
pub fn aeron_frame(flags: u8, kind: i16, term_offset: usize, payload: &[u8]) -> Vec<u8> {
    let length = 32 + payload.len();
    let mut frame = Vec::with_capacity(length.next_multiple_of(32));
    frame.extend_from_slice(&i32::try_from(length).unwrap_or(i32::MAX).to_le_bytes());
    frame.push(0); // version
    frame.push(flags);
    frame.extend_from_slice(&kind.to_le_bytes());
    frame.extend_from_slice(&i32::try_from(term_offset).unwrap_or(i32::MAX).to_le_bytes());
    frame.extend_from_slice(&7i32.to_le_bytes()); // session id
    frame.extend_from_slice(&1001i32.to_le_bytes()); // stream id
    frame.extend_from_slice(&0i32.to_le_bytes()); // term id
    frame.extend_from_slice(&0i64.to_le_bytes()); // reserved value
    frame.extend_from_slice(payload);
    frame.resize(length.next_multiple_of(32), 0);
    frame
}

/// Aeron's BEGIN and END fragment flags.
pub const BEGIN: u8 = 0x80;
pub const END: u8 = 0x40;
