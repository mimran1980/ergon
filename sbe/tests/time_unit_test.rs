//! `timeUnit` is free text in a schema, and the built-in `jiff::Timestamp`
//! conversion counts in it. A spelling it does not know must stop the build: read
//! as nanoseconds, a time in 2024 becomes one in 1970.

use std::error::Error;

use ergo_sbe::{ConversionSelector, GenerationConfig, SchemaSource, generate};

/// A timestamp on a message, and one in a group whose unit is on its type.
fn schema(field_unit: &str, type_unit: &str) -> String {
    format!(
        r#"<messageSchema package="t" id="1" version="0">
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
  <type name="FillTime" primitiveType="uint64"{type_unit}/>
</types>
<message name="Order" id="1">
  <field name="eventTime" id="1" type="uint64" semanticType="UTCTimestamp"{field_unit}/>
  <group name="fills" id="2">
    <field name="at" id="3" type="FillTime" semanticType="UTCTimestamp"/>
  </group>
</message>
</messageSchema>"#
    )
}

fn unit(name: &str) -> String {
    format!(r#" timeUnit="{name}""#)
}

fn timestamps() -> ConversionSelector {
    ConversionSelector::semantic_type("UTCTimestamp")
}

#[test]
fn a_time_unit_nobody_knows_is_refused() -> Result<(), Box<dyn Error>> {
    let build = |xml: &str| {
        let config = GenerationConfig::new("t").with_domain_type(timestamps(), "jiff::Timestamp");
        let built = generate(SchemaSource::xml(xml), config);
        built.map(|_| ()).map_err(|error| error.to_string())
    };
    for spelling in ["microseconds", "us", "TimeUnit.microsecond"] {
        for (xml, field) in [
            (schema(&unit(spelling), ""), "`Order.eventTime`"),
            (schema("", &unit(spelling)), "`Order.fills.at`"),
        ] {
            let Err(error) = build(&xml) else {
                return Err(format!("{field} counts in `{spelling}`, read as nanoseconds").into());
            };
            let known = "`second`, `millisecond`, `microsecond` or `nanosecond`";
            for says in [field, &format!("`{spelling}`"), known] {
                assert!(error.contains(says), "{says} missing in: {error}");
            }
        }
    }
    for known in ["second", "millisecond", "microsecond", "nanosecond"] {
        build(&schema(&unit(known), &unit(known)))?;
    }
    // Without one the field counts nanoseconds.
    build(&schema("", ""))?;
    Ok(())
}

/// Your own impl gets the raw value, whatever the unit. The one to paste would
/// count in nanoseconds, so there is none.
#[test]
fn an_unknown_unit_has_no_impl_to_paste() -> Result<(), Box<dyn Error>> {
    let source = |xml: &str| -> Result<String, Box<dyn Error>> {
        let config =
            GenerationConfig::new("t").with_manual_domain_type(timestamps(), "jiff::Timestamp");
        let set = generate(SchemaSource::xml(xml), config)?;
        Ok(set.modules().next().ok_or("no module")?.source.clone())
    };
    let to_paste = "impl TryFromSbe<u64> for jiff::Timestamp";
    let known = source(&schema(&unit("microsecond"), &unit("microsecond")))?;
    assert!(known.contains(to_paste));
    let unknown = source(&schema(&unit("microseconds"), &unit("microsecond")))?;
    assert!(!unknown.contains(to_paste));
    Ok(())
}
