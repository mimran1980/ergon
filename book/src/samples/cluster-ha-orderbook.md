# Cluster HA orderbook

High availability (HA) here means withholding prices while the client recovers.
A level 2 (L2) image gives the whole book by price level. The publisher reserves
space with `try_claim` and sends complete images. Each image carries the
publisher's leadership term (`epoch`) and a `sequence` that orders images
within that term.

The follower accepts an image only while its session is up, only when the
epoch is at least the highest term seen (session terms reported and epochs
already applied), and only when it is newer than
the last image of the same epoch. A rejected frame changes nothing. A
sequence gap within an epoch is applied and counted, because the image is
complete. From the first observed session loss (the client leaves
`Connected`, or `NewLeader` arrives) the book serves nothing until an image
from the new term is accepted, so replays and recovery snapshots delayed
from the old term cannot restore it.

- Offline pipeline (`ha_offline_pipeline`): claim, encode and decode without a
  live cluster, covering replayed old frames, gaps, reconnects and delayed
  recovery snapshots.
- Kill-leader test (`ha_kill_leader`): kills the leader of a three-node Java
  cluster, checks the book is not serving on every poll from the loss to the
  recovery, sends old-term frames through the new leader, and checks they are
  rejected before a new-term snapshot restores the reference image (requires
  the Java harness).
- Refusal test (`ha_refused_for_good`): a closed session and a book too deep for
  one claim are errors, not dropped messages (requires the Java harness).

<div class="ergon-anim" data-anim="ha-book-never-stale" data-title="HA order book: never serve a stale price across a leader change"></div>

*Animation, in words:* a `LeadershipAwareBook` starts not serving
(`NotReady`), and `live_image()` returns `None`. After `on_session_up(1)`,
the image of epoch 1, seq 10 (bid 5.00, ask 5.01) is applied and served. Seq
11 replaces it whole. Seq 14 is applied too, with `Applied { missed: 2 }`:
every frame is a whole image, so the two missing ones held nothing it lacks.
Then the leader dies: `on_session_lost` stops serving at once, `live_image()`
is `None`, and `frozen_image()` keeps the last image for debugging. After
`on_session_up(2)` a late epoch-1 image is
`Rejected(StaleEpoch { min_epoch: 2, got: 1 })` and changes nothing. The first
epoch-2 image (bids 5.10 and 5.09, ask 5.11, as in the kill-leader test)
replaces the old one and serving starts again. Another late epoch-1 image is
rejected the same way, and the book goes on serving. On the wire path
`BookFollower::on_app_payload` decodes the payload and applies the same rules:
the epoch comes from the message. Epochs, sequences and the levels before the
failover are illustrative; the outcomes follow `ha_book.rs`. This sample has no
recorded timings.

The book never works out by itself that the session is lost. The caller tells
it, as soon as the client leaves `Connected` or `on_new_leader` runs, and
calls `on_session_up` with `leadership_term_id()` once the client is
`Connected` again. `poll_once` in the kill-leader test shows both.

`publish_snapshot` returns `Dropped` when the cluster refuses an image for now
(back pressure, or no leader): the next image carries everything the dropped
one did. It returns an error for a refusal that will not clear, such as a
closed session or a book too deep for one claim. Connect again, or send a
shallower book.

Source: [`samples/cluster-ha-orderbook/src/`](https://github.com/mimran1980/ergon/tree/main/samples/cluster-ha-orderbook/src)

```sh
# Service-free
cargo test --manifest-path samples/cluster-ha-orderbook/Cargo.toml \
  --lib --test ha_offline_pipeline

# Full harness (needs Java)
just fetch-aeron-jars
cargo test --manifest-path samples/cluster-ha-orderbook/Cargo.toml \
  --features test-harness
```
