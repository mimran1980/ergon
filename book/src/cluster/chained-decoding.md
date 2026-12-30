# Multi-message framing

Several SBE messages can follow one another in one buffer. This page shows how to
write them, find where the next one starts, and pick its type when you do not know
it in advance.

You do not need this for an ordinary cluster client: `AeronCluster` hands your
[egress listener](egress-listeners.md) one payload at a time. The examples use the
cluster's own protocol messages, from the hidden `cluster_codec_types` module, which
is not a stable API. The same calls exist on every codec `ergo-sbe` generates.

<div class="ergon-anim" data-anim="multi-message-framing" data-title="Back-to-back messages: each decode tells you where the next starts"></div>

*Animation, in words:* the [feature tour](../sbe/feature-tour/multi-template.md)
buffer holds a Heartbeat (bytes 0 to 24) then a Note (24 to 56).
`AnyMessage::try_decode` at offset 0 reads the 8-byte header, checks schemaId
77 and matches templateId 1. Heartbeat has no tail, so 8 + blockLength 16
moves the offset to 24. The header at 24 names the Note. Its
`get_metadata().remaining()` starts at 36, which is the Note's own length
prefix, not the next message. The staged `into_body_as_str()` reads the length
and the 16-byte body, and the complete stage gives 24 + 8 = 32 bytes, so the
offset reaches 56 and the loop ends. No byte is read twice. An unknown
templateId (an illustrative third frame) makes `try_decode` return
`UnknownTemplateLength`. blockLength covers only the fixed block, so the chain
stops. `FrameCursor` with a 4-byte length prefix per frame skips that frame as
`Unknown`. For a fixed-only `SessionMessageHeader`, `remaining()` at byte 32
is exactly the following `SessionKeepAlive`. These are counts from the
generated code, not timings.

## Two framing approaches

### 1. Back-to-back with encoded length

Compute each message's size, then encode each at its own offset. Use it when you
know all the messages before you start.

```rust,ignore
// Size every message from its own payload length.
let len_a = MsgAEncoder::compute_length_with_header(data_a.len());
let len_b = MsgBEncoder::compute_length_with_header(data_b.len());

let mut buf = vec![0u8; len_a + len_b];

// Encode MsgA at offset 0.
let a_len = MsgAEncoder::wrap_and_apply_header(&mut buf[..len_a], 0)
    .fixed(&fields_a)
    .data(data_a)?
    .encoded_length_with_header();
assert_eq!(a_len, len_a);

// Encode MsgB at offset len_a.
let b_len = MsgBEncoder::wrap_and_apply_header(&mut buf[len_a..], 0)
    .fixed(&fields_b)
    .data(data_b)?
    .encoded_length_with_header();
assert_eq!(b_len, len_b);

// Both schemas are known, so their tails determine their message boundaries.
let wire = &buf[..len_a + len_b];
```

### 2. Stream / `remaining()` slot

Encode the next message into what the first left free. It works when the first
message has fixed fields only, such as the `SessionMessageHeader` in front of every
cluster payload.

```rust,ignore
use ergo_aeron_cluster::cluster_codec_types::*;

let mut buf = [0u8; SessionMessageHeaderEncoder::compute_length_with_header()
    + SessionKeepAliveEncoder::compute_length_with_header()];

// Encode the outer message. `fixed()` writes the required body so a reused
// buffer cannot publish leftover bytes.
let tail = SessionMessageHeaderEncoder::wrap_and_apply_header(&mut buf, 0)
    .fixed(&SessionMessageHeaderFixedFields {
        leadership_term_id: 7,
        cluster_session_id: 99,
        timestamp: 42,
    })
    .into_remaining_mut();

// into_remaining_mut() returns the unwritten tail.
let keep_alive_len = SessionKeepAliveEncoder::wrap_and_apply_header(tail, 0)
    .fixed(&SessionKeepAliveFixedFields {
        leadership_term_id: 7,
        cluster_session_id: 99,
    })
    .encoded_length_with_header();
assert_eq!(keep_alive_len, SessionKeepAliveEncoder::compute_length_with_header());

// Decode: remaining() gives bytes after the first message.
let smh = SessionMessageHeaderDecoder::decode(&buf, 0)?;
let tail = smh.get_metadata().remaining();
assert_eq!(tail.len(), SessionKeepAliveEncoder::ENCODED_LENGTH);
```

## AnyMessage dispatch

Cluster sessions multiplex many message types on a single stream.
`AnyMessage::try_decode` reads the 8-byte session SBE header, validates its
schema identity, and selects the template. For known templates it also checks
the acting fixed-body extent. Dynamic tails are checked when consumed:

```rust,ignore
use ergo_aeron_cluster::cluster_codec_types::*;

fn dispatch(data: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    match AnyMessage::try_decode(data, 0)? {
        AnyMessage::SessionMessageHeader(decoder) => {
            // This wraps application payload. The application owns its
            // schema; do not recursively dispatch it as Cluster protocol.
            let payload = decoder.get_metadata().remaining();
            println!("application payload: {} bytes", payload.len());
        }
        AnyMessage::SessionEvent(decoder) => {
            let code = decoder.code();
            let (detail, _) = decoder.into_detail_as_str()?;
            println!("event {code}: {detail}");
        }
        AnyMessage::NewLeaderEvent(decoder) => {
            let (endpoints, _) = decoder.into_ingress_endpoints_as_str()?;
            println!("new leader at {endpoints}");
        }
        AnyMessage::Challenge(decoder) => {
            let (chal, _) = decoder.into_encoded_challenge()?;
            println!("challenge: {} bytes", chal.len());
            // respond to challenge...
        }
        AnyMessage::AdminResponse(decoder) => {
            let (msg, after) = decoder.into_message()?;
            let (payload, _) = after.into_payload()?;
            println!("admin response: {msg:?}, {} payload bytes", payload.len());
        }
        AnyMessage::SessionKeepAlive(_) => {
            // heartbeat: nothing to do
        }
        AnyMessage::Unknown { .. } => {
            // Produced by decode_frame when an external length is supplied.
        }
        _ => {
            // Other known session templates are not handled by this example.
        }
    }
    Ok(())
}
```

SBE headers do not carry a complete message length. `try_decode` returns
`UnknownTemplateLength` for an unknown template because its tail cannot be
located without the schema. Use `AnyMessage::decode_frame` / `FrameCursor`
with an external frame length when unknown templates must be preserved or
skipped. `FrameCursor`, and the `DecodedFrame` that `decode_frame` returns, are
items of a generated codec module; `cluster_codec_types` does not re-export
them. The high-level Cluster client can ignore an unknown protocol message
because Aeron already supplies the fragment boundary.

## Metadata

Use `buffer()` to keep the original bytes and `message_offset()` to locate the
frame. Offsets count bytes from zero. The acting block is the fixed part at the
sender's version. Use `limit()` or `remaining()` to find its end. Consume any
groups and variable fields before you treat that point as a frame boundary.

Every message decoder exposes `get_metadata()`, which returns its
`<Message>DecoderMetadata` view (`CarDecoderMetadata` for `Car`):

| Method | Returns |
|--------|---------|
| `buffer()` | The entire original `&[u8]` buffer |
| `remaining()` | Bytes after the acting fixed block (`&buffer[limit()..]`) |
| `message_offset()` | Absolute offset of this message's frame start within `buffer()` |
| `limit()` | End of the acting fixed block (not the full frame when tails follow) |

Metadata `remaining()` starts immediately after the fixed block. That is the
application payload for a fixed-only `SessionMessageHeader`; for a message
with groups or var-data, it starts at that message's first tail. To locate the
next message after a tailed message, complete its staged walk and use the
complete stage's `remaining()`. Calling the base decoder's full-length helper
instead requires a separate tail scan.
