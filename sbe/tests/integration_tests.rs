//! Integration tests for `ergon` code generation.

#![allow(missing_docs)]
#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::{Paths, compile_and_run, generate};
use ergo_sbe::{GenerationConfig, Generator, Schema, SchemaSource, parse};

#[test]
fn test_generate_car_example() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(SchemaSource::file(Paths::example_schema()))?;
    let schema = Schema::from_ir(ir);

    let mut generator = Generator::new(GenerationConfig::new("car_example"));
    let module_set = generator.generate(&schema).unwrap();

    let module = module_set.modules().next().unwrap();
    assert_eq!(module.path, "car_example.rs");

    assert!(module.source.contains("pub struct CarDecoder"));
    assert!(module.source.contains("pub struct CarEncoder"));
    assert!(module.source.contains("pub struct MessageHeader"));
    assert!(module.source.contains("pub struct Booster"));
    assert!(module.source.contains("pub struct Engine"));
    assert!(module.source.contains("pub struct OptionalExtras"));
    assert!(module.source.contains("pub enum Model"));
    assert!(module.source.contains("pub enum BooleanType"));

    Ok(())
}
