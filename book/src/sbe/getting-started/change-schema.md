# Change a schema

Add to a schema. Do not move, retype or delete what is there.

The safe change is a new field after the others. Programs built before it and after it
then read each other's messages. `Trade` from
[Encode and decode](encode-decode.md#the-schema) gets a venue:

```xml
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
                   package="market" id="1" version="1" byteOrder="littleEndian"> <!-- was 0 -->
  <!-- ... -->
  <sbe:message name="Trade" id="1">
    <!-- ... -->
    <field name="flags" id="5" type="TradeFlags"/>
    <field name="venue" id="10" type="uint16" sinceVersion="1"/> <!-- new, and last -->
    <group name="fills" id="6" dimensionType="groupSizeEncoding">
```

1. Raise the schema's `version` by one. Keep its `id`.
2. Put the new field after the other fields of the message, or of the group.
3. Give it `sinceVersion`, the new version, and an `id` of its own.

Rows identify the reader's schema. Columns identify the version in the
sender's header. The old reader skips the extra fixed bytes using the
sender's block length. `None` means the field did not exist, and `Some(..)`
contains the transmitted `venue` number.

| Reader built from | Reads a version 0 message | Reads a version 1 message |
|---|---|---|
| version 0 | as before | what it knows, and steps over `venue` |
| version 1 | `venue()` is `None` | `venue()` is `Some(..)` |

## What goes wrong

Compare layouts before deploying a new writer. `offset` is the field's byte
position within its block. `blockLength` is the size of that fixed block in
bytes. A warning still permits generation.

| Change | Effect |
|---|---|
| A new field that is not last | Old programs read each field after it in the wrong place: wrong prices and no error. The build warns. If you filled a gap that the schema had left, nothing moved: write the older field's `offset`, the one it had before, and the warning goes |
| No `sinceVersion` on the new field | New programs refuse old messages: `field 'blockLength': needed 30 bytes, 28 available` |
| A new group in a message that has text | Text comes after every group, so old programs read the new group as the text, with no error. The build warns. Add a new message instead |
| A new group or text inside a group that exists | Old programs read it as the next entry. The build warns. Add a new message instead |
| A new member in a composite that is in use | The fields after that composite move. If there are none, new programs refuse old messages, or read an optional composite as `None`. The build warns. Add a new field, and leave the composite. Only where the schema had left enough room, with the next field's `offset` or the `blockLength`, does nothing move |
| Another type for a field | The meaning can change even at the same width. A different width can move later fields. Keep the old field and add a new one |

The generator sees only the new schema. It cannot tell whether an `offset` or a
`blockLength` is the one from before, or whether you deleted or retyped something: compare
the two files.

Two additions are safe for some readers only:

- **A new group or text at the end of a message.** An old program does not see it. It
  needs the length of each message from the transport to find the next one
  ([Multi-template dispatch](../feature-tour/multi-template.md)).
- **A new enum value.** It reads as `NullVal` in an old program
  ([Unknown enum values](../recipes.md#unknown-enum-values)), but one that calls
  `validate()` refuses the message. The same goes for a new flag, which is otherwise
  not seen.

To retire a field, keep it and add `deprecated="1"`, the version that retired it.
With [`with_deprecated_attrs`](../configuration/generation-config.md) its getters then
warn where they are used.

To keep writing the old version until every reader is new, use
[`with_encode_version`](../configuration/generation-config.md).
