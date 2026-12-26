// sbe-tool's C++ codecs over the frames of the Rust bench. ARM / COUNT / SAMPLES / BATCH as there.
#include <chrono>
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <string>
#include <type_traits>
#include <vector>
#include "spot/DepthResponse.h"
#include "spot/TradesResponse.h"
#include "spot/ExecutionReportEvent.h"
#include "fut/MDIncrementalRefreshBook46.h"
#include "ord/NewOrderSingle514.h"
#include "fields.h"
#define NI __attribute__((noinline))
typedef std::uint64_t u64;
template<class T> static inline void keep(T &v) { asm volatile("" : : "r,m"(v) : "memory"); }
static inline u64 mix(u64 a, std::string_view v) { return a + v.size() + (v.empty() ? 0 : (unsigned char)v[0]); }
#define OPEN(NS, T, ID, SCHEMA) NS::MessageHeader h(buf, n); if (h.templateId() != ID || h.schemaId() != SCHEMA) return ~0ull; \
  NS::T m; m.wrapForDecode(buf, 8, h.blockLength(), h.version(), n);
NI static u64 exec_read(char *buf, u64 n) { OPEN(spot, ExecutionReportEvent, 603, 3)
  u64 a = exec_cpp(m);
  a = mix(a, m.getSymbolAsStringView()); a = mix(a, m.getClientOrderIdAsStringView()); a = mix(a, m.getOrigClientOrderIdAsStringView());
  a = mix(a, m.getCommissionAssetAsStringView()); a = mix(a, m.getRejectReasonAsStringView()); return mix(a, m.getCounterSymbolAsStringView()); }
NI static u64 depth_read(char *buf, u64 n) { OPEN(spot, DepthResponse, 200, 3)
  u64 a = (u64)m.lastUpdateId() + (u64)m.priceExponent() + (u64)m.qtyExponent();
  auto &b = m.bids(); while (b.hasNext()) { b.next(); a += (u64)b.price() + (u64)b.qty(); }
  auto &s = m.asks(); while (s.hasNext()) { s.next(); a += (u64)s.price() + (u64)s.qty(); }
  return a; }
NI static u64 trades_read(char *buf, u64 n) { OPEN(spot, TradesResponse, 201, 3)
  u64 a = (u64)m.priceExponent() + (u64)m.qtyExponent();
  auto &t = m.trades(); while (t.hasNext()) { t.next(); a += (u64)t.id() + (u64)t.price() + (u64)t.qty() + (u64)t.quoteQty() + (u64)t.time() + (u64)t.isBuyerMaker() + (u64)t.isBestMatch(); }
  return a; }
NI static u64 fbook_read(char *buf, u64 n) { OPEN(fut, MDIncrementalRefreshBook46, 46, 1)
  u64 a = (u64)m.transactTime() + (u64)m.matchEventIndicator().rawValue();
  auto &e = m.noMDEntries(); while (e.hasNext()) { e.next(); a += md_cpp(e); }
  auto &o = m.noOrderIDEntries(); while (o.hasNext()) { o.next(); a += oid_cpp(o); }
  return a; }
NI static u64 dup_depth(char *buf, u64 n, u64 &last) { OPEN(spot, DepthResponse, 200, 3)
  u64 id = (u64)m.lastUpdateId(); if (id <= last) return 0; last = id; return 1; }
NI static u64 order_write(char *buf, u64 n, const OrderSrc &s) { ord::NewOrderSingle514 m; m.wrapAndApplyHeader(buf, 0, n); order_cpp(m, s); return 8 + m.encodedLength(); }
static const char *env(const char *k) { return std::getenv(k); }
template<class F> static void arm(const char *name, F op) {
  if (env("ARM") && std::string(env("ARM")) != name) return;
  if (env("COUNT")) { for (long i = 0, c = std::atol(env("COUNT")); i < c; i++) { u64 v = op(); keep(v); } std::printf("ran %s\n", name); return; }
  long samples = env("SAMPLES") ? std::atol(env("SAMPLES")) : 50000, batch = env("BATCH") ? std::atol(env("BATCH")) : 1000;
  for (int i = 0; i < 200000; i++) { u64 v = op(); keep(v); }
  std::vector<double> ns(samples);
  for (auto &x : ns) { auto t = std::chrono::steady_clock::now(); for (long i = 0; i < batch; i++) { u64 v = op(); keep(v); }
    x = std::chrono::duration<double, std::nano>(std::chrono::steady_clock::now() - t).count() / batch; }
  std::sort(ns.begin(), ns.end());
  auto q = [&](double p) { return ns[std::min(ns.size() - 1, (size_t)(ns.size() * p))]; };
  std::printf("%s\t%ld\t%.3f\t%.3f\t%.3f\t%.3f\t%.3f\n", name, samples * batch, ns[0], q(.5), q(.99), q(.9999), ns.back());
}
#ifndef SUFFIX
#define SUFFIX "cpp"
#endif
template<size_t N, class F> static void dec(const char *name, const unsigned char (&f)[N], u64 sum, F fn) {
  std::vector<char> b(f, f + N); if (fn(b.data(), N) != sum) { std::fprintf(stderr, "%s: wrong sum\n", name); std::exit(1); }
  char *p = b.data(); arm(name, [&] { keep(p); return fn(p, N); });
}
int main() {
  dec("exec/read_all/" SUFFIX, EXEC, EXEC_SUM, exec_read);
  dec("depth/read/" SUFFIX, DEPTH, DEPTH_SUM, depth_read);
  dec("trades/read/" SUFFIX, TRADES, TRADES_SUM, trades_read);
  dec("fbook/read/" SUFFIX, FBOOK, FBOOK_SUM, fbook_read);
  std::vector<char> d(DEPTH, DEPTH + sizeof DEPTH); u64 last = ~0ull; char *p = d.data();
  arm("dup/depth/" SUFFIX, [&] { keep(p); keep(last); return dup_depth(p, sizeof DEPTH, last); });
  OrderSrc s = order_src(); std::vector<char> o(sizeof ORDER); char *w = o.data();
  if (order_write(w, o.size(), s) != sizeof ORDER || std::memcmp(w, ORDER, sizeof ORDER)) { std::fprintf(stderr, "order: wrong bytes\n"); return 1; }
  const OrderSrc *sp = &s; arm("order/write/" SUFFIX, [&] { keep(w); keep(sp); return order_write(w, o.size(), *sp); });
}
