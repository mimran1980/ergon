#!/usr/bin/env python3
"""Regenerate the codegen combination-matrix fixture schema.

`SHAPES` is the single source of truth for which field shapes the codegen
matrix covers. `sbe/tests/codegen_matrix_test.rs` recomputes the same cross
product and fails when the fixture falls behind, so adding a shape here is what
forces new coverage into existence.

    ./scripts/regenerate-codegen-matrix-fixture.py           # rewrite fixture
    ./scripts/regenerate-codegen-matrix-fixture.py --check   # fail on drift
"""

import pathlib
import sys

FIXTURE = (
    pathlib.Path(__file__).resolve().parent.parent
    / "sbe/tests/fixtures/schemas/codegen-matrix-schema.xml"
)

# (prefix, schema type ref, comment). "mapped" shapes carry a selector that a
# domain type is configured for; "plain" shapes carry none.
SHAPES = [
    ("sDom",       "Scaled",    'semanticType="ScaledPrice"', "primitive scalar, domain-mapped"),
    ("sPlain",     "uint32",    "",                            "primitive scalar, unmapped"),
    ("sOptDom",    "OptScaled", 'semanticType="ScaledPrice"', "optional scalar, domain-mapped (domain not applied)"),
    ("sOptPlain",  "OptPlain",  "",                            "optional scalar, unmapped"),
    ("aDom",       "Tag",       'semanticType="TagText"',     "fixed array, domain-mapped (domain not applied)"),
    ("aPlain",     "TagPlain",  "",                            "fixed array, unmapped"),
    ("aCollision", "TagPlain",  "",                            "fixed text with a schema-owned string accessor name"),
    ("cDom",       "Money",     "",                            "composite, domain-mapped via NamedType"),
    ("cPlain",     "Pair",      "",                            "composite, unmapped"),
    ("eBool",      "BooleanType", "",                          "bool enum, required"),
    ("eBoolOpt",   "BooleanType", 'presence="optional"',      "bool enum, optional (field-level presence)"),
    ("eNorm",      "Model",     "",                            "non-bool enum"),
    ("eNormOpt",   "Model",     'presence="optional"',        "non-bool enum, optional (field-level presence)"),
    ("setOpt",     "Opts",      "",                            "bitset"),
    ("setPresOpt", "Opts",      'presence="optional"',        "bitset, optional (field-level presence)"),
    ("sDep",       "uint32",    'deprecated="2"',              "deprecated scalar (with_deprecated_attrs)"),
    ("fOptInf",    "OptInfF",   "",                            "optional float, nullValue Infinity"),
    ("dOptNeg",    "OptNegD",   "",                            "optional double, finite nullValue -1.0"),
    ("eTdNull",    "Side",      "",                            "enum whose encodingType typedef declares nullValue"),
    ("eOwnOpt",    "Liquidity", "",                            "enum that is optional by its own presence"),
    ("cFloatNull", "Bounds",    "",                            "composite with float constant and non-NaN optional nulls"),
    ("tsMs",       "uint64",    'semanticType="UTCTimestamp" timeUnit="millisecond"', "millisecond timestamp, built-in jiff domain type"),
    ("tsSigned",   "int64",     'semanticType="UTCTimestamp" timeUnit="microsecond"', "signed microsecond timestamp, built-in jiff domain type"),
    ("eFlag",      "BooleanFlag", "",                          "bool enum known only by its value pair (with_bool_domain_type)"),
    ("cNullDom",   "OptMoney",  'presence="optional"',        "optional decimal with an optional mantissa, built-in Decimal domain type"),
    ("aOpt",       "OptPair16", "",                            "optional fixed array (element null in every slot)"),
    ("cOpt",       "Pair",      'presence="optional"',        "optional composite (field-level presence)"),
    ("cEnumOpt",   "Fill",      'presence="optional"',        "optional composite holding enum-type-optional members"),
    ("xLink",      "uint64",    'ext:exponent="xLinkExp"',    "mantissa linked to its exponent field"),
    ("xDef",       "int64",     'ext:jsonDefaultValue="-1" ext:jsonOmitNull="true"', "field with extension defaults"),
    ("eNewer",     "NewSide",   "",                            "enum with a sinceVersion of its own"),
    ("setNewer",   "NewOpts",   "",                            "bitset with a sinceVersion of its own"),
    ("cNewer",     "NewPair",   "",                            "composite with a sinceVersion of its own"),
    ("sLenOne",    "OptLenOne", "",                            "optional scalar whose type says length 1"),
    ("aByte",      "OptBytes",  "",                            "optional byte array with a negative nullValue (copy_<field>)"),
]

# sinceVersion values under test.
VERSIONS = [0, 1]


def cells():
    for prefix, ty, attrs, _c in SHAPES:
        for v in VERSIONS:
            yield (f"{prefix}V{v}", ty, attrs, v)


def fields(start_id, indent):
    out = []
    fid = start_id
    for prefix, ty, attrs, comment in SHAPES:
        out.append(f"{indent}<!-- {comment} -->")
        for v in VERSIONS:
            since = f' sinceVersion="{v}"' if v else ""
            a = f" {attrs}" if attrs else ""
            out.append(f'{indent}<field name="{prefix}V{v}" id="{fid}" type="{ty}"{a}{since}/>')
            fid += 1
            if prefix == "aCollision":
                out.append(f'{indent}<field name="{prefix}V{v}AsStr" id="{fid}" type="uint32"{since}/>')
                fid += 1
    # Not a shape: the sibling target the xLink shapes' ext:exponent
    # attribute names. Unversioned, so it exists beside both xLink version
    # cells at every location.
    out.append(f"{indent}<!-- exponent target for the xLink shapes -->")
    out.append(f'{indent}<field name="xLinkExp" id="{fid}" type="int8"/>')
    fid += 1
    # Not a shape: a Rust keyword name, so every location takes the
    # keyword-append rename (with_keyword_append_token).
    out.append(f"{indent}<!-- Rust keyword name -->")
    out.append(f'{indent}<field name="type" id="{fid}" type="uint8"/>')
    fid += 1
    # Not a shape: composite members that are char constants needing escapes.
    out.append(f"{indent}<!-- composite with escaped char constants -->")
    out.append(f'{indent}<field name="escapes" id="{fid}" type="Escapes"/>')
    fid += 1
    # Not shapes either (constants have no DTO cell): char constants a byte
    # literal must escape, from a type and from constantValue.
    out.append(f"{indent}<!-- char constants that need escaping -->")
    out.append(f'{indent}<field name="kQuote" id="{fid}" type="QuoteChar" presence="constant"/>')
    fid += 1
    out.append(f'{indent}<field name="kSlash" id="{fid}" type="char" presence="constant" constantValue="\\"/>')
    fid += 1
    out.append(f'{indent}<field name="kLineFeed" id="{fid}" type="char" presence="constant" constantValue="&#10;"/>')
    fid += 1
    # A valueRef on a char, and on a longer char type: both are the one char.
    out.append(f"{indent}<!-- char constants set by valueRef -->")
    # The mapped one matches a domain type of [u8; 4], so it gets no domain getter.
    for name, ty, attrs in (
        ("kCharRef", "char", ""),
        ("kCharRefTag", "TagPlain", ""),
        ("kCharRefDom", "Tag", ' semanticType="TagText"'),
    ):
        out.append(f'{indent}<field name="{name}" id="{fid}" type="{ty}"{attrs} presence="constant" valueRef="Model.B"/>')
        fid += 1
    # Not shapes either (constants have no DTO cell): float constants no Rust
    # literal spells, at every location.
    out.append(f"{indent}<!-- float constants: Infinity, -Infinity, NaN -->")
    for name, ty in (("kInfF", "InfF"), ("kNegInfD", "NegInfD"), ("kNanD", "NanD")):
        out.append(f'{indent}<field name="{name}" id="{fid}" type="{ty}" presence="constant"/>')
        fid += 1
    # Field-level constant enums end the block: they take no wire space at
    # any location, so their accessors must not read the wire.
    out.append(f"{indent}<!-- constant enums: plain and bool -->")
    for name, ref in (("kEnum", "Model.A"), ("kBool", "BooleanType.T")):
        ty = ref.split(".")[0]
        out.append(f'{indent}<field name="{name}" id="{fid}" type="{ty}" presence="constant" valueRef="{ref}"/>')
        fid += 1
    return out, fid


HEADER = '''<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<!-- GENERATED by scripts/gen-codegen-matrix-fixture.py — do not hand-edit.

     Cross product of field shape x sinceVersion, repeated at three codegen
     locations: message level, group-entry level, and nested-group-entry level.
     `codegen::converter_impls` has separate message-level and group-entry
     loops, and the domain-DTO generator recurses separately for entry DTOs, so
     a cell proven at one location proves nothing about the others.

     Field naming is <shape>V<sinceVersion>; `codegen_matrix_test` recomputes
     this cross product and fails if a cell is missing here. -->
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
                   xmlns:ext="https://example.org/sbe-ext"
                   package="codegen_matrix"
                   id="204"
                   version="3"
                   semanticVersion="5.2"
                   description="Codegen combination matrix"
                   byteOrder="littleEndian">
    <types>
        <composite name="messageHeader" description="Message identifiers and length of message root">
            <type name="blockLength" primitiveType="uint16"/>
            <type name="templateId" primitiveType="uint16"/>
            <type name="schemaId" primitiveType="uint16"/>
            <type name="version" primitiveType="uint16"/>
        </composite>
        <composite name="groupSizeEncoding" description="Repeating group dimensions">
            <type name="blockLength" primitiveType="uint16"/>
            <type name="numInGroup" primitiveType="uint16"/>
        </composite>
        <composite name="wideGroupSize" description="Dimensions with a 4-byte blockLength">
            <type name="blockLength" primitiveType="uint32" maxValue="1073741824"/>
            <type name="numInGroup" primitiveType="uint16"/>
        </composite>
        <composite name="varStringEncoding">
            <type name="length" primitiveType="uint32" maxValue="1073741824"/>
            <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/>
        </composite>

        <composite name="Money">
            <type name="mantissa" primitiveType="int64"/>
            <type name="exponent" primitiveType="int8"/>
        </composite>
        <composite name="OptMoney">
            <type name="mantissa" primitiveType="int64" presence="optional" nullValue="9223372036854775807"/>
            <type name="exponent" primitiveType="int8"/>
        </composite>
        <composite name="Pair">
            <type name="lo" primitiveType="uint32"/>
            <type name="hi" primitiveType="uint32"/>
        </composite>

        <enum name="BooleanType" encodingType="uint8">
            <validValue name="F" ext:jsonValue="f-label">0</validValue>
            <validValue name="T" ext:jsonValue="t-label">1</validValue>
        </enum>
        <enum name="BooleanFlag" encodingType="uint8">
            <validValue name="False">0</validValue>
            <validValue name="True">1</validValue>
        </enum>
        <enum name="Model" encodingType="char">
            <validValue name="A" ext:jsonValue="alpha">A</validValue>
            <validValue name="B">B</validValue>
        </enum>
        <set name="Opts" encodingType="uint8">
            <choice name="fast">0</choice>
            <choice name="safe">1</choice>
        </set>

        <enum name="NewSide" encodingType="uint8" sinceVersion="1">
            <validValue name="Buy">0</validValue>
        </enum>
        <set name="NewOpts" encodingType="uint8" sinceVersion="1">
            <choice name="fast">0</choice>
        </set>
        <composite name="NewPair" sinceVersion="1">
            <type name="lo" primitiveType="uint32"/>
        </composite>
        <type name="OptLenOne" primitiveType="int16" length="1" presence="optional" nullValue="-1"/>

        <type name="Scaled" primitiveType="int64"/>
        <type name="OptScaled" primitiveType="int64" presence="optional"/>
        <type name="OptPlain" primitiveType="int32" presence="optional"/>
        <type name="Tag" primitiveType="char" length="4"/>
        <type name="TagPlain" primitiveType="char" length="4"/>
        <type name="OptPair16" primitiveType="uint16" length="2" presence="optional"/>
        <type name="OptBytes" primitiveType="int8" length="4" presence="optional" nullValue="-7"/>

        <type name="OptInfF" primitiveType="float" presence="optional" nullValue="Infinity"/>
        <type name="OptNegD" primitiveType="double" presence="optional" nullValue="-1.0"/>
        <type name="SideEncoding" primitiveType="uint8" presence="optional" nullValue="254"/>
        <enum name="Side" encodingType="SideEncoding">
            <validValue name="Buy">0</validValue>
            <validValue name="Sell">1</validValue>
        </enum>
        <enum name="Liquidity" encodingType="uint8" presence="optional" nullValue="200">
            <validValue name="Maker">0</validValue>
        </enum>
        <composite name="Fill">
            <ref name="liquidity" type="Liquidity"/>
            <ref name="side" type="Side"/>
            <ref name="opts" type="Opts"/>
        </composite>
        <composite name="Bounds">
            <type name="lo" primitiveType="float" presence="optional" nullValue="-Infinity"/>
            <type name="hi" primitiveType="double" presence="optional" nullValue="-1.0"/>
            <type name="cap" primitiveType="double" presence="constant">-Infinity</type>
        </composite>
        <type name="InfF" primitiveType="float" presence="constant">Infinity</type>
        <type name="NegInfD" primitiveType="double" presence="constant">-Infinity</type>
        <type name="NanD" primitiveType="double" presence="constant">NaN</type>
        <type name="QuoteChar" primitiveType="char" presence="constant">'</type>
        <composite name="Escapes">
            <type name="quote" primitiveType="char" presence="constant">'</type>
            <type name="slash" primitiveType="char" presence="constant">\\</type>
            <type name="named" primitiveType="char" presence="constant" valueRef="Model.B"/>
            <type name="real" primitiveType="uint8"/>
        </composite>
        <!-- No length="0": SharedTail also has fixed uses, so it keeps its
             varData member and var-data decoders zero-pad it. BareTail is
             used by <data> alone. -->
        <composite name="SharedTail">
            <type name="length" primitiveType="uint8"/>
            <type name="varData" primitiveType="uint8"/>
        </composite>
        <composite name="BareTail">
            <type name="length" primitiveType="uint8"/>
            <type name="varData" primitiveType="uint8"/>
        </composite>
    </types>
'''

# A composite shared by <field> and <data> at all three locations. SharedFixed
# comes before the first <data> of SharedTail, so its fields keep their bytes;
# SharedData's fields of it take none.
SHARED_TAILS = '''
    <sbe:message name="SharedFixed" id="4">
        <field name="head" id="1" type="SharedTail"/>
        <group name="rows" id="2" dimensionType="groupSizeEncoding">
            <field name="head" id="3" type="SharedTail"/>
            <group name="cells" id="4" dimensionType="groupSizeEncoding">
                <field name="head" id="5" type="SharedTail"/>
            </group>
        </group>
    </sbe:message>
    <sbe:message name="SharedData" id="5">
        <field name="seq" id="1" type="uint32"/>
        <field name="head" id="2" type="SharedTail"/>
        <group name="rows" id="3" dimensionType="groupSizeEncoding">
            <field name="seq" id="4" type="uint32"/>
            <field name="head" id="5" type="SharedTail"/>
            <group name="cells" id="6" dimensionType="groupSizeEncoding">
                <field name="seq" id="7" type="uint32"/>
                <field name="head" id="8" type="SharedTail"/>
                <data name="deep" id="9" type="SharedTail"/>
                <data name="bare" id="10" type="BareTail"/>
            </group>
            <data name="rowTail" id="11" type="SharedTail"/>
        </group>
        <data name="tail" id="12" type="SharedTail"/>
    </sbe:message>
'''



def later_members():
    """Members newer than an encode target of 0, at each codegen location.

    `Later` is a whole message of version 1. `Grown` is a message of version 0
    with a newer group in the root and one that is the first tail of an entry.
    Each level has one field of every converted kind.
    """
    ids = iter(range(1, 1000))

    def converted(indent):
        return [
            f'{indent}<field name="{name}" id="{next(ids)}" type="{ty}"{attrs}/>'
            for name, ty, attrs in (
                ("price", "Scaled", ' semanticType="ScaledPrice"'),
                ("money", "Money", ""),
                ("tag", "Tag", ' semanticType="TagText"'),
                ("at", "uint64", ' semanticType="UTCTimestamp" timeUnit="millisecond"'),
                ("flag", "BooleanType", ""),
                ("model", "Model", ""),
                ("opts", "Opts", ""),
            )
        ]

    def group(name, indent, body, since="", dimension="groupSizeEncoding"):
        head = f'{indent}<group name="{name}" id="{next(ids)}" dimensionType="{dimension}"{since}>'
        return [head, *body(indent + "    "), f"{indent}</group>"]

    def with_cells(indent):
        return converted(indent) + group("cells", indent, converted)

    def late(indent):
        return group("late", indent, with_cells, ' sinceVersion="1"')

    def deep(indent):
        return [f'{indent}<data name="deep" id="{next(ids)}" type="varStringEncoding"/>']

    at = " " * 8
    return "\n".join(
        [
            '    <sbe:message name="Later" id="6" sinceVersion="1">',
            *converted(at),
            *group("rows", at, with_cells),
            "    </sbe:message>",
            '    <sbe:message name="Grown" id="7">',
            *converted(at),
            *group("rows", at, lambda i: converted(i) + late(i)),
            *group("wide", at, deep, dimension="wideGroupSize"),
            *late(at),
            f'{at}<data name="note" id="{next(ids)}" type="varStringEncoding"/>',
            "    </sbe:message>",
            "",
        ]
    )


FOOTER = "</sbe:messageSchema>\n"


def main():
    parts = [HEADER]

    # Message-level cells.
    msg_fields, nid = fields(1, " " * 8)
    parts.append('    <sbe:message name="Flat" id="1">\n')
    parts.append("\n".join(msg_fields) + "\n")
    parts.append('        <!-- constant: excluded from the DTO entirely -->\n')
    parts.append(f'        <field name="kConst" id="{nid}" type="Model" presence="constant" valueRef="Model.B"/>\n')
    nid += 1
    parts.append('        <data name="note" id="900" type="varStringEncoding"/>\n')
    parts.append("    </sbe:message>\n\n")

    # Group and nested-group cells.
    grp_fields, nid = fields(nid, " " * 12)
    nest_fields, nid = fields(nid, " " * 16)
    parts.append('    <sbe:message name="Nested" id="2">\n')
    parts.append('        <field name="seq" id="800" type="uint32"/>\n')
    parts.append('        <group name="rows" id="810" dimensionType="groupSizeEncoding">\n')
    parts.append("\n".join(grp_fields) + "\n")
    parts.append('            <group name="cells" id="820" dimensionType="groupSizeEncoding">\n')
    parts.append("\n".join(nest_fields) + "\n")
    parts.append("            </group>\n")
    parts.append('            <data name="rowNote" id="901" type="varStringEncoding"/>\n')
    parts.append("        </group>\n")
    parts.append("    </sbe:message>\n")

    # Both iterator shapes and var-data at every decoder-owner depth. Each kind
    # has a deprecated member (with_deprecated_attrs marks its getters).
    def iterator_tails(depth, indent):
        lines = [f'{indent}<group name="items" id="{1000 + depth * 10}" dimensionType="groupSizeEncoding" deprecated="2">',
                 f'{indent}    <field name="value" id="{1001 + depth * 10}" type="uint32"/>',
                 f'{indent}</group>',
                 f'{indent}<group name="records" id="{1002 + depth * 10}" dimensionType="groupSizeEncoding" deprecated="2">']
        if depth < 2:
            lines.extend(iterator_tails(depth + 1, indent + "    "))
        else:
            lines.append(f'{indent}    <data name="payload" id="1030" type="varStringEncoding"/>')
        lines.extend([f'{indent}</group>',
                      f'{indent}<group name="futureItems" id="{1100 + depth * 10}" dimensionType="groupSizeEncoding" sinceVersion="1">',
                      f'{indent}    <field name="value" id="{1101 + depth * 10}" type="uint32"/>',
                      f'{indent}</group>',
                      f'{indent}<group name="futureRecords" id="{1102 + depth * 10}" dimensionType="groupSizeEncoding" sinceVersion="1">',
                      f'{indent}    <data name="payload" id="{1103 + depth * 10}" type="varStringEncoding"/>',
                      f'{indent}</group>',
                      f'{indent}<data name="note" id="{1003 + depth * 10}" type="varStringEncoding" deprecated="2"/>',
                      f'{indent}<data name="extra" id="{1004 + depth * 10}" type="varStringEncoding" sinceVersion="1"/>'])
        return lines

    parts.append('    <sbe:message name="IteratorSurface" id="3">\n')
    parts.append("\n".join(iterator_tails(0, "        ")) + "\n")
    parts.append('    </sbe:message>\n')
    parts.append(SHARED_TAILS)
    parts.append(later_members())
    parts.append(FOOTER)
    return "".join(parts)


if __name__ == "__main__":
    rendered = main()
    if "--check" in sys.argv:
        current = FIXTURE.read_text() if FIXTURE.exists() else ""
        if current != rendered:
            print(
                f"codegen matrix fixture: DRIFT, {FIXTURE} does not match "
                "SHAPES in this script.\nRun ./scripts/regenerate-codegen-matrix-fixture.py",
                file=sys.stderr,
            )
            sys.exit(1)
        print(f"codegen matrix fixture: PASS ({len(SHAPES)} shapes x {len(VERSIONS)} versions)")
    else:
        FIXTURE.write_text(rendered)
        print(f"codegen matrix fixture: wrote {FIXTURE}")
