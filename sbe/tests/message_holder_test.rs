//! The `XMessage` holder: a message as one value, over the builder stages.
//!
//! The holder holds the fixed fields, one exact-size iterator per group and one
//! `sbe_rt::VarData` per var-data field. `len()` is the whole frame without
//! walking a group, `encode` writes it through the same stages the builder
//! uses (so its bytes are the builder's), and a holder is itself `VarData`, so a
//! message can sit inside another message's var-data field. Only messages whose
//! groups have fixed-size entries get a holder.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::{compile_and_run_modules, compile_fails_with_diagnostics, generate_inline};
use ergo_sbe::GenerationConfig;
use std::error::Error;

const BOOK_XML: &str = r#"<messageSchema package="book" id="41" version="0" byteOrder="littleEndian">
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
    <composite name="bytesData">
      <type name="length" primitiveType="uint8"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
  </types>
  <message name="Book" id="1">
    <field name="id" id="1" type="uint64"/>
    <group name="levels" id="2" dimensionType="groupSizeEncoding">
      <field name="px" id="3" type="int64"/>
      <field name="qty" id="4" type="uint32"/>
    </group>
    <data name="note" id="5" type="bytesData"/>
  </message>
  <message name="App" id="2">
    <field name="seq" id="1" type="uint32"/>
    <data name="payload" id="2" type="bytesData"/>
  </message>
  <message name="Ping" id="3">
    <field name="seq" id="1" type="uint32"/>
  </message>
  <message name="Reply" id="4">
    <field name="seq" id="1" type="uint32"/>
    <group name="option" id="2" dimensionType="groupSizeEncoding">
      <field name="v" id="3" type="uint8"/>
    </group>
    <data name="result" id="4" type="bytesData"/>
  </message>
</messageSchema>"#;

fn book_module() -> Result<String, Box<dyn Error>> {
    generate(BOOK_XML)
}

fn generate(xml: &str) -> Result<String, Box<dyn Error>> {
    Ok(generate_inline(xml, GenerationConfig::new("book"))?)
}

/// Shared by the snippets: `n` level entries, and the builder's frame for them.
const PRELUDE: &str = r#"
        use book::*;
        const CAP: usize = 512;
        const BIG_CAP: usize = 1024;
        fn levels(n: u64) -> Vec<BookLevelsEntry> {
            (0..n).map(|i| BookLevelsEntry { px: 100 + i as i64 * 3, qty: 10 + i as u32 }).collect()
        }
        fn built(n: u64, note: &[u8]) -> Vec<u8> {
            let mut buf = vec![0xAAu8; 512];
            let len = BookEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&BookFixedFields { id: 9 })
                .levels(n as u16, |g| {
                    for e in levels(n) {
                        g.add_struct(&e)?;
                    }
                    Ok(())
                })
                .unwrap()
                .note(note)
                .unwrap()
                .encoded_length_with_header();
            buf.truncate(len);
            buf
        }
"#;

/// The holder writes the builder's bytes, and `len()` is what it wrote.
#[test]
fn holder_bytes_equal_builder_and_len_is_bytes_written() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "holder_equal",
        &[("book", &book_module()?)],
        &format!(
            "{PRELUDE}{}",
            r#"
        for (n, note) in [(0u64, &b""[..]), (1, b"x"), (7, b"hello"), (20, &[1u8; 200][..])] {
            let want = built(n, note);
            let holder = BookMessage {
                fixed: BookFixedFields { id: 9 },
                levels: levels(n).into_iter(),
                note,
            };
            assert_eq!(holder.len(), want.len(), "len for {n} levels");
            let mut buf = vec![0x55u8; 512];
            let written = holder.encode(&mut buf).unwrap();
            assert_eq!(written, want.len());
            assert_eq!(&buf[..written], &want[..], "bytes for {n} levels");

            let holder = BookMessage { fixed: BookFixedFields { id: 9 }, levels: levels(n).into_iter(), note };
            let mut ubuf = vec![0x55u8; 512];
            // SAFETY: `ubuf` is 512 bytes, which holds the frame, and the counts are exact.
            let uwritten = unsafe { holder.encode_unchecked(&mut ubuf) }.unwrap();
            assert_eq!(&ubuf[..uwritten], &want[..], "unchecked bytes for {n} levels");
        }
        let mut buf = [0u8; 64];
        let ping = PingMessage { fixed: PingFixedFields { seq: 5 } };
        assert_eq!(ping.len(), PingEncoder::ENCODED_LENGTH);
        let n = ping.encode(&mut buf).unwrap();
        assert_eq!(n, PingEncoder::ENCODED_LENGTH);
        "#
        ),
    );
    Ok(())
}

/// A group or var-data field called `option` or `result` must not shadow the
/// prelude type of that name inside the holder.
#[test]
fn holder_fields_named_like_prelude_types() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "holder_prelude_names",
        &[("book", &book_module()?)],
        &format!(
            "{PRELUDE}{}",
            r#"
        let holder = ReplyMessage {
            fixed: ReplyFixedFields { seq: 1 },
            option: vec![ReplyOptionEntry { v: 7 }].into_iter(),
            result: &b"ok"[..],
        };
        let mut buf = vec![0u8; CAP];
        let len = holder.len();
        assert_eq!(holder.encode(&mut buf).unwrap(), len);
        "#
        ),
    );
    Ok(())
}

/// `len()` asks the iterator for its length and never advances it.
#[test]
fn holder_len_fixed_stride_does_not_iterate() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "holder_len_lazy",
        &[("book", &book_module()?)],
        &format!(
            "{PRELUDE}{}",
            r#"
        use std::cell::Cell;
        struct Counting<'a> { inner: std::vec::IntoIter<BookLevelsEntry>, nexts: &'a Cell<usize> }
        impl Iterator for Counting<'_> {
            type Item = BookLevelsEntry;
            fn next(&mut self) -> Option<Self::Item> { self.nexts.set(self.nexts.get() + 1); self.inner.next() }
            fn size_hint(&self) -> (usize, Option<usize>) { self.inner.size_hint() }
        }
        impl ExactSizeIterator for Counting<'_> {}
        let nexts = Cell::new(0);
        let holder = BookMessage {
            fixed: BookFixedFields { id: 1 },
            levels: Counting { inner: levels(12).into_iter(), nexts: &nexts },
            note: &b"abc"[..],
        };
        let len = holder.len();
        assert_eq!(nexts.get(), 0, "len() advanced the iterator");
        assert_eq!(len, built_len(12, 3));
        fn built_len(n: u64, note: usize) -> usize { built(n, &vec![0u8; note]).len() }
        "#
        ),
    );
    Ok(())
}

/// A holder inside a var-data field: the outer frame carries the inner one,
/// header included, with no intermediate buffer.
#[test]
fn nested_message_in_payload_round_trips() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "holder_nested",
        &[("book", &book_module()?)],
        &format!(
            "{PRELUDE}{}",
            r#"
        let inner = || BookMessage {
            fixed: BookFixedFields { id: 9 },
            levels: levels(3).into_iter(),
            note: &b"n"[..],
        };
        let outer = AppMessage { fixed: AppFixedFields { seq: 4 }, payload: inner() };
        // header 8 + seq 4 + prefix 1 + the inner frame.
        assert_eq!(outer.len(), 8 + 4 + 1 + inner().len());
        let mut buf = vec![0u8; CAP];
        let n = outer.encode(&mut buf).unwrap();
        assert_eq!(n, 8 + 4 + 1 + inner().len());
        assert_eq!(buf[12] as usize, inner().len(), "the prefix is the inner length");
        assert_eq!(&buf[13..n], &built(3, b"n")[..], "the payload is the builder's inner frame");
        let decoded = BookDecoder::try_from(&buf[13..n]).unwrap();
        assert_eq!(decoded.id(), 9);
        "#
        ),
    );
    Ok(())
}

/// A payload longer than the u8 length prefix can count is an error, not a
/// truncated length.
#[test]
fn nested_payload_over_u8_prefix_is_err() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "holder_nested_big",
        &[("book", &book_module()?)],
        &format!(
            "{PRELUDE}{}",
            r#"
        let big = BookMessage { fixed: BookFixedFields { id: 9 }, levels: levels(30).into_iter(), note: &b""[..] };
        assert!(big.len() > 300);
        let mut buf = vec![0u8; BIG_CAP];
        let r = AppMessage { fixed: AppFixedFields { seq: 4 }, payload: big }.encode(&mut buf);
        assert!(
            matches!(r, Err(sbe_rt::EncodeError::VarDataTooLong { field: "payload", .. })),
            "{r:?}"
        );
        "#
        ),
    );
    Ok(())
}

/// `len()` and `encode` allocate nothing (a counting global allocator).
#[test]
fn holder_no_alloc() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "holder_alloc",
        &[("book", &book_module()?)],
        &format!(
            "{PRELUDE}{}",
            r#"
        use std::alloc::{GlobalAlloc, Layout, System};
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Counting;
        static ALLOCS: AtomicUsize = AtomicUsize::new(0);
        unsafe impl GlobalAlloc for Counting {
            unsafe fn alloc(&self, l: Layout) -> *mut u8 { ALLOCS.fetch_add(1, Ordering::SeqCst); unsafe { System.alloc(l) } }
            unsafe fn dealloc(&self, p: *mut u8, l: Layout) { unsafe { System.dealloc(p, l) } }
        }
        #[global_allocator]
        static A: Counting = Counting;

        let entries = levels(20);
        let mut buf = vec![0u8; CAP];
        let before = ALLOCS.load(Ordering::SeqCst);
        let holder = BookMessage {
            fixed: BookFixedFields { id: 1 },
            levels: entries.iter().cloned(),
            note: &b"abc"[..],
        };
        let len = holder.len();
        let n = holder.encode(&mut buf).unwrap();
        let after = ALLOCS.load(Ordering::SeqCst);
        assert_eq!(len, n);
        assert_eq!(after - before, 0, "len and encode allocated");
        "#
        ),
    );
    Ok(())
}

/// Schema types named `BookMessage` and `BookMessageMessage` keep their names;
/// the holder steps aside until its name is free, and still writes the frame.
#[test]
fn holder_steps_aside_from_schema_types() -> Result<(), Box<dyn Error>> {
    let xml = BOOK_XML.replace(
        "</types>",
        r#"<composite name="BookMessage"><type name="x" primitiveType="uint8"/></composite>
    <composite name="BookMessageMessage"><type name="y" primitiveType="uint8"/></composite></types>"#,
    );
    compile_and_run_modules(
        "holder_steps_aside",
        &[("book", &generate(&xml)?)],
        &format!(
            "{PRELUDE}{}",
            r#"
        let _types = (BookMessage::new(1), BookMessageMessage::new(2));
        let holder = BookMessageMessageMessage {
            fixed: BookFixedFields { id: 9 },
            levels: levels(3).into_iter(),
            note: &b"hi"[..],
        };
        let want = built(3, b"hi");
        let mut buf = vec![0u8; CAP];
        let n = holder.encode(&mut buf).unwrap();
        assert_eq!(&buf[..n], &want[..]);
        "#
        ),
    );
    Ok(())
}

/// One message's holder never takes another's: `Book` steps past the name a
/// `BookMessage` message's holder owns, which keeps its own.
#[test]
fn holders_of_two_messages_stay_apart() -> Result<(), Box<dyn Error>> {
    let xml = BOOK_XML
        .replace(
            "</types>",
            r#"<enum name="BookMessage" encodingType="uint8"><validValue name="A">0</validValue></enum></types>"#,
        )
        .replace(
            "</messageSchema>",
            r#"<message name="BookMessage" id="5"><field name="seq" id="1" type="uint32"/></message>
</messageSchema>"#,
        );
    compile_and_run_modules(
        "holder_two_messages",
        &[("book", &generate(&xml)?)],
        &format!(
            "{PRELUDE}{}",
            r#"
        let _enum = BookMessage::A;
        let book = BookMessageMessageMessage {
            fixed: BookFixedFields { id: 9 },
            levels: levels(2).into_iter(),
            note: &b"x"[..],
        };
        let mut buf = vec![0u8; CAP];
        let n = book.encode(&mut buf).unwrap();
        assert_eq!(&buf[..n], &built(2, b"x")[..]);
        let other = BookMessageMessage { fixed: BookMessageFixedFields { seq: 4 } };
        let len = other.len();
        assert_eq!(other.encode(&mut buf).unwrap(), len);
        "#
        ),
    );
    Ok(())
}

/// A group whose entries carry var-data has no length without walking its
/// entries, so its message gets no holder.
#[test]
fn dynamic_entry_message_has_no_holder() -> Result<(), Box<dyn Error>> {
    let xml = BOOK_XML.replace(
        r#"<field name="qty" id="4" type="uint32"/>"#,
        r#"<field name="qty" id="4" type="uint32"/><data name="tag" id="9" type="bytesData"/>"#,
    );
    compile_fails_with_diagnostics(
        "holder_dynamic",
        &generate(&xml)?,
        r#"let _ = BookMessage::<std::vec::IntoIter<BookLevelsEntry>, &[u8]>::len;"#,
        &["BookMessage"],
    );
    Ok(())
}
