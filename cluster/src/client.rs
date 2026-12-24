//! High-level cluster client: connect, `try_claim`, offer, keep-alive, close.
//!
//! [`AeronCluster`] owns the Aeron transport and runs the SBE session
//! handshake. It is the entry point matching the Java client, built as an
//! experimental prototype on `ergo-aeron`. See
//! [`cluster-test-harness/tests/connect_to_cluster.rs`](https://github.com/mimran1980/ergon/blob/main/cluster-test-harness/tests/connect_to_cluster.rs)
//! for a connect example.
//!
//! On the hot path, [`AeronCluster::try_claim`] writes the `SessionMessageHeader`
//! into the claim with ergo-sbe. Fill the application payload, then call
//! [`ClusterClaim::commit`].

use std::ffi::{CStr, CString};
use std::io::Write;
use std::time::{Duration, Instant};

use ergo_aeron::{
    Aeron, AeronAsyncAddExclusivePublication, AeronAsyncAddSubscription, AeronCError, AeronClaim, AeronContext,
    AeronControlledFragmentClosureAssembler, AeronErrorType, AeronExclusivePublication, AeronImage, AeronOfferError,
    AeronSubscription, IdleStrategy, cformat,
};

use crate::protocol::{self, HandshakeEvent};
use crate::uri;

use crate::codecs::session::{
    AdminRequestEncoder, AdminRequestFixedFields, AdminRequestType, SessionCloseRequestEncoder,
    SessionKeepAliveEncoder, SessionMessageHeaderEncoder,
};
/// [`AeronCluster::keep_alive_if_due`]'s interval: a quarter of
/// `message_timeout`, clamped to [50, 1000] ms.
fn keep_alive_interval_ms(message_timeout_ms: u64) -> u64 {
    (message_timeout_ms / 4).clamp(50, 1_000)
}

/// The deadline `timeout_ms` milliseconds from now, or
/// [`ClusterError::InvalidTimeout`] if the timeout is zero or overflows
/// [`Instant`].
fn checked_deadline(phase: &'static str, timeout_ms: u64) -> Result<Instant, ClusterError> {
    if timeout_ms == 0 {
        return Err(ClusterError::InvalidTimeout {
            phase,
            reason: "timeout must be positive",
        });
    }
    Instant::now()
        .checked_add(Duration::from_millis(timeout_ms))
        .ok_or(ClusterError::InvalidTimeout {
            phase,
            reason: "deadline exceeds Instant::MAX",
        })
}

fn connect_time_left(deadline: Instant, timeout_ms: u64) -> Result<Duration, ClusterError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(ClusterError::Timeout {
            phase: "connect",
            after_ms: timeout_ms,
        });
    }
    Ok(remaining)
}

use crate::egress::{ControlledAction, ControlledEgressListener, EgressListener};
use crate::error::ClusterError;
use crate::error::PublicationFailure;
use crate::state::SessionState;

/// The length of the SBE message header plus the `SessionMessageHeader` block.
const MSG_HDR_TOTAL: usize = SessionMessageHeaderEncoder::ENCODED_LENGTH;

/// The ingress publication's `(max_message_length, max_payload_length)`.
/// A failed read is an error rather than 0, which callers sizing messages from
/// [`AeronCluster::ingress_max_message_length`] would take as a real limit.
fn publication_limits(publication: &AeronExclusivePublication) -> Result<(usize, usize), ClusterError> {
    let constants = publication
        .get_constants()
        .map_err(|e| ClusterError::aeron("ingress_constants", e))?;
    Ok((constants.max_message_length(), constants.max_payload_length()))
}

/// The egress image a session is bound to: the one that delivered its
/// SessionEvent(OK) or latest `NewLeaderEvent` (Java `AeronCluster.egressImage`).
/// While a failover is in progress the old leader's image lingers beside the
/// new one, so only this image's closure means the session lost its leader.
struct EgressImage {
    image: AeronImage,
    correlation_id: i64,
    session_id: i32,
}

impl EgressImage {
    /// Retains the image for the session id in the fragment's header, or
    /// `None` when that image is already gone.
    fn bind(egress: &AeronSubscription, session_id: Option<i32>) -> Option<Self> {
        let session_id = session_id?;
        let image = egress.image_by_session_id(session_id)?;
        let correlation_id = image.get_constants().ok()?.correlation_id();
        Some(Self {
            image,
            correlation_id,
            session_id,
        })
    }
}

/// The newest `NewLeaderEvent` for this session, applied when the poll returns.
struct NewLeader {
    leadership_term_id: i64,
    leader_member_id: i32,
    ingress_endpoints: String,
    /// Session id of the egress image that delivered the event.
    image_session_id: Option<i32>,
}

/// The term and transport image of the leader accepted by the poll.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LeaderIdentity {
    term: i64,
    image_session_id: Option<i32>,
}

/// The new leader's ingress publication while Aeron adds it and it connects.
/// The session adopts the new term and leader only once it has connected.
struct PendingIngress {
    /// Kept until the publication is added, to try again after a full buffer.
    channel: Option<CString>,
    /// `None` once the add has resolved or failed. A failed add leaves the
    /// session waiting out `message_timeout`, as Java's
    /// `AWAIT_NEW_LEADER_CONNECTION` does, unless another event comes.
    add: Option<AeronAsyncAddExclusivePublication>,
    added: Option<AeronExclusivePublication>,
    leadership_term_id: i64,
    leader_member_id: i32,
}

/// A full client or driver command buffer: the add never reached the driver.
/// The kind is the native cause; `error.code` is only the call's status.
fn ingress_enqueue_back_pressured(error: &AeronCError) -> bool {
    matches!(
        error.kind(),
        AeronErrorType::ClientErrorBufferFull | AeronErrorType::ClientErrorDriverBufferFull
    )
}

#[cold]
fn enqueue_leader_ingress(
    aeron: &Aeron,
    channel: &CStr,
    stream_id: i32,
) -> Result<AeronAsyncAddExclusivePublication, AeronCError> {
    aeron.async_add_exclusive_publication(channel, stream_id)
}

/// State the fragment handler reads and writes for one poll cycle.
struct PollCtx<'a, L> {
    listener: &'a mut L,
    new_leader: Option<NewLeader>,
    decode_err: Option<ClusterError>,
    expected_session_id: i64,
    leader: LeaderIdentity,
    closed_leader: Option<LeaderIdentity>,
}

/// Tracks the leader and close events that affect the session. Returns false
/// for a stale lifecycle event that should not reach the listener.
fn note_session_fragment<L>(
    frag: &crate::fragment::Fragment<'_>,
    hdr: &ergo_aeron::AeronHeader,
    ctx: &mut PollCtx<L>,
) -> bool {
    match frag {
        crate::fragment::Fragment::NewLeader {
            leadership_term_id,
            leader_member_id,
            ingress_endpoints,
            cluster_session_id,
        } if *cluster_session_id == ctx.expected_session_id => {
            std::hint::cold_path();
            if *leadership_term_id <= ctx.leader.term {
                return false;
            }
            ctx.leader = LeaderIdentity {
                term: *leadership_term_id,
                image_session_id: Some(hdr.session_id()),
            };
            ctx.new_leader = Some(NewLeader {
                leadership_term_id: *leadership_term_id,
                leader_member_id: *leader_member_id,
                ingress_endpoints: ingress_endpoints.to_string(),
                image_session_id: ctx.leader.image_session_id,
            });
        }
        crate::fragment::Fragment::SessionEvent {
            code: crate::codecs::session::EventCode::CLOSED,
            cluster_session_id,
            leadership_term_id,
            ..
        } if *cluster_session_id == ctx.expected_session_id => {
            std::hint::cold_path();
            let source = LeaderIdentity {
                term: *leadership_term_id,
                image_session_id: Some(hdr.session_id()),
            };
            if source.term < ctx.leader.term
                || (source.term == ctx.leader.term
                    && ctx.leader.image_session_id.is_some()
                    && source.image_session_id != ctx.leader.image_session_id)
            {
                return false;
            }
            ctx.leader = source;
            ctx.closed_leader = Some(source);
        }
        _ => {}
    }
    true
}

fn dispatch_polled<L>(
    ctx: &mut PollCtx<L>,
    data: &[u8],
    hdr: &ergo_aeron::AeronHeader,
    dispatch: impl FnOnce(&mut L, i64, crate::fragment::Fragment<'_>, i64) -> Result<ControlledAction, ClusterError>,
    extension: impl FnOnce(&mut L, &[u8]) -> Result<ControlledAction, ClusterError>,
) -> ergo_aeron::AeronControlledFragmentHandlerAction {
    // Break consumes the failing message and stops its image. Later images
    // may still be polled, so leave their messages for the next invocation.
    if ctx.decode_err.is_some() {
        std::hint::cold_path();
        return ControlledAction::Abort.to_aeron();
    }
    let result = match crate::fragment::Fragment::decode(data) {
        Ok(Some(frag)) if note_session_fragment(&frag, hdr, ctx) => {
            dispatch(ctx.listener, ctx.expected_session_id, frag, hdr.reserved_value())
        }
        Ok(Some(_)) => Ok(ControlledAction::Continue),
        Ok(None) => extension(ctx.listener, data),
        Err(error) => Err(error),
    };
    match result {
        Ok(action) => action.to_aeron(),
        Err(error) => {
            std::hint::cold_path();
            ctx.decode_err = Some(error);
            ControlledAction::Break.to_aeron()
        }
    }
}

/// Moves the session state as [`protocol::ingress_failure_state`] decides for
/// one publication failure. Takes the fields, not the client, so a claim that
/// borrows the ingress publication can still record its failure.
fn apply_ingress_failure(
    state: &mut SessionState,
    pending_ingress: &mut Option<PendingIngress>,
    awaiting_leader_since: &mut Option<Instant>,
    failure: PublicationFailure,
) {
    let next = protocol::ingress_failure_state(*state, failure);
    if next == *state {
        return;
    }
    match next {
        // Java closes the publication and lets the next poll close the
        // session, because a full publication cannot carry a close request.
        SessionState::PendingClose => {
            *state = SessionState::PendingClose;
            *pending_ingress = None;
        }
        SessionState::AwaitingNewLeader => {
            *state = SessionState::AwaitingNewLeader;
            *awaiting_leader_since = Some(Instant::now());
        }
        _ => {}
    }
}

/// Applies a `ClusterError::Publication` to the session state (Java
/// `trackIngressPublicationResult`). Takes the fields, not the client, because
/// a failed claim's result still borrows the ingress publication.
#[cold]
fn track_ingress_error(
    state: &mut SessionState,
    pending_ingress: &mut Option<PendingIngress>,
    awaiting_leader_since: &mut Option<Instant>,
    err: ClusterError,
) -> ClusterError {
    if let ClusterError::Publication { failure, .. } = &err {
        apply_ingress_failure(state, pending_ingress, awaiting_leader_since, *failure);
    }
    err
}

/// Why a session outside `Connected` refuses a send. A closed session stays
/// closed; one awaiting a leader can reconnect while the caller polls.
const fn refused_send(state: SessionState) -> ClusterError {
    match state {
        SessionState::PendingClose | SessionState::Closed => ClusterError::SessionClosed,
        SessionState::Connected | SessionState::AwaitingNewLeader => ClusterError::NotConnected,
    }
}

/// Java `AeronCluster.SEND_ATTEMPTS`.
const SEND_ATTEMPTS: usize = 3;

/// Runs `send` up to [`SEND_ATTEMPTS`] times while it is refused with a
/// retryable error and `connected` still holds, and returns the last refusal
/// when every attempt fails. Java makes the same number of attempts but keeps
/// going while the session is not connected; this stops early instead.
fn with_send_attempts<C, T>(
    ctx: &mut C,
    mut send: impl FnMut(&mut C) -> Result<T, ClusterError>,
    connected: impl Fn(&C) -> bool,
) -> Result<T, ClusterError> {
    let mut attempt = 1;
    loop {
        match send(ctx) {
            Err(error) if error.is_retryable() && connected(ctx) && attempt < SEND_ATTEMPTS => {
                attempt += 1;
                std::hint::spin_loop();
            }
            result => return result,
        }
    }
}

/// `offer_parts` accepts at most this many slices, header included.
const MAX_OFFER_PARTS: usize = 8;

/// One member's ingress publication while connect adds it and waits for it
/// to connect. Steady state keeps only the leader.
struct MemberIngress {
    endpoint: String,
    add: Option<AeronAsyncAddExclusivePublication>,
    publication: Option<AeronExclusivePublication>,
}

/// The connect request in flight. It lands once, as Java's client sends it:
/// each `SessionConnectRequest` opens a new session on the cluster, so a
/// second copy would leave one behind. A refused offer is retried. A
/// challenge response and a redirect each mint a new correlation id.
struct ConnectAttempt {
    response_channel: Option<Vec<u8>>,
    correlation_id: Option<i64>,
    connect_bytes: Option<Vec<u8>>,
    challenge_bytes: Option<Vec<u8>>,
    challenged: bool,
    /// The connect request has landed on the ingress publication.
    sent: bool,
    credentials: Vec<u8>,
    client_info: Vec<u8>,
    response_stream_id: i32,
}

#[derive(PartialEq, Eq)]
enum HandshakeOffer {
    Sent,
    Pending,
    Disconnected,
}

impl ConnectAttempt {
    fn new(builder: &crate::SessionBuilder) -> Self {
        Self {
            response_channel: None,
            correlation_id: None,
            connect_bytes: None,
            challenge_bytes: None,
            challenged: false,
            sent: false,
            credentials: encoded_credentials(builder),
            client_info: protocol::client_info_bytes(builder_client_name(builder)),
            response_stream_id: builder.egress_stream_id,
        }
    }

    /// Encodes the connect request once the response channel and a correlation
    /// id exist. A challenge in flight is left alone.
    fn prepare(&mut self, aeron: &Aeron) -> Result<(), ClusterError> {
        if self.challenged || self.connect_bytes.is_some() {
            return Ok(());
        }
        let Some(channel) = self.response_channel.as_deref() else {
            return Ok(());
        };
        if self.correlation_id.is_none() {
            self.correlation_id = Some(next_correlation_id(aeron)?);
        }
        let correlation_id = self
            .correlation_id
            .ok_or_else(|| ClusterError::connect("missing correlation id"))?;
        self.connect_bytes = Some(protocol::encode_connect_request(
            correlation_id,
            self.response_stream_id,
            channel,
            &self.credentials,
            &self.client_info,
        )?);
        Ok(())
    }

    /// Offers the pending handshake message and retains it until it lands.
    fn offer(&mut self, ingress: &AeronExclusivePublication) -> Result<HandshakeOffer, ClusterError> {
        let (bytes, context) = if self.challenged {
            (self.challenge_bytes.as_deref(), "challenge_response")
        } else if !self.sent {
            (self.connect_bytes.as_deref(), "connect")
        } else {
            return Ok(HandshakeOffer::Pending);
        };
        let Some(bytes) = bytes else {
            return Ok(HandshakeOffer::Pending);
        };
        let result = offer_handshake(ingress, bytes, context)?;
        if result == HandshakeOffer::Sent {
            if self.challenged {
                self.challenge_bytes = None;
            } else {
                self.sent = true;
            }
        }
        Ok(result)
    }

    fn on_redirect(&mut self) {
        self.correlation_id = None;
        self.connect_bytes = None;
        self.challenged = false;
        self.challenge_bytes = None;
        self.sent = false;
    }

    fn on_challenge(&mut self, aeron: &Aeron, cluster_session_id: i64, credentials: &[u8]) -> Result<(), ClusterError> {
        let correlation_id = next_correlation_id(aeron)?;
        self.correlation_id = Some(correlation_id);
        self.challenge_bytes = Some(protocol::encode_challenge_response(
            correlation_id,
            cluster_session_id,
            credentials,
        )?);
        self.challenged = true;
        self.connect_bytes = None;
        Ok(())
    }
}

fn builder_client_name(builder: &crate::SessionBuilder) -> &str {
    builder
        .client_name
        .as_deref()
        .and_then(|name| name.to_str().ok())
        .unwrap_or(protocol::DEFAULT_CLIENT_NAME)
}

fn encoded_credentials(builder: &crate::SessionBuilder) -> Vec<u8> {
    builder
        .credentials
        .as_ref()
        .and_then(|supplier| supplier.encoded_credentials().map(std::borrow::Cow::into_owned))
        .unwrap_or_default()
}

fn challenge_response_bytes(builder: &crate::SessionBuilder, encoded_challenge: &[u8]) -> Vec<u8> {
    builder
        .credentials
        .as_ref()
        .and_then(|supplier| {
            supplier
                .on_challenge(encoded_challenge)
                .map(std::borrow::Cow::into_owned)
        })
        .unwrap_or_default()
}

fn next_correlation_id(aeron: &Aeron) -> Result<i64, ClusterError> {
    let id = aeron.next_correlation_id();
    if id < 0 {
        Err(ClusterError::connect("Aeron::next_correlation_id failed"))
    } else {
        Ok(id)
    }
}

/// The egress channel with its wildcard port resolved, or `None` while the port is not bound yet.
fn resolve_response_channel(egress: &AeronSubscription) -> Option<Vec<u8>> {
    egress.resolved_channel_owned().ok().flatten().map(String::into_bytes)
}

fn offer_handshake(
    ingress: &AeronExclusivePublication,
    bytes: &[u8],
    context: &'static str,
) -> Result<HandshakeOffer, ClusterError> {
    // A publication can register before the subscriber connects. Retry the
    // same message and correlation id until the connect deadline.
    match ingress.offer(bytes) {
        Ok(_) => Ok(HandshakeOffer::Sent),
        Err(AeronOfferError::NotConnected) => Ok(HandshakeOffer::Disconnected),
        Err(AeronOfferError::BackPressured | AeronOfferError::AdminAction) => Ok(HandshakeOffer::Pending),
        Err(error) => Err(ClusterError::from_offer_error(context, error)),
    }
}

fn idle_once(idle: Option<&std::sync::Arc<std::sync::Mutex<dyn IdleStrategy + Send + Sync>>>) {
    if let Some(idle) = idle {
        // A poisoned lock is safe to reuse: the strategy holds no invariant a
        // panicking holder could break.
        idle.lock().unwrap_or_else(std::sync::PoisonError::into_inner).idle(0);
    } else {
        for _ in 0..10 {
            std::hint::spin_loop();
        }
        std::thread::sleep(Duration::from_micros(1));
    }
}

fn install_error_handler(ctx: &AeronContext, handler: Option<crate::config::ErrorHandler>) -> Result<(), ClusterError> {
    let callback = move |code: std::os::raw::c_int, message: &str| {
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(handler) = &handler {
                handler(code, message);
            } else {
                let _ = writeln!(std::io::stderr(), "ERROR: ({code}): {message}");
            }
        }))
        .is_err();
        if panicked {
            let _ = writeln!(std::io::stderr(), "ERROR: ({code}): error handler panicked");
        }
    };
    ctx.set_error_handler(Some(callback))
        .map_err(|error| ClusterError::aeron("set_error_handler", error))?;
    Ok(())
}

/// Clones an injected client, or creates one in `aeron_dir`. An injected client
/// is not started and keeps its own name and error handler.
fn create_aeron(builder: &crate::SessionBuilder, aeron_dir: &str) -> Result<Aeron, ClusterError> {
    if let Some(aeron) = &builder.shared_aeron {
        return Ok(aeron.clone());
    }
    let dir = cformat!("{aeron_dir}");
    let ctx = AeronContext::new().map_err(|error| ClusterError::aeron("AeronContext", error))?;
    ctx.set_dir(&dir)
        .map_err(|error| ClusterError::aeron("set_dir", error))?;
    ctx.set_client_name(builder.client_name.as_deref().unwrap_or(c"cluster-client"))
        .map_err(|error| ClusterError::aeron("set_client_name", error))?;
    install_error_handler(&ctx, builder.error_handler.clone())?;
    let aeron = Aeron::new(&ctx).map_err(|error| ClusterError::aeron("Aeron::new", error))?;
    aeron
        .start()
        .map_err(|error| ClusterError::aeron("Aeron::start", error))?;
    Ok(aeron)
}

/// Returns the selected member to the pool so the next send waits for
/// connected ingress again. A single-channel publication is held separately.
fn return_member(
    members: &mut Vec<MemberIngress>,
    ingress: &mut Option<AeronExclusivePublication>,
    active_endpoint: &mut Option<String>,
) {
    if let Some(endpoint) = active_endpoint.take() {
        members.push(MemberIngress {
            endpoint,
            add: None,
            publication: ingress.take(),
        });
    }
}

/// Keeps only the target member after a redirect and waits for it to connect.
fn redirect_members(
    aeron: &Aeron,
    builder: &crate::SessionBuilder,
    members: &mut Vec<MemberIngress>,
    ingress: &mut Option<AeronExclusivePublication>,
    active_endpoint: &mut Option<String>,
    endpoint: &str,
) -> Result<(), ClusterError> {
    return_member(members, ingress, active_endpoint);
    members.retain(|member| member.endpoint == endpoint);
    if members.is_empty() {
        members.push(open_member(aeron, builder, endpoint)?);
    }
    Ok(())
}

fn open_member(aeron: &Aeron, builder: &crate::SessionBuilder, endpoint: &str) -> Result<MemberIngress, ClusterError> {
    let channel = uri::ingress_channel_for_endpoint(builder.ingress_channel_c_str(), endpoint)?;
    let add = aeron
        .async_add_exclusive_publication(&channel, builder.ingress_stream_id)
        .map_err(|error| ClusterError::reconnect(format!("ingress to {endpoint}: {error}")))?;
    Ok(MemberIngress {
        endpoint: endpoint.to_owned(),
        add: Some(add),
        publication: None,
    })
}

/// Polls each member's pending add. A member whose add fails is skipped: it is
/// removed, so its add is not polled again and a REDIRECT to it adds afresh,
/// and noted in `failures` for a connect that times out. The add's error is
/// returned once no member is left. Java skips it too, but adds again after a
/// "temporarily unavailable" error, which this does not.
fn poll_member_adds(members: &mut Vec<MemberIngress>, failures: &mut String) -> Result<(), ClusterError> {
    let mut last_error = None;
    members.retain_mut(|member| {
        let Some(add) = member.add.as_ref() else {
            return true;
        };
        match add.poll() {
            Ok(Some(publication)) => {
                member.publication = Some(publication);
                member.add = None;
                true
            }
            Ok(None) => true,
            Err(error) => {
                let error = ClusterError::aeron("pub", error);
                *failures = format!("{failures}; ingress to {} not added: {error}", member.endpoint);
                last_error = Some(error);
                false
            }
        }
    });
    match last_error {
        Some(error) if members.is_empty() => Err(error),
        _ => Ok(()),
    }
}

/// Take the first connected publication. After a redirect, only the leader remains.
fn take_connected(members: &mut [MemberIngress]) -> Option<(String, AeronExclusivePublication)> {
    let member = members.iter_mut().find(|member| {
        member
            .publication
            .as_ref()
            .is_some_and(AeronExclusivePublication::is_connected)
    })?;
    let publication = member.publication.take()?;
    Some((member.endpoint.clone(), publication))
}

/// Reads one egress fragment during connect. `assembler` rebuilds an event
/// that spans several fragments, as Java's `EgressPoller` does, so a long
/// REDIRECT endpoint list or detail still parses.
fn poll_subscription(
    egress: &AeronSubscription,
    assembler: &mut AeronControlledFragmentClosureAssembler,
) -> Result<Option<(crate::poller::EgressEvent, Option<i32>)>, ClusterError> {
    let mut event = None;
    let mut error = None;
    assembler
        .poll(
            egress,
            |data, header| {
                if event.is_none() && error.is_none() {
                    match crate::poller::parse_event(data) {
                        Ok(parsed) => event = Some((parsed, Some(header.session_id()))),
                        Err(parse_error) => error = Some(parse_error),
                    }
                }
                ControlledAction::Continue.to_aeron()
            },
            1,
        )
        .map_err(|aeron_error| ClusterError::aeron("connect_poll", aeron_error))?;
    if let Some(parse_error) = error {
        return Err(parse_error);
    }
    Ok(event)
}

fn begin_challenge(
    attempt: &mut ConnectAttempt,
    aeron: Option<&Aeron>,
    cluster_session_id: i64,
    credentials: &[u8],
) -> Result<(), ClusterError> {
    let aeron = aeron.ok_or_else(|| ClusterError::connect("no aeron client for challenge"))?;
    attempt.on_challenge(aeron, cluster_session_id, credentials)
}

/// A connected Aeron cluster client. It owns the Aeron client, the ingress
/// exclusive publication and the egress subscription.
pub struct AeronCluster {
    /// Declared first so the retained image is released before `egress`.
    egress_image: Option<EgressImage>,
    pending_ingress: Option<PendingIngress>,
    aeron: Aeron,
    ingress: AeronExclusivePublication,
    egress: AeronSubscription,
    cluster_session_id: i64,
    leadership_term_id: i64,
    /// Preserved even if the accepted leader's ingress add or image is lost.
    accepted_leadership_term_id: Option<i64>,
    leader_member_id: i32,
    state: SessionState,
    /// When the session entered `AwaitingNewLeader`, or `None` while connected.
    /// [`Self::poll`] enforces `new_leader_timeout` against it.
    awaiting_leader_since: Option<Instant>,
    /// The configured ingress stream id, so a `NewLeaderEvent` reconnect uses
    /// the stream the session was established on.
    ingress_stream_id: i32,
    /// The configured ingress channel, the template a new leader's publication
    /// copies except for the endpoint.
    ingress_channel: Option<CString>,
    /// The builder's `newLeaderTimeout` in milliseconds, enforced by
    /// [`Self::poll`].
    new_leader_timeout_ms: u64,
    /// The builder's `messageTimeout` in milliseconds: how long a new leader's
    /// ingress publication may take to connect.
    message_timeout_ms: u64,
    /// When the last keep-alive was sent.
    last_keep_alive: Instant,
    /// Milliseconds between keep-alives, derived from `message_timeout_ms`.
    keep_alive_interval_ms: u64,
    /// The largest frame (header plus payload) Aeron accepts in one offer,
    /// read once from the ingress publication.
    max_message_length: usize,
    /// The largest payload that fits in one claim, which excludes the 32-byte
    /// session header. Read once from the ingress publication.
    max_payload_length: usize,
    egress_poll_mode: Option<EgressPollMode>,
    controlled_assembler: AeronControlledFragmentClosureAssembler,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EgressPollMode {
    Regular,
    Controlled,
}

impl Drop for AeronCluster {
    fn drop(&mut self) {
        if self.state != SessionState::Closed && self.state != SessionState::PendingClose {
            let _ = self.close();
        }
    }
}

impl AeronCluster {
    /// Bytes of `SessionMessageHeader` every application message carries ahead
    /// of its payload (Java `AeronCluster.SESSION_HEADER_LENGTH`).
    pub const SESSION_HEADER_LENGTH: usize = MSG_HDR_TOTAL;

    /// Connects to a cluster whose media driver lives at `aeron_dir`.
    ///
    /// Runs the SBE handshake: a `SessionConnectRequest`, then egress until
    /// `SessionEvent(OK)`. When ingress endpoints are set, it adds a
    /// publication to every member at once and offers the request to the first
    /// connected member once the egress response channel is ready. With a
    /// single ingress channel, the transport adds, handshake and redirects
    /// share one message timeout.
    ///
    /// # Errors
    ///
    /// [`ClusterError::ConnectFailed`], [`ClusterError::AuthRejected`] or
    /// [`ClusterError::Timeout`] when the handshake does not end in
    /// `SessionEvent(OK)` within the message timeout.
    /// [`ClusterError::ConnectFailed`] with the cluster's detail, at once, when
    /// it answers `SessionEvent(ERROR)` (a client version it does not accept,
    /// or its session limit reached). [`ClusterError::Publication`] if the
    /// selected ingress publication returns a fatal send result. If the
    /// publication reports `NotConnected`, connect retries under the same deadline.
    /// [`ClusterError::Aeron`] when the client, its publication or its
    /// subscription cannot be created. With ingress
    /// endpoints, a member whose publication cannot be added is skipped: that
    /// error is returned only once no member is left, which includes a
    /// REDIRECT to a leader that cannot be added, and a connect that times
    /// out names the skipped members. A channel or builder error when the
    /// builder's settings are invalid.
    pub fn connect(builder: &crate::SessionBuilder, aeron_dir: &str) -> Result<Self, ClusterError> {
        builder.validate()?;
        if builder.ingress_endpoints.is_some() {
            Self::connect_fanout(builder, aeron_dir)
        } else {
            Self::connect_single(builder, aeron_dir)
        }
    }

    /// A client on these publications with no session yet (`Closed`).
    fn unconnected(
        builder: &crate::SessionBuilder,
        aeron: Aeron,
        ingress: AeronExclusivePublication,
        egress: AeronSubscription,
        controlled_assembler: AeronControlledFragmentClosureAssembler,
    ) -> Result<Self, ClusterError> {
        let (max_message_length, max_payload_length) = publication_limits(&ingress)?;
        Ok(Self {
            egress_image: None,
            pending_ingress: None,
            aeron,
            ingress,
            egress,
            cluster_session_id: -1,
            leadership_term_id: -1,
            accepted_leadership_term_id: None,
            leader_member_id: -1,
            state: SessionState::Closed,
            awaiting_leader_since: None,
            ingress_stream_id: builder.ingress_stream_id,
            ingress_channel: builder.ingress_channel_c_str().map(CStr::to_owned),
            new_leader_timeout_ms: protocol::conclude_new_leader_timeout_ms(builder.new_leader_timeout_ms, None),
            message_timeout_ms: builder.message_timeout_ms,
            last_keep_alive: Instant::now(),
            keep_alive_interval_ms: keep_alive_interval_ms(builder.message_timeout_ms),
            max_message_length,
            max_payload_length,
            egress_poll_mode: None,
            controlled_assembler,
        })
    }

    fn connect_single(builder: &crate::SessionBuilder, aeron_dir: &str) -> Result<Self, ClusterError> {
        let aeron = create_aeron(builder, aeron_dir)?;
        let timeout_ms = builder.message_timeout_ms;
        let deadline = checked_deadline("connect", timeout_ms)?;
        let egress_channel = uri::egress_channel_disabling_rejoin(builder.egress_for_aeron()?)?;
        let ingress_channel = builder.resolve_initial_ingress_for_aeron()?;
        let egress = aeron.add_subscription(
            &egress_channel,
            builder.egress_stream_id,
            connect_time_left(deadline, timeout_ms)?,
        );
        let remaining = connect_time_left(deadline, timeout_ms)?;
        let egress = egress.map_err(|error| ClusterError::aeron("add_subscription", error))?;
        let ingress = aeron.add_exclusive_publication(&ingress_channel, builder.ingress_stream_id, remaining);
        connect_time_left(deadline, timeout_ms)?;
        let ingress = ingress.map_err(|error| ClusterError::aeron("add_exclusive_publication", error))?;
        let controlled_assembler = AeronControlledFragmentClosureAssembler::new()
            .map_err(|error| ClusterError::aeron("AeronControlledFragmentClosureAssembler", error))?;
        let mut client = Self::unconnected(builder, aeron, ingress, egress, controlled_assembler)?;
        client.handshake(builder, deadline)?;
        Ok(client)
    }

    /// Connects through a publication to every ingress endpoint, with one
    /// deadline for the adds and the handshake. Only the leader's publication
    /// is kept.
    fn connect_fanout(builder: &crate::SessionBuilder, aeron_dir: &str) -> Result<Self, ClusterError> {
        let aeron = create_aeron(builder, aeron_dir)?;
        let egress_channel = uri::egress_channel_disabling_rejoin(builder.egress_for_aeron()?)?;
        let pending_egress = aeron
            .async_add_subscription(&egress_channel, builder.egress_stream_id)
            .map_err(|error| ClusterError::aeron("sub", error))?;
        let map = builder.ingress_endpoints.as_deref().unwrap_or("");
        let mut members = crate::endpoints::parse_ingress_endpoints(map)?
            .iter()
            .map(|endpoint| open_member(&aeron, builder, &endpoint.endpoint))
            .collect::<Result<Vec<_>, _>>()?;
        let mut controlled_assembler = AeronControlledFragmentClosureAssembler::new()
            .map_err(|error| ClusterError::aeron("AeronControlledFragmentClosureAssembler", error))?;
        let mut egress = None;
        let mut ingress = None;
        let mut active_endpoint = None;
        let mut member_failures = String::new();
        let mut attempt = ConnectAttempt::new(builder);
        let deadline = checked_deadline("connect", builder.message_timeout_ms)?;
        let idle = builder.idle.clone();
        let mut established = None;
        while Instant::now() < deadline && established.is_none() {
            if egress.is_none() {
                egress = pending_egress
                    .poll()
                    .map_err(|error| ClusterError::aeron("sub", error))?;
            }
            poll_member_adds(&mut members, &mut member_failures)?;
            if attempt.response_channel.is_none() {
                attempt.response_channel = egress.as_ref().and_then(resolve_response_channel);
            }
            if ingress.is_none()
                && attempt.response_channel.is_some()
                && let Some((endpoint, publication)) = take_connected(&mut members)
            {
                active_endpoint = Some(endpoint);
                ingress = Some(publication);
            }
            if let Some(publication) = ingress.as_ref() {
                attempt.prepare(&aeron)?;
                if attempt.offer(publication)? == HandshakeOffer::Disconnected {
                    return_member(&mut members, &mut ingress, &mut active_endpoint);
                }
            }
            if ingress.is_some()
                && let Some(subscription) = &egress
                && let Some((event, image_session_id)) = poll_subscription(subscription, &mut controlled_assembler)?
                && let Some(correlation_id) = attempt.correlation_id
            {
                match protocol::classify_handshake(event, correlation_id, image_session_id)? {
                    event @ HandshakeEvent::Established { .. } => established = Some(event),
                    HandshakeEvent::AuthRejected { detail } => return Err(ClusterError::AuthRejected { detail }),
                    HandshakeEvent::Redirect { endpoint } => {
                        redirect_members(
                            &aeron,
                            builder,
                            &mut members,
                            &mut ingress,
                            &mut active_endpoint,
                            &endpoint,
                        )?;
                        attempt.on_redirect();
                    }
                    HandshakeEvent::Challenge {
                        cluster_session_id,
                        encoded_challenge,
                    } => {
                        let response = challenge_response_bytes(builder, &encoded_challenge);
                        attempt.on_challenge(&aeron, cluster_session_id, &response)?;
                    }
                    HandshakeEvent::Ignore => {}
                }
            }
            if established.is_none() {
                idle_once(idle.as_ref());
            }
        }
        let Some(established) = established else {
            return Err(ClusterError::ConnectFailed {
                reason: format!("timeout waiting for SessionEvent(OK){member_failures}"),
            });
        };
        drop(members);
        let ingress =
            ingress.ok_or_else(|| ClusterError::connect("fan-out finished without an ingress publication"))?;
        let egress = egress.ok_or_else(|| ClusterError::connect("fan-out finished without an egress subscription"))?;
        let mut client = Self::unconnected(builder, aeron, ingress, egress, controlled_assembler)?;
        client.on_established(builder, &established)?;
        Ok(client)
    }

    /// Adopts the session that a fan-out handshake's `SessionEvent(OK)` established.
    fn on_established(&mut self, builder: &crate::SessionBuilder, event: &HandshakeEvent) -> Result<(), ClusterError> {
        let HandshakeEvent::Established {
            cluster_session_id,
            leadership_term_id,
            leader_member_id,
            leader_heartbeat_timeout_ns,
            image_session_id,
        } = *event
        else {
            return Err(ClusterError::connect(
                "fan-out handshake ended without SessionEvent(OK)",
            ));
        };
        self.egress_image = EgressImage::bind(&self.egress, image_session_id);
        self.cluster_session_id = cluster_session_id;
        self.leadership_term_id = leadership_term_id;
        self.leader_member_id = leader_member_id;
        self.state = SessionState::Connected;
        self.new_leader_timeout_ms =
            protocol::conclude_new_leader_timeout_ms(builder.new_leader_timeout_ms, leader_heartbeat_timeout_ns);
        Ok(())
    }

    /// Resolves the egress port, offers one correlated connect request and
    /// accepts only the `SessionEvent` or `Challenge` that echoes its id.
    ///
    /// A redirect replaces the ingress publication and mints a new id. A
    /// challenge response also mints a new id, and the original connect is not
    /// offered again. The request lands once, then the handshake waits for the
    /// answer until the deadline.
    fn handshake(&mut self, builder: &crate::SessionBuilder, deadline: Instant) -> Result<(), ClusterError> {
        let mut attempt = ConnectAttempt::new(builder);
        let idle = builder.idle.clone();
        loop {
            connect_time_left(deadline, builder.message_timeout_ms)?;
            if attempt.response_channel.is_none() {
                attempt.response_channel = resolve_response_channel(&self.egress);
            }
            attempt.prepare(&self.aeron)?;
            let _ = attempt.offer(&self.ingress)?;
            if let Some((event, image_session_id)) = poll_subscription(&self.egress, &mut self.controlled_assembler)?
                && let Some(correlation_id) = attempt.correlation_id
            {
                match protocol::classify_handshake(event, correlation_id, image_session_id)? {
                    HandshakeEvent::Established {
                        cluster_session_id,
                        leadership_term_id,
                        leader_member_id,
                        leader_heartbeat_timeout_ns,
                        image_session_id,
                    } => {
                        connect_time_left(deadline, builder.message_timeout_ms)?;
                        self.cluster_session_id = cluster_session_id;
                        self.leadership_term_id = leadership_term_id;
                        self.leader_member_id = leader_member_id;
                        self.new_leader_timeout_ms = protocol::conclude_new_leader_timeout_ms(
                            builder.new_leader_timeout_ms,
                            leader_heartbeat_timeout_ns,
                        );
                        self.egress_image = EgressImage::bind(&self.egress, image_session_id);
                        self.state = SessionState::Connected;
                        self.last_keep_alive = Instant::now();
                        return Ok(());
                    }
                    HandshakeEvent::AuthRejected { detail } => return Err(ClusterError::AuthRejected { detail }),
                    HandshakeEvent::Redirect { endpoint } => {
                        self.reconnect_ingress(builder, &endpoint, deadline)?;
                        attempt.on_redirect();
                    }
                    HandshakeEvent::Challenge {
                        cluster_session_id,
                        encoded_challenge,
                    } => {
                        let response = challenge_response_bytes(builder, &encoded_challenge);
                        attempt.on_challenge(&self.aeron, cluster_session_id, &response)?;
                    }
                    HandshakeEvent::Ignore => {}
                }
            }
            idle_once(idle.as_ref());
        }
    }

    /// Recreates the ingress publication on the leader's endpoint after a
    /// REDIRECT in a blocking connect, keeping the configured channel settings.
    fn reconnect_ingress(
        &mut self,
        builder: &crate::SessionBuilder,
        endpoint: &str,
        deadline: Instant,
    ) -> Result<(), ClusterError> {
        let channel = uri::ingress_channel_for_endpoint(builder.ingress_channel_c_str(), endpoint)?;
        let remaining = connect_time_left(deadline, builder.message_timeout_ms)?;
        let ingress = self
            .aeron
            .add_exclusive_publication(&channel, builder.ingress_stream_id, remaining);
        connect_time_left(deadline, builder.message_timeout_ms)?;
        let ingress = ingress.map_err(|e| ClusterError::reconnect(format!("ingress to {endpoint}: {e}")))?;
        let (max_message_length, max_payload_length) = publication_limits(&ingress)?;
        self.ingress = ingress;
        self.max_message_length = max_message_length;
        self.max_payload_length = max_payload_length;
        Ok(())
    }

    /// Publishes an application message with a `SessionMessageHeader`
    /// (leadership term id, cluster session id and timestamp) in front.
    ///
    /// A message that fits in one fragment goes through [`Self::try_claim`]
    /// without allocating. A larger one is offered as header and payload slices
    /// with `offer_parts`, and Aeron fragments it for the transport. Returns the
    /// stream position Aeron assigned, not the payload length. Mirrors Java
    /// `AeronCluster.offer(buffer)`.
    ///
    /// # Errors
    ///
    /// [`ClusterError::NotConnected`] while the session awaits a new leader,
    /// [`ClusterError::SessionClosed`] once it is closed,
    /// [`ClusterError::PayloadTooLarge`] past the publication's maximum message
    /// length, and [`ClusterError::Publication`] when Aeron refuses the offer.
    /// While [`ClusterError::is_retryable`], retry up to a deadline of your
    /// own, idling and calling [`Self::poll`] between attempts: only a poll
    /// connects the session to a new leader, and back pressure has no timeout.
    pub fn offer(&mut self, payload: &[u8]) -> Result<i64, ClusterError> {
        if self.state != SessionState::Connected {
            std::hint::cold_path();
            return Err(refused_send(self.state));
        }
        let total = MSG_HDR_TOTAL
            .checked_add(payload.len())
            .ok_or(ClusterError::PayloadTooLarge {
                operation: "offer",
                requested: payload.len(),
                maximum: self.max_message_length,
            })?;
        if total > self.max_message_length {
            std::hint::cold_path();
            return Err(ClusterError::PayloadTooLarge {
                operation: "offer",
                requested: total,
                maximum: self.max_message_length,
            });
        }
        // Fast path: claim when header and payload fit in one fragment.
        if total <= self.max_payload_length {
            let mut claim = self.try_claim(payload.len())?;
            claim.payload_mut().copy_from_slice(payload);
            let committed = claim.commit();
            return committed.map_err(|e| self.track_publication_error(e));
        }
        // Fallback: offer header and payload as two slices, with no allocation
        // and no payload copy. Aeron fragments the message.
        let mut header = [0u8; MSG_HDR_TOTAL];
        SessionMessageHeaderEncoder::wrap_and_apply_header(&mut header, 0)
            .leadership_term_id(self.leadership_term_id)
            .cluster_session_id(self.cluster_session_id)
            .timestamp(0);
        self.ingress
            .offer_parts(&[&header, payload])
            .map_err(|e| self.track_publication_error(ClusterError::from_offer_error("offer", e)))
    }

    /// Publishes `parts` as one message, session header first.
    ///
    /// The header is built on the stack and offered with the parts, without
    /// heap allocation. An empty `parts` sends the header alone. More than
    /// seven parts is [`PublicationFailure::TooManyParts`], because the header
    /// takes one of the eight gather slots.
    ///
    /// # Errors
    ///
    /// [`ClusterError::NotConnected`] while the session awaits a new leader,
    /// [`ClusterError::SessionClosed`] once it is closed,
    /// [`ClusterError::PayloadTooLarge`] when the gathered length exceeds the
    /// publication's maximum, and [`ClusterError::Publication`] when Aeron
    /// refuses the offer.
    pub fn offer_vectors(&mut self, parts: &[&[u8]]) -> Result<i64, ClusterError> {
        if self.state != SessionState::Connected {
            std::hint::cold_path();
            return Err(refused_send(self.state));
        }
        if parts.len() >= MAX_OFFER_PARTS {
            std::hint::cold_path();
            return Err(ClusterError::Publication {
                failure: PublicationFailure::TooManyParts,
                context: "offer_vectors",
            });
        }
        let mut header = [0u8; MSG_HDR_TOTAL];
        SessionMessageHeaderEncoder::wrap_and_apply_header(&mut header, 0)
            .leadership_term_id(self.leadership_term_id)
            .cluster_session_id(self.cluster_session_id)
            .timestamp(0);
        let mut gathered: [&[u8]; MAX_OFFER_PARTS] = [&[]; MAX_OFFER_PARTS];
        gathered[0] = &header;
        let mut total = MSG_HDR_TOTAL;
        for (index, part) in parts.iter().enumerate() {
            total = total.checked_add(part.len()).ok_or(ClusterError::PayloadTooLarge {
                operation: "offer_vectors",
                requested: part.len(),
                maximum: self.max_message_length,
            })?;
            gathered[index + 1] = part;
        }
        if total > self.max_message_length {
            std::hint::cold_path();
            return Err(ClusterError::PayloadTooLarge {
                operation: "offer_vectors",
                requested: total,
                maximum: self.max_message_length,
            });
        }
        self.ingress
            .offer_parts(&gathered[..=parts.len()])
            .map_err(|error| self.track_publication_error(ClusterError::from_offer_error("offer_vectors", error)))
    }

    /// Sends a `SessionKeepAlive` to hold the session open.
    ///
    /// It is encoded into a stack array of
    /// [`SessionKeepAliveEncoder::ENCODED_LENGTH`] bytes, without heap
    /// allocation. A back-pressured offer is retried up to three times, as
    /// Java's `AeronCluster.SEND_ATTEMPTS` does. [`Self::poll`] does not call
    /// this, so a caller that only polls loses the session when the cluster's
    /// message timeout elapses.
    ///
    /// # Errors
    ///
    /// [`ClusterError::NotConnected`] while the session awaits a new leader.
    /// [`ClusterError::SessionClosed`] once it is closed.
    /// [`ClusterError::Publication`] when every attempt is refused, or the first
    /// refusal that is not retryable or leaves the session not connected.
    pub fn send_keep_alive(&mut self) -> Result<(), ClusterError> {
        if self.state != SessionState::Connected {
            std::hint::cold_path();
            return Err(refused_send(self.state));
        }
        let mut buf = [0u8; SessionKeepAliveEncoder::ENCODED_LENGTH];
        SessionKeepAliveEncoder::wrap_and_apply_header(&mut buf, 0)
            .leadership_term_id(self.leadership_term_id)
            .cluster_session_id(self.cluster_session_id);
        let mut last_error = None;
        for attempt in 0..SEND_ATTEMPTS {
            let failure = match self.ingress.offer(&buf) {
                Ok(_) => {
                    self.last_keep_alive = Instant::now();
                    return Ok(());
                }
                Err(error) => PublicationFailure::from_offer_error(&error),
            };
            self.note_ingress_failure(failure);
            let error = ClusterError::Publication {
                failure,
                context: "keep_alive",
            };
            if !error.is_retryable() || self.state != SessionState::Connected {
                return Err(error);
            }
            last_error = Some(error);
            if attempt + 1 < SEND_ATTEMPTS {
                std::hint::spin_loop();
            }
        }
        Err(last_error.unwrap_or(ClusterError::NotConnected))
    }

    /// Sends a keep-alive when the interval has elapsed.
    ///
    /// [`Self::poll`] does not call this, so call it from the loop that polls
    /// egress.
    ///
    /// # Errors
    ///
    /// As [`Self::send_keep_alive`], when one is due.
    #[inline]
    pub fn keep_alive_if_due(&mut self) -> Result<(), ClusterError> {
        let now = Instant::now();
        if self.state == SessionState::Connected
            && now.saturating_duration_since(self.last_keep_alive) >= Duration::from_millis(self.keep_alive_interval_ms)
        {
            self.send_keep_alive()?;
            self.last_keep_alive = now;
        }
        Ok(())
    }

    /// Moves the session state as [`protocol::ingress_failure_state`] decides for one publication failure.
    #[cold]
    fn note_ingress_failure(&mut self, failure: PublicationFailure) {
        apply_ingress_failure(
            &mut self.state,
            &mut self.pending_ingress,
            &mut self.awaiting_leader_since,
            failure,
        );
    }

    /// Applies a `ClusterError::Publication` from `offer` or `try_claim` to the
    /// session state (Java `trackIngressPublicationResult`).
    #[cold]
    fn track_publication_error(&mut self, err: ClusterError) -> ClusterError {
        track_ingress_error(
            &mut self.state,
            &mut self.pending_ingress,
            &mut self.awaiting_leader_since,
            err,
        )
    }

    /// Sends an `AdminRequest` such as a snapshot on the ingress publication,
    /// trying up to [`SEND_ATTEMPTS`] times while back pressured, as Java does.
    ///
    /// The response reaches the egress listener through
    /// [`crate::EgressListener::on_admin_response`].
    fn send_admin_request(
        &mut self,
        correlation_id: i64,
        request_type: AdminRequestType,
        payload: &[u8],
    ) -> Result<i64, ClusterError> {
        if self.state != SessionState::Connected {
            std::hint::cold_path();
            return Err(refused_send(self.state));
        }
        with_send_attempts(
            self,
            |client| client.try_admin_request(correlation_id, request_type, payload),
            |client| client.state == SessionState::Connected,
        )
    }

    /// One attempt of [`Self::send_admin_request`].
    fn try_admin_request(
        &mut self,
        correlation_id: i64,
        request_type: AdminRequestType,
        payload: &[u8],
    ) -> Result<i64, ClusterError> {
        let len = AdminRequestEncoder::compute_encoded_length_with_message_header(payload.len());
        let mut claim = match self.ingress.try_claim(len) {
            Ok(claim) => claim,
            Err(error) => {
                return Err(track_ingress_error(
                    &mut self.state,
                    &mut self.pending_ingress,
                    &mut self.awaiting_leader_since,
                    ClusterError::from_offer_error("admin_request", error),
                ));
            }
        };
        if claim.data().len() < len {
            std::hint::cold_path();
            return Err(ClusterError::BufferTooSmall {
                needed: len,
                actual: claim.data().len(),
            });
        }
        let _written = AdminRequestEncoder::wrap_and_apply_header(claim.data(), 0)
            .fixed(&AdminRequestFixedFields {
                leadership_term_id: self.leadership_term_id,
                cluster_session_id: self.cluster_session_id,
                correlation_id,
                request_type,
            })
            .payload(payload)?
            .as_bytes_with_header()
            .len();
        Ok(claim.commit())
    }

    /// Closes the session, leaving it `Closed` on return (Java
    /// `AeronCluster.close`).
    ///
    /// A connected session with a connected ingress first sends the leader a
    /// `SessionCloseRequest`, retrying a back-pressured offer up to three
    /// times. A session that has lost its leader, or that the cluster has
    /// closed, closes without one. The publication and subscription are
    /// released when the client is dropped.
    ///
    /// # Errors
    ///
    /// [`ClusterError::SessionClosed`] when the session is already closed. The
    /// close request is best effort: a refusal is not an error and the session
    /// closes regardless.
    pub fn close(&mut self) -> Result<(), ClusterError> {
        if self.state == SessionState::Closed {
            return Err(ClusterError::SessionClosed);
        }
        if self.state == SessionState::Connected && self.ingress.is_connected() {
            self.send_close_request();
        }
        self.finish_close();
        Ok(())
    }

    fn finish_close(&mut self) {
        self.state = SessionState::Closed;
        self.egress_image = None;
        self.pending_ingress = None;
        self.awaiting_leader_since = None;
    }

    /// Sends one `SessionCloseRequest`, offering up to [`SEND_ATTEMPTS`] times
    /// while back pressured (Java `closeSession`).
    #[cold]
    fn send_close_request(&self) {
        let mut buf = [0u8; SessionCloseRequestEncoder::HEADER_LENGTH + SessionCloseRequestEncoder::BLOCK_LENGTH];
        SessionCloseRequestEncoder::wrap_and_apply_header(&mut buf, 0)
            .leadership_term_id(self.leadership_term_id)
            .cluster_session_id(self.cluster_session_id);
        for _ in 0..SEND_ATTEMPTS {
            match self.ingress.offer(&buf) {
                Err(error) if error.is_retryable() => std::hint::spin_loop(),
                _ => return,
            }
        }
    }

    /// Polls egress fragments to `listener`, then advances the session state.
    ///
    /// It reassembles fragments into whole messages, decodes each once and
    /// calls `listener` for this session's messages only. Then it drives the
    /// session state (Java `pollStateChanges`). A `NewLeaderEvent` starts adding
    /// the new leader's ingress publication without waiting, and a later poll
    /// adopts connected ingress and the new term and leader only before
    /// `message_timeout` expires and while the new leader's egress image is open.
    /// The poll detects leader loss and enforces `new_leader_timeout` while
    /// awaiting a leader announcement. An accepted `SessionEvent(CLOSED)`
    /// closes the session directly. Polling also advances `PendingClose` to
    /// `Closed`. The poll returns without waiting for the transport.
    ///
    /// Call it on every loop iteration, together with
    /// [`Self::keep_alive_if_due`]. A `fragment_limit` of 0 advances the state
    /// only. The first nonzero poll selects regular or controlled callbacks
    /// for this session. Returns the number of fragments polled, or zero when
    /// the session is closed.
    /// A decode or callback error consumes the failing message and leaves
    /// later messages for another poll.
    ///
    /// # Errors
    ///
    /// A malformed frame ([`ClusterError::ProtocolError`]), a listener panic
    /// ([`ClusterError::ListenerPanicked`]), an Aeron poll failure, or a
    /// session-state failure such as a leader lost past its timeout or a failed
    /// reconnect. [`ClusterError::EgressPollModeChanged`] if a nonzero controlled
    /// poll already selected that mode.
    pub fn poll<L: EgressListener>(&mut self, listener: &mut L, fragment_limit: usize) -> Result<i32, ClusterError> {
        if self.state == SessionState::Closed {
            return Ok(0);
        }
        if fragment_limit == 0 {
            self.poll_state()?;
            return Ok(0);
        }
        self.select_egress_poll_mode(EgressPollMode::Regular)?;
        let mut ctx = self.poll_context(listener);
        let n = self
            .controlled_assembler
            .poll(
                &self.egress,
                |data, hdr| {
                    dispatch_polled(
                        &mut ctx,
                        data,
                        hdr,
                        |listener, session, frag, reserved| {
                            crate::egress::dispatch(listener, session, frag, reserved)
                                .map(|()| ControlledAction::Continue)
                        },
                        |listener, data| {
                            crate::egress::dispatch_extension(listener, data).map(|()| ControlledAction::Continue)
                        },
                    )
                },
                fragment_limit,
            )
            .map_err(|e| ClusterError::aeron("poll", e))?;
        self.apply_polled(ctx.closed_leader == Some(ctx.leader), ctx.new_leader, ctx.decode_err)?;
        Ok(n)
    }

    /// Polls egress fragments through a [`ControlledEgressListener`], allowing
    /// the listener to return [`ControlledAction::Abort`],
    /// [`ControlledAction::Break`], [`ControlledAction::Commit`], or
    /// [`ControlledAction::Continue`] per fragment (Java
    /// `AeronCluster.controlledPollEgress`), then advances the session state.
    ///
    /// Reassembles multi-fragment messages through Aeron's controlled fragment
    /// assembler without allocating per fragment, decodes each once, and calls
    /// `listener` for this session's messages only. Session lifecycle events
    /// (`SessionEvent`, `NewLeaderEvent`, `AdminResponse`, `Challenge`) and
    /// extension messages are dispatched on the same controlled path.
    ///
    /// - [`ControlledAction::Abort`] leaves the current fragment unconsumed so
    ///   the next poll redelivers the identical fragment at the same position.
    /// - [`ControlledAction::Break`] consumes the current fragment and stops
    ///   polling its image for this call.
    /// - [`ControlledAction::Commit`] commits the subscriber position to the
    ///   end of the current fragment and continues polling.
    /// - [`ControlledAction::Continue`] continues polling and commits the
    ///   subscriber position at the end of the poll call.
    ///
    /// A decode or callback error consumes the failing message and leaves
    /// later messages for another poll. A listener panic returns
    /// [`ClusterError::ListenerPanicked`].
    /// The first nonzero poll selects the assembly mode for the session.
    /// A zero limit advances session state only. A closed session returns zero.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// use ergo_aeron_cluster::{
    ///     AeronCluster, ClusterError, ControlledAction, ControlledEgressListener, SessionBuilder,
    /// };
    ///
    /// struct OneAtATime(Vec<Vec<u8>>);
    ///
    /// impl ControlledEgressListener for OneAtATime {
    ///     fn on_message(&mut self, _session_id: i64, _ts: i64, payload: &[u8]) -> ControlledAction {
    ///         self.0.push(payload.to_vec());
    ///         ControlledAction::Break
    ///     }
    /// }
    ///
    /// fn poll_once(client: &mut AeronCluster) -> Result<usize, ClusterError> {
    ///     let mut listener = OneAtATime(Vec::new());
    ///     client.controlled_poll_egress(&mut listener, 10)
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// A malformed frame ([`ClusterError::ProtocolError`]), a listener panic
    /// ([`ClusterError::ListenerPanicked`]), an Aeron poll failure, or a
    /// session-state failure such as a leader lost past its timeout or a failed
    /// reconnect. [`ClusterError::EgressPollModeChanged`] if a nonzero regular
    /// poll already selected that mode.
    pub fn controlled_poll_egress<L: ControlledEgressListener>(
        &mut self,
        listener: &mut L,
        fragment_limit: usize,
    ) -> Result<usize, ClusterError> {
        if self.state == SessionState::Closed {
            return Ok(0);
        }
        if fragment_limit == 0 {
            self.poll_state()?;
            return Ok(0);
        }
        self.select_egress_poll_mode(EgressPollMode::Controlled)?;
        let mut ctx = self.poll_context(listener);
        let n = self
            .controlled_assembler
            .poll(
                &self.egress,
                |data, hdr| {
                    dispatch_polled(
                        &mut ctx,
                        data,
                        hdr,
                        crate::egress::dispatch_controlled,
                        crate::egress::dispatch_controlled_extension,
                    )
                },
                fragment_limit,
            )
            .map_err(|e| ClusterError::aeron("controlled_poll_egress", e))?;
        self.apply_polled(ctx.closed_leader == Some(ctx.leader), ctx.new_leader, ctx.decode_err)?;
        Ok(usize::try_from(n).unwrap_or(0))
    }

    fn select_egress_poll_mode(&mut self, mode: EgressPollMode) -> Result<(), ClusterError> {
        if *self.egress_poll_mode.get_or_insert(mode) != mode {
            return Err(ClusterError::EgressPollModeChanged);
        }
        Ok(())
    }

    fn poll_context<'a, L>(&self, listener: &'a mut L) -> PollCtx<'a, L> {
        PollCtx {
            listener,
            new_leader: None,
            decode_err: None,
            expected_session_id: self.cluster_session_id,
            leader: LeaderIdentity {
                term: self.accepted_leadership_term_id.unwrap_or(self.leadership_term_id),
                image_session_id: self.egress_image.as_ref().map(|bound| bound.session_id),
            },
            closed_leader: None,
        }
    }

    /// An accepted CLOSED ends the session even if a fragment in the poll
    /// caused a decode or callback error.
    fn apply_polled(
        &mut self,
        session_closed: bool,
        new_leader: Option<NewLeader>,
        decode_err: Option<ClusterError>,
    ) -> Result<(), ClusterError> {
        if session_closed {
            self.finish_close();
        } else if let Some(event) = new_leader {
            self.on_new_leader_event(event)?;
        }
        if let Some(e) = decode_err {
            std::hint::cold_path();
            return Err(e);
        }
        self.poll_state()
    }

    /// Resolves the new leader's ingress channel before changing session state. The
    /// reconnect step enqueues the add and waits up to `message_timeout` for
    /// the publication to connect.
    #[cold]
    fn on_new_leader_event(&mut self, event: NewLeader) -> Result<(), ClusterError> {
        if !matches!(self.state, SessionState::Connected | SessionState::AwaitingNewLeader) {
            return Ok(());
        }
        let NewLeader {
            leadership_term_id,
            leader_member_id,
            ingress_endpoints,
            image_session_id,
        } = event;
        let template = self.ingress_channel.as_deref();
        let channel = if let Some(channel) = template.filter(|channel| uri::is_shared_ingress_channel(channel)) {
            channel.to_owned()
        } else {
            let endpoint = crate::poller::parse_leader_endpoint(&ingress_endpoints, leader_member_id)?.ok_or_else(
                || ClusterError::ReconnectFailed {
                    reason: format!(
                        "NewLeaderEvent listed no endpoint for leader member {leader_member_id}: {ingress_endpoints}"
                    ),
                },
            )?;
            uri::ingress_channel_for_endpoint(template, &endpoint)?
        };
        self.pending_ingress = Some(PendingIngress {
            channel: Some(channel),
            add: None,
            added: None,
            leadership_term_id,
            leader_member_id,
        });
        self.egress_image = EgressImage::bind(&self.egress, image_session_id);
        self.accepted_leadership_term_id = Some(leadership_term_id);
        self.state = SessionState::AwaitingNewLeader;
        self.awaiting_leader_since = Some(Instant::now());
        Ok(())
    }

    /// Swaps in the new leader's ingress publication once Aeron has added it
    /// and it has connected. A full command buffer leaves the channel queued
    /// for a retry within the original deadline. Other add failures are
    /// reported once, leaving the session awaiting a leader or its timeout.
    fn poll_pending_ingress(
        &mut self,
        enqueue: impl FnOnce(&Aeron, &CStr, i32) -> Result<AeronAsyncAddExclusivePublication, AeronCError>,
    ) -> Result<(), ClusterError> {
        if self.pending_ingress.is_none() || !self.can_connect_pending_ingress() {
            return Ok(());
        }
        let Some(pending) = self.pending_ingress.as_mut() else {
            return Ok(());
        };
        if let Some(add) = &pending.add {
            let polled = add.poll();
            match polled {
                Ok(None) => return Ok(()),
                Ok(Some(publication)) => pending.added = Some(publication),
                // The client took the add, but the driver's buffer had no room.
                Err(e) if ingress_enqueue_back_pressured(&e) => {
                    pending.add = None;
                    return Ok(());
                }
                Err(e) => {
                    pending.add = None;
                    pending.channel = None;
                    return Err(ClusterError::reconnect(format!("new leader ingress publication: {e}")));
                }
            }
            pending.add = None;
            pending.channel = None;
        } else if let Some(channel) = pending.channel.as_deref() {
            match enqueue(&self.aeron, channel, self.ingress_stream_id) {
                Ok(add) => pending.add = Some(add),
                Err(error) if ingress_enqueue_back_pressured(&error) => {}
                Err(error) => {
                    pending.channel = None;
                    return Err(ClusterError::aeron("enqueue new leader ingress publication", error));
                }
            }
            return Ok(());
        }
        let Some(ingress) = pending.added.take_if(|publication| publication.is_connected()) else {
            return Ok(());
        };
        let (max_message_length, max_payload_length) = publication_limits(&ingress)?;
        let (leadership_term_id, leader_member_id) = (pending.leadership_term_id, pending.leader_member_id);
        if !self.can_connect_pending_ingress() {
            return Ok(());
        }
        self.pending_ingress = None;
        self.ingress = ingress;
        self.max_message_length = max_message_length;
        self.max_payload_length = max_payload_length;
        self.leadership_term_id = leadership_term_id;
        self.leader_member_id = leader_member_id;
        if self.state == SessionState::AwaitingNewLeader {
            self.state = SessionState::Connected;
            self.awaiting_leader_since = None;
        }
        Ok(())
    }

    fn can_connect_pending_ingress(&self) -> bool {
        self.is_egress_connected()
            && self
                .awaiting_leader_since
                .is_some_and(|since| since.elapsed() < Duration::from_millis(self.message_timeout_ms))
    }

    /// The cluster-assigned session id (set after connect completes).
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub const fn cluster_session_id(&self) -> i64 {
        self.cluster_session_id
    }
    /// The current leadership term (set after connect completes).
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub const fn leadership_term_id(&self) -> i64 {
        self.leadership_term_id
    }
    /// The current leader's member id (set after connect completes).
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub const fn leader_member_id(&self) -> i32 {
        self.leader_member_id
    }

    /// Whether the ingress publication has a connected subscriber, the leader.
    /// This is the analogue of Java's `publication.isConnected()`, for callers
    /// that manage back pressure.
    #[must_use = "the connectivity decision is the point of calling this"]
    #[inline]
    pub fn is_ingress_connected(&self) -> bool {
        self.ingress.is_connected()
    }

    /// Whether the ingress publication is closed, which is fatal for this handle.
    #[must_use = "the closed-state decision is the point of calling this"]
    #[inline]
    pub fn is_ingress_closed(&self) -> bool {
        self.ingress.is_closed()
    }

    /// The ingress publication's current position.
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub fn ingress_position(&self) -> i64 {
        self.ingress.position()
    }

    /// The largest message the ingress publication accepts, session header
    /// included (Java `ingressPublication().maxMessageLength()`, which follows
    /// the channel's term length). [`Self::offer`] takes payloads up to this
    /// minus [`Self::SESSION_HEADER_LENGTH`]. Check your largest message
    /// against it at start-up rather than meet
    /// [`ClusterError::PayloadTooLarge`] later. A REDIRECT or new leader
    /// re-adds the configured ingress channel and changes only a unicast
    /// endpoint, so the limit holds across failover.
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub const fn ingress_max_message_length(&self) -> usize {
        self.max_message_length
    }

    /// The largest single-frame message the ingress publication accepts,
    /// session header included: the channel's MTU less the frame header (Java
    /// `ingressPublication().maxPayloadLength()`). [`Self::try_claim`] takes
    /// payloads up to the smaller of this and
    /// [`Self::ingress_max_message_length`], minus
    /// [`Self::SESSION_HEADER_LENGTH`]. [`Self::offer`] fragments anything
    /// larger.
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub const fn ingress_max_payload_length(&self) -> usize {
        self.max_payload_length
    }

    /// Whether the egress image this session is bound to is open (Java
    /// `!egressImage.isClosed()`). A connected session seeing `false` is the
    /// leader-loss signal [`Self::poll`] acts on. Other images on the egress
    /// subscription do not count: the image a failed leader leaves behind can
    /// close while its replacement is open.
    #[must_use = "the connectivity decision is the point of calling this"]
    #[inline]
    pub fn is_egress_connected(&self) -> bool {
        self.egress_image.as_ref().is_some_and(|bound| !bound.image.is_closed())
    }

    /// The correlation id of the egress image this session is bound to: the
    /// image that delivered its `SessionEvent(OK)` or, after a failover, its
    /// latest `NewLeaderEvent`. It is unique per image, so a change means the
    /// session moved to another image even if the session id is reused. `None`
    /// when that image had already closed when the event was handled.
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub fn egress_image_correlation_id(&self) -> Option<i64> {
        self.egress_image.as_ref().map(|bound| bound.correlation_id)
    }

    /// The session id of the egress image this session is bound to, which is
    /// the cluster member's egress publication (see
    /// [`Self::egress_image_correlation_id`]).
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub fn egress_image_session_id(&self) -> Option<i32> {
        self.egress_image.as_ref().map(|bound| bound.session_id)
    }

    /// The subscriber position of the egress image this session is bound to, or
    /// `None` when no image is bound.
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub fn egress_position(&self) -> Option<i64> {
        self.egress_image.as_ref().map(|bound| bound.image.position())
    }

    /// Asks the cluster to take a snapshot (Java
    /// `sendAdminRequestToTakeASnapshot`). The response reaches the egress
    /// listener through [`crate::EgressListener::on_admin_response`].
    ///
    /// A back-pressured claim is tried up to three times, as Java's
    /// `SEND_ATTEMPTS`.
    ///
    /// # Errors
    ///
    /// [`ClusterError::NotConnected`] while the session awaits a new leader,
    /// [`ClusterError::SessionClosed`] once it is closed, and
    /// [`ClusterError::Publication`] when Aeron refuses the claim: at once when
    /// the refusal is not retryable or the session leaves `Connected`, else
    /// after the third back-pressured attempt.
    pub fn send_admin_request_to_take_snapshot(&mut self, correlation_id: i64) -> Result<i64, ClusterError> {
        self.send_admin_request(correlation_id, AdminRequestType::SNAPSHOT, &[])
    }

    /// Advances the session state without polling fragments (Java
    /// `pollStateChanges`). It is the second half of [`Self::poll`].
    fn poll_state(&mut self) -> Result<(), ClusterError> {
        self.poll_pending_ingress(enqueue_leader_ingress)?;
        let connected = self.is_egress_connected();
        // The new leader's egress image closed before its ingress connected:
        // wait for another NewLeaderEvent from now (Java `onDisconnected`).
        if self.pending_ingress.is_some() && !connected {
            self.pending_ingress = None;
            self.awaiting_leader_since = Some(Instant::now());
        }
        // After a NewLeaderEvent the wait is for its publication, bounded by
        // message_timeout as Java bounds AWAIT_NEW_LEADER_CONNECTION.
        let awaiting = if self.pending_ingress.is_some() {
            Awaiting {
                what: "connection to the new leader within message_timeout",
                timeout_ms: self.message_timeout_ms,
            }
        } else {
            Awaiting {
                what: "NewLeaderEvent within new_leader_timeout",
                timeout_ms: self.new_leader_timeout_ms,
            }
        };
        let result = apply_state_transition(&mut self.state, &mut self.awaiting_leader_since, awaiting, connected);
        if self.state == SessionState::Closed {
            self.finish_close();
        }
        result
    }

    /// Starts a poll-driven connect. Call `poll()` on the returned
    /// [`AsyncClusterConnect`] to advance the handshake.
    pub fn connect_async(builder: crate::SessionBuilder, aeron_dir: impl Into<String>) -> AsyncClusterConnect {
        AsyncClusterConnect::new(builder, aeron_dir.into())
    }

    /// The current session state.
    #[must_use = "the state decision is the point of calling this"]
    pub const fn state(&self) -> SessionState {
        self.state
    }

    /// Claims a region of the ingress term buffer, writes the
    /// `SessionMessageHeader` into its first 32 bytes with ergon, and exposes
    /// the remaining `payload_len` bytes for the caller to fill in place.
    /// Mirrors Java `AeronCluster.tryClaim(length, claim)`.
    ///
    /// # Errors
    ///
    /// - [`ClusterError::NotConnected`] while the session awaits a new leader.
    /// - [`ClusterError::SessionClosed`] once the session is closed.
    /// - [`ClusterError::PayloadTooLarge`] if header plus payload exceeds
    ///   [`Self::ingress_max_payload_length`] or
    ///   [`Self::ingress_max_message_length`].
    /// - [`ClusterError::Publication`] if the claim fails or is back pressured.
    /// - [`ClusterError::BufferTooSmall`] if the claim buffer is shorter than
    ///   the 32-byte session header.
    ///
    /// # Hot path
    ///
    /// This is the hot publish path. The application payload is never copied
    /// through a temporary buffer: fill [`ClusterClaim::payload_mut`], then call
    /// [`ClusterClaim::commit`]. Discard the claim with [`ClusterClaim::abort`]
    /// or by dropping it.
    ///
    /// ```rust,no_run
    /// use ergo_aeron_cluster::{AeronCluster, ClusterError};
    ///
    /// fn publish(client: &mut AeronCluster, app_bytes: &[u8]) -> Result<(), ClusterError> {
    ///     let mut claim = client.try_claim(app_bytes.len())?;
    ///     claim.payload_mut().copy_from_slice(app_bytes);
    ///     claim.commit()?;
    ///     Ok(())
    /// }
    /// ```
    pub fn try_claim(&mut self, payload_len: usize) -> Result<ClusterClaim<'_>, ClusterError> {
        if self.state != SessionState::Connected {
            std::hint::cold_path();
            return Err(refused_send(self.state));
        }
        // A claim is one frame, so the max payload length caps it too.
        let maximum = self.max_message_length.min(self.max_payload_length);
        let total = MSG_HDR_TOTAL
            .checked_add(payload_len)
            .ok_or(ClusterError::PayloadTooLarge {
                operation: "try_claim",
                requested: payload_len,
                maximum,
            })?;
        if total > maximum {
            std::hint::cold_path();
            return Err(ClusterError::PayloadTooLarge {
                operation: "try_claim",
                requested: total,
                maximum,
            });
        }
        let mut claim = match self.ingress.try_claim(total) {
            Ok(claim) => claim,
            Err(error) => {
                return Err(track_ingress_error(
                    &mut self.state,
                    &mut self.pending_ingress,
                    &mut self.awaiting_leader_since,
                    ClusterError::from_offer_error("try_claim", error),
                ));
            }
        };

        if claim.data().len() < MSG_HDR_TOTAL {
            std::hint::cold_path();
            return Err(ClusterError::BufferTooSmall {
                needed: MSG_HDR_TOTAL,
                actual: claim.data().len(),
            });
        }
        SessionMessageHeaderEncoder::wrap_into_claim(&mut claim.data()[..MSG_HDR_TOTAL])?
            .leadership_term_id(self.leadership_term_id)
            .cluster_session_id(self.cluster_session_id)
            .timestamp(0);

        Ok(ClusterClaim { claim, payload_len })
    }
}

/// What an `AwaitingNewLeader` session waits for, and for how long.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Awaiting {
    what: &'static str,
    timeout_ms: u64,
}

/// The session state transition [`AeronCluster::poll`] applies, kept free of
/// I/O so unit tests can drive it.
pub(crate) fn apply_state_transition(
    state: &mut SessionState,
    awaiting_leader_since: &mut Option<Instant>,
    awaiting: Awaiting,
    egress_connected: bool,
) -> Result<(), ClusterError> {
    match *state {
        SessionState::Connected if !egress_connected => {
            *state = SessionState::AwaitingNewLeader;
            *awaiting_leader_since = Some(Instant::now());
        }
        SessionState::AwaitingNewLeader => {
            if let Some(since) = *awaiting_leader_since
                && since.elapsed() >= Duration::from_millis(awaiting.timeout_ms)
            {
                std::hint::cold_path();
                *state = SessionState::Closed;
                return Err(ClusterError::Disconnected {
                    reason: format!("no {} ({}ms)", awaiting.what, awaiting.timeout_ms),
                });
            }
        }
        SessionState::PendingClose => {
            *state = SessionState::Closed;
        }
        _ => {}
    }
    Ok(())
}

/// A claim on the ingress publication, written in place.
///
/// Fill `payload_mut()`, the bytes after the 32-byte `SessionMessageHeader`,
/// then promptly call `commit()`. Finish or drop the claim well before the
/// driver's publication unblock timeout (15 seconds by default), when the
/// driver may turn the claimed frame into padding.
#[must_use = "call commit() to publish or abort() to discard the claim"]
pub struct ClusterClaim<'a> {
    claim: AeronClaim<'a>,
    payload_len: usize,
}

impl ClusterClaim<'_> {
    /// The writable payload region after the `SessionMessageHeader`.
    #[inline]
    pub fn payload_mut(&mut self) -> &mut [u8] {
        let start = MSG_HDR_TOTAL;
        &mut self.claim.data()[start..start + self.payload_len]
    }

    /// The stream position Aeron assigned to this claim.
    #[must_use = "discarding this value is almost always a mistake"]
    #[inline]
    pub const fn position(&self) -> i64 {
        self.claim.position()
    }

    /// Commits the claimed bytes, publishing them to the cluster, and returns
    /// the stream position.
    ///
    /// # Errors
    ///
    /// None: Aeron's commit cannot fail.
    #[inline]
    pub fn commit(self) -> Result<i64, ClusterError> {
        Ok(self.claim.commit())
    }

    /// Aborts the claim, turning it into padding.
    ///
    /// # Errors
    ///
    /// None: Aeron's abort cannot fail.
    #[inline]
    pub fn abort(self) -> Result<(), ClusterError> {
        self.claim.abort();
        Ok(())
    }
}

/// A poll-driven Aeron connect, mirroring Java `AeronCluster.AsyncConnect`.
///
/// It does not use Tokio or `async`/`await`. Drive [`Self::poll`] from your
/// event loop until [`Self::is_complete`], then call [`Self::finish`]. Between
/// polls it answers challenges and follows redirects.
///
/// No poll waits on the media driver for a subscription or publication. They
/// are added with Aeron's async add and picked up by later polls, including the
/// publication a REDIRECT asks for. The first poll creates the Aeron client,
/// which maps the driver's `CnC` file and waits only if the driver is not
/// running yet.
#[must_use = "poll until is_complete(), then finish() to obtain the cluster client"]
pub struct AsyncClusterConnect {
    /// Declared first so the retained image is released before `egress`.
    egress_image: Option<EgressImage>,
    pending_egress: Option<AeronAsyncAddSubscription>,
    pending_ingress: Option<AeronAsyncAddExclusivePublication>,
    aeron: Option<Aeron>,
    ingress: Option<AeronExclusivePublication>,
    egress: Option<AeronSubscription>,
    /// Reassembles fragmented handshake events; made on the first egress poll.
    connect_assembler: Option<AeronControlledFragmentClosureAssembler>,
    /// Every member while `ingressEndpoints` is set. Empty for one channel.
    members: Vec<MemberIngress>,
    /// The members skipped because their add failed, for the timeout's reason.
    member_failures: String,
    builder: crate::SessionBuilder,
    aeron_dir: String,
    attempt: ConnectAttempt,
    /// The endpoint of the publication currently in `ingress`.
    active_endpoint: Option<String>,
    /// The user's timeout, else 20 s, until an OK replaces it with twice the heartbeat.
    concluded_new_leader_timeout_ms: u64,
    step: ConnectStep,
    started: Instant,
    /// Computed on the first poll so `new` cannot fail on an overflowing timeout.
    deadline: Option<Instant>,
    cluster_session_id: i64,
    leadership_term_id: i64,
    leader_member_id: i32,
}

/// A step of the [`AsyncClusterConnect`] state machine. Each call to
/// [`AsyncClusterConnect::poll`] may advance one step, and a step that waits
/// on the media driver spans several polls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectStep {
    /// Building the Aeron transport: client, publication and subscription.
    CreateTransport,
    /// Offering the session-connect request, once a REDIRECT's publication
    /// exists.
    SendConnect,
    /// Waiting for the `NewLeaderEvent` or OK response.
    PollResponse,
    /// The connect is complete and [`AsyncClusterConnect::finish`] may be called.
    Done,
}

impl AsyncClusterConnect {
    pub(crate) fn new(builder: crate::SessionBuilder, aeron_dir: String) -> Self {
        let attempt = ConnectAttempt::new(&builder);
        let concluded_new_leader_timeout_ms =
            protocol::conclude_new_leader_timeout_ms(builder.new_leader_timeout_ms, None);
        Self {
            egress_image: None,
            pending_egress: None,
            pending_ingress: None,
            aeron: None,
            ingress: None,
            egress: None,
            connect_assembler: None,
            members: Vec::new(),
            member_failures: String::new(),
            builder,
            aeron_dir,
            attempt,
            active_endpoint: None,
            concluded_new_leader_timeout_ms,
            step: ConnectStep::CreateTransport,
            started: Instant::now(),
            deadline: None,
            cluster_session_id: -1,
            leadership_term_id: -1,
            leader_member_id: -1,
        }
    }

    /// The current connect step.
    ///
    /// ```rust
    /// # use ergo_aeron_cluster::{SessionBuilder, ConnectStep, ClusterError};
    /// # fn poll_loop(builder: SessionBuilder) -> Result<(), ClusterError> {
    /// let mut conn = builder.connect_async("/dev/shm/aeron-driver");
    /// while !conn.is_complete() {
    ///     conn.poll()?;
    ///     match conn.step() {
    ///         ConnectStep::CreateTransport => { /* Aeron init */ }
    ///         ConnectStep::SendConnect     => { /* offered connect */ }
    ///         ConnectStep::PollResponse    => { /* waiting for leader */ }
    ///         ConnectStep::Done            => { /* ready */ }
    ///         _ => { /* steps added later */ }
    ///     }
    /// }
    /// let _client = conn.finish()?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Always include a wildcard (`_`) arm. The enum is
    /// [`#[non_exhaustive]`](ConnectStep), so a release can add steps without
    /// breaking your `match`.
    #[must_use = "the connect-step decision is the point of calling this"]
    pub const fn step(&self) -> ConnectStep {
        self.step
    }

    /// Whether the connect has completed and `finish()` can be called.
    #[must_use = "the completion decision is the point of calling this"]
    pub fn is_complete(&self) -> bool {
        self.step == ConnectStep::Done
    }

    /// Advances the connect by one unit of work. Returns `Ok(true)` if more
    /// polling is needed and `Ok(false)` once complete. Polling a completed
    /// connect again returns `Ok(false)` whatever the deadline.
    ///
    /// # Errors
    ///
    /// [`ClusterError::Timeout`] when the connect has not completed within the
    /// message timeout, or [`ClusterError::ConnectFailed`] naming the members
    /// when some could not be added; otherwise as [`AeronCluster::connect`] for
    /// the step that failed.
    pub fn poll(&mut self) -> Result<bool, ClusterError> {
        let deadline = if let Some(deadline) = self.deadline {
            deadline
        } else {
            let deadline = checked_deadline("async_connect", self.builder.message_timeout_ms)?;
            self.deadline = Some(deadline);
            deadline
        };
        // No deadline check once complete: an extra poll after a slow but
        // successful connect must not throw the connection away.
        if !self.is_complete() && Instant::now() > deadline {
            let timeout = ClusterError::Timeout {
                phase: "async_connect",
                after_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            };
            if self.member_failures.is_empty() {
                return Err(timeout);
            }
            return Err(ClusterError::ConnectFailed {
                reason: format!("{timeout}{}", self.member_failures),
            });
        }
        match self.step {
            ConnectStep::CreateTransport => self.poll_create_transport(),
            ConnectStep::SendConnect => {
                self.poll_pending_transport()?;
                if self.send_handshake()? == HandshakeOffer::Sent {
                    self.step = ConnectStep::PollResponse;
                }
                Ok(true)
            }
            ConnectStep::PollResponse => self.poll_response(),
            ConnectStep::Done => Ok(false),
        }
    }

    /// The `CreateTransport` step: adds the client, the egress subscription and
    /// the ingress publications, then polls until all are ready.
    fn poll_create_transport(&mut self) -> Result<bool, ClusterError> {
        if self.aeron.is_none() {
            self.builder.validate()?;
            let aeron = create_aeron(&self.builder, &self.aeron_dir)?;
            let egress_channel = uri::egress_channel_disabling_rejoin(self.builder.egress_for_aeron()?)?;
            self.pending_egress = Some(
                aeron
                    .async_add_subscription(&egress_channel, self.builder.egress_stream_id)
                    .map_err(|error| ClusterError::aeron("sub", error))?,
            );
            if self.builder.ingress_endpoints.is_some() {
                let map = self.builder.ingress_endpoints.clone().unwrap_or_default();
                for endpoint in crate::endpoints::parse_ingress_endpoints(&map)? {
                    self.members
                        .push(open_member(&aeron, &self.builder, &endpoint.endpoint)?);
                }
            } else {
                let ingress = self.builder.resolve_initial_ingress_for_aeron()?;
                self.pending_ingress = Some(
                    aeron
                        .async_add_exclusive_publication(&ingress, self.builder.ingress_stream_id)
                        .map_err(|error| ClusterError::aeron("pub", error))?,
                );
            }
            self.aeron = Some(aeron);
        }
        self.poll_pending_transport()?;
        poll_member_adds(&mut self.members, &mut self.member_failures)?;
        if self.attempt.response_channel.is_none()
            && let Some(egress) = &self.egress
        {
            self.attempt.response_channel = resolve_response_channel(egress);
        }
        if self.attempt.response_channel.is_some() {
            self.adopt_connected_member();
            if self.ingress.is_some() {
                self.step = ConnectStep::SendConnect;
            }
        }
        Ok(true)
    }

    fn send_handshake(&mut self) -> Result<HandshakeOffer, ClusterError> {
        if self.ingress.is_none() {
            poll_member_adds(&mut self.members, &mut self.member_failures)?;
            self.adopt_connected_member();
        }
        let (Some(aeron), Some(ingress)) = (&self.aeron, &self.ingress) else {
            return Ok(HandshakeOffer::Pending);
        };
        self.attempt.prepare(aeron)?;
        let result = self.attempt.offer(ingress)?;
        if result == HandshakeOffer::Disconnected {
            return_member(&mut self.members, &mut self.ingress, &mut self.active_endpoint);
        }
        Ok(result)
    }

    /// The `PollResponse` step: reads the handshake's response, answers a
    /// challenge or follows a redirect.
    fn poll_response(&mut self) -> Result<bool, ClusterError> {
        if self.attempt.challenge_bytes.is_some() && self.send_handshake()? != HandshakeOffer::Sent {
            return Ok(true);
        }
        if let Some((event, image_session_id)) = self.poll_one_event()?
            && let Some(correlation_id) = self.attempt.correlation_id
        {
            match protocol::classify_handshake(event, correlation_id, image_session_id)? {
                HandshakeEvent::Established {
                    cluster_session_id,
                    leadership_term_id,
                    leader_member_id,
                    leader_heartbeat_timeout_ns,
                    image_session_id,
                } => {
                    self.cluster_session_id = cluster_session_id;
                    self.leadership_term_id = leadership_term_id;
                    self.leader_member_id = leader_member_id;
                    self.concluded_new_leader_timeout_ms = protocol::conclude_new_leader_timeout_ms(
                        self.builder.new_leader_timeout_ms,
                        leader_heartbeat_timeout_ns,
                    );
                    self.egress_image = self
                        .egress
                        .as_ref()
                        .and_then(|egress| EgressImage::bind(egress, image_session_id));
                    self.step = ConnectStep::Done;
                    return Ok(false);
                }
                HandshakeEvent::AuthRejected { detail } => return Err(ClusterError::AuthRejected { detail }),
                HandshakeEvent::Redirect { endpoint } => self.follow_redirect(&endpoint)?,
                HandshakeEvent::Challenge {
                    cluster_session_id,
                    encoded_challenge,
                } => {
                    let response = challenge_response_bytes(&self.builder, &encoded_challenge);
                    begin_challenge(&mut self.attempt, self.aeron.as_ref(), cluster_session_id, &response)?;
                    let _ = self.send_handshake()?;
                }
                HandshakeEvent::Ignore => {}
            }
        }
        Ok(true)
    }

    /// Consumes the finished connect and returns the connected client.
    ///
    /// # Errors
    ///
    /// [`ClusterError::ConnectFailed`] when the connect has not completed
    /// ([`Self::is_complete`] is false).
    pub fn finish(self) -> Result<AeronCluster, ClusterError> {
        if self.step != ConnectStep::Done {
            return Err(ClusterError::ConnectFailed {
                reason: "connect not complete".into(),
            });
        }
        let keep_alive_interval_ms = keep_alive_interval_ms(self.builder.message_timeout_ms);
        let concluded_new_leader_timeout_ms = self.concluded_new_leader_timeout_ms;
        let Self {
            egress_image,
            aeron,
            ingress,
            egress,
            builder,
            cluster_session_id,
            leadership_term_id,
            leader_member_id,
            connect_assembler,
            ..
        } = self;
        let ingress =
            ingress.ok_or_else(|| ClusterError::connect("async connect finished without ingress publication"))?;
        let (max_message_length, max_payload_length) = publication_limits(&ingress)?;
        Ok(AeronCluster {
            egress_image,
            pending_ingress: None,
            aeron: aeron.ok_or_else(|| ClusterError::connect("async connect finished without Aeron client"))?,
            ingress,
            egress: egress
                .ok_or_else(|| ClusterError::connect("async connect finished without egress subscription"))?,
            cluster_session_id,
            leadership_term_id,
            accepted_leadership_term_id: None,
            leader_member_id,
            state: SessionState::Connected,
            awaiting_leader_since: None,
            ingress_stream_id: builder.ingress_stream_id,
            ingress_channel: builder.ingress_channel_c_str().map(CStr::to_owned),
            new_leader_timeout_ms: concluded_new_leader_timeout_ms,
            message_timeout_ms: builder.message_timeout_ms,
            last_keep_alive: Instant::now(),
            max_message_length,
            max_payload_length,
            keep_alive_interval_ms,
            egress_poll_mode: None,
            controlled_assembler: connect_assembler
                .ok_or_else(|| ClusterError::connect("async connect finished without an egress assembler"))?,
        })
    }

    /// Follows a REDIRECT. A single-channel connect adds the leader without
    /// waiting, and a fan-out connect reuses the leader's publication when it
    /// already exists.
    fn follow_redirect(&mut self, endpoint: &str) -> Result<(), ClusterError> {
        if self.members.is_empty() && self.active_endpoint.is_none() {
            self.queue_single_redirect(endpoint)?;
        } else {
            let aeron = self.aeron.as_ref().ok_or_else(|| ClusterError::ReconnectFailed {
                reason: "no aeron client for redirect".into(),
            })?;
            redirect_members(
                aeron,
                &self.builder,
                &mut self.members,
                &mut self.ingress,
                &mut self.active_endpoint,
                endpoint,
            )?;
        }
        self.attempt.on_redirect();
        self.step = ConnectStep::SendConnect;
        Ok(())
    }

    fn queue_single_redirect(&mut self, endpoint: &str) -> Result<(), ClusterError> {
        let channel = uri::ingress_channel_for_endpoint(self.builder.ingress_channel_c_str(), endpoint)?;
        let stream_id = self.builder.ingress_stream_id;
        let aeron = self.aeron.as_ref().ok_or_else(|| ClusterError::ReconnectFailed {
            reason: "no aeron client for redirect".into(),
        })?;
        let publication = aeron
            .async_add_exclusive_publication(&channel, stream_id)
            .map_err(|error| ClusterError::reconnect(format!("redirect publication: {error}")))?;
        self.pending_ingress = Some(publication);
        self.ingress = None;
        Ok(())
    }

    fn adopt_connected_member(&mut self) {
        if self.ingress.is_some() || self.members.is_empty() {
            return;
        }
        if let Some((endpoint, publication)) = take_connected(&mut self.members) {
            self.active_endpoint = Some(endpoint);
            self.ingress = Some(publication);
        }
    }

    /// Picks up the subscriptions and publications Aeron has finished adding,
    /// without waiting (Java `getSubscription(registrationId)`).
    fn poll_pending_transport(&mut self) -> Result<(), ClusterError> {
        if let Some(add) = &self.pending_egress
            && let Some(egress) = add.poll().map_err(|e| ClusterError::aeron("sub", e))?
        {
            self.egress = Some(egress);
            self.pending_egress = None;
        }
        if let Some(add) = &self.pending_ingress
            && let Some(ingress) = add.poll().map_err(|e| ClusterError::aeron("pub", e))?
        {
            self.ingress = Some(ingress);
            self.pending_ingress = None;
        }
        Ok(())
    }

    /// Polls one egress event, with the session id of the image that delivered it.
    fn poll_one_event(&mut self) -> Result<Option<(crate::poller::EgressEvent, Option<i32>)>, ClusterError> {
        let Some(egress) = self.egress.as_ref() else {
            return Ok(None);
        };
        let assembler = match &mut self.connect_assembler {
            Some(assembler) => assembler,
            empty @ None => empty.insert(
                AeronControlledFragmentClosureAssembler::new()
                    .map_err(|e| ClusterError::aeron("AeronControlledFragmentClosureAssembler", e))?,
            ),
        };
        poll_subscription(egress, assembler)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::error::Error;

    use crate::codecs::session::{
        EventCode, NewLeaderEventEncoder, NewLeaderEventFixedFields, SessionEventEncoder, SessionEventFixedFields,
        SessionMessageHeaderDecoder,
    };
    use ergo_aeron::{AeronDriver, AeronDriverContext, EmbeddedMediaDriver};

    const IPC: &CStr = c"aeron:ipc?term-length=64k";
    const TEST_SESSION: i64 = 99;
    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    /// Ask `done` every millisecond until it says yes, failing with `failure`
    /// after `TEST_TIMEOUT`.
    fn wait_until(failure: &str, mut done: impl FnMut() -> Result<bool, Box<dyn Error>>) -> Result<(), Box<dyn Error>> {
        let deadline = Instant::now() + TEST_TIMEOUT;
        while !done()? {
            if Instant::now() >= deadline {
                return Err(failure.into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// An embedded driver's context over a fresh directory, and that directory.
    fn driver_context(name: &str) -> Result<(AeronDriverContext, CString), Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("cluster-{name}-{}", std::process::id()));
        let dir = cformat!("{}", dir.display());
        let context = AeronDriverContext::new()?;
        context.set_dir(&dir)?;
        context.set_dir_delete_on_start(true)?;
        context.set_dir_delete_on_shutdown(true)?;
        Ok((context, dir))
    }

    fn ipc_client(
        name: &str,
    ) -> Result<(EmbeddedMediaDriver, AeronCluster, AeronExclusivePublication), Box<dyn Error>> {
        let (driver_ctx, dir) = driver_context(name)?;
        let driver = AeronDriver::launch_embedded(driver_ctx)?;
        let ctx = AeronContext::new()?;
        ctx.set_dir(&dir)?;
        let aeron = Aeron::new(&ctx)?;
        aeron.start()?;
        let builder = crate::SessionBuilder::default().ingress_channel(IPC.to_str()?)?;
        let egress = aeron.add_subscription(IPC, builder.egress_stream_id, TEST_TIMEOUT)?;
        let ingress = aeron.add_exclusive_publication(IPC, builder.ingress_stream_id, TEST_TIMEOUT)?;
        let publication = aeron.add_exclusive_publication(IPC, builder.egress_stream_id, TEST_TIMEOUT)?;
        let mut client = AeronCluster::unconnected(
            &builder,
            aeron,
            ingress,
            egress,
            AeronControlledFragmentClosureAssembler::new()?,
        )?;
        client.state = SessionState::Connected;
        client.cluster_session_id = TEST_SESSION;
        client.leadership_term_id = 10;
        client.leader_member_id = 0;
        let initial_image = publication.get_constants()?.session_id();
        wait_until("the initial egress image was not available", || {
            client.egress_image = EgressImage::bind(&client.egress, Some(initial_image));
            Ok(client.egress_image.is_some())
        })?;
        Ok((driver, client, publication))
    }

    #[derive(Default)]
    struct Payloads(Vec<Vec<u8>>);

    impl EgressListener for Payloads {
        fn on_message(&mut self, _: i64, _: i64, payload: &[u8]) {
            self.0.push(payload.to_vec());
        }
    }

    impl ControlledEgressListener for Payloads {
        fn on_message(&mut self, _: i64, _: i64, payload: &[u8]) -> ControlledAction {
            self.0.push(payload.to_vec());
            ControlledAction::Continue
        }
    }

    fn send_frame(publication: &AeronExclusivePublication, data: &[u8]) -> Result<(), Box<dyn Error>> {
        let deadline = Instant::now() + TEST_TIMEOUT;
        loop {
            let result = publication.offer(data);
            if result.is_ok() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!("egress offer failed: {result:?}").into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn send_leader(publication: &AeronExclusivePublication, term: i64, member: i32) -> Result<(), Box<dyn Error>> {
        let mut frame = [0; 128];
        let event = NewLeaderEventEncoder::wrap_and_apply_header(&mut frame, 0)
            .fixed(&NewLeaderEventFixedFields {
                leadership_term_id: term,
                cluster_session_id: TEST_SESSION,
                leader_member_id: member,
            })
            .ingress_endpoints(b"0=localhost:19010,1=localhost:19011")?;
        send_frame(publication, event.as_bytes_with_header())
    }

    fn poll_fragment(client: &mut AeronCluster, listener: &mut Payloads) -> Result<(), Box<dyn Error>> {
        wait_until("no egress fragment arrived", || Ok(client.poll(listener, 1)? > 0))
    }

    #[test]
    fn ipc_failover_accepts_a_new_leader_without_endpoints() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, publication) = ipc_client("leader-without-endpoints")?;
        let _reader = client
            .aeron
            .add_subscription(IPC, client.ingress_stream_id, TEST_TIMEOUT)?;
        let mut frame = [0; NewLeaderEventEncoder::compute_encoded_length_with_message_header(0)];
        let event = NewLeaderEventEncoder::wrap_and_apply_header(&mut frame, 0)
            .fixed(&NewLeaderEventFixedFields {
                leadership_term_id: 11,
                cluster_session_id: TEST_SESSION,
                leader_member_id: 1,
            })
            .ingress_endpoints(b"")?;
        send_frame(&publication, event.as_bytes_with_header())?;
        let mut listener = Payloads::default();
        poll_fragment(&mut client, &mut listener)?;
        wait_until("the new leader's IPC publication did not connect", || {
            client.poll(&mut listener, 0)?;
            Ok(client.state() == SessionState::Connected)
        })?;
        assert_eq!(client.leadership_term_id(), 11);
        assert_eq!(client.leader_member_id(), 1);
        assert!(client.offer(b"new term")? > 0);
        Ok(())
    }

    #[test]
    fn multicast_failover_keeps_the_channel_without_endpoints() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, publication) = ipc_client("multicast-leader-without-endpoints")?;
        let channel = c"aeron:udp?endpoint=224.0.1.1:40456|term-length=64k";
        client.ingress_channel = Some(channel.to_owned());
        client.on_new_leader_event(NewLeader {
            leadership_term_id: 11,
            leader_member_id: 1,
            ingress_endpoints: String::new(),
            image_session_id: Some(publication.get_constants()?.session_id()),
        })?;
        let mut queued_channel = None;
        client.poll_pending_ingress(|_, queued, _| {
            queued_channel = Some(queued.to_owned());
            Err(AeronCError::from_code(-1003))
        })?;
        assert_eq!(queued_channel.as_deref(), Some(channel));
        Ok(())
    }

    #[test]
    fn fanout_selects_a_member_after_the_egress_channel_is_ready() -> Result<(), Box<dyn Error>> {
        let (_driver, client, live) = ipc_client("fanout-response-channel")?;
        let first_reader = client.aeron.add_subscription(IPC, 103, TEST_TIMEOUT)?;
        let first = client.aeron.add_exclusive_publication(IPC, 103, TEST_TIMEOUT)?;
        wait_until("the first member did not connect", || Ok(first.is_connected()))?;
        let mut connect = crate::SessionBuilder::default().connect_async("");
        connect.aeron = Some(client.aeron.clone());
        connect.members.push(MemberIngress {
            endpoint: "first:9000".into(),
            add: None,
            publication: Some(first.clone()),
        });
        connect.poll()?;
        assert_eq!(connect.step(), ConnectStep::CreateTransport);
        first_reader.close()?;
        wait_until("the first member stayed connected", || Ok(!first.is_connected()))?;
        connect.members.push(MemberIngress {
            endpoint: "second:9000".into(),
            add: None,
            publication: Some(live),
        });
        connect.egress = Some(client.aeron.add_subscription(IPC, 102, TEST_TIMEOUT)?);
        connect.poll()?;
        connect.poll()?;
        assert_eq!(connect.step(), ConnectStep::PollResponse);
        assert_eq!(connect.active_endpoint.as_deref(), Some("second:9000"));
        Ok(())
    }

    fn fanout_sending_connect(client: &AeronCluster) -> AsyncClusterConnect {
        let mut connect = crate::SessionBuilder::default().connect_async("");
        connect.aeron = Some(client.aeron.clone());
        connect.ingress = Some(client.ingress.clone());
        connect.active_endpoint = Some("first:9000".into());
        connect.attempt.response_channel = Some(b"aeron:ipc".to_vec());
        connect.step = ConnectStep::SendConnect;
        connect
    }

    #[test]
    fn handshake_retries_the_connect_request_on_another_member() -> Result<(), Box<dyn Error>> {
        let (_driver, client, live) = ipc_client("fanout-lost-ingress")?;
        let mut connect = fanout_sending_connect(&client);
        connect.members.push(MemberIngress {
            endpoint: "second:9000".into(),
            add: None,
            publication: Some(live),
        });
        let deadline = Instant::now() + TEST_TIMEOUT;
        while connect.step() == ConnectStep::SendConnect && Instant::now() < deadline {
            assert!(connect.poll()?);
        }
        assert_eq!(connect.step(), ConnectStep::PollResponse);
        assert_eq!(connect.active_endpoint.as_deref(), Some("second:9000"));
        Ok(())
    }

    fn wait_for_ingress(publication: &AeronExclusivePublication, connected: bool) -> Result<(), Box<dyn Error>> {
        wait_until(&format!("ingress did not reach is_connected() == {connected}"), || {
            Ok(publication.is_connected() == connected)
        })
    }

    #[test]
    fn handshake_waits_for_ingress_after_redirect_to_current_member() -> Result<(), Box<dyn Error>> {
        let (_driver, client, responses) = ipc_client("redirect-current-ingress")?;
        let reader = client
            .aeron
            .add_subscription(IPC, client.ingress_stream_id, TEST_TIMEOUT)?;
        wait_for_ingress(&client.ingress, true)?;
        let mut connect = fanout_sending_connect(&client);
        let egress = client.aeron.add_subscription(IPC, 102, TEST_TIMEOUT)?;
        let image_session_id = responses.get_constants()?.session_id();
        wait_until("the redirect egress image was not available", || {
            Ok(EgressImage::bind(&egress, Some(image_session_id)).is_some())
        })?;
        connect.egress = Some(egress);
        assert!(connect.poll()?);
        assert_eq!(connect.step(), ConnectStep::PollResponse);
        let correlation_id = connect
            .attempt
            .correlation_id
            .ok_or("no connect request correlation id")?;

        let detail = b"0=first:9000";
        let mut frame = vec![0; SessionEventEncoder::compute_encoded_length_with_message_header(detail.len())];
        let redirect = SessionEventEncoder::wrap_and_apply_header(&mut frame, 0)
            .fixed(&SessionEventFixedFields {
                correlation_id,
                cluster_session_id: TEST_SESSION,
                leadership_term_id: 10,
                leader_member_id: 0,
                code: EventCode::REDIRECT,
                version: Some(0),
                leader_heartbeat_timeout_ns: None,
            })
            .detail(detail)?;
        send_frame(&responses, redirect.as_bytes_with_header())?;
        let deadline = Instant::now() + TEST_TIMEOUT;
        while connect.step() == ConnectStep::PollResponse && Instant::now() < deadline {
            assert!(connect.poll()?);
        }
        assert_eq!(connect.step(), ConnectStep::SendConnect);

        reader.close()?;
        wait_for_ingress(&client.ingress, false)?;
        assert!(connect.poll()?);
        assert_eq!(connect.step(), ConnectStep::SendConnect);

        let _reader = client
            .aeron
            .add_subscription(IPC, client.ingress_stream_id, TEST_TIMEOUT)?;
        wait_for_ingress(&client.ingress, true)?;
        assert!(connect.poll()?);
        assert_eq!(connect.step(), ConnectStep::PollResponse);
        assert_eq!(connect.active_endpoint.as_deref(), Some("first:9000"));
        assert_ne!(connect.attempt.correlation_id, Some(correlation_id));
        Ok(())
    }

    #[test]
    fn handshake_times_out_when_ingress_stays_disconnected() -> Result<(), Box<dyn Error>> {
        let (_driver, client, _egress) = ipc_client("disconnected-ingress-deadline")?;
        let mut connect = fanout_sending_connect(&client);
        let deadline = Instant::now() + Duration::from_millis(100);
        connect.deadline = Some(deadline);
        assert!(connect.poll()?);
        assert_eq!(connect.step(), ConnectStep::SendConnect);
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
        let result = connect.poll();
        assert!(
            matches!(
                result,
                Err(ClusterError::Timeout {
                    phase: "async_connect",
                    ..
                })
            ),
            "{result:?}"
        );
        Ok(())
    }

    #[test]
    fn handshake_retries_the_challenge_response_on_another_member() -> Result<(), Box<dyn Error>> {
        let (_driver, client, live) = ipc_client("fanout-lost-challenge-ingress")?;
        let mut connect = fanout_sending_connect(&client);
        connect.step = ConnectStep::PollResponse;
        connect.attempt.on_challenge(&client.aeron, TEST_SESSION, b"response")?;
        connect.members.push(MemberIngress {
            endpoint: "second:9000".into(),
            add: None,
            publication: Some(live),
        });
        let deadline = Instant::now() + TEST_TIMEOUT;
        while connect.attempt.challenge_bytes.is_some() && Instant::now() < deadline {
            assert!(connect.poll()?);
        }
        assert!(connect.attempt.challenge_bytes.is_none());
        assert_eq!(connect.step(), ConnectStep::PollResponse);
        assert_eq!(connect.active_endpoint.as_deref(), Some("second:9000"));
        Ok(())
    }

    fn send_closed(publication: &AeronExclusivePublication, term: i64, member: i32) -> Result<(), Box<dyn Error>> {
        let mut frame = [0; 128];
        let event = SessionEventEncoder::wrap_and_apply_header(&mut frame, 0)
            .fixed(&SessionEventFixedFields {
                correlation_id: 0,
                cluster_session_id: TEST_SESSION,
                leadership_term_id: term,
                leader_member_id: member,
                code: EventCode::CLOSED,
                version: Some(0),
                leader_heartbeat_timeout_ns: None,
            })
            .detail(b"")?;
        send_frame(publication, event.as_bytes_with_header())
    }

    fn stage_connected_ingress(
        client: &mut AeronCluster,
        image_session_id: i32,
    ) -> Result<AeronSubscription, Box<dyn Error>> {
        let reader = client
            .aeron
            .add_subscription(IPC, client.ingress_stream_id, TEST_TIMEOUT)?;
        let publication = client
            .aeron
            .add_exclusive_publication(IPC, client.ingress_stream_id, TEST_TIMEOUT)?;
        wait_until("pending ingress did not connect", || Ok(publication.is_connected()))?;
        client.on_new_leader_event(NewLeader {
            leadership_term_id: 12,
            leader_member_id: 1,
            ingress_endpoints: "1=localhost:19011".into(),
            image_session_id: Some(image_session_id),
        })?;
        let pending = client.pending_ingress.as_mut().ok_or("missing pending ingress")?;
        pending.channel = None;
        pending.added = Some(publication);
        Ok(reader)
    }

    #[test]
    fn pending_ingress_does_not_connect_after_its_deadline() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, old) = ipc_client("ingress-deadline")?;
        let _reader = stage_connected_ingress(&mut client, old.get_constants()?.session_id())?;
        client.awaiting_leader_since = Instant::now().checked_sub(Duration::from_millis(client.message_timeout_ms));
        let result = client.poll(&mut Payloads::default(), 0);
        assert!(matches!(result, Err(ClusterError::Disconnected { .. })), "{result:?}");
        assert_eq!(client.state(), SessionState::Closed);
        assert_eq!(client.leadership_term_id(), 10);
        Ok(())
    }

    #[test]
    fn pending_ingress_does_not_connect_after_its_egress_closes() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, old) = ipc_client("ingress-image-closed")?;
        let _reader = stage_connected_ingress(&mut client, old.get_constants()?.session_id())?;
        old.close()?;
        wait_until("the bound egress image stayed open", || {
            Ok(!client.is_egress_connected())
        })?;
        client.poll(&mut Payloads::default(), 0)?;
        assert_eq!(client.state(), SessionState::AwaitingNewLeader);
        assert_eq!(client.leadership_term_id(), 10);
        assert_eq!(client.leader_member_id(), 0);
        assert!(client.pending_ingress.is_none());
        Ok(())
    }

    #[test]
    fn older_and_duplicate_leader_events_cannot_replace_a_pending_term() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, old) = ipc_client("leader-order")?;
        let new = client.aeron.add_exclusive_publication(IPC, 102, TEST_TIMEOUT)?;
        let mut listener = Payloads::default();
        send_leader(&new, 12, 1)?;
        poll_fragment(&mut client, &mut listener)?;
        let image = client.egress_image_session_id();
        let deadline_start = client.awaiting_leader_since;
        send_leader(&old, 11, 0)?;
        poll_fragment(&mut client, &mut listener)?;
        assert_eq!(client.pending_ingress.as_ref().map(|p| p.leadership_term_id), Some(12));
        send_leader(&new, 12, 1)?;
        poll_fragment(&mut client, &mut listener)?;
        assert_eq!(client.egress_image_session_id(), image);
        assert_eq!(client.awaiting_leader_since, deadline_start);

        send_leader(&new, 14, 1)?;
        send_leader(&old, 13, 0)?;
        assert_eq!(client.poll(&mut listener, 2)?, 2, "both images had a frame");
        assert_eq!(client.pending_ingress.as_ref().map(|p| p.leadership_term_id), Some(14));
        assert_eq!(client.egress_image_session_id(), image);
        Ok(())
    }

    #[test]
    fn stale_close_from_the_previous_image_cannot_close_the_session() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, old) = ipc_client("stale-close")?;
        let new = client.aeron.add_exclusive_publication(IPC, 102, TEST_TIMEOUT)?;
        let mut listener = Payloads::default();
        send_leader(&new, 12, 1)?;
        send_closed(&old, 10, 0)?;
        assert_eq!(client.poll(&mut listener, 2)?, 2, "both images had a frame");
        assert_eq!(client.state(), SessionState::AwaitingNewLeader);

        send_closed(&old, 12, 1)?;
        poll_fragment(&mut client, &mut listener)?;
        assert_eq!(client.state(), SessionState::AwaitingNewLeader);

        send_closed(&new, 12, 1)?;
        poll_fragment(&mut client, &mut listener)?;
        assert_eq!(client.state(), SessionState::Closed);
        Ok(())
    }

    #[test]
    fn new_leader_can_close_the_session_before_announcing_itself() -> Result<(), Box<dyn Error>> {
        #[derive(Default)]
        struct Events {
            closed: bool,
            new_leader: bool,
        }
        impl EgressListener for Events {
            fn on_message(&mut self, _: i64, _: i64, _: &[u8]) {}
            fn on_session_event(&mut self, _: i64, _: i64, _: i64, _: i32, code: EventCode, _: &str) {
                self.closed |= code == EventCode::CLOSED;
            }
            fn on_new_leader(&mut self, _: i64, _: i64, _: i32, _: &str) {
                self.new_leader = true;
            }
        }

        let (_driver, mut client, _old) = ipc_client("close-before-leader")?;
        let new = client.aeron.add_exclusive_publication(IPC, 102, TEST_TIMEOUT)?;
        send_closed(&new, 12, 1)?;
        send_leader(&new, 12, 1)?;

        let mut events = Events::default();
        assert_eq!(client.poll(&mut events, 2)?, 2);
        assert!(events.closed);
        assert!(!events.new_leader);
        assert_eq!(client.state(), SessionState::Closed);
        assert!(client.pending_ingress.is_none());
        Ok(())
    }

    #[test]
    fn current_term_can_close_the_session_without_a_bound_image() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, publication) = ipc_client("close-without-bound-image")?;
        client.egress_image = None;
        send_closed(&publication, client.leadership_term_id(), 0)?;
        poll_fragment(&mut client, &mut Payloads::default())?;
        assert_eq!(client.state(), SessionState::Closed);
        Ok(())
    }

    fn send_message(publication: &AeronExclusivePublication, payload: u8) -> Result<(), Box<dyn Error>> {
        let mut frame = [0; MSG_HDR_TOTAL + 1];
        SessionMessageHeaderEncoder::wrap_and_apply_header(&mut frame, 0)
            .leadership_term_id(10)
            .cluster_session_id(TEST_SESSION);
        frame[MSG_HDR_TOTAL] = payload;
        send_frame(publication, &frame)
    }

    #[test]
    fn regular_poll_preserves_the_batch_after_a_decode_error() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, publication) = ipc_client("regular-decode-error")?;
        send_frame(&publication, &[0])?;
        send_frame(&publication, &[1])?;
        send_message(&publication, 2)?;

        let mut listener = Payloads::default();
        assert!(matches!(
            client.poll(&mut listener, 8),
            Err(ClusterError::ProtocolError { .. })
        ));
        assert_eq!(listener.0, Vec::<Vec<u8>>::new());
        assert!(matches!(
            client.poll(&mut listener, 8),
            Err(ClusterError::ProtocolError { .. })
        ));
        assert_eq!(client.poll(&mut listener, 8)?, 1);
        assert_eq!(listener.0, [vec![2]]);
        Ok(())
    }

    #[test]
    fn regular_poll_preserves_the_batch_after_a_listener_panic() -> Result<(), Box<dyn Error>> {
        #[derive(Default)]
        struct Listener {
            delivered: Vec<Vec<u8>>,
        }
        impl EgressListener for Listener {
            fn on_message(&mut self, _: i64, _: i64, payload: &[u8]) {
                assert_ne!(payload, [0]);
                self.delivered.push(payload.to_vec());
            }
        }

        let (_driver, mut client, publication) = ipc_client("regular-listener-panic")?;
        send_message(&publication, 0)?;
        send_frame(&publication, &[0])?;
        send_message(&publication, 2)?;

        let mut listener = Listener::default();
        assert!(matches!(
            client.poll(&mut listener, 8),
            Err(ClusterError::ListenerPanicked { .. })
        ));
        assert_eq!(listener.delivered, Vec::<Vec<u8>>::new());
        assert!(matches!(
            client.poll(&mut listener, 8),
            Err(ClusterError::ProtocolError { .. })
        ));
        assert_eq!(client.poll(&mut listener, 8)?, 1);
        assert_eq!(listener.delivered, [vec![2]]);
        Ok(())
    }

    #[test]
    fn controlled_poll_preserves_an_error_on_another_image() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, first) = ipc_client("controlled-image-error")?;
        let second = client.aeron.add_exclusive_publication(IPC, 102, TEST_TIMEOUT)?;
        send_frame(&first, &[0])?;
        send_frame(&second, &[1])?;

        let mut listener = Payloads::default();
        for _ in 0..2 {
            assert!(matches!(
                client.controlled_poll_egress(&mut listener, 8),
                Err(ClusterError::ProtocolError { .. })
            ));
        }
        assert_eq!(client.controlled_poll_egress(&mut listener, 8)?, 0);
        Ok(())
    }

    #[test]
    fn regular_poll_returns_zero_after_the_cluster_closes_the_session() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, publication) = ipc_client("closed-regular-poll")?;
        let mut listener = Payloads::default();
        send_closed(&publication, 10, 0)?;
        poll_fragment(&mut client, &mut listener)?;
        assert_eq!(client.state(), SessionState::Closed);
        send_message(&publication, 1)?;
        assert_eq!(client.poll(&mut listener, 8)?, 0);
        assert_eq!(listener.0, Vec::<Vec<u8>>::new());
        assert!(!client.is_egress_connected());
        Ok(())
    }

    #[test]
    fn controlled_poll_returns_zero_after_the_caller_closes_the_session() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, publication) = ipc_client("closed-controlled-poll")?;
        let mut listener = Payloads::default();
        send_message(&publication, 1)?;
        client.close()?;
        assert_eq!(client.controlled_poll_egress(&mut listener, 8)?, 0);
        assert_eq!(listener.0, Vec::<Vec<u8>>::new());
        assert!(!client.is_egress_connected());
        Ok(())
    }

    /// The add that leader failover queues again: a full command buffer never
    /// reached the driver, so it must not fail the session.
    #[test]
    fn a_full_command_buffer_is_retried() -> Result<(), Box<dyn Error>> {
        let (driver_ctx, dir) = driver_context("command-full")?;
        let _driver = AeronDriver::launch_embedded(driver_ctx)?;
        let ctx = AeronContext::new()?;
        ctx.set_dir(&dir)?;
        // The conductor drains its command queue between these sleeps.
        ctx.set_idle_sleep_duration(Duration::from_secs(1))?;
        let aeron = Aeron::new(&ctx)?;
        aeron.start()?;
        let mut queued = Vec::new();
        let error = loop {
            match enqueue_leader_ingress(&aeron, IPC, 1) {
                Ok(add) => queued.push(add),
                Err(error) => break error,
            }
            assert!(queued.len() < 100_000, "the command queue never filled");
        };
        assert!(ingress_enqueue_back_pressured(&error), "{error:?}");
        Ok(())
    }

    #[test]
    fn blocking_single_channel_connect_bounds_the_transport_add() -> Result<(), Box<dyn Error>> {
        let (context, dir) = driver_context("connect-budget")?;
        let driver = AeronDriver::new(&context)?.start_manual()?;
        driver.do_work()?;
        // The client can find the driver, but it cannot finish a registration
        // until the next manual driver duty cycle.
        let builder = crate::SessionBuilder::default()
            .ingress_channel(IPC.to_str()?)?
            .egress_channel(IPC.to_str()?)?
            .message_timeout(Duration::from_millis(100))?;
        let started = Instant::now();
        let error = builder
            .connect(dir.to_str()?)
            .err()
            .ok_or("connect succeeded without a transport")?;
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "connect waited {:?}: {error}",
            started.elapsed()
        );
        assert!(
            matches!(
                error,
                ClusterError::Timeout {
                    phase: "connect",
                    after_ms: 100
                }
            ),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn failed_leader_enqueue_keeps_the_candidate_and_disables_old_ingress() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, old) = ipc_client("leader-enqueue")?;
        let image_session_id = old.get_constants()?.session_id();
        let event = NewLeader {
            leadership_term_id: 12,
            leader_member_id: 1,
            ingress_endpoints: "1=localhost:19011".into(),
            image_session_id: Some(image_session_id),
        };
        client.on_new_leader_event(event)?;
        let since = client.awaiting_leader_since;
        let mut tried = false;
        client.poll_pending_ingress(|_, channel, _| {
            assert_eq!(channel, IPC);
            tried = true;
            Err(AeronCError::from_code(-1003))
        })?;
        assert!(tried);
        assert_eq!(client.awaiting_leader_since, since);
        assert_eq!(client.state(), SessionState::AwaitingNewLeader);
        assert!(matches!(client.offer(b"old term"), Err(ClusterError::NotConnected)));
        assert!(matches!(client.send_keep_alive(), Err(ClusterError::NotConnected)));
        assert_eq!(client.pending_ingress.as_ref().map(|p| p.leadership_term_id), Some(12));

        let _ingress_reader = client
            .aeron
            .add_subscription(IPC, client.ingress_stream_id, TEST_TIMEOUT)?;
        wait_until("the publication add did not retry", || {
            client.poll(&mut Payloads::default(), 0)?;
            Ok(client.state() == SessionState::Connected)
        })?;
        assert_eq!(client.leadership_term_id(), 12);
        Ok(())
    }

    /// Aeron's client takes the add, then finds no room in the driver's buffer.
    #[test]
    fn a_leader_add_the_busy_driver_refuses_is_retried() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, old) = ipc_client("leader-add-refused")?;
        let _ingress_reader = client
            .aeron
            .add_subscription(IPC, client.ingress_stream_id, TEST_TIMEOUT)?;
        client.on_new_leader_event(NewLeader {
            leadership_term_id: 12,
            leader_member_id: 1,
            ingress_endpoints: "1=localhost:19011".into(),
            image_session_id: Some(old.get_constants()?.session_id()),
        })?;
        let since = client.awaiting_leader_since;

        // A driver that does no work. Eleven adds of 100 KB overflow its
        // buffer, which Aeron does not let us make smaller than 1 MiB.
        let (driver_ctx, dir) = driver_context("busy-driver")?;
        let busy_driver = AeronDriver::new(&driver_ctx)?.start_manual()?;
        busy_driver.do_work()?;
        let ctx = AeronContext::new()?;
        ctx.set_dir(&dir)?;
        let busy = Aeron::new(&ctx)?;
        busy.start()?;
        let long = cformat!("aeron:ipc?alias={}", "x".repeat(100_000));
        let deadline = Instant::now() + TEST_TIMEOUT;
        let mut queued = Vec::new();
        while queued.len() < 11 {
            match enqueue_leader_ingress(&busy, &long, 1) {
                Ok(add) => queued.push(add),
                Err(error) if ingress_enqueue_back_pressured(&error) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(error) => return Err(error.into()),
            }
        }

        let add_is_pending = |client: &AeronCluster| client.pending_ingress.as_ref().is_some_and(|p| p.add.is_some());
        while !add_is_pending(&client) {
            client.poll_pending_ingress(|_, _, stream_id| enqueue_leader_ingress(&busy, &long, stream_id))?;
            if Instant::now() >= deadline {
                return Err("the client never took the add".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // Only a refusal ends this add: the driver does no work.
        while add_is_pending(&client) {
            client.poll_pending_ingress(|_, _, _| Err(AeronCError::from_code(-1003)))?;
            if Instant::now() >= deadline {
                return Err("the busy driver never refused the add".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            client.awaiting_leader_since, since,
            "a retry must not extend the deadline"
        );
        while client.state() != SessionState::Connected {
            client.poll(&mut Payloads::default(), 0)?;
            if Instant::now() >= deadline {
                return Err("the publication add did not retry".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(client.leadership_term_id(), 12);
        Ok(())
    }

    /// A retry loop that polls between attempts outlasts an election.
    #[test]
    fn offer_retries_reach_the_new_leader() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, publication) = ipc_client("offer-retries")?;
        send_leader(&publication, 11, 1)?;
        let mut listener = Payloads::default();
        poll_fragment(&mut client, &mut listener)?;
        assert_eq!(client.state(), SessionState::AwaitingNewLeader);

        let mut new_leader = None;
        let mut refusals = 0;
        let deadline = Instant::now() + TEST_TIMEOUT;
        while let Err(error) = client.offer(b"order") {
            assert!(error.is_retryable(), "gave up during the election: {error}");
            if Instant::now() >= deadline {
                return Err("the new leader never took the offer".into());
            }
            refusals += 1;
            if refusals == 5 {
                new_leader = Some(
                    client
                        .aeron
                        .add_subscription(IPC, client.ingress_stream_id, TEST_TIMEOUT)?,
                );
            }
            client.poll(&mut listener, 0)?;
            std::thread::sleep(Duration::from_millis(1));
        }
        let new_leader = new_leader.ok_or("the offer landed before a leader existed")?;
        assert_eq!(client.leadership_term_id(), 11);

        // Every copy the offer published is already in the log: read to the first empty poll.
        let mut received = Vec::new();
        loop {
            let polled = new_leader.poll_fragments(|data, _| received.push(data.to_vec()), 10)?;
            if polled == 0 && !received.is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                return Err("the new leader never read the offer".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(received.len(), 1, "one accepted offer is one message");
        let header = SessionMessageHeaderDecoder::try_decode(&received[0], 0)?;
        assert_eq!(
            (header.leadership_term_id(), header.cluster_session_id()),
            (11, TEST_SESSION)
        );
        assert_eq!(header.get_metadata().remaining(), b"order");
        Ok(())
    }

    #[test]
    fn sends_on_a_closed_session_are_not_retryable() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, _publication) = ipc_client("closed-sends")?;
        client.close()?;
        let refusals = [
            client.offer(b"late").err(),
            client.offer_vectors(&[b"late"]).err(),
            client.try_claim(4).err(),
            client.send_keep_alive().err(),
            client.send_admin_request_to_take_snapshot(1).err(),
        ];
        for refusal in refusals {
            let error = refusal.ok_or("a closed session accepted a send")?;
            assert!(matches!(error, ClusterError::SessionClosed), "{error}");
            assert!(!error.is_retryable());
        }
        Ok(())
    }

    #[test]
    fn a_message_too_long_maps_to_aerons_code() -> Result<(), Box<dyn Error>> {
        let (_driver, _client, publication) = ipc_client("too-long")?;
        let max_length = publication.get_constants()?.max_message_length();
        let Err(error) = publication.offer(&vec![0; max_length + 1]) else {
            return Err("an offer over the maximum was accepted".into());
        };
        assert!(
            matches!(&error, AeronOfferError::MessageTooLong(lengths)
                if (lengths.length(), lengths.max_length()) == (max_length + 1, max_length)),
            "{error}"
        );
        let mapped = PublicationFailure::from_offer_error(&error);
        assert_eq!(mapped, PublicationFailure::Other(-6));
        assert!(!mapped.is_retryable());
        assert_eq!(mapped.raw_code(), Some(-6));
        Ok(())
    }

    #[test]
    fn egress_poll_mode_cannot_change_mid_message() -> Result<(), Box<dyn Error>> {
        let (_driver, mut client, publication) = ipc_client("fragment-mode")?;
        let payload = vec![7; publication.get_constants()?.max_payload_length()];
        let mut frame = vec![0; MSG_HDR_TOTAL + payload.len()];
        SessionMessageHeaderEncoder::wrap_and_apply_header(&mut frame, 0)
            .leadership_term_id(10)
            .cluster_session_id(TEST_SESSION);
        frame[MSG_HDR_TOTAL..].copy_from_slice(&payload);
        send_frame(&publication, &frame)?;
        let mut listener = Payloads::default();
        // A zero-limit poll must leave the choice open.
        client.controlled_poll_egress(&mut listener, 0)?;
        poll_fragment(&mut client, &mut listener)?;
        assert!(listener.0.is_empty(), "only the prefix was consumed");
        assert!(
            matches!(
                client.controlled_poll_egress(&mut listener, 1),
                Err(ClusterError::EgressPollModeChanged)
            ),
            "the final fragment must be left for the original assembler"
        );
        poll_fragment(&mut client, &mut listener)?;
        assert_eq!(listener.0, [payload]);
        Ok(())
    }

    const AWAITING_LEADER: Awaiting = Awaiting {
        what: "NewLeaderEvent within new_leader_timeout",
        timeout_ms: 5_000,
    };

    #[test]
    fn test_msg_header_total_is_32() {
        // MessageHeader (8) plus the SessionMessageHeader block (24).
        assert_eq!(MSG_HDR_TOTAL, 32);
    }

    #[test]
    fn test_session_constants() {
        use crate::codecs::session::{
            SessionCloseRequestEncoder, SessionKeepAliveEncoder, SessionMessageHeaderEncoder,
        };
        assert_eq!(SessionMessageHeaderEncoder::TEMPLATE_ID, 1);
        assert_eq!(SessionKeepAliveEncoder::TEMPLATE_ID, 5);
        assert_eq!(SessionCloseRequestEncoder::TEMPLATE_ID, 4);
    }

    #[test]
    fn test_encoded_length_matches_encode_connect_request() -> Result<(), Box<dyn std::error::Error>> {
        use crate::codecs::session::SessionConnectRequestEncoder;

        use crate::codecs::session::SessionConnectRequestFixedFields;
        let ch = b"aeron:udp?endpoint=localhost:9999";
        let creds = b"user:pass";
        let info = protocol::client_info_bytes(protocol::DEFAULT_CLIENT_NAME);
        let len =
            SessionConnectRequestEncoder::compute_encoded_length_with_message_header(ch.len(), creds.len(), info.len());
        let mut buf = vec![0u8; len];
        let complete = SessionConnectRequestEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&SessionConnectRequestFixedFields {
                correlation_id: 0,
                response_stream_id: 102,
                version: Some(0),
            })
            .response_channel(ch)?
            .encoded_credentials(creds)?
            .client_info(&info)?;
        assert_eq!(
            complete.as_bytes_with_header().len(),
            len,
            "EncodedLength compute must equal as_bytes_with_header for connect request"
        );
        Ok(())
    }

    #[test]
    fn test_encoded_length_matches_encode_challenge_response() -> Result<(), Box<dyn std::error::Error>> {
        use crate::codecs::session::{ChallengeResponseEncoder, ChallengeResponseFixedFields};

        let creds = b"challenge-response-bytes";
        let len = ChallengeResponseEncoder::compute_encoded_length_with_message_header(creds.len());
        let mut buf = vec![0u8; len];
        let complete = ChallengeResponseEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&ChallengeResponseFixedFields {
                correlation_id: 1,
                cluster_session_id: 2,
            })
            .encoded_credentials(creds)?;
        assert_eq!(
            complete.as_bytes_with_header().len(),
            len,
            "EncodedLength compute must equal as_bytes_with_header for challenge response"
        );
        Ok(())
    }

    #[test]
    fn test_keep_alive_buffer_is_stack_sized_by_encoded_length() {
        use crate::codecs::session::SessionKeepAliveEncoder;
        // The keep-alive has no variable fields, so the stack array can use ENCODED_LENGTH.
        assert_eq!(
            SessionKeepAliveEncoder::ENCODED_LENGTH,
            8 + SessionKeepAliveEncoder::BLOCK_LENGTH,
        );
    }

    #[test]
    fn test_pending_close_finalises_to_closed() -> Result<(), Box<dyn std::error::Error>> {
        let mut state = SessionState::PendingClose;
        let mut awaiting = None;
        apply_state_transition(&mut state, &mut awaiting, AWAITING_LEADER, true)?;
        assert_eq!(state, SessionState::Closed);
        Ok(())
    }

    #[test]
    fn test_new_leader_timeout_disconnects() {
        // Past the deadline, AwaitingNewLeader becomes Closed with a Disconnected error.
        let mut state = SessionState::AwaitingNewLeader;
        let mut awaiting = Instant::now().checked_sub(Duration::from_secs(6));
        let result = apply_state_transition(&mut state, &mut awaiting, AWAITING_LEADER, false);
        match result {
            Err(ClusterError::Disconnected { .. }) => {}
            other => panic!("expected Disconnected, got {other:?}"),
        }
        assert_eq!(state, SessionState::Closed);
    }

    #[test]
    fn test_reconnect_prepares_before_swapping_state() -> Result<(), Box<dyn std::error::Error>> {
        // Malformed endpoint data must leave the session unchanged. The
        // publication add runs asynchronously in the reconnect step.
        let src = include_str!("client.rs");
        let off = src
            .find("fn on_new_leader_event")
            .ok_or("on_new_leader_event not found")?;
        let end = src[off..].find("\n    }\n").ok_or("end of on_new_leader_event")?;
        let body = &src[off..off + end];
        let first_write = [
            "self.pending_ingress =",
            "self.egress_image =",
            "self.state =",
            "self.awaiting_leader_since =",
            "self.leadership_term_id =",
            "self.accepted_leadership_term_id =",
            "self.leader_member_id =",
        ]
        .iter()
        .filter_map(|write| body.find(write))
        .min()
        .ok_or("no session write")?;
        for step in ["parse_leader_endpoint(", "ingress_channel_for_endpoint("] {
            let at = body.find(step).ok_or(step)?;
            assert!(at < first_write, "{step} must precede the first session write");
        }
        assert!(!body.contains("add_exclusive_publication("));
        let start = src
            .find("fn enqueue_leader_ingress(")
            .ok_or("enqueue function not found")?;
        let end = src[start..].find("\n}\n").ok_or("end of enqueue_leader_ingress")?;
        let enqueue = &src[start..start + end];
        assert!(enqueue.contains(".async_add_exclusive_publication("));
        assert!(!enqueue.contains(".add_exclusive_publication("));
        Ok(())
    }

    #[test]
    fn test_offer_gathers_without_heap_allocation() -> Result<(), Box<dyn std::error::Error>> {
        // `offer` delegates to the allocation-free `try_claim`. A message over
        // the max payload uses `offer_parts` with a stack header, so it neither
        // allocates nor copies the payload.
        let src = include_str!("client.rs");
        let off_start = src
            .find("pub fn offer(&mut self, payload: &[u8])")
            .ok_or("offer signature not found")?;
        let body_snippet = &src[off_start..];
        let next_pub = body_snippet[20..].find("pub fn ").unwrap_or(body_snippet.len());
        let offer_body = &body_snippet[..next_pub + 20];
        assert!(
            offer_body.contains("self.try_claim"),
            "offer must delegate to try_claim as primary path"
        );
        assert!(
            offer_body.contains("offer_parts"),
            "fallback must use offer_parts gather (no heap allocation)"
        );
        assert!(
            !offer_body.contains("vec!["),
            "offer must not allocate on the heap for fragmented messages"
        );
        Ok(())
    }

    #[test]
    fn test_new_leader_timeout_not_yet_elapsed_keeps_awaiting() -> Result<(), Box<dyn std::error::Error>> {
        let mut state = SessionState::AwaitingNewLeader;
        let mut awaiting = Some(Instant::now());
        apply_state_transition(&mut state, &mut awaiting, AWAITING_LEADER, false)?;
        assert_eq!(state, SessionState::AwaitingNewLeader);
        Ok(())
    }

    #[test]
    fn test_controlled_poll_egress_without_heap_allocation() -> Result<(), Box<dyn std::error::Error>> {
        // `controlled_poll_egress` reuses `self.controlled_assembler` created
        // once at connect time and decodes zero-copy via `Fragment::decode`,
        // allocating nothing on the message/extension poll path.
        let src = include_str!("client.rs");
        let start = src
            .find("pub fn controlled_poll_egress<L: ControlledEgressListener>")
            .ok_or("controlled_poll_egress signature not found")?;
        let snippet = &src[start..];
        let end = snippet.find("\n    }\n").ok_or("end of controlled_poll_egress")?;
        let body = &snippet[..end];
        assert!(
            body.contains("self\n            .controlled_assembler\n            .poll("),
            "controlled_poll_egress must reuse self.controlled_assembler"
        );
        for forbidden in [
            "AeronControlledFragmentClosureAssembler::new",
            "Box::new",
            "vec![",
            "Vec::new",
        ] {
            assert!(
                !body.contains(forbidden),
                "controlled_poll_egress must not allocate `{forbidden}` per poll"
            );
        }
        Ok(())
    }

    /// A send refused by `failures` in turn, then landing at position 64.
    fn refusing(failures: Vec<PublicationFailure>) -> (usize, impl FnMut(&mut usize) -> Result<i64, ClusterError>) {
        (0, move |calls: &mut usize| {
            *calls += 1;
            failures.get(*calls - 1).map_or(Ok(64), |&failure| {
                Err(ClusterError::Publication {
                    failure,
                    context: "admin_request",
                })
            })
        })
    }

    /// Java's `sendAdminRequestToTakeASnapshot` tries `SEND_ATTEMPTS` times
    /// while back pressured, and stops at once on a refusal it cannot retry.
    #[test]
    fn test_send_attempts_retry_back_pressure_up_to_three_times() {
        let back_pressured = PublicationFailure::BackPressured;
        let (mut calls, send) = refusing(vec![back_pressured, back_pressured]);
        assert_eq!(with_send_attempts(&mut calls, send, |_| true).ok(), Some(64));
        assert_eq!(calls, 3);

        let (mut calls, send) = refusing(vec![back_pressured; 4]);
        assert!(with_send_attempts(&mut calls, send, |_| true).is_err_and(|e| e.is_retryable()));
        assert_eq!(calls, SEND_ATTEMPTS);

        let (mut calls, send) = refusing(vec![PublicationFailure::Closed]);
        assert!(with_send_attempts(&mut calls, send, |_| true).is_err());
        assert_eq!(calls, 1);

        // A refusal that moved the session out of `Connected` ends the loop.
        let (mut calls, send) = refusing(vec![PublicationFailure::NotConnected]);
        assert!(with_send_attempts(&mut calls, send, |_| false).is_err());
        assert_eq!(calls, 1);
    }
}
