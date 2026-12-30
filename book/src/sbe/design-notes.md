# Design notes

- [Compare generated and hand-written code](design-notes/generated-speed.md) by instruction count or elapsed time. The two tests use different builds.
- [Type-state and runtime cost](design-notes/type-state.md) explains how Rust enforces field order without storing a stage number.
- [API freeze decisions](design-notes/api-freeze.md) lists the choices behind the public interface.
- [Why NullVal instead of Option](design-notes/nullval.md) explains how decoders represent missing and unknown enum values.
- Use the [feature matrix](design-notes/feature-matrix.md) to find a setting, example or test.
