// sbe-tool's Java codecs over the frames of the Rust bench. ARM / SAMPLES / BATCH as there; time only (a JIT has no fixed instruction count).
import java.util.Arrays;
import org.agrona.concurrent.UnsafeBuffer;

public final class Bench {
  interface Op { long run(); }
  static long sink;
  static final UnsafeBuffer view = new UnsafeBuffer(0, 0);
  static long mix(long a, UnsafeBuffer v) { return a + v.capacity() + (v.capacity() == 0 ? 0 : v.getByte(0) & 0xff); }

  static void arm(String name, Op op) {
    String only = System.getenv("ARM");
    if (only != null && !only.equals(name)) return;
    int samples = Integer.parseInt(System.getenv().getOrDefault("SAMPLES", "50000")), batch = Integer.parseInt(System.getenv().getOrDefault("BATCH", "1000"));
    for (int i = 0; i < 20_000_000; i++) sink += op.run();
    double[] ns = new double[samples];
    for (int s = 0; s < samples; s++) {
      long t = System.nanoTime();
      for (int i = 0; i < batch; i++) sink += op.run();
      ns[s] = (System.nanoTime() - t) / (double) batch;
    }
    Arrays.sort(ns);
    System.out.printf("%s\t%d\t%.3f\t%.3f\t%.3f\t%.3f\t%.3f%n", name, (long) samples * batch, ns[0], ns[samples / 2], ns[(int) (samples * 0.99)], ns[(int) (samples * 0.9999)], ns[samples - 1]);
  }
  static void dec(String name, long sum, Op op) {
    if (op.run() != sum) throw new IllegalStateException(name + ": wrong sum " + op.run() + " for " + sum);
    arm(name, op);
  }
  public static void main(String[] a) {
    { var b = new UnsafeBuffer(Fields.EXEC); var h = new spot.MessageHeaderDecoder(); var m = new spot.ExecutionReportEventDecoder();
      dec("exec/read_all/java", Fields.EXEC_SUM, () -> { m.wrapAndApplyHeader(b, 0, h); long s = Fields.exec(m);
        m.wrapSymbol(view); s = mix(s, view); m.wrapClientOrderId(view); s = mix(s, view); m.wrapOrigClientOrderId(view); s = mix(s, view);
        m.wrapCommissionAsset(view); s = mix(s, view); m.wrapRejectReason(view); s = mix(s, view); m.wrapCounterSymbol(view); return mix(s, view); }); }
    { var b = new UnsafeBuffer(Fields.DEPTH); var h = new spot.MessageHeaderDecoder(); var m = new spot.DepthResponseDecoder();
      dec("depth/read/java", Fields.DEPTH_SUM, () -> { m.wrapAndApplyHeader(b, 0, h); long s = m.lastUpdateId() + m.priceExponent() + m.qtyExponent();
        var g = m.bids(); while (g.hasNext()) { g.next(); s += g.price() + g.qty(); }
        var k = m.asks(); while (k.hasNext()) { k.next(); s += k.price() + k.qty(); } return s; }); }
    { var b = new UnsafeBuffer(Fields.TRADES); var h = new spot.MessageHeaderDecoder(); var m = new spot.TradesResponseDecoder();
      dec("trades/read/java", Fields.TRADES_SUM, () -> { m.wrapAndApplyHeader(b, 0, h); long s = m.priceExponent() + m.qtyExponent();
        var t = m.trades(); while (t.hasNext()) { t.next(); s += t.id() + t.price() + t.qty() + t.quoteQty() + t.time() + t.isBuyerMaker().value() + t.isBestMatch().value(); } return s; }); }
    { var b = new UnsafeBuffer(Fields.FBOOK); var h = new fut.MessageHeaderDecoder(); var m = new fut.MDIncrementalRefreshBook46Decoder();
      dec("fbook/read/java", Fields.FBOOK_SUM, () -> { m.wrapAndApplyHeader(b, 0, h); long s = m.transactTime() + m.matchEventIndicator().getRaw();
        var e = m.noMDEntries(); while (e.hasNext()) { e.next(); s += Fields.md(e); }
        var o = m.noOrderIDEntries(); while (o.hasNext()) { o.next(); s += Fields.oid(o); } return s; }); }
    { var b = new UnsafeBuffer(Fields.ORDER); var h = new ord.MessageHeaderDecoder(); var d = new ord.NewOrderSingle514Decoder(); d.wrapAndApplyHeader(b, 0, h);
      var src = new Fields.Order(d); var out = new UnsafeBuffer(new byte[Fields.ORDER.length]); var he = new ord.MessageHeaderEncoder(); var e = new ord.NewOrderSingle514Encoder();
      Op op = () -> { e.wrapAndApplyHeader(out, 0, he); Fields.order(e, src); return e.encodedLength() + 8; };
      if (op.run() != Fields.ORDER.length || !Arrays.equals(out.byteArray(), Fields.ORDER)) throw new IllegalStateException("order: wrong bytes");
      arm("order/write/java", op); }
    if (sink == 42) System.out.println(sink);
  }
}
