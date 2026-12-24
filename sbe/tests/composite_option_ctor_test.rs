//! Composite constructors take `Option<T>` for an optional member.
//!
//! `None` writes the schema's null value, `Some(v)` writes `v`, and the
//! member's accessor reads the same thing back. Required members keep their
//! plain type.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(clippy::nursery)]

mod common;
use common::{Paths, compile_and_run, generate, l2_source};
use std::error::Error;

fn domain_source(module: &str) -> String {
    generate(
        &Paths::sbe_dir().join("tests/fixtures/schemas/domain-mapping-schema.xml"),
        module,
    )
    .1
}

/// `orders: None` is the schema's null (`nullValue="0"`): bytes `0x0000`.
#[test]
fn optional_none_writes_null_value() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "opt_ctor_none",
        &l2_source("opt_ctor_none"),
        r#"
        let level = L2PriceLevel::new(
            Decimal64U::new(100, -2),
            Decimal64U::new(5, -4),
            None,
            Side::Bid,
        );
        // price 0..9, qty 9..18, noOfOrders 18..20, side 20.
        assert_eq!(&level.0[18..20], &[0, 0]);
        assert_eq!(level.no_of_orders(), None);
        "#,
    );
    Ok(())
}

/// `Some(v)` writes `v` and reads back as `Some(v)`.
#[test]
fn optional_some_writes_value() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "opt_ctor_some",
        &l2_source("opt_ctor_some"),
        r#"
        let level = L2PriceLevel::new(
            Decimal64U::new(100, -2),
            Decimal64U::new(5, -4),
            Some(0x0102),
            Side::Ask,
        );
        assert_eq!(&level.0[18..20], &[0x02, 0x01]);
        assert_eq!(level.no_of_orders(), Some(0x0102));
        "#,
    );
    Ok(())
}

/// A double with the default null is the quiet NaN, an integer with its own
/// `nullValue` writes that value, and `Some` round-trips for both.
#[test]
fn float_null_is_nan_bits() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "opt_ctor_float",
        &domain_source("opt_ctor_float"),
        r#"
        // price 0..9, side 9, qty 10..14, minQty 14..18, ratio 18..26.
        let none = Leg::new(Price::new(1, 0), Side::Sell, 3, None, None, Flags(0), *b"XLON");
        assert_eq!(&none.0[14..18], &u32::MAX.to_le_bytes());
        assert_eq!(&none.0[18..26], &f64::NAN.to_bits().to_le_bytes());
        assert_eq!(none.min_qty(), None);
        assert_eq!(none.ratio(), None);

        let some = Leg::new(Price::new(1, 0), Side::Sell, 3, Some(4), Some(0.5), Flags(0), *b"XLON");
        assert_eq!(&some.0[14..18], &4u32.to_le_bytes());
        assert_eq!(&some.0[18..26], &0.5f64.to_le_bytes());
        assert_eq!(some.min_qty(), Some(4));
        assert_eq!(some.ratio(), Some(0.5));
        "#,
    );
    Ok(())
}

/// A required member keeps its plain type: this must not compile with `Some`.
#[test]
fn required_member_stays_plain() -> Result<(), Box<dyn Error>> {
    common::compile_fails_with_diagnostics(
        "opt_ctor_required",
        &l2_source("opt_ctor_required"),
        r#"
        let _ = Decimal64U::new(Some(100), -2);
    "#,
        &["mismatched types"],
    );
    Ok(())
}
