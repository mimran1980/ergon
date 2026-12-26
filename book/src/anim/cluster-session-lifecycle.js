// Cluster client session: connect, keep alive, fail over, close.
//
// Sources:
//   cluster/src/state.rs         SessionState: Connected, AwaitingNewLeader, PendingClose, Closed
//   cluster/src/client.rs       keep_alive_interval_ms = (message_timeout / 4).clamp(50, 1000)
//   cluster/src/client.rs      note_session_fragment tracks the latest term and close source
//   cluster/src/client.rs      dispatch_polled consumes the failing message and defers later messages
//   cluster/src/client.rs      ConnectAttempt::offer lands the connect request once, then only a challenge response
//   cluster/src/client.rs      ConnectAttempt::on_challenge mints a new correlation id
//   cluster/src/client.rs      unconnected starts in Closed with session id -1
//   cluster/src/client.rs      AsyncClusterConnect::poll shares one deadline across transport adds and handshake
//   cluster/src/client.rs      poll_response handles redirects; finish gives the Connected client
//   cluster/src/client.rs     send_keep_alive uses a 24-byte stack buffer and up to three offers
//   cluster/src/client.rs     keep_alive_if_due sends only while Connected
//   cluster/src/client.rs     close attempts a SessionCloseRequest if the session and ingress are connected
//   cluster/src/client.rs      apply_ingress_failure moves to PendingClose on MaxPositionExceeded
//   cluster/src/config.rs       message_timeout_ms default 5000, so the keep-alive interval is 1000 ms
//   cluster/src/client.rs     apply_polled closes directly if CLOSED matches the latest leader
//   cluster/src/client.rs     on_new_leader_event queues ingress, binds egress and restarts the clock
//   cluster/src/client.rs     poll_pending_ingress adopts connected ingress within the deadline with egress open
//   cluster/src/client.rs     poll_state uses message_timeout for pending ingress, new_leader_timeout otherwise
//   cluster/src/client.rs     apply_state_transition handles leader loss, timeouts and PendingClose
//   cluster/src/protocol.rs     conclude_new_leader_timeout_ms uses the setting or twice the leader heartbeat
//   cluster/src/protocol.rs     ingress_failure_state maps NotConnected/Closed to AwaitingNewLeader
//   cluster/src/poller.rs       parse_event; parse_leader_endpoint picks leader_member_id
//   cluster/src/fragment.rs     Fragment: SessionEvent, NewLeader, Challenge
//   cluster/src/endpoints.rs    parse_ingress_endpoints: "id=host:port,..." ordered by member id
//   cluster/schemas/aeron-cluster-codecs.xml  SessionKeepAlive: 8-byte SBE header + two int64 (16-byte block)
// Endpoints (m0:9002 ...) and the S / T / T' field values are illustrative.
// Timeouts are configuration and are shown symbolically; this book records no
// cluster timings, so none are shown.
Anim.register('cluster-session-lifecycle', (stage, api) => {
  const el = api.el;
  const WIDE = { W: 400, CW: 104, MW: 112, f: 1 };
  const NARROW = { W: 300, CW: 84, MW: 96, f: 1 };
  const STATES = [
    ['connected', ['Connected']],
    ['awaiting', ['Awaiting', 'NewLeader']],
    ['pending', ['Pending', 'Close']],
    ['closed', ['Closed']],
  ];
  const H = 292;
  const MY = [44, 90, 136]; // member box tops
  const MH = 38;
  const IN_Y = 84; // client ingress port
  const OUT_Y = 140; // client egress port

  let g;
  let svg;
  let r; // drawn parts

  const px = (n) => Math.round(n * g.f * 10) / 10;

  function text(x, y, size, cls, value, parent, anchor) {
    return el('text', { x, y, 'font-size': px(size), class: cls || '', 'text-anchor': anchor || 'start' }, parent || svg, value);
  }

  function build(narrow) {
    g = narrow ? NARROW : WIDE;
    const { W, CW, MW } = g;
    const MX = W - MW;
    stage.textContent = '';
    svg = api.svg(W, H, 'Cluster client session: three members, the client ingress and egress, and its session state');
    r = { members: [], pills: [], MX };

    r.lane = text(0, 13, 12, 'ea-strong', '');
    r.call = text(0, 28, 10, 'ea-mono', '');

    // Client with its two Aeron endpoints.
    el('rect', { x: 0, y: 50, width: CW, height: 116, rx: 4, class: 'ea-box' }, svg);
    text(8, 66, 11, 'ea-strong', 'client');
    r.inPort = el('rect', { x: 6, y: IN_Y - 11, width: CW - 12, height: 22, rx: 3, class: 'ea-k5' }, svg);
    text(CW / 2, IN_Y + 4, 9, 'ea-mono', 'ingress pub', svg, 'middle');
    r.outPort = el('rect', { x: 6, y: OUT_Y - 11, width: CW - 12, height: 22, rx: 3, class: 'ea-k4' }, svg);
    text(CW / 2, OUT_Y + 4, 9, 'ea-mono', 'egress sub', svg, 'middle');
    text(CW / 2, 108, 8, 'ea-muted', 'one Aeron client', svg, 'middle');

    // Wires: ingress (client -> leader), pending ingress, egress (member -> client).
    r.inWire = el('line', { 'stroke-width': 2, stroke: 'var(--ea-c5)' }, svg);
    r.pendWire = el('line', { 'stroke-width': 2, stroke: 'var(--ea-c5)', 'stroke-dasharray': '4 3' }, svg);
    r.outWire = el('line', { 'stroke-width': 2, stroke: 'var(--ea-c4)' }, svg);

    for (let i = 0; i < 3; i += 1) {
      const y = MY[i];
      const m = {};
      m.rect = el('rect', { x: MX, y, width: MW, height: MH, rx: 4, class: 'ea-box' }, svg);
      text(MX + 7, y + 15, 10, 'ea-strong', `member ${i}`);
      m.role = text(MX + 7, y + 30, 9, '', '');
      m.cross = el('path', {
        d: `M${MX + MW - 22} ${y + 10} l12 18 M${MX + MW - 10} ${y + 10} l-12 18`,
        stroke: 'var(--ea-c2)', 'stroke-width': 3, fill: 'none',
      }, svg);
      r.members.push(m);
    }

    // The message in flight.
    r.token = el('g', {}, svg);
    r.tokenRect = el('rect', { x: -31, y: -9, width: 62, height: 18, rx: 9 }, r.token);
    r.tokenText = text(0, 3.5, 8.5, 'ea-mono ea-strong', '', r.token, 'middle');

    r.wire = text(0, 186, 9, 'ea-mono', '');
    r.fields = text(0, 202, 10, 'ea-mono', '');

    // SessionState pills.
    text(0, 222, 9, 'ea-muted', 'SessionState');
    const pw = W / 4 - 4;
    STATES.forEach(([key, lines], i) => {
      const x = i * (W / 4);
      const rect = el('rect', { x, y: 227, width: pw, height: 28, rx: 5, class: 'ea-box' }, svg);
      lines.forEach((line, j) => {
        const y = lines.length === 1 ? 245 : 238.5 + j * 11;
        text(x + pw / 2, y, 9.5, '', line, svg, 'middle');
      });
      r.pills.push({ key, rect });
    });

    // Deadline bar: a clock running against a timeout (length not to scale).
    r.dlLabel = text(0, 270, 9, 'ea-mono', '');
    r.dlTrack = el('rect', { x: 0, y: 276, width: W, height: 8, rx: 3, class: 'ea-box' }, svg);
    r.dlFill = el('rect', { x: 0, y: 276, width: W, height: 8, rx: 3, class: 'ea-k1' }, svg);
    r.dlFill.style.transformOrigin = '0 280px';
    r.ticks = el('g', {}, svg);
    // Default keep-alive interval: 1000 ms ticks over the default 5000 ms message_timeout.
    for (let k = 1; k <= 5; k += 1) {
      el('line', { x1: (W * k) / 5 - 1, x2: (W * k) / 5 - 1, y1: 273, y2: 287, stroke: 'var(--ea-c5)', 'stroke-width': 2 }, r.ticks);
    }
  }

  // Local highlight: ea-hot's 0.6 fill makes labels on these boxes hard to
  // read on coal/navy/ayu, so outline in the text colour with a lighter fill.
  function mark(node, on) {
    node.style.stroke = on ? 'var(--fg)' : '';
    node.style.strokeWidth = on ? '2.5' : '';
    node.style.fillOpacity = on ? '0.38' : '';
  }

  function memberMid(i) {
    return MY[i] + MH / 2;
  }

  function setLine(line, x1, y1, x2, y2) {
    if (x1 === undefined) {
      line.classList.add('ea-hidden');
      return;
    }
    line.classList.remove('ea-hidden');
    line.setAttribute('x1', x1);
    line.setAttribute('y1', y1);
    line.setAttribute('x2', x2);
    line.setAttribute('y2', y2);
  }

  function moveToken(tok) {
    const t = r.token;
    if (!tok) {
      t.classList.add('ea-hidden');
      return;
    }
    t.classList.remove('ea-hidden');
    r.tokenRect.setAttribute('class', tok.dir === 'in' ? 'ea-k5' : 'ea-k4');
    mark(r.tokenRect, true);
    r.tokenText.textContent = tok.label;
    const a = { x: g.CW + 36, y: tok.dir === 'in' ? IN_Y : OUT_Y };
    const b = { x: r.MX - 36, y: memberMid(tok.member) };
    const [from, to] = tok.dir === 'in' ? [a, b] : [b, a];
    // Jump to the sender, then glide to the receiver (reduced motion: the
    // stylesheet's transition:none !important makes this a jump to the end).
    t.style.transition = 'none';
    t.style.transform = `translate(${from.x}px, ${from.y}px)`;
    t.getBoundingClientRect();
    t.style.transition = 'transform 1.1s ease-in-out, opacity 0.35s';
    t.style.transform = `translate(${to.x}px, ${to.y}px)`;
  }

  function runDeadline(dl) {
    const fill = r.dlFill;
    const show = Boolean(dl);
    for (const n of [r.dlLabel, r.dlTrack, fill]) n.classList.toggle('ea-hidden', !show);
    r.ticks.classList.toggle('ea-hidden', !(dl && dl.ticks));
    if (!dl) return;
    r.dlLabel.textContent = dl.label;
    fill.style.transition = 'none';
    fill.style.transform = `scaleX(${dl.from})`;
    fill.getBoundingClientRect();
    fill.style.transition = 'transform 2.4s linear';
    fill.style.transform = `scaleX(${dl.to})`;
  }

  function render(s) {
    r.lane.textContent = s.lane;
    r.call.textContent = s.call;
    r.members.forEach((m, i) => {
      const dead = s.dead === i;
      const leader = s.leader === i;
      m.rect.setAttribute('class', dead ? 'ea-k2' : leader ? 'ea-k1' : 'ea-box');
      mark(m.rect, s.hotMember === i);
      m.role.textContent = dead ? 'down' : leader ? 'leader' : 'follower';
      m.role.setAttribute('class', leader && !dead ? 'ea-strong' : 'ea-muted');
      m.cross.classList.toggle('ea-hidden', !dead);
    });
    const xIn = g.CW;
    const xM = r.MX;
    if (s.ingressTo === null) setLine(r.inWire);
    else setLine(r.inWire, xIn, IN_Y, xM, memberMid(s.ingressTo));
    // The old leader's publication lingers, unconnected, until the swap.
    r.inWire.style.opacity = s.dead !== null && s.ingressTo === s.dead ? '0.3' : '';
    if (s.pendingTo === undefined) setLine(r.pendWire);
    else setLine(r.pendWire, xIn, IN_Y + 4, xM, memberMid(s.pendingTo) + 4);
    if (s.egressFrom === null) setLine(r.outWire);
    else setLine(r.outWire, xM, memberMid(s.egressFrom) + 6, xIn, OUT_Y);
    r.inWire.setAttribute('stroke-width', s.hotWire === 'in' ? 4 : 2);
    mark(r.inPort, s.hotWire === 'in' || (s.token && s.token.dir === 'in'));
    mark(r.outPort, Boolean(s.token && s.token.dir === 'out'));
    r.wire.textContent = s.wire || '';
    r.fields.textContent = s.fields;
    r.fields.setAttribute('class', s.fieldsChanged ? 'ea-mono ea-strong' : 'ea-mono ea-muted');
    for (const p of r.pills) {
      const on = p.key === s.state;
      p.rect.setAttribute('class', on ? STATE_CLS[p.key] : 'ea-box');
      mark(p.rect, on);
    }
    moveToken(s.token);
    runDeadline(s.deadline);
  }

  const STATE_CLS = { connected: 'ea-k3', awaiting: 'ea-k5', pending: 'ea-k4', closed: 'ea-k2' };
  const ENDPOINTS = '0=m0:9002,1=m1:9002,2=m2:9002';
  const F0 = 'session -1 · term -1 · leader -1';
  const F1 = 'session S · term T · leader 0';
  const F2 = "session S · term T' · leader 1";
  const MT = 'message_timeout';
  const NLT = 'new_leader_timeout';

  const states = [
    {
      ms: 6000, lane: 'Three members, one client', call: 'AeronCluster::connect(&builder, aeron_dir)',
      leader: 0, ingressTo: 0, egressFrom: 0, state: 'closed', fields: F0,
      caption: 'The client owns one ingress publication, to the leader, and one egress subscription, where the leader\'s replies arrive. Until the handshake succeeds the client is Closed with session id -1. Member 0 leads. (With ingress_endpoints set, connect adds a publication to every member and keeps only the leader\'s.)',
    },
    {
      ms: 5000, lane: '1 · Connect request', call: 'attempt.offer(&ingress)',
      leader: 0, ingressTo: 0, egressFrom: 0, state: 'closed', fields: F0, hotMember: 0,
      token: { dir: 'in', member: 0, label: 'Connect' }, wire: 'SessionConnectRequest(correlation C1)',
      deadline: { label: `connect deadline: ${MT}`, from: 0, to: 0.3 },
      caption: 'connect() resolves the egress response channel, mints correlation id C1 and offers a SessionConnectRequest until it lands once. The transport adds, the handshake and redirects share one message_timeout.',
    },
    {
      ms: 4500, lane: '1 · Challenge (if authenticating)', call: 'HandshakeEvent::Challenge',
      leader: 0, ingressTo: 0, egressFrom: 0, state: 'closed', fields: F0,
      token: { dir: 'out', member: 0, label: 'Challenge' }, wire: 'Challenge(correlation C1, session S)',
      deadline: { label: `connect deadline: ${MT}`, from: 0.3, to: 0.5 },
      caption: 'An authenticator may answer with a Challenge on egress. The client acts only on events that echo its current correlation id; anything else is ignored.',
    },
    {
      ms: 4500, lane: '1 · Challenge response', call: 'attempt.offer(&ingress)',
      leader: 0, ingressTo: 0, egressFrom: 0, state: 'closed', fields: F0, hotMember: 0,
      token: { dir: 'in', member: 0, label: 'Response' }, wire: 'ChallengeResponse(correlation C2, session S)',
      deadline: { label: `connect deadline: ${MT}`, from: 0.5, to: 0.65 },
      caption: 'on_challenge mints a fresh correlation id, C2, and encodes a ChallengeResponse with the credentials. The original connect request is never offered again.',
    },
    {
      ms: 6000, lane: '1 · Session open', call: 'HandshakeEvent::Established',
      leader: 0, ingressTo: 0, egressFrom: 0, state: 'connected', fields: F1, fieldsChanged: true,
      token: { dir: 'out', member: 0, label: 'OK' }, wire: 'SessionEvent(OK, correlation C2)',
      caption: 'SessionEvent(OK) echoing C2: the client stores session id, term and leader, binds the egress image that delivered it, and fixes new_leader_timeout (the configured value, else twice the leader heartbeat in the OK). State: Connected.',
    },
    {
      ms: 6500, lane: '2 · Keep alive', call: 'client.keep_alive_if_due()',
      leader: 0, ingressTo: 0, egressFrom: 0, state: 'connected', fields: F1, hotMember: 0, hotWire: 'in',
      token: { dir: 'in', member: 0, label: 'KeepAlive' }, wire: 'SessionKeepAlive(term T, session S): 24 bytes',
      deadline: { label: 'default message_timeout 5 s: keep-alive every 1 s', from: 0, to: 1, ticks: true },
      caption: 'poll() never sends keep-alives: call keep_alive_if_due() from the same loop. While Connected and the interval (message_timeout/4, clamped to 50-1000 ms: 1000 ms with the default 5 s, as the ticks show) has passed, it offers a 24-byte SessionKeepAlive from a stack buffer, up to 3 tries if back-pressured. Otherwise it is one clock read and a compare; keep_alive_if_due_at(now) takes your loop\'s time instead. A retryable error from either is back pressure or a lost leader, not the end: keep polling.',
    },
    {
      ms: 6500, lane: '3 · Leader lost', call: 'client.poll(&mut listener, limit)',
      leader: null, dead: 0, ingressTo: 0, egressFrom: null, state: 'awaiting', fields: F1,
      deadline: { label: `awaiting_leader_since -> ${NLT}`, from: 0, to: 0.45 },
      caption: 'Member 0 dies. The next poll sees the bound egress image close and moves to AwaitingNewLeader, starting a clock; an offer refused NotConnected or Closed does the same. The old publication stays, unconnected. Keep-alives stop and offer() returns NotConnected. With no NewLeaderEvent before new_leader_timeout, poll returns Disconnected and the session is Closed.',
    },
    {
      ms: 6500, lane: '4 · NewLeaderEvent', call: 'Fragment::NewLeader { leader_member_id: 1, .. }',
      leader: 1, dead: 0, ingressTo: 0, egressFrom: 1, state: 'awaiting', fields: F1,
      token: { dir: 'out', member: 1, label: 'NewLeader' }, wire: `term T', leader 1, "${ENDPOINTS}"`,
      deadline: { label: `awaiting_leader_since -> ${NLT}`, from: 0.45, to: 0.6 },
      caption: 'The survivors elect member 1, which sends a NewLeaderEvent with its higher term, member id and the ingress endpoints. The fragment handler records the event. After polling egress, the client applies the highest new term it saw, subject to any accepted close.',
    },
    {
      ms: 7000, lane: '4 · Re-add ingress (same poll)', call: 'parse_leader_endpoint(endpoints, 1)',
      leader: 1, dead: 0, ingressTo: 0, pendingTo: 1, egressFrom: 1, state: 'awaiting',
      fields: `${F1}  (pending: T', 1)`, hotMember: 1, wire: 'picks 1=m1:9002, not the first entry',
      deadline: { label: `restarted: new publication -> ${MT}`, from: 0, to: 0.4 },
      caption: 'The client picks member 1 by id and queues an async ingress add. It binds to the new egress image and starts the message_timeout clock. The active term, leader id and publication stay as they were while the new ingress is pending.',
    },
    {
      ms: 6000, lane: '4 · Connected again', call: 'poll_pending_ingress()',
      leader: 1, dead: 0, ingressTo: 1, egressFrom: 1, state: 'connected', fields: F2, fieldsChanged: true, hotWire: 'in',
      caption: 'A later poll adopts the connected ingress before message_timeout expires while the new egress image is open. The session returns to Connected with term T\' and leader 1. If the deadline expires with ingress still pending and egress open, poll returns Disconnected and closes the session. If egress closes while ingress is pending, the client drops that ingress and starts a fresh new_leader_timeout wait.',
    },
    {
      ms: 6000, lane: '5 · Cluster closes the session', call: 'client.poll(..)  // apply_polled',
      leader: 1, dead: 0, ingressTo: 1, egressFrom: 1, state: 'closed', fields: F2,
      token: { dir: 'out', member: 1, label: 'CLOSED' }, wire: 'SessionEvent(CLOSED, session S)',
      caption: 'An accepted SessionEvent(CLOSED) closes the session directly and clears pending ingress. A newer term can close the session before its NewLeaderEvent. A close in the tracked term must match the tracked egress image when known. A higher-term NewLeaderEvent later in the same poll supersedes the close.',
    },
    {
      ms: 7000, lane: '5 · Closed', call: 'client.poll(..)  // later poll returns 0',
      leader: 1, dead: 0, ingressTo: 1, egressFrom: null, state: 'closed', fields: F2,
      caption: 'Both poll methods return zero after closure. PendingClose is the state entered after MaxPositionExceeded, and polling advances it to Closed. Calling close() goes directly to Closed and attempts a SessionCloseRequest up to three times when both session and ingress are connected. Dropping the client releases its publication and subscription.',
    },
    {
      ms: 8000, lane: 'Takeaway', call: 'Connected sends; the other states wait',
      leader: 1, dead: 0, ingressTo: 1, egressFrom: 1, state: null, fields: F2,
      wire: '+32 B a message · keep-alive 24 B · no heap',
      caption: 'Each application message carries a 32-byte session header. While awaiting a new leader, offers return NotConnected. A decode or callback error consumes the failing egress message and leaves later messages for another poll. Once the session closes, later polls return zero.',
    },
  ];
  for (const s of states) if (s.dead === undefined) s.dead = null;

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
