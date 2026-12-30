# Schema descriptions as rustdoc

A `description` in the schema becomes the doc comment of the generated item, so your
editor shows it:

```xml
<field name="serialNumber" id="1" type="uint64" description="VIN-style serial"/>
```

```rust,ignore
// Generated (approx):
/// VIN-style serial
pub fn serial_number(&self) -> u64 { … }
```

Use a `description` attribute for a short label. When several sources are
present, the message header test checks their order in the generated docs.
The attribute comes first, then the `<description>` and `<comment>` children,
then the XML comment just before the element. See
[schema_docs_provenance_test](https://github.com/mimran1980/ergon/blob/main/sbe/tests/schema_docs_provenance_test.rs).
