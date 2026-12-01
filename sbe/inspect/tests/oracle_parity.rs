//! T1, oracle parity: for each fixture message, every field the generated
//! decoder's `Display` prints appears in the inspector's `compact` output with
//! the same name, the same value and in the same order. Fields `Display`
//! skips (fixed arrays) are checked against the values the encoder was given.

mod common;

use common::{Node, TestResult, catalogue, contains_in_order, parse_message, samples};
use ergo_sbe_inspect::{Inspector, MatchClass, Reading};

#[test]
fn compact_is_a_superset_of_generated_display() -> TestResult {
    let catalogue = catalogue()?;
    let mut failures = Vec::new();
    for sample in samples()? {
        let mut inspector = Inspector::new(&catalogue);
        let reading = inspector.inspect(&sample.bytes);
        let compact = reading.compact().to_string();
        let verdict = match &reading {
            Reading::Message(m) if m.class == MatchClass::Exact && m.is_complete() => {
                let display = parse_message(&sample.display)?;
                parse_message(&compact).and_then(|got| contains_in_order(&display, &got))
            }
            other => Err(format!("not an Exact complete message: {other:?}")),
        };
        if let Err(why) = verdict {
            failures.push(format!(
                "{}: {why}\n  display: {}\n  compact: {compact}",
                sample.name, sample.display
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Look up `key` in a parsed compact line.
fn field<'p>(pairs: &'p [(String, Node)], key: &str) -> Option<&'p Node> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn atoms(items: &[&str]) -> Node {
    Node::List(items.iter().map(|s| Node::Atom((*s).to_string())).collect())
}

#[test]
fn fields_display_skips_hold_the_encoded_values() -> TestResult {
    let catalogue = catalogue()?;
    let mut inspector = Inspector::new(&catalogue);

    let car = common::car_sample()?;
    let got = parse_message(&inspector.inspect(&car.bytes).compact().to_string())?;
    assert_eq!(
        field(&got, "someNumbers"),
        Some(&atoms(&["10", "20", "30", "40", "50"]))
    );
    assert_eq!(
        field(&got, "vehicleCode"),
        Some(&Node::Str("ABCDEF".into()))
    );
    let Some(Node::Struct(engine)) = field(&got, "engine") else {
        return Err("engine is not a struct".into());
    };
    assert_eq!(field(engine, "maxRpm"), Some(&Node::Atom("9000".into())));
    assert_eq!(field(engine, "fuel"), Some(&Node::Str("Petrol".into())));

    let order = common::order_sample(Some(5))?;
    let got = parse_message(&inspector.inspect(&order.bytes).compact().to_string())?;
    assert_eq!(field(&got, "tag"), Some(&Node::Str("AB".into())));
    assert_eq!(field(&got, "levels"), Some(&atoms(&["1", "-2", "3"])));
    Ok(())
}
