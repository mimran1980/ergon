// HA order book: the LeadershipAwareBook never serves a stale price.
//
// Sources:
//   samples/cluster-ha-orderbook/src/ha_book.rs:34   StaleReason: NotReady, SessionLost
//   samples/cluster-ha-orderbook/src/ha_book.rs:43   RejectReason: SessionDown, StaleEpoch, OldSequence
//   samples/cluster-ha-orderbook/src/ha_book.rs:96   stale_reason() is None while serving
//   samples/cluster-ha-orderbook/src/ha_book.rs:108  live_image() is None unless serving; frozen_image() at :118 always
//   samples/cluster-ha-orderbook/src/ha_book.rs:127  on_session_up: session up, min_epoch = max(min_epoch, epoch)
//   samples/cluster-ha-orderbook/src/ha_book.rs:143  on_session_lost: session down, serving = false, image kept
//   samples/cluster-ha-orderbook/src/ha_book.rs:150  apply: session up? epoch >= min_epoch? newer within the epoch?
//   samples/cluster-ha-orderbook/src/ha_book.rs:177  Applied { missed }: a gap is counted, never refused
//   samples/cluster-ha-orderbook/src/follower.rs:47  a loss is counted; :53 applied, rejected and missed
//   samples/cluster-ha-orderbook/src/follower.rs:71  on_app_payload: the epoch comes from the message
//   samples/cluster-ha-orderbook/tests/ha_offline_pipeline.rs:121  a gap applies the image and counts missed
//   samples/cluster-ha-orderbook/tests/ha_offline_pipeline.rs:142  loss, late old-epoch images, recovery
//   samples/cluster-ha-orderbook/tests/ha_kill_leader.rs:211       prices 5.00/5.01 before; :285 5.10/5.09/5.11 after
//   samples/cluster-ha-orderbook/src/publish.rs:147  publish_snapshot: the leader sends whole L2 books
// Epochs, sequences and the levels of seq 11 and 14 are illustrative; every
// outcome follows ha_book.rs. Costs are read from the code, not timings: the
// book records no timings for this sample.
Anim.register('ha-book-never-stale', (stage, api) => {
  const el = api.el;
  const WIDE = {
    W: 420, callFont: 11, outFont: 10, bw: 196, sx: 210, sy: 40, sw: 210,
    py: 40, bh: 134, sh: 134, cy: 190, cw: 101, cg: 5.3, fy: 242, H: 274, foot2: false,
  };
  const NARROW = {
    W: 300, callFont: 9.5, outFont: 8, bw: 300, sx: 0, sy: 164, sw: 300,
    py: 40, bh: 116, sh: 134, cy: 316, cw: 72, cg: 4, fy: 368, H: 416, foot2: true,
  };

  let g;
  let svg;
  let callText;
  let outText;
  let image;
  let rows;
  let stamp;
  let fields;
  let checks;
  let checkHead;
  let counterText;
  let costText;

  const price = (m) => (m / 100).toFixed(2);
  // Local, not in anim.js: ea-hot's 0.6 fill hides light text on dark themes,
  // so highlights keep its heavy outline with a lighter fill.
  function mark(rect, cls) {
    rect.setAttribute('class', cls);
    rect.style.fillOpacity = /\bea-hot\b/.test(cls) ? '0.32' : '';
  }

  function panel(x, y, w, h, title) {
    el('rect', { x, y, width: w, height: h, rx: 4, class: 'ea-box' }, svg);
    el('text', { x: x + 6, y: y + 13, 'font-size': 10, class: 'ea-strong' }, svg, title);
  }

  function build(narrow) {
    g = narrow ? NARROW : WIDE;
    stage.textContent = '';
    svg = api.svg(g.W, g.H, 'HA order book image beside its LeadershipAwareBook state and apply checks');
    callText = el('text', { x: 0, y: 13, 'font-size': g.callFont, class: 'ea-mono ea-strong' }, svg, '');
    outText = el('text', { x: 0, y: 28, 'font-size': g.outFont, class: 'ea-mono' }, svg, '');

    // Book image: asks above bids, two rows each, as a price ladder.
    panel(0, g.py, g.bw, g.bh, 'L2Snapshot');
    el('text', { x: g.bw - 6, y: g.py + 13, 'font-size': 8.5, 'text-anchor': 'end', class: 'ea-muted ea-mono' },
      svg, 'size ×10⁻⁴');
    image = el('g', {}, svg);
    rows = [];
    for (let i = 0; i < 4; i += 1) {
      const y = g.py + 20 + i * 20;
      const side = i < 2 ? 'ask' : 'bid';
      const rect = el('rect', { x: 6, y, width: g.bw - 12, height: 17, rx: 2, class: side === 'ask' ? 'ea-k2' : 'ea-k1' }, image);
      const label = el('text', { x: 12, y: y + 12, 'font-size': 9.5, class: 'ea-strong' }, image, side);
      const px = el('text', { x: g.bw / 2, y: y + 12, 'font-size': 10, 'text-anchor': 'middle', class: 'ea-mono' }, image, '');
      const sz = el('text', { x: g.bw - 12, y: y + 12, 'font-size': 10, 'text-anchor': 'end', class: 'ea-mono' }, image, '');
      rows.push({ rect, label, px, sz, side });
    }
    // Outside the dimmed group so it stays readable.
    stamp = el('text', { x: g.bw / 2, y: g.py + 116 - 8, 'font-size': 9, 'text-anchor': 'middle', class: 'ea-strong' }, svg, '');

    // LeadershipAwareBook state.
    panel(g.sx, g.sy, g.sw, g.sh, 'LeadershipAwareBook');
    fields = {};
    const names = [['up', 'session up'], ['min', 'min_epoch()'], ['image', 'image epoch, seq'],
      ['serving', 'is_serving()'], ['live', 'live_image()'], ['stale', 'stale_reason()']];
    names.forEach(([key, label], i) => {
      const y = g.sy + 18 + i * 19;
      const rect = el('rect', { x: g.sx + 4, y, width: g.sw - 8, height: 17, rx: 2, fill: 'none', stroke: 'none' }, svg);
      el('text', { x: g.sx + 9, y: y + 12, 'font-size': 9, class: 'ea-muted ea-mono' }, svg, label);
      const value = el('text', { x: g.sx + g.sw - 9, y: y + 12, 'font-size': 9.5, 'text-anchor': 'end', class: 'ea-mono ea-strong' }, svg, '');
      fields[key] = { rect, value };
    });

    // apply's checks, in code order, then the result.
    checkHead = el('text', { x: 0, y: g.cy - 4, 'font-size': 9, class: 'ea-muted' }, svg, '');
    checks = [0, 1, 2, 3].map((i) => {
      const x = i * (g.cw + g.cg);
      const rect = el('rect', { x, y: g.cy, width: g.cw, height: 36, rx: 3, class: 'ea-box' }, svg);
      const top = el('text', { x: x + g.cw / 2, y: g.cy + 14, 'font-size': g.foot2 ? 8.5 : 9.5, 'text-anchor': 'middle', class: 'ea-mono' }, svg, '');
      const bottom = el('text', { x: x + g.cw / 2, y: g.cy + 29, 'font-size': 9.5, 'text-anchor': 'middle', class: 'ea-strong' }, svg, '');
      return { rect, top, bottom };
    });

    counterText = [el('text', { x: 0, y: g.fy, 'font-size': 9.5, class: 'ea-mono' }, svg, '')];
    if (g.foot2) counterText.push(el('text', { x: 0, y: g.fy + 14, 'font-size': 9.5, class: 'ea-mono' }, svg, ''));
    costText = el('text', { x: 0, y: g.fy + (g.foot2 ? 32 : 18), 'font-size': g.foot2 ? 8.5 : 9.5, class: 'ea-muted' }, svg, '');
  }

  function render(s) {
    callText.textContent = s.call;
    outText.textContent = s.out ? `→ ${s.out}` : '';
    const ladder = [s.asks[1], s.asks[0], s.bids[0], s.bids[1]];
    rows.forEach((r, i) => {
      const lvl = ladder[i];
      r.label.classList.toggle('ea-hidden', !lvl);
      r.px.textContent = lvl ? price(lvl[0]) : '';
      r.sz.textContent = lvl ? String(lvl[1]) : '';
      const hot = s.replaced && lvl !== undefined;
      mark(r.rect, `${r.side === 'ask' ? 'ea-k2' : 'ea-k1'}${hot ? ' ea-hot' : ''}${lvl ? '' : ' ea-hidden'}`);
      if (hot) r.rect.style.setProperty('--d', String(i));
    });
    const empty = s.asks.length === 0 && s.bids.length === 0;
    image.style.opacity = s.serving ? '1' : '0.3';
    stamp.textContent = s.serving || empty ? '' : 'frozen_image() only: not live';

    const values = {
      up: s.up ? 'true' : 'false',
      min: s.min === null ? 'i64::MIN' : String(s.min),
      image: s.seq === null ? 'None' : `${s.epoch}, ${s.seq}`,
      serving: s.serving ? 'true' : 'false',
      live: s.serving ? 'Some(&image)' : 'None',
      stale: s.serving ? 'None' : `Some(${s.stale})`,
    };
    for (const [key, f] of Object.entries(fields)) {
      f.value.textContent = values[key];
      const hot = (s.changed || []).includes(key);
      mark(f.rect, hot ? 'ea-k5 ea-hot' : '');
      if (!hot) { f.rect.setAttribute('fill', 'none'); f.rect.setAttribute('stroke', 'none'); }
      else { f.rect.removeAttribute('fill'); f.rect.removeAttribute('stroke'); }
    }

    checkHead.textContent = s.checks ? 'apply checks, in order:' : 'No apply checks run on this step:';
    const labels = ['session up?', `epoch ≥ ${s.checkMin ?? 'min'}?`, `seq > ${s.checkSeq ?? 'last'}?`, 'result'];
    checks.forEach((c, i) => {
      c.top.textContent = labels[i];
      const r = (s.checks || [])[i];
      // pass = green dashed outline, fail = purple fill + ✗; the text carries it too.
      let cls = 'ea-box';
      let text = '–';
      if (r === 'pass') { cls = 'ea-box ea-ok'; text = '✓ yes'; }
      else if (r === 'fail') { cls = 'ea-k4 ea-hot'; text = '✗ no'; }
      else if (typeof r === 'string') { cls = r.startsWith('✗') ? 'ea-k4 ea-hot' : 'ea-k3 ea-hot'; text = r; }
      mark(c.rect, cls);
      c.bottom.textContent = text;
    });

    const [ap, rj, ms, ls] = s.counters;
    if (g.foot2) {
      counterText[0].textContent = `applied ${ap} · rejected ${rj}`;
      counterText[1].textContent = `missed ${ms} · losses ${ls}`;
    } else {
      counterText[0].textContent = `BookFollower: applied ${ap} · rejected ${rj} · missed ${ms} · losses ${ls}`;
    }
    costText.textContent = s.cost;
  }

  const A10 = { epoch: 1, seq: 10, bids: [[500, 1]], asks: [[501, 2]] }; // ha_kill_leader.rs:211
  const A11 = { epoch: 1, seq: 11, bids: [[500, 1], [499, 4]], asks: [[501, 2]] };
  const A14 = { epoch: 1, seq: 14, bids: [[500, 2], [499, 4]], asks: [[501, 2], [502, 6]] };
  const B1 = { epoch: 2, seq: 1, bids: [[510, 3], [509, 4]], asks: [[511, 5]] }; // ha_kill_leader.rs:285
  const EMPTY = { epoch: null, seq: null, bids: [], asks: [] };
  const APPLY = 'Two to four compares; the new image moves in, the old one is freed.';
  const states = [
    {
      ms: 4500, call: 'BookFollower::new()', out: '', up: false, min: null, serving: false, stale: 'NotReady', ...EMPTY,
      counters: [0, 0, 0, 0], cost: 'No image yet.',
      caption: 'A follower starts not serving, with the reason NotReady. live_image() is None, so a reader gets no price at all rather than a made-up one.',
    },
    {
      ms: 4500, call: 'follower.on_session_up(1)', out: '', up: true, min: 1, serving: false, stale: 'NotReady', ...EMPTY,
      changed: ['up', 'min'], counters: [0, 0, 0, 0], cost: 'Two field writes.',
      caption: 'The cluster session is connected on leadership term 1. From now on the book takes images of epoch 1 or later. It still has none, so it still serves nothing.',
    },
    {
      ms: 5000, call: 'follower.apply(epoch 1, seq 10, ..)', out: 'Applied { missed: 0 }', up: true, min: 1, serving: true, ...A10, replaced: true,
      checkMin: 1, checks: ['pass', 'pass', null, '✓ apply'], changed: ['image', 'serving', 'live', 'stale'], counters: [1, 0, 0, 0],
      cost: APPLY,
      caption: 'Every frame is a whole L2 book. The session is up and epoch 1 is allowed; there is no earlier image to compare the sequence with. The image goes in and the book serves it: bid 5.00, ask 5.01.',
    },
    {
      ms: 4500, call: 'follower.apply(epoch 1, seq 11, ..)', out: 'Applied { missed: 0 }', up: true, min: 1, serving: true, ...A11, replaced: true,
      checkMin: 1, checkSeq: 10, checks: ['pass', 'pass', 'pass', '✓ apply'], changed: ['image'], counters: [2, 0, 0, 0],
      cost: APPLY,
      caption: 'Seq 11 is newer than seq 10 of the same epoch, so it replaces the image whole. Nothing is merged level by level. A repeated or older sequence would be rejected, and the book would go on serving.',
    },
    {
      ms: 6000, call: 'follower.apply(epoch 1, seq 14, ..)', out: 'Applied { missed: 2 }', up: true, min: 1, serving: true, ...A14, replaced: true,
      checkMin: 1, checkSeq: 11, checks: ['pass', 'pass', 'pass', '✓ missed 2'], changed: ['image'], counters: [3, 0, 2, 0],
      cost: APPLY,
      caption: 'Seq 12 and 13 never arrived. That is no reason to stop: seq 14 is a whole image, and the lost frames held nothing it lacks. The book applies it and reports two missed.',
    },
    {
      ms: 6000, call: 'NewLeader → follower.on_session_lost()', out: '', up: false, min: 1, serving: false, stale: 'SessionLost', ...A14,
      changed: ['up', 'serving', 'live', 'stale'], counters: [3, 0, 2, 1],
      cost: 'Three field writes. The image is kept.',
      caption: 'The leader dies. The caller reports the loss as soon as it sees it, and the book stops serving at once: live_image() is None. The last image, greyed here, is left for frozen_image(), which is for debugging only. Until the session is up again every image is rejected with SessionDown.',
    },
    {
      ms: 5000, call: 'follower.on_session_up(2)', out: '', up: true, min: 2, serving: false, stale: 'SessionLost', ...A14,
      changed: ['up', 'min'], counters: [3, 0, 2, 1], cost: 'min_epoch rises; the held image is below it and stays unserved.',
      caption: 'The client is connected to the new leader, on term 2. That raises min_epoch to 2. A session alone brings no prices: the book waits for an image of the new term.',
    },
    {
      ms: 5500, call: 'follower.apply(epoch 1, seq 15, ..)  // late', out: 'Rejected(StaleEpoch { min_epoch: 2, got: 1 })', up: true, min: 2, serving: false, stale: 'SessionLost', ...A14,
      checkMin: 2, checks: ['pass', 'fail', null, '✗ reject'], counters: [3, 1, 2, 1],
      cost: 'Two compares; nothing written.',
      caption: 'An image from the old leader arrives late. Its epoch is below min_epoch, so it is rejected and changes nothing. It cannot bring the frozen book back to life.',
    },
    {
      ms: 5500, call: 'follower.apply(epoch 2, seq 1, ..)', out: 'Applied { missed: 0 }', up: true, min: 2, serving: true, ...B1, replaced: true,
      checkMin: 2, checks: ['pass', 'pass', null, '✓ apply'], changed: ['image', 'serving', 'live', 'stale'], counters: [4, 1, 2, 1],
      cost: APPLY,
      caption: 'The new leader sends its first image: bids 5.10 and 5.09, ask 5.11, as in the kill-leader test. A new epoch may start at any sequence. It replaces the old image whole, so the 5.00 bid cannot survive the failover. The book serves again.',
    },
    {
      ms: 5500, call: 'follower.apply(epoch 1, seq 16, ..)  // late', out: 'Rejected(StaleEpoch { min_epoch: 2, got: 1 })', up: true, min: 2, serving: true, ...B1,
      checkMin: 2, checks: ['pass', 'fail', null, '✗ reject'], counters: [4, 2, 2, 1],
      cost: 'Two compares; nothing written.',
      caption: 'Another late image from the old term. It is rejected the same way, and the book goes on serving the term-2 image: a stale frame costs nothing but the check.',
    },
    {
      ms: 7000, call: 'The rule the kill-leader test proves', out: 'live_image() is Some only while serving', up: true, min: 2, serving: true, ...B1,
      counters: [4, 2, 2, 1], cost: 'The book has no timings for this sample.',
      caption: 'Why this wins here: a few integer compares per image give a hard rule, no old price after a leader change, and a lost frame needs no resync. When it loses: every frame carries the whole book, so it costs more bytes than deltas, and nothing is served from the loss until the new leader\'s first image.',
    },
  ];

  build(false);
  return {
    steps: states.map((s) => ({ caption: s.caption, ms: s.ms, show: () => render(s) })),
    onResize(width) {
      const narrow = width < 520;
      if (narrow === (g === NARROW)) return false;
      build(narrow);
      return true;
    },
  };
});
