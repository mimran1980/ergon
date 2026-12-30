# Code-generation hooks

A hook adds your own `impl` blocks to generated types: serde, validation, an
in-house trait. Most schemas need none.

It is a closure in `build.rs`, called after each generated item (enum, set,
composite, message decoder and encoder, group entry decoder, domain struct). It
returns Rust to put after that item, so it can add an `impl` but not a
`#[derive(..)]`: write out the `impl` a derive would make. The closure receives an
[`ItemContext`](https://docs.rs/ergo-sbe/latest/ergo_sbe/enum.ItemContext.html)
with structured field/variant/choice metadata, plus a `schema` reference for
full IR access.

The example adds serde to every enum and set. `build.rs` needs `quote` and
`proc-macro2` in `[build-dependencies]`, and the crate needs `serde`:

```rust,ignore
// build.rs
use ergo_sbe::{GenerationConfig, ItemContext};

fn serde_hook(ctx: &ItemContext) -> Vec<proc_macro2::TokenStream> {
    match ctx {
        ItemContext::Enum { name, variants, .. } => {
            let ident = quote::format_ident!("{name}");
            let labels: Vec<_> = variants.iter().map(|v| v.label.clone()).collect();
            let names: Vec<_> = variants.iter().map(|v| quote::format_ident!("{}", v.name)).collect();
            let from_labels: Vec<_> = variants.iter().map(|v| quote::format_ident!("{}", v.name)).collect();
            vec![quote::quote! {
                impl serde::Serialize for #ident {
                    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                        s.serialize_str(match self {
                            #(Self::#names => #labels,)*
                            _ => "NullVal",
                        })
                    }
                }
                impl<'de> serde::Deserialize<'de> for #ident {
                    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                        let s = <&str>::deserialize(d)?;
                        match s {
                            #(#labels => Ok(Self::#from_labels),)*
                            "NullVal" => Ok(Self::NullVal),
                            // Reject unknown values; fallback is app policy,
                            // not codec behaviour.
                            other => Err(serde::de::Error::unknown_variant(
                                other, &[#(#labels,)* "NullVal"])),
                        }
                    }
                }
            }]
        }
        ItemContext::Set { name, choices, .. } => {
            let ident = quote::format_ident!("{name}");
            let is: Vec<_> = choices.iter().map(|c| quote::format_ident!("is_{}", c.snake_name)).collect();
            let labels: Vec<_> = choices.iter().map(|c| c.label.clone()).collect();
            let froms: Vec<_> = choices.iter().map(|c| quote::format_ident!("{}", c.snake_name)).collect();
            vec![quote::quote! {
                impl serde::Serialize for #ident {
                    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                        let mut names = Vec::new();
                        #(if self.#is() { names.push(#labels); })*
                        names.serialize(s)
                    }
                }
                impl<'de> serde::Deserialize<'de> for #ident {
                    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                        let names: Vec<&str> = <Vec<&str>>::deserialize(d)?;
                        let mut val = Self::default();
                        for n in &names {
                            match *n {
                                #(#labels => { val.#froms(true); })*
                                // Reject unknown labels; don't silently drop.
                                other => return Err(serde::de::Error::unknown_variant(
                                    other, &[#(#labels),*])),
                            }
                        }
                        Ok(val)
                    }
                }
            }]
        }
        _ => vec![],
    }
}

let config = GenerationConfig::new("msgs").with_hook(serde_hook);
```

Hooks run in registration order. Each hook adds code after the generated item.
Match the `ItemContext` variant for the type you want to extend. The table gives
when the hook runs and which names and lists it receives. A DTO is an owned
data transfer object for a message or group entry.

## Contexts

| `ItemContext` variant | When the hook runs | Data available to the hook |
|---|---|---|
| `Enum` / `Set` / `Composite` | after the type | `name`, `variants` / `choices` / `fields` |
| `MessageDecoder` | after the message decoder | `name` (`QuoteDecoder`), `fields`, `schema_marker` (the `{Name}Schema` type, renamed when a schema type takes the plain name) |
| `GroupEntryDecoder` | once per group entry type, nested groups included, depth-first straight after its message decoder | `name` (`QuoteLegsEntryDecoder`), `group_decoder` (`QuoteLegsDecoder`), `fields`, `enclosing` (the message, then each parent entry, as `BlockInfo { decoder, fields }`) |
| `MessageEncoder` | after the encoder | `name`, `fields` |
| `DomainStruct` | after each DTO, message and entry | `name`, `fields` |

Type names are the generated ones: a group's message prefix (with several messages,
or to avoid the message's own names) and parent-group prefix are already applied.
Decoder contexts list fixed fields (constants included, `presence ==
"constant"`), then groups, then var-data. Each [`FieldInfo`](https://docs.rs/ergo-sbe/latest/ergo_sbe/struct.FieldInfo.html)
carries:

| Field | Value |
|---|---|
| `name` / `schema_name` | snake_case Rust name / the name as the schema spells it (`qtyExponent`) |
| `kind`, `rust_type`, `offset`, `presence`, `since_version` | Fixed field, group or variable data, Rust type, byte offset (`None` for dynamic fields), required/optional/constant status and first schema version (`0` means always present) |
| `accessor` | decoder contexts only: the decoder method returning the field (`price`, `price_wire` under a conversion, `type_` for a keyword, `wrap_field` for a reserved name, the domain getter under a domain type) |
| `accessor_type` | its exact return type as Rust source (`i64`, `Option<u32>`, `[u8; 16]`, `Result<QuoteLegsDecoder<'a>, sbe_rt::DecodeError>`), read from the generated decoder; may name the decoder's lifetime `'a`, so emit into `impl<'a> Decoder<'a>` |
| `extensions` | the element's [extension marks](extension-xml.md) |

## Hooks that can fail

`with_try_hook` registers a hook returning `Result<Vec<TokenStream>, String>`.
An `Err(reason)` stops generation with `GenerateError::Hook { item, reason }`,
where `item` is the context's kind and generated type name
(`"GroupEntryDecoder QuoteLegsEntryDecoder"`). Plain and try hooks run
together in registration order.

```rust
use ergo_sbe::{FieldKind, GenerationConfig, ItemContext};

let config = GenerationConfig::new("msgs").with_try_hook(|ctx: &ItemContext| {
    let ItemContext::GroupEntryDecoder { name, fields, .. } = ctx else {
        return Ok(vec![]);
    };
    if fields.iter().any(|f| f.kind() == FieldKind::Data) {
        return Err(format!("{name}: var-data in a group is not supported here"));
    }
    Ok(vec![])
});
```

Full runnable example with serde + serde_json round-trip:
[`hook_serde_test`](https://github.com/mimran1980/ergon/blob/main/sbe/tests/hook_serde_test.rs).

## Extension XML on hook contexts

Use `extensions` on the context for marks on the enclosing type. Use the
variant, choice or field records for marks on individual members. Marks include
extra attributes and child elements from another XML namespace.

| Context | Carries |
|---|---|
| `Enum` / `Set` / `Composite` | that `<enum>` / `<set>` / `<composite>` element's own marks |
| `MessageDecoder` / `MessageEncoder` | the `<message>` element's marks, foreign children included |
| `GroupEntryDecoder` | the `<group>` element's marks |
| `DomainStruct` | the `<message>` (message DTO) or `<group>` (entry DTO) element's marks |
| `EnumVariantInfo` / `SetChoiceInfo` | that `<validValue>` / `<choice>` element's marks |
| `FieldInfo` | that `<field>` / `<group>` / `<data>` element's marks |

Look marks up by local name, with any prefix: `extensions.attr("jsonValue")`,
`extensions.child("meta")`, `extensions.is_empty()`. Marks on `<data>`,
`<group>` elements and type-level declarations reach hooks but are invisible
to [`ConversionSelector::ExtensionAttr`](https://docs.rs/ergo-sbe/latest/ergo_sbe/enum.ConversionSelector.html),
which selects message and group fields only.

**Example**: emit a JSON label from a `jsonValue` mark on each variant:

```rust,ignore
{{#include ../../../../samples/exchange-example/build.rs:json_label_hook}}
```

The exchange sample applies exactly this hook to its venue schema
([exchange example](../../samples/exchange-example.md)).

Capture rules, the consts switch, the example label and field-pair hooks
and `ExtensionAttr` selectors: [Extension XML](extension-xml.md).
