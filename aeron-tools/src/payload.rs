//! Bounded presentation of payload bytes on the monitoring side.

use std::fmt::Write as _;

use serde_json::Value;

const JSON_BYTES: usize = crate::budget::DECODE_INPUT;
const JSON_DEPTH: usize = 32;

/// The byte cap for a hex and ASCII dump.
pub const RAW_BYTES: usize = 256;

/// Recognise container starts without treating scalar-looking data as JSON.
pub fn json_candidate(bytes: &[u8]) -> bool {
    matches!(
        bytes[..bytes.len().min(JSON_BYTES)]
            .trim_ascii_start()
            .first(),
        Some(b'{' | b'[')
    )
}

/// Read a complete JSON object or array within both input limits.
pub fn json(bytes: &[u8]) -> Option<Value> {
    if bytes.len() > JSON_BYTES || !json_candidate(bytes) {
        return None;
    }
    // Bound nesting before handing any input to serde_json. It validates
    // the syntax, including matching delimiters, UTF-8 and trailing bytes.
    let mut depth = 0_usize;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in bytes {
        if escaped {
            escaped = false;
        } else if byte == b'"' {
            in_string = !in_string;
        } else if in_string {
            escaped = byte == b'\\';
        } else if matches!(byte, b'{' | b'[') {
            depth += 1;
            if depth > JSON_DEPTH {
                return None;
            }
        } else if matches!(byte, b'}' | b']') {
            depth = depth.checked_sub(1)?;
        }
    }
    serde_json::from_slice(bytes).ok()
}

/// Format a payload prefix in hex and printable ASCII, marking omitted bytes.
pub fn raw(bytes: &[u8], length: usize) -> String {
    let shown = bytes.len().min(RAW_BYTES);
    let mut text = String::new();
    for chunk in bytes[..shown].chunks(16) {
        if !text.is_empty() {
            text.push('\n');
        }
        for byte in chunk {
            let _ = write!(text, "{byte:02x} ");
        }
        text.push_str(" |");
        text.extend(chunk.iter().map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                char::from(b)
            } else {
                '.'
            }
        }));
        text.push('|');
    }
    if shown < length {
        if shown > 0 {
            text.push(' ');
        }
        text.push_str("[truncated]");
    }
    text
}
