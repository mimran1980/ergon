//! `Enum::try_from_raw` tells the schema's null value from an undeclared one.
//!
//! `from_raw` folds both into `NullVal`; `try_from_raw` keeps the second as
//! an error that carries the raw discriminant.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(clippy::nursery)]

mod common;
use common::{compile_and_run, l2_source};
use std::error::Error;

#[test]
fn declared_value_ok() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "try_raw_declared",
        &l2_source("try_raw_declared"),
        r#"
        assert_eq!(Side::try_from_raw(0), Ok(Side::Bid));
        assert_eq!(Side::try_from_raw(Side::Ask.raw()), Ok(Side::Ask));
        // A const fn: usable in a const.
        const ASK: Result<Side, sbe_rt::UnknownEnum> = Side::try_from_raw(1);
        assert_eq!(ASK, Ok(Side::Ask));
        "#,
    );
    Ok(())
}

#[test]
fn null_discriminant_is_ok_nullval() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "try_raw_null",
        &l2_source("try_raw_null"),
        r#"
        // uint8 enum without a schema nullValue: the default null is 255.
        assert_eq!(Side::try_from_raw(255), Ok(Side::NullVal));
        assert_eq!(Side::try_from_raw(Side::NullVal.raw()), Ok(Side::NullVal));
        "#,
    );
    Ok(())
}

#[test]
fn undeclared_is_err_with_raw_value() -> Result<(), Box<dyn Error>> {
    compile_and_run(
        "try_raw_undeclared",
        &l2_source("try_raw_undeclared"),
        r#"
        let err = Side::try_from_raw(77).unwrap_err();
        assert_eq!(err, sbe_rt::UnknownEnum { discriminant: 77 });
        assert_eq!(err.to_string(), "undeclared enum discriminant 77");
        // `from_raw` keeps its documented fold.
        assert_eq!(Side::from_raw(77), Side::NullVal);
        "#,
    );
    Ok(())
}
