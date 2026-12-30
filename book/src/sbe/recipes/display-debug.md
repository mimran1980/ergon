# Display / Debug

With default settings, decoders print themselves for logs and debugging. `{car}` and `{car:?}`
give the same text. The format may change in any release, so do not parse it.

```rust,no_run
{{#include ../../../../samples/sbe-feature-tour/src/lib.rs:demo_display_debug}}
```

Use `{car}` for a single line and `{car:#?}` to indent nested entries.
If you use the lean profile, turn formatting back on with
[`with_display_debug(true)`](../configuration/generation-config.md).
The example prints the following text.

```text
CarDecoder { serialNumber: 1234, modelYear: 2013, available: true, code: A, extras: sportsPack|cruiseControl, engine: Engine { capacity: 2000, numCylinders: 4, maxRpm: 9000, manufacturerCode: [49, 50, 51], fuel: "Petrol", efficiency: 0, boosterEnabled: F, booster: Booster { BoostType: TURBO, horsePower: 210 } }, fuelFigures: [CarFuelFiguresEntryDecoder { speed: 30, mpg: 35.9, usageDescription: "Urban" }, CarFuelFiguresEntryDecoder { speed: 60, mpg: 25.0, usageDescription: "Highway" }], performanceFigures: [CarPerformanceFiguresEntryDecoder { octaneRating: 95, acceleration: [CarPerformanceFiguresAccelerationEntryDecoder { mph: 30, seconds: 4.0 }, CarPerformanceFiguresAccelerationEntryDecoder { mph: 60, seconds: 7.5 }] }], manufacturer: "Honda", model: "Civic VTi", activationCode: "abcdef" }
```

Group entries print as nested structures, in wire order (fields, nested groups,
var data), and `{:#?}` indents them. An entry that fails to decode shows as its
`DecodeError`.

A buffer cut short prints without the missing tails. It does not panic.

No compiled codec for the bytes? `ergo-sbe-inspect` reads them at run time
from the schema file and prints the same field names and leaf values, plus the
fields `Display` skips; containers differ on purpose
([Inspect bytes with no codec](../../inspect/overview.md#the-three-outputs)).
