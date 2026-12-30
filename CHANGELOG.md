# Changelog

## [0.1.49] — 2026-12-30

0.x promises no compatibility: an entry under Changed can need a change in your code.

### Added

- `sbe-inspect compat OLD NEW`: lists the schema changes that break the wire
  - Exit 0 compatible, 1 break, 2 unknown or error
- `ergo-sbe`: `AnyMessage::try_from(&[u8])`
- `ergon-tune`: new checks
  - T38: hypervisor steal (`--steal-probe SECONDS`)
  - T39: socket busy polling is off; do not turn it on where many sleeping threads share a CPU
  - T40: swap on with `vm.swappiness` above 0
  - T41: x86 machine-check timer
  - N6: fixed RX delay on ENA (add `rx-usecs 0` from Linux 6.12)
- `ergon-tune --nic` checks an interface; `--sockets CPUS` names loops that make system calls

### Changed

- `ergo-sbe`: `with_encode_version` generates different code
  - No encoder for a message newer than that version
  - Blocks keep your schema's `blockLength`, so frames can be longer
- `ergo-sbe`: `Encoding::offset_computed` is also set where there is no `blockLength`
- `ergo-sbe`: fewer instructions to write and read groups, same bytes and errors
  - 3 to 9% faster `try_decode` reads that reach a string or group (Graviton3)
  - Some reads got slower:
    [measurements](book/src/sbe/design-notes/generated-speed.md#the-last-round)
- `ergo-aeron-cluster`: fewer instructions for each send and poll
- `ergo-aeron-cluster` and `ergo-aeron-tools` need `ergo-aeron` 0.1.2
- `sbe-inspect`: new field `filter::Outcome::hex_dump`
- `ergon-tune`: the `nic` feature is on by default
- `ergon-shared-cpus` chart and image 0.1.9
  - Hot pods check only containers with a whole-CPU request
  - `cpu-partition` needs `ergon.io/shared-millicpus`
  - A busy shared CPU can delay a thread by tens of milliseconds

### Fixed

- `ergo-sbe`
  - `with_encode_version` with `with_bool_domain_type` now compiles
  - `copy_<field>` reads only what fits your buffer
- `ergo-aeron-cluster`
  - `connect` no longer times out on a busy egress stream
  - `connect` follows a leader elected while it waits
  - A `NewLeaderEvent` in the term of the OK is no longer dropped
- `sbe-inspect`: decodes one line of hex or base64 with no newline; warns on a pasted hex dump
- `ergon-tune`: no false warnings from T15 or T20; T11's AWS fix names `precision-time`
- `ergon-shared-cpus`
  - A NIC never brought up no longer refuses hot pods
  - ENA interrupt rebuilds are checked correctly
- `irq-affinity.service` re-pins NIC interrupts after a reset

## [0.1.48] — 2026-12-26

An entry under Changed can need a change in your code: 0.x promises no compatibility.

### Added

- `ergo-sbe`
  - Build warnings for a schema that is valid but gives wrong values
  - `Option<rust_decimal::Decimal>` as a built-in domain type, for an optional price
    - The composite's mantissa must be `presence="optional"`
  - `<field>_bool` getters in groups, and setters everywhere, for yes/no enums
  - `add_struct` for group entries that end in strings
  - `peek_header` and its siblings on the header your schema selects, whatever its name
    - `LongHeader::peek_header` if the schema also has a `MessageHeader` type of its own
  - `?` on a built-in setter works in a function that returns `EncodeError`
- `ergo-aeron-cluster`: `AeronCluster::keep_alive_if_due_at(now)` takes your loop's time
- `ergo-aeron-tools health`: a warning when a recording stands still behind its stream
- `ergo-aeron-tools health --format json`: the driver's `dir`, `pid` and `heartbeat_age_ms`
- `sbe-inspect`: `--version`, and the Aeron session, stream and term in `--format json`

### Changed

- `ergo-sbe`: what a field reads as
  - A number array that an older message lacks reads as nulls, not zeros
  - A field is an `Option` when its type is newer than the message or group that holds it
    - Not for a type shared from another schema, which counts its own versions
  - A type with `length="1"` is one value: `i16`, not `[i16; 1]`; a required `char` stays `[u8; 1]`
  - `SCHEMA_SHA256` can change for an unchanged schema, from these two rules
  - A yes/no enum is a `bool` only with no = 0 and yes = 1; `Off` and `On` now count
    - With `Yes` = 0, match the variants: `as_bool` and `<field>_bool` are gone
    - `with_bool_domain_type` turns `Off` and `On` fields into `bool` in getters, setters and DTOs
    - An enum with a third value stays an enum there, `BooleanType` included
  - `<field>_bool()` of a later version is an error for an undeclared value
    - With `with_null_as_option` it was `Ok(None)`
- `ergo-sbe`: what it now refuses
  - `with_domain_type` on a field that the built-in type cannot convert
    - Use `with_manual_domain_type` and your own impls
  - `jiff::Timestamp` on an unknown `timeUnit`, such as `microseconds` for `microsecond`
  - An `<include>` that is not found from the folder of the file that names it
  - A relative `<include>` in inline XML
    - Use `SchemaSource::file`, `SchemaSource::local_xml` or an absolute path
  - A wrong `valueRef` on a constant number type
- `ergo-sbe`: API
  - Your own impls for `Option<Decimal>` now clash: map it with `with_manual_domain_type`
  - Cargo watches the absolute includes of `SchemaSource::xml`, and then not your root XML
    - If `build.rs` reads that file, print `cargo::rerun-if-changed` for it
  - Regenerate all modules that share one `with_external_sbe_rt` together
  - `with_deprecated_attrs` marks more getters, so `deny(warnings)` can fail
    - A plain `include!` needs `#[allow(deprecated)]` on its module; `sbe_mod!` has it
  - `EncodeError::GroupCountOverflow` has a `group` field; DTOs return it for a list too long
  - Remove your own `From<&'static str> for EncodeError`: it is built in
  - `Encoding` has `offset_computed`, and `Token::span` is a `TokenSpan`
  - `resolve_schema` takes only the `Ir`; `DomainImpl` and `ItemKind` are gone
- `ergo-sbe`: fewer instructions for optional fields, number groups and most `add` calls
  - On Graviton `add` takes more from 20 entries a group: 228, not 214, at 20 a side
  - [Measurements, with what got slower](book/src/sbe/design-notes/generated-speed.md)
- `ergo-aeron-cluster`
  - A connect with no answer in time is always `Timeout`, with the new `skipped_members`
    - To connect again, match `Timeout { .. }`, not `ConnectFailed`
    - `connect_async` too: phase `"connect"`, and `after_ms` is the timeout you set
  - A failed add is `Aeron` with context `"sub"` or `"pub"`, not `ReconnectFailed`
    - A member that cannot be added is skipped while another is left
  - `connect` waits with `default_idle()` unless you set `idle_strategy`
  - The timeout of `connect_async` starts once the media driver is up
- `ergo-aeron-tools`
  - `messages`, `log --stream` and `recording-lag` exit 1 when the driver is gone
  - `messages --counts --format json` writes numbers, and `per s` is `null`
  - `--stream N` goes after the command; before it, it is refused
- `ergo_aeron_tools` library
  - `health::watch` replaces `WATCHED_SYSTEM` and `WATCHED_ARCHIVE_TYPES`
  - `messages::Class` and `archive::Status` replace strings; `status_archive_id` is gone
  - `embedded::retry_later` and `Viewer::rejoin_failing` take `AeronCError`, not text
  - New fields `Snapshot::counters_cut` and `counter_docs::Doc::watch`
- `sbe-inspect` warns on stderr when a message holds bytes its schema does not describe
  - `filter::Outcome` has a new field `undescribed`
- The DPDK NIC pair uses ergon names in `ergon-tune` T24 and `ergon-shared-cpus` 0.1.8
  - `RUSTERON_DPDK_SENDER_*` is now `ERGON_DPDK_SENDER_*`, with no alias
  - `rusteron.io/dpdk-ena-pair` is now `ergon.io/dpdk-ena-pair`
  - Your DPDK device plugin must advertise that resource and set `ERGON_DPDK_SENDER_*`
  - Upgrade the chart, the image and that plugin together
- `ergon-tune --shared-stops` says how many stops are not the kernel's own work

### Fixed

- `ergo-sbe`: wrong values
  - `<field>_slice()` is empty, not the next bytes, when the frame is older than the field
  - `Decimal` returns an error for a price it cannot hold (it panicked) or that is the null
  - A DTO refuses non-ASCII text in a US-ASCII field
  - The example impl for a manual `jiff::Timestamp` counts in the field's `timeUnit`
    - Check an impl you pasted for a field that is not in nanoseconds
- `ergo-sbe`: valid schemas that were refused or did not compile
  - An enum or set above its `<type>`; a `BooleanType` such as `Y` and `N`
  - A group with the name of the only message; a message or group name that ends in `Entry`
  - A constant whose type declares a `length`; one type name in two schemas
- `ergo-sbe`: errors name the file, line and column, and give the conversion's own reason
- `ergo-aeron-cluster`: connecting again right after a lost session could fail for good
- `ergo-aeron-cluster`: credentials are asked for once the ingress is connected, not before
- `ergo-aeron-tools`
  - Safe mode reads a production list split by lines; `kubectl aeron` obeys `ERGO_AERON_PROD`
  - `health` reports the native resource agent's proxy failures
  - `recordings --count N` and `k8s` say when there is more than they show
  - `--session -5` works, and a shortened text is no longer called partial data
  - A wrong `--aeron-dir` says that no driver has run there
- `sbe-inspect` and `ergo-aeron-tools`: schema folders work in Kubernetes ConfigMap mounts
- `ergon-tune --family` checks the EC2 instance type: `c8g` on a `c9g` or `c8gn` host warns
  - With `--require` it exits 1

## [0.1.47] — 2026-12-24

### Added

- `ergo-sbe`
  - `<group>_from(iter)` writes a group; `<var_data>_from(source)` writes var-data
  - `<Message>Message` encodes a whole message held as one value
  - `Enum::try_from_raw`, `<Composite>Decoder::try_wrap` and `DecodedFrame::as_bytes`
  - `SchemaSource::local_xml` and `CatalogueBuilder::local_sources` read preloaded schemas
- `ergo-aeron-tools` and `sbe-inspect`: `--schema-dir` and `--lenient` load schema folders
- `ergo-aeron-tools`
  - Pretty-prints JSON payloads; `--archive-streams` shows or hides Archive traffic
  - `k8s [POD]` takes a read-only snapshot of a pod's driver
- `ergon-tune`: new checks T33 to T37, including `--shared-stops`

### Changed

- **Breaking:** `ergo-sbe` uses [jiff](https://docs.rs/jiff) in place of chrono; add `jiff = "1"`
  - Feature `chrono` is now `jiff`; `chrono_converters` is now `jiff_converters`
  - `i64_nanos_to_datetime` is now `i64_nanos_to_timestamp`
  - `i64_micros_to_naive` is now `i64_micros_to_timestamp`
  - `datetime_to_i64_nanos` is now `timestamp_to_i64_nanos`
  - `naive_to_i64_micros` is now `timestamp_to_i64_micros`, no longer `const`
  - `timestamp_to_i64_nanos` gives `i64::MIN` before 1677, where it gave `i64::MAX`
  - Map to `"jiff::Timestamp"`, or keep chrono with `with_manual_domain_type`
  - Check manual conversions on `timeUnit` fields: they now get the raw value, not nanoseconds
  - A 64-bit field mapped to `jiff::Timestamp` needs `semanticType="UTCTimestamp"`
  - `jiff::Timestamp`, `bool` and `Decimal` conversions are built in or yours, never both
- **Breaking:** unchecked calls (`unsafe`) trust you more
  - `decode_unchecked` returns the decoder, not a `Result`: drop the `?`
  - It checks no header field: prove the frame with `try_decode` and `verify` first
  - `wrap_unchecked` and `wrap_and_apply_header_unchecked` need room for fixed-size groups
  - Their encoder is a separate type, so a `CarEncoder<'_>` helper no longer takes it
  - Make the helper generic over `const CHECKED: bool`, or use a checked constructor
  - Its fixed-size groups need exactly their count: fewer writes a malformed frame
- **Breaking:** encoding is stricter
  - Inline enums and sets honour `offset` in composites: wire bytes move, upgrade both ends
  - `presence="optional"` on an `<enum>` makes its fields `Option`; `"required"` keeps them
  - Such groups lose `bulk_decode`; enum mappings need `with_null_as_option`
  - `Encoding` gains `own_presence`; an unknown `presence` on `<enum>` is a parse error
  - DTOs return `EncodeError::MissingRequiredField`; composite `new` takes `Option`
  - A DTO writes any other missing required enum as `NullVal`: check after an old-version read
  - A `None` set was all flags on, and a field made optional was left unwritten when unset
  - A peer still on 0.1.46 keeps the old bytes
  - `bulk_decode` turns off a set choice newer than the frame's version
  - `UTCTimestamp` setters accept times up to 2554; they refused them after 2262
  - Fixed-size groups check room up front; a failed `add` or `add_checked` ends the group
  - `maxValue` on `numInGroup` is enforced (`GroupCountOverflow`, `GroupFull`)
  - `*_bool` setters write the full width; they and group `wrap` are no longer `const`
  - A uniform `<Message>EncodedLength` chain must size every nested group and var-data
  - `GenerateError::NameClash` covers all generated names
- **Breaking:** decoder fields are private: use `<Composite>Decoder::try_wrap` or a getter
- **Breaking:** `include_sbe!` is removed: use `sbe_mod!`
- **Breaking:** `ergo-aeron-cluster` and `ergo-aeron-tools` use `ergo-aeron`, not rusteron
  - Public Aeron types are `ergo_aeron` types; the `static` feature is gone
  - They need `ergo-aeron` 0.1.1. If you used 0.1.0, its changelog lists the calls to adapt
  - Tested on Apple silicon macOS and Linux x86_64 and ARM64 (gnu); musl and Windows are untested
  - `AeronCError` kinds and messages name the real cause; `GenericError` matches stop firing
  - An over-long channel URI is `Validation`
  - A lost driver no longer exits an injected client: call `check_open` or `exit_on_error`
  - Aeron's C is built for a portable CPU (`ERGO_AERON_SYS_C_MARCH` changes it)
- **Breaking:** command `ergo-aeron` is now `ergo-aeron-tools`
  - Reinstall on Kubernetes; recreate `ergo-aeron-schemas` as `ergo-aeron-tools-schemas`
- **Breaking:** library changes in `ergo_aeron_tools` and `ergo_sbe_inspect`
  - `IDLE_STRATEGY` and `Settings::idle_strategy` use `NativeIdleStrategy`
  - `embedded::IDLE_SLEEP` and `Settings::idle_sleep` are gone
  - New variants: `tap::Start::Snapshot`, `TapError::PartialIpcScan`, `DirError::ScanLimit`
  - Also `Action::{RawPayload, ArchiveStreams}`, `cli::Command::K8s`, `tui::Open::Selected`
  - New fields `Screen::{partial, snapshot_age}` and `Picker::hidden_archive`
  - New `Args::{schema_dir, recursive, glob, lenient, archive_streams, archive_control}`
  - New field `raw` on `cli::Command::{Log, Messages}`; `WATCHED_SYSTEM` has 16 entries
  - `CatalogueError::Xml` is new; `tapped_stream` and `take_tap_request` are not `const`
- `ergon-tune` T13 and T18 check more CPUs, so `--require` can now refuse
- Aeron 1.54.4 and faster generated decoders

### Fixed

- `ergon-shared-cpus` chart and image 0.1.7: the published build now has the 0.1.45 fixes
  - Includes the `ptp: "off"` security fix; recreate pods that were given the NIC clock
- `netns-sysctls.sh` no longer defers NIC interrupts by default (`ergon-tune` N2 warned)
- `ergo-sbe`: optional sets, booleans and enums now write and read `None` correctly
- `ergo-sbe`: wrong lengths and offsets, and a panic on a cut frame, are fixed
- `ergo-sbe`: a re-export of `jiff::Timestamp` on a `timeUnit` field no longer compiles
  - Beside a `jiff::Timestamp` mapping it wrote nanoseconds; map to `jiff::Timestamp` itself
- `ergo-aeron-cluster`: sessions survive busy leader changes and lose fewer egress messages
  - `NotConnected` is retryable; a closed session returns `SessionClosed`
  - Switching egress poll mode returns `EgressPollModeChanged`
- `ergo-aeron-tools`: a gone driver is reported; Linux downloads ship again (0.1.46 had none)
- `ergo-aeron-tools`: a duration reads in the right unit (1500 ms is `1.5s`, not `1.5ms`)
  - `unit = "s"` in a converters file means seconds, not milliseconds

## [0.1.46] — 2026-12-07

### Added

- `ergo-aeron`
  - Reads schemas from `ERGON_SCHEMA_DIR` and names Aeron Archive and Cluster messages
  - `c` or `F12` detaches the client; `?` lists this tab's keys and the modes
  - Shows publishers, subscribers and names behind ids; `w` picks a stream, `--tab` a tab
  - Safe mode (`--safe`, `ERGO_AERON_SAFE`, `ERGO_AERON_PROD`) refuses anything that writes
- `kubectl aeron overview`, a driver picker and safe mode on production clusters
- `ergon-tune` network checks T28 to T32 and K8
- Ready-built `ergo-aeron` and `sbe-inspect` binaries and packages

### Changed

- `ergo-aeron` marks its mode on the top line: `PASSIVE`, `CLIENT` or `EMBEDDED`
- `ergo-aeron` caps its load and memory on a live system; messages over 2 MiB are cut
- **Breaking** (`ergo_aeron_tools` library)
  - New: `help` and `schema_env` modules, `cli::schema_set`, `tui::give_back_within`
  - New on `Monitor`: `take_disconnect_request`, `client_closed`, `with_control`
  - `ArchiveFeed::close` and `Feed::close` return `tap::Closing`
  - New fields `Args::safe` and `Screen::{safe, popup, posture}`
  - New types `monitor::{Posture, ClientState}`; new `archive::Online::connect_until`
  - `messages::{decode, decode_with, preview, json}` take `messages::Schemas`
  - `Messages::ring` holds `Arc<Decoded>`; `Batch` gains `oversize`, `Picker` gains `kind`
- **Breaking:** `ergo-sbe-inspect` adds `CatalogueBuilder::add_xml`

### Fixed

- `ergo-aeron` no longer guesses fields for a message no loaded schema decodes
- `ergo-aeron` restores the terminal on exit and survives damaged or replaced driver files
- `ergo-aeron` frees shared memory and embedded driver directories it used to leave behind
- `ergo-aeron` asks before `c` or `F12` attaches to a live driver

## [0.1.45] — 2026-12-05

### Added

- `ergo-aeron` shows decimals, colours, full-screen preview, copy and client names
- `ergo-sbe-inspect` keeps extension attributes in `FieldSchema::attributes`
  - **Breaking:** `FieldSchema` literals need it, or `..FieldSchema::default()`
- `ergo-sbe` suggests close names when a selector matches no field

### Changed

- **Breaking:** regenerate your codecs at both ends
  - A composite used by `<data>` takes no space as a later `<field>`: `blockLength` shrinks
  - A `char` constant set by `valueRef` reads as `u8` (`b'C'`), not `&'static str`
  - `Encoding` struct literals need `char_length_dropped`
  - A `char` field with a domain selector moves its `u8` accessor to `*_wire`
  - `SCHEMA_SHA256` changes for some schemas
- **Breaking:** `ergo-sbe` rejects schemas that generated wrong or uncompilable code
  - New errors: `ResolveError::LayoutTooLarge`, `GenerateError::HeaderValueOutOfRange`
- **Breaking:** `sbe-inspect` JSON prints constants as values and one `char` as a string
  - `Value::Constant` gains `typed`
- **Breaking:** `ergo_aeron_tools` drops `fuzzy`; `Action`, `Screen`, `Regions`, `Args` grew
- `ergo-aeron`: `Left` and `h` no longer quit; the filter is a regular expression
- `ergon-shared-cpus` refuses unsafe opt-ins and priorities more strictly
- `ergon-tune --require` exits 1 when there are no hot CPUs

### Fixed

- **Breaking:** a composite used only by `<data>` gives `var_data` a zero-length array
- `<ref>` to a later type, `char` constants and `0X` integers now generate correctly
- `ergo-aeron-cluster` connect skips a failing member (`ClusterError::ConnectFailed`)
- `ergo-aeron` handles signals, lost data and displayed meanings correctly
- Security: `ergon-shared-cpus` granted the NIC PHC with `ptp` off; recreate those pods
- Security: the hot-pod policy accepted an empty `required-plugins` list
- `ergon-shared-cpus` hugepages, reservation and chart `readOnly` fixes

## [0.1.44] — 2026-12-04

### Added

- `k8s/ergo-aeron`: an image, a DaemonSet and the `kubectl aeron` plugin

### Fixed

- Security: generated decoders read out of bounds on short blocks; regenerate your codecs
  - Missing optional fields read as absent; `*_bool` returns `Err(InvalidBoolean)`
- Domain DTOs decode older frames that lack a group or var-data field

## [0.1.43] — 2026-12-03

### Added

- `ergo-sbe-inspect` (`sbe-inspect`) and `ergo-aeron-tools` (`ergo-aeron`) are published
- `ergo-aeron`
  - Archive recordings, `replay ID` and `--archive-dir`; feature `archive` needs JDK 17+
  - Value interpretation (`--interpret`), colour, icons and `counters --explain`

### Changed

- Requires rusteron 0.3.6 or a newer 0.3
- **Breaking:** `ergo-aeron driver terminate` logs every write and refuses one it cannot log
  - `actions::gate` takes a `Target`; `request_termination` takes the logged approval
- **Breaking on the wire:** a composite member of an optional enum type is now optional
- Generated `Display` and `Debug` print groups as nested structures
- `just build-aeron-jars` is now `just fetch-aeron-jars`

### Fixed

- Null images of optional composites; XSD validation of `presence` and `offset`
- `ergo-aeron` no longer mixes up recordings or ends an embedded poll early
- Known limitation: over UDP the embedded viewer can lose data without saying so

## [0.1.42] — 2026-12-01

### Added

- `ergo-sbe-inspect` and the `sbe-inspect` filter decode SBE with schemas at run time
- `ergo-aeron`: read a media driver's counters, streams, errors, loss and messages
  - Also `log`, `driver terminate` (needs `--write --confirm`), `--embedded` and history
- `ergon-shared-cpus`
  - `ergon.io/shared-burst-cpus`, `ergon-cpus explain`, Warning Events, `hotContract.mode`
  - New node checks for SMT hosts
- `ergo-cpus` crate (not published): read and pin the CPUs a pod is given
- `ergon-tune` checks T25, T26, T27, N5, `--family` and `Platform::vendor`

### Changed

- Published: `ergo-sbe`, `ergo-aeron-cluster` and `ergon-tune`
- **Breaking:** `ergo-aeron-cluster` links Aeron statically (feature `static`)
  - Use `default-features = false` for dynamic linking; Linux needs libuuid and libatomic
- **Breaking:** `ergon_tune::Platform` gains `vendor`
- `ergon-shared-cpus` chart and image 0.1.6: upgrade both together

## [0.1.41] — 2026-11-26

### Added

- `ergo-sbe` hooks
  - Run per group entry (`ItemContext::GroupEntryDecoder`, `ItemKind::GroupEntryDecoder`)
  - `FieldInfo` gains `schema_name`, `accessor` and `accessor_type`; messages `schema_marker`
  - `with_try_hook` can fail with `GenerateError::Hook`
  - `with_extension_consts(true)` emits schema extension marks as consts

### Changed

- Requires rusteron 0.3.3
- **Breaking:** `with_variant_labels`, `with_exponent_links` are removed
  - Also `with_field_extension_defaults` and `GenerateError::ExtensionReference`: use hooks
- **Breaking:** exhaustive matches and `FieldInfo` literals in hooks need updating
- **Breaking:** duplicate generated or hook consts fail with `GenerateError::NameClash`
- `parse` keeps unknown unprefixed attributes as marks; typos on main elements still fail

### Fixed

- A prefixed grammar name such as `x:offset` no longer changes the layout
- Unsound generated nested-group encoders
  - **Breaking:** standalone group `wrap` returns `XEncoder<'a, sbe_rt::Detached>`
- Group `FieldInfo::rust_type` names the right decoder in multi-message schemas

## [0.1.40] — 2026-11-22

### Added

- `ergo-sbe` schema extensions
  - `Extensions`, `ExtensionAttr`, `ExtensionElement` on `Token` and `Ir`
  - `ConversionSelector::extension_attr` and `extension_attr_value`
  - `with_field_extension_defaults`, `with_exponent_links`, `with_variant_labels`
- `ergo-aeron-cluster`: `controlled_poll_egress`, `egress_position`, `ControlledAction`
- `ergon-shared-cpus` image and chart 0.1.5

### Changed

- **Breaking:** rusteron 0.3.0 (Aeron 1.54.2): `close()` consumes the handle
  - `AeronSubscription` is not `Clone`; `try_claim` returns a borrowing `ClusterClaim<'_>`
- **Breaking:** `Token`, `Ir` and hook contexts gain `extensions`
  - `ConversionSelector` gains `ExtensionAttr`
- **Breaking:** `ClusterError::AuthRejected` is now `{ detail: String }`
- **Breaking:** `ergon-tune` and NRI plugin names
  - `DpdkNicPair::fstack_line()` is now `addr_gateway_line()`
  - `smoltcp_line()` is now `port_ip_eal_line()`
  - `ERGON_IO_FSTACK` is now `ERGON_NIC_PAIR_ADDR_GATEWAY`
  - `ERGON_IO_SMOLTCP` is now `ERGON_NIC_PAIR_PORT_IP_EAL`
- Cluster session schema version 18
- Faster generated decoders; foreign-namespace schema elements are skipped

### Fixed

- `try_wrap` and `verify` reject short block lengths and accept older frames
- `generate_multi` reports differing shared extension marks as `IncompatibleSharedType`
- `ergo-aeron-cluster` handles fragmented handshakes and retries snapshot requests

## [0.1.39] — 2026-11-11

### Added

- `ergon-cpus --ready-addr HOST:PORT` readiness endpoint; image and chart 0.1.4

### Changed

- **Breaking:** `ergon-cpus --fifo`, `sched-fifo.ergon.io` and `ERGON_SCHED_FIFO` are removed
  - A node config or chart value still setting `schedFifo` is refused
- **Breaking:** `ResolveError::InvalidOffset` gains `field`
- **Breaking:** `AeronCluster::close` leaves the session `Closed`, not `PendingClose`
- **Breaking:** rusteron 0.2.18: fragment handlers take `&AeronHeader`
- Clearer generator errors; `ergon-tune` K6 checks `memory.high` only

### Fixed

- Var-data above the schema `maxValue` is `InvalidVarDataLength`
- A zero-length message header no longer panics on a short buffer
- A new group entry writes nulls to every optional field
- `ergo-aeron-cluster`: connect sends one request; close and error events behave as Java's

## [0.1.38] — 2026-10-31

### Added

- `ergon-tune` command and public `ergon_tune::isolated_cpus`

## [0.1.37] — 2026-10-30

### Added

- `fstack-spin` and `smoltcp-spin` read the NIC from `RUSTERON_DPDK_SENDER_*`
  - New: `parse_with_env`, `take_granted_pair`, `names_a_nic`, `ergon_tune::DpdkNicPair`

### Changed

- `ergon-shared-cpus` image and chart 0.1.3

### Fixed

- F-Stack lines keep a non-/24 prefix and handle a DPDK device name

## [0.1.36] — 2026-10-29

### Added

- `ergon-tune` T24 checks the DPDK NIC pair
- `dpdk.ergon.io/<container>: "ena-pair"` annotation copies the NIC pair into the pod

### Changed

- rusteron 0.2.16
- `hugepages.ergon.io` `"2M"` also sets the Aeron page size and sparse-file variables

## [0.1.35] — 2026-10-29

### Added

- `ergon-io` `fstack-spin` and `smoltcp-spin` backends on DPDK
- `ergon-io` `connect_blocking`, `Backend::KERNEL`, `Backend::bypasses_kernel`
- `ergon-tune` T20, T21 and T22
- `ergon-md-dpdk` honours a channel's `socket-tos`

### Changed

- Aeron 1.54.0 (rusteron 0.2.15)
- **Breaking:** `ergon-io` types take a socket type, such as `FrameConn<T = TcpStream>`
  - `Backend::ALL` has five backends; `Config` gains `fstack`
- **Breaking:** `ergon-md-dpdk` counter types moved
  - `clock` is 1080 (was 80); `nic-arrival-to-dispatch-*` is 1081 (was 81)
- `ergon-cpus` refuses `AERON_*_CPU_AFFINITY` with Aeron's cpuset offsets on

### Fixed

- `ergon-md-dpdk` pins the driver's agents again under Aeron 1.54

## [0.1.34] — 2026-10-27

### Added

- `ergon-io`
  - UDP (`udp::UdpConn`), framed TCP (`frame::FrameConn`), source-IP binding
  - TCP timers and `TCP_INFO`, `RequestTemplate`, text checks, `AsciiText`
  - WebSocket `Interest` to skip or stream fragments
- `ergo-sbe`: `with_validate(true)` adds `validate()`; `named_type` selects primitive aliases
- `ergon-tune` checks T13 to T19
- `ergon-md-dpdk`: DPDK diagnostics and tuning variables; Graviton4 and Graviton5 on EKS
- `samples/low-latency-k8s`; `ergon-shared-cpus` 0.1.2

### Changed

- **Breaking:** 0.x has no compatibility policy: any release may break the API
- **Breaking:** `ergo-sbe` has one `parse` and one `generate`, both taking `SchemaSource`
  - `parse(xml)` is `parse(SchemaSource::xml(xml))`
  - `parse_file` is `parse(SchemaSource::file(path))`
  - `parse_with_shared`, `parse_file_with_shared`: add `.with_shared(&ir)`
  - `parse_with_xsd_validation`: add `.with_xsd_validation()`
  - `generate_to_out_dir`, `generate_str_to_out_dir`: `generate(..)?.write_to_out_dir()`
  - `generate_to_dir`, `generate_str_to_dir`: `generate(..)?.write_to(dir)`
  - `generate_multi_to_*`, `SchemaFile`: use `Generator::generate_multi`
    with `with_shared_module(name)`
  - `out_dir()` is gone
- **Breaking:** other `ergo-sbe` changes
  - `with_error_from_impls` is removed: implement `From` on your error type
  - `Schema::{package, id, version}` are removed: read `schema.ir`
  - `Ir` gains `sources`; `Encoding` and `FieldInfo` `deprecated` are `Option<u16>`
  - Encoding checks only the `minValue` and `maxValue` the schema declares
  - A selector that matches nothing is `InvalidConversion` or `InvalidConfiguration`
- **Breaking:** `ergo-aeron-cluster` has one `AeronCluster::poll(&mut listener, limit)`
  - Gone: `poll_egress`, `poll_egress_controlled`, `poll_state_changes`, `EgressAdapter`
  - Gone: modules `controlled` and `poller`, `offer_range`, `track_ingress_publication_result`
  - `send_admin_request` is gone: use `send_admin_request_to_take_snapshot`
- **Breaking:** `ergon-tune`
  - `CheckId` is gone: `Finding::id` is `&'static str`; use `unknown_stops_require(id)`
  - `from_env_or` and `from_vars` are gone; use `from_var`
  - `HostCheckError::Invalid` loses `variable`
- **Breaking:** `ergon-io` backends and limits
  - `UringSpin`, `EpollBusy`, `UringNapi` and `may_sleep` are removed
  - `Config` loses `wait_us`, `prefer_busy_poll`, `busy_poll_budget`
  - `busy_poll_us` is for `epoll-spin` only
  - `sys::set_prefer_busy_poll` and `sys::set_busy_poll_budget` are removed
  - The `limit` module and `outcome::Now` are removed: pace in your application
  - Gate with `Reconnect::poll_gated` or `Reconnect::poll_sourced`
  - `Verdict::{Throttled, Banned}` carry `retry_after_ms`
  - `outcome::generic` and `outcome::refused_upgrade` take no budget
- **Breaking:** `ergon-io` fields and signatures
  - `WsOptions::validate_utf8` is now `text_check: TextCheck::Utf8`
  - `on_fragments` returns `Flow`; `connect_nonblocking` takes a source
  - `Target::source`, `RxMeta::{rx_read_ns, text}`, `Response::head_ascii` are new
  - `Config::{rx_read_timestamp, tcp_rto_min_us, tcp_delack_max_us}` are new
  - `Config::tcp_info_interval_ms` and `HttpOptions::{non_ascii_head, body_check}` are new
  - `WsStats::{frag_fallbacks, skipped, non_ascii, unhandled}` are new
  - `HttpStats::{head_parses, non_ascii_heads}` are new
  - `DriverStats::{tcp_info_samples, tcp_info_max_ns}` are new
- **Breaking:** `ergon-md-dpdk`
  - `RUSTERON_MEDIA_DRIVER_HOST_CHECK` is now `ERGON_HOST_CHECKS`; `HOST_CHECK_ENV` is gone
  - Large LLQ entries and 256 TX descriptors by default (was 512)
  - `RUSTERON_DPDK_ENA_DEVARGS=llq_policy=1` restores the old policy
  - `nic-arrival-to-rx-burst-*` counters are now `nic-arrival-to-dispatch-*`
  - `DpdkTransportConfig` gains `rx_free_thresh`, `tx_free_thresh`, `tx_fast_free`
  - `DpdkError` gains `NoAcceleratedVf`
- `ergon-shared-cpus` chart 0.1.2 mounts the kubelet config, `/sys` and `/proc` by default

### Fixed

- Azure ports without accelerated networking now fail at start
  - `RUSTERON_DPDK_ALLOW_SYNTHETIC=1` starts them anyway
- `ergon-md-dpdk` `tx bytes` over-counted; warning lines could interleave
- `ergon-io` sends queued orders before receiving and allocates nothing on close

## [0.1.33] — 2026-10-23

### Changed

- `tokio` 1.54.1 (1.54.0 is yanked, RUSTSEC-2026-0384)
- A set choice newer than the frame reads false (sbe-tool 1.41.0)
- `ergon-md-dpdk` exits on a NIC reset request and refuses two NICs on different NUMA nodes
- `ergon-shared-cpus`: stricter hot-pod checks; image and chart 0.1.0 and 0.1.1 published

## [0.1.32] — 2026-10-21

### Changed

- **Breaking:** `DpdkError::UnsupportedPlatform` and `AlreadyInitialized` are removed
- `ergon-tune` T10 names hosts where EC2 cannot set `ThreadsPerCore`

## [0.1.31] — 2026-10-21

### Added

- `ergon-tune` T11 and T12 check the clock; `ClockWatch` keeps checking

### Changed

- **Breaking:** `ergon-clock` is removed
  - Timestamps: `std::time::SystemTime`; durations: `quanta`; clock health: `ergon-tune`
- **Breaking:** minimum Rust is 1.99 (was 1.88)
- **Breaking:** `ergon-md-dpdk` clock API
  - Removed: `clock::clock_config`, `clock::transport_clock`, `DpdkError::Clock`
  - `DpdkTransport::clock()` returns `&clock::TransportClock`
  - The native `rusteron_dpdk_config_t` changed size
- `ergon-md-dpdk` M4 only informs; EKS nodes get no C-state cap

## [0.1.30] — 2026-10-20

### Added

- First releases: `ergon-clock`, `ergon-tune`, `ergon-io` and `ergon-md-dpdk` (experimental)
- `k8s/nri-shared-cpus` (experimental, not released)
- `ergo-sbe`
  - `with_enum_mapping`, `with_composite_mapping`, `with_source_traits(true)`
  - Send helpers (`send`, `send_frame`) and cross-schema `AnySchemaMessage`
  - `<field>_as_str()` and `<field>_str()` for fixed text arrays
- `ergo-aeron-cluster`
  - `SessionBuilder::{aeron, client_name, error_handler}`, `offer_vectors`
  - Ingress size limits, egress image ids, `IngressSessionDecorator`

### Changed

- **Breaking:** generated API drops most `try_` names
  - Typed fields are `price()` and `price(v)`; raw access is `price_wire`
  - The boolean getter is `{field}_bool()`
  - `try_` tail twins are removed: use `into_<data>()` or `.ordered()`
  - DTO `encode`: `DomainConversionFailed` is now `EncodeError::Conversion`
  - DTO `encode` refuses `Some(null)` with `EncodeError::SomeNullValue`
- **Breaking:** `SessionBuilder` is not `Send` or `Sync`
  - `EgressEvent::SessionEvent` gains `leader_heartbeat_timeout_ns`
- **Breaking:** `ergon-io` closes on a data frame inside a fragmented message
  - libcurl POST, PUT and PATCH need `curl_allow_non_idempotent_methods`
- **Breaking:** schemas with odd float spellings or constant sets or composites are rejected
- Cluster client polls no longer block and follow leaders as Java's client does
- rusteron 0.2.11 (Aeron 1.53.3); Java 25; three JVM flags dropped from `aeron.jvm`

### Fixed

- Security: `rustls-webpki` 0.103.16 (RUSTSEC-2026-0382)
- **Breaking on the wire:** constants no longer count in a group entry's `blockLength`
- **Breaking:** constant enums in group entries have no wire accessors
- Enum nulls, float constants, decimals, timestamps and DTO lengths now match the schema
- `verify` and nested groups reject short blocks
- Cluster channels, `CLOSED` events and over-long URIs

## [0.1.29] — 2026-09-19

### Fixed

- Schema names `actingVersion`, `actingBlockLength`, `fixed` and `*AsStr` compile
- `with_external_sbe_rt` compiles again with a runtime owner without groups
- Over-max var-data and `None` enums are handled in every decoder and DTO

## [0.1.28] — 2026-09-15

### Added

- `ordered()` works on group entries that have their own groups or var-data

### Changed

- **Breaking:** the ordered lane is now `sbe_rt::Ordered<S>`
  - Message `fixed` takes `{Name}DecoderFixedView`; entry wrappers have no `fixed`

### Fixed

- Fields named `ordered` or `fixed`, and dynamic-entry groups, compile

## [0.1.27] — 2026-09-12

### Added

- `decoder.ordered()`: one callback per tail in wire order, with `sbe_rt::EntryInfo`
- Fixed-stride groups are real iterators
- `<group>_count()` and `<field>_len()`

### Changed

- **Breaking:** a schema field named `ordered` is generated as `ordered_field()`

### Fixed

- Count and length accessors no longer clash with schema names
- Skipping a fixed-stride group is now one multiplication

## [0.1.26] — 2026-09-07

### Added

- `*_as_str(&str)` setters for UTF-8 and ASCII var-data

### Changed

- **Breaking:** the mutable ordered decoder is removed: use `into_*` or `skip_*`
  - Gone: `{Name}OrderedDecoder`, `ordered()`, `into_<name>_ordered()`
  - `DecodeError::OutOfOrder` is gone

### Fixed

- `US-ASCII` and `UTF8` encodings are recognised

## [0.1.25] — 2026-09-06

### Added

- Four decoder lanes: random access, staged, `.ordered()` and `.memoized()`
- `AnyMessage::into_<name>_memoized()` and `into_<name>_ordered()`
- Text accessors on group entries
- `with_encode_version(version)` writes an older wire version

### Changed

- **Breaking:** `with_memoized_tail_offsets`, `with_compact_tail_offsets` are removed
  - Use `decoder.memoized()`

### Fixed

- `characterEncoding` on `<data>` was ignored
- A short fixed-stride group could be read out of bounds

## [0.1.24] — 2026-08-31

### Changed

- **Breaking:** the boolean getter is `try_{field}_bool`; `{field}_bool` is the setter
- **Breaking:** `{field}_as::<T>()` returns `Result<Option<T>, _>` for optional fields
- Hook `FieldInfo` has real `rust_type` names and a `kind` (`FieldKind`)
- Build with `lto = true` and `codegen-units = 1`

### Fixed

- Domain objects with domain types compile again
- `ConversionSelector::FieldPath` works and beats `SemanticType`, then `NamedType`
- Domain types on enums and sets reach the DTO
- Padded group dimensions; `Display` for domain-mapped sets
- Cluster connect no longer pins a core; empty ingress endpoints are rejected

## [0.1.23] — 2026-08-28

### Changed

- **Breaking:** `compact_str`, `smol_str` and `bytes` accessors follow the generator's features
  - Enable the feature on `ergo-sbe` in `[build-dependencies]` and `[dependencies]`

### Fixed

- A domain type only needs `Debug`; `with_display_debug(false)` covers group entries

## [0.1.22] — 2026-08-27

### Added

- `StaticCredentials::new` accepts `impl Into<Vec<u8>>`
- Group dimensions may use `u8`, `u16`, `u32` or `u64`

### Changed

- **Breaking:** `ergo-aeron-cluster` loses feature `test-harness` and module `test_support`
  - Use the unpublished `ergo-aeron-cluster-test-harness`
- `AnyMessage::decode_frame` rejects a `frame_len` shorter than the header

## [0.1.21] — 2026-08-24

### Added

- `with_domain_type` and `with_manual_domain_type` handle optional fields in groups

### Changed

- **Breaking:** `BuildError` is non-exhaustive; `Io` is `{ action, path, source }`
- **Breaking:** `SessionBuilder::ingress_endpoints` returns `Result`
- **Breaking:** `poller::parse_event` returns `Result<EgressEvent, _>`
  - `parse_leader_endpoint` returns `Result<Option<String>, _>`
- **Breaking:** `PublicationFailure` gains `TooManyParts`; `raw()` is now `raw_code()`
- Multi-schema output is all or nothing; an invalid keyword token is an error

### Fixed

- No panic on an unknown boolean value; schema descriptions are escaped

## [0.1.20] — 2026-08-20

### Added

- `GeneratedModuleSet::into_parts`, `SchemaFile`, `generate_multi_to_dir`
- `EncodeError::InvalidAscii`
- `GenerationConfig::with_manual_domain_type` for your own conversions

### Changed

- **Breaking:** `ParseError` is non-exhaustive, with `Io` and `Include` details
- **Breaking:** these `SessionBuilder` setters return `Result`
  - `ingress_channel`, `egress_channel`, `message_timeout`, `new_leader_timeout`
  - `is_ingress_exclusive` and `owns_aeron` are removed
- **Breaking:** `*_str` setters exist only for ASCII and UTF-8 text arrays
- Var-data accessors follow your crate's `compact_str`, `smol_str` and `bytes` features
- `with_error_from_impls` is deprecated: implement `From` instead

### Fixed

- XSD validation accepts enum `nullValue`; changes to included files rebuild

## [0.1.19] — 2026-08-19

### Fixed

- Optional composite members with a `nullValue` decode as `Option<T>`

## [0.1.18] — 2026-08-18

### Added

- Unknown schema attributes are rejected, so typos fail
- Several decimal composites can map to `rust_decimal::Decimal`

### Changed

- **Breaking:** fixed-only encoders give bytes and lengths only after `fixed(..)`

### Fixed

- XSD validation accepts valid real-world schemas
- Optional `Decimal` and `DateTime` domain fields, and shared boolean enums, compile
- Out-of-range `nullValue`, `minValue` and `maxValue` are rejected

## [0.1.17] — 2026-08-14

### Added

- Schema descriptions become rustdoc
- Multi-schema generation checks that shared types match

### Changed

- **Breaking:** write the fixed block first: `.fixed(..)` comes before groups and var-data
  - `wrap*` returns `{Msg}UnfixedEncoder`
- **Breaking:** `add_checked` and `start_entry` exist only for fixed-stride groups
- **Breaking:** `ClusterError` is non-exhaustive
- Errors keep their cause; bad XML and bad SBE are reported separately

### Fixed

- `None` writes the schema null for primitive and array fields
- Cluster egress and timeout errors are reported; `Debug` hides credentials

## [0.1.16] — 2026-08-10

### Changed

- **Breaking:** generated cursor field is `offset`; `read_addr_unchecked` is gone

## [0.1.15] — 2026-08-09

### Added

- `with_null_as_option(..)` and `with_all_enums_as_option()` make enums `Option`
- `as_option()` on every generated enum
- `nullValue` on `<enum>` is read

## [0.1.14] — 2026-08-08

### Added

- Features `compact_str`, `smol_str`, `bytes`, `chrono`; `GenerationConfig::lean()`

### Changed

- **Breaking:** `SessionState::AwaitingNewLeaderConnection` is now `AwaitingNewLeader`
- **Breaking:** `ClusterError` is non-exhaustive; new `InvalidTimeout`, `PayloadTooLarge`
- **Breaking:** `AsyncClusterConnect::step()` returns `ConnectStep`
- **Breaking:** `profile(Lean)` keeps your conversions; use `.lean()` to clear them

### Fixed

- Malformed and undecodable egress frames are errors

## [0.1.13] — 2026-08-07

### Added

- `add_checked` proves group entries complete at compile time

### Changed

- **Breaking:** `SbeMessage` is sealed
- **Breaking:** `EncodedLength` stage types are renamed
- **Breaking:** group decoders lose `wrap_with_parent`
- **Breaking:** safe constructors panic on a short buffer; `*_unchecked` skips the check
- **Breaking:** `From<BooleanType> for bool` is gone: use `as_bool()`
- **Breaking:** `EncodeError::BufferTooShort` gains `field`
- **Breaking:** `DomainConversionFailed` gains `reason`

### Fixed

- Constant fields no longer count towards the readable extent
