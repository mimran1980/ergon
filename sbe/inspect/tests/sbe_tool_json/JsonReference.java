// T2 reference: print each case of cases.tsv with sbe-tool's JsonPrinter.
//
// Run by scripts/regenerate-sbe-inspect-json-reference.sh with Java's
// single-file source launcher on sbe-tool's runtime classpath:
//   java -cp <sbe-tool classpath> JsonReference.java [--check] <repo root>
// Without --check it writes <name>.json beside cases.tsv; with --check it
// compares and exits 1 on any difference, writing nothing.

import java.io.BufferedInputStream;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;

import org.xml.sax.InputSource;

import uk.co.real_logic.sbe.ir.Ir;
import uk.co.real_logic.sbe.json.JsonPrinter;
import uk.co.real_logic.sbe.xml.IrGenerator;
import uk.co.real_logic.sbe.xml.MessageSchema;
import uk.co.real_logic.sbe.xml.ParserOptions;
import uk.co.real_logic.sbe.xml.XmlSchemaParser;

public final class JsonReference
{
    public static void main(final String[] args) throws Exception
    {
        final boolean check = args.length == 2 && args[0].equals("--check");
        if (args.length != (check ? 2 : 1))
        {
            System.err.println("usage: JsonReference [--check] <repo root>");
            System.exit(2);
        }
        final Path root = Path.of(args[args.length - 1]);
        final Path dir = root.resolve("sbe/inspect/tests/sbe_tool_json");
        final List<String> lines = Files.readAllLines(dir.resolve("cases.tsv"), StandardCharsets.UTF_8);

        int cases = 0;
        int stale = 0;
        for (final String line : lines)
        {
            if (line.isBlank() || line.startsWith("#"))
            {
                continue;
            }
            final String[] fields = line.split("\t");
            if (fields.length != 3)
            {
                throw new IllegalArgumentException("malformed cases.tsv line: " + line);
            }
            final String json = print(root.resolve(fields[1]), root.resolve(fields[2])) + "\n";
            final Path out = dir.resolve(fields[0] + ".json");
            cases++;
            if (!check)
            {
                Files.writeString(out, json, StandardCharsets.UTF_8);
            }
            else if (!Files.exists(out) || !Files.readString(out, StandardCharsets.UTF_8).equals(json))
            {
                stale++;
                System.err.println("difference: " + root.relativize(out));
                System.err.println("--- sbe-tool JsonPrinter now prints ---");
                System.err.print(json);
            }
        }
        if (stale > 0)
        {
            System.err.println("error: " + stale + " of " + cases + " JsonPrinter references are stale");
            System.exit(1);
        }
        System.out.println((check ? "ok: " : "wrote: ") + cases + " JsonPrinter references");
    }

    private static String print(final Path schemaPath, final Path messagePath) throws Exception
    {
        final MessageSchema schema;
        try (InputStream in = new BufferedInputStream(Files.newInputStream(schemaPath)))
        {
            // The system id and xIncludeAware resolve the schema's includes, as SbeTool does.
            final InputSource source = new InputSource(in);
            source.setSystemId(schemaPath.toUri().toString());
            schema = XmlSchemaParser.parse(
                source, ParserOptions.builder().stopOnError(true).xIncludeAware(true).build());
        }
        final Ir ir = new IrGenerator().generate(schema);
        final byte[] message = Files.readAllBytes(messagePath);
        return new JsonPrinter(ir).print(ByteBuffer.wrap(message));
    }
}
