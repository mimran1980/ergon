//! Cluster try_claim publisher for AppMessage(L2Book).
//!
//! Matches [`ergo_aeron_cluster::AeronCluster::try_claim`]: the ingress writes
//! SessionMessageHeader into the first 32 bytes; the fill closure only encodes
//! the application payload.

use ergo_aeron_cluster::cluster_codec_types::{
    SessionMessageHeaderDecoder, SessionMessageHeaderEncoder,
};
use ergo_aeron_cluster::{AeronCluster, ClusterError};

use crate::market::L2Snapshot;
use crate::normalized_app::{
    AppMessageEncoder, AppMessageFixedFields, Decimal, L2BookEncoder, L2BookFixedFields, Source,
    sbe_rt,
};

const APP_NAME: &str = "cluster-ha-orderbook";
/// Header-inclusive SessionMessageHeader length (prefer generated const).
pub const MSG_HDR_TOTAL: usize = SessionMessageHeaderEncoder::compute_length_with_header();
pub const SESSION_MSG_HDR_TEMPLATE_ID: u16 = SessionMessageHeaderEncoder::TEMPLATE_ID;

/// Outcome of one try_claim publish attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOutcome {
    Published,
    /// Refused for now (back pressure, or no leader). The next image carries
    /// everything this one did, so there is nothing to send again.
    Dropped,
    EncodeFailed,
}

/// Ingress that can claim a payload region after SessionMessageHeader.
/// Production: [`AeronCluster`]; tests: [`RecordingClaimIngress`].
pub trait ClaimIngress {
    /// Claim `payload_len` application bytes (header written by implementor).
    /// `fill` receives only the payload slice.
    ///
    /// # Errors
    ///
    /// A refusal that trying again cannot clear, such as a closed session or a
    /// payload longer than one frame.
    fn try_claim_app<F>(
        &mut self,
        payload_len: usize,
        fill: F,
    ) -> Result<PublishOutcome, ClusterError>
    where
        F: FnOnce(&mut [u8]) -> Result<(), sbe_rt::EncodeError>;
}

/// Offline / test ingress: records full frames (header + payload).
#[derive(Default)]
pub struct RecordingClaimIngress {
    pub committed: Vec<Vec<u8>>,
    pub claim_attempts: usize,
    pub fail_next: bool,
    pub leadership_term_id: i64,
    pub cluster_session_id: i64,
}

impl RecordingClaimIngress {
    pub fn new(leadership_term_id: i64, cluster_session_id: i64) -> Self {
        Self {
            leadership_term_id,
            cluster_session_id,
            ..Self::default()
        }
    }
}

impl ClaimIngress for RecordingClaimIngress {
    fn try_claim_app<F>(
        &mut self,
        payload_len: usize,
        fill: F,
    ) -> Result<PublishOutcome, ClusterError>
    where
        F: FnOnce(&mut [u8]) -> Result<(), sbe_rt::EncodeError>,
    {
        self.claim_attempts += 1;
        if self.fail_next {
            self.fail_next = false;
            return Ok(PublishOutcome::Dropped);
        }
        let total = MSG_HDR_TOTAL + payload_len;
        let mut buf = vec![0u8; total];
        // Real ergon SessionMessageHeader (same encoder as AeronCluster::try_claim).
        {
            let mut enc = SessionMessageHeaderEncoder::try_wrap_and_apply_header(
                &mut buf[..MSG_HDR_TOTAL],
                0,
            )
            .unwrap();
            let _ = enc
                .leadership_term_id(self.leadership_term_id)
                .cluster_session_id(self.cluster_session_id)
                .timestamp(0);
        }
        match fill(&mut buf[MSG_HDR_TOTAL..]) {
            Ok(()) => {
                self.committed.push(buf);
                Ok(PublishOutcome::Published)
            }
            Err(_) => Ok(PublishOutcome::EncodeFailed),
        }
    }
}

/// Production adapter: real [`AeronCluster::try_claim`].
pub struct AeronClusterIngress<'a> {
    pub cluster: &'a mut AeronCluster,
}

impl ClaimIngress for AeronClusterIngress<'_> {
    fn try_claim_app<F>(
        &mut self,
        payload_len: usize,
        fill: F,
    ) -> Result<PublishOutcome, ClusterError>
    where
        F: FnOnce(&mut [u8]) -> Result<(), sbe_rt::EncodeError>,
    {
        let mut claim = match self.cluster.try_claim(payload_len) {
            Ok(claim) => claim,
            Err(error) if error.is_retryable() => return Ok(PublishOutcome::Dropped),
            Err(error) => return Err(error),
        };
        if fill(claim.payload_mut()).is_err() {
            claim.abort()?;
            return Ok(PublishOutcome::EncodeFailed);
        }
        claim.commit()?;
        Ok(PublishOutcome::Published)
    }
}

/// Publishes complete L2 images (never deltas) via try_claim-shaped ingress.
pub struct ClusterBookPublisher<I: ClaimIngress> {
    ingress: I,
}

impl<I: ClaimIngress> ClusterBookPublisher<I> {
    pub const fn new(ingress: I) -> Self {
        Self { ingress }
    }

    pub fn into_ingress(self) -> I {
        self.ingress
    }

    pub const fn ingress(&self) -> &I {
        &self.ingress
    }

    /// Publish one complete L2 image: SessionMessageHeader (via claim) +
    /// AppMessage(L2Book) carrying the snapshot's epoch and sequence.
    /// Nothing ties `snapshot.epoch` to the header's leadership term: stamp it
    /// with the ingress's current term, or followers reject it as stale.
    ///
    /// # Errors
    ///
    /// As [`ClaimIngress::try_claim_app`]: stop publishing and connect again,
    /// or send a shallower book.
    pub fn publish_snapshot(
        &mut self,
        snapshot: &L2Snapshot,
        receive_ts_ns: u64,
    ) -> Result<PublishOutcome, ClusterError> {
        let L2Snapshot {
            epoch,
            sequence,
            ref symbol,
            exchange_ts_ns,
            ref bids,
            ref asks,
        } = *snapshot;
        let inner_len = L2BookEncoder::compute_encoded_length_with_message_header(
            bids.len(),
            asks.len(),
            symbol.len(),
        );
        let outer_len = AppMessageEncoder::compute_encoded_length_with_message_header(
            APP_NAME.len(),
            inner_len,
        );
        self.ingress.try_claim_app(outer_len, |app_buf| {
            let after = AppMessageEncoder::try_wrap_and_apply_header(app_buf, 0)?
                .fixed(&AppMessageFixedFields {
                    sent_ts: receive_ts_ns,
                })
                .app_name(APP_NAME.as_bytes())?;
            // Nested SBE: exact inner header-inclusive length + encode into var-data.
            let _ =
                after.payload_with(inner_len, |payload| -> Result<(), sbe_rt::EncodeError> {
                    let after = L2BookEncoder::try_wrap_and_apply_header(payload, 0)?
                        .fixed(&L2BookFixedFields {
                            source: Source::Bitget,
                            exchange_timestamp: exchange_ts_ns,
                            receive_timestamp: receive_ts_ns,
                            sequence,
                            epoch,
                        })
                        .bids(bids.len() as u16, |g| {
                            for l in bids {
                                g.add(|e| -> Result<_, sbe_rt::EncodeError> {
                                    let _ = e
                                        .price_wire(Decimal::new(
                                            l.price.mantissa,
                                            l.price.exponent,
                                        ))
                                        .size_wire(Decimal::new(l.size.mantissa, l.size.exponent));
                                    Ok(())
                                })?;
                            }
                            Ok::<(), sbe_rt::EncodeError>(())
                        })?;
                    let after = after.asks(asks.len() as u16, |g| {
                        for l in asks {
                            g.add(|e| -> Result<_, sbe_rt::EncodeError> {
                                let _ = e
                                    .price_wire(Decimal::new(l.price.mantissa, l.price.exponent))
                                    .size_wire(Decimal::new(l.size.mantissa, l.size.exponent));
                                Ok(())
                            })?;
                        }
                        Ok::<(), sbe_rt::EncodeError>(())
                    })?;
                    let _complete = after.symbol_as_str(symbol)?;
                    Ok(())
                })?;
            Ok(())
        })
    }
}

#[must_use]
pub const fn session_header_template_id(frame: &[u8]) -> Option<u16> {
    if frame.len() < 8 {
        return None;
    }
    Some(u16::from_le_bytes([frame[2], frame[3]]))
}

/// Application payload after a full SessionMessageHeader (generated framing helper).
#[must_use]
pub fn app_payload(frame: &[u8]) -> Option<&[u8]> {
    SessionMessageHeaderDecoder::after_this_message(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::follower::decode_snapshot;
    use crate::market::{Level, WireDec};

    fn lvl(p: i64, s: i64) -> Level {
        Level {
            price: WireDec::new(p, -2),
            size: WireDec::new(s, -4),
        }
    }

    #[test]
    fn try_claim_publish_writes_session_header_and_app_payload()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = L2Snapshot {
            epoch: 7,
            sequence: 1,
            symbol: "BTCUSDT".to_owned(),
            exchange_ts_ns: 1_000,
            bids: vec![lvl(100, 1)],
            asks: vec![lvl(101, 2)],
        };
        let mut pubr = ClusterBookPublisher::new(RecordingClaimIngress::new(7, 42));
        let o = pubr.publish_snapshot(&snapshot, 1_100)?;
        assert_eq!(o, PublishOutcome::Published);
        let frames = &pubr.ingress().committed;
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            session_header_template_id(frame),
            Some(SESSION_MSG_HDR_TEMPLATE_ID)
        );
        let term = i64::from_le_bytes(frame[8..16].try_into()?);
        assert_eq!(term, 7);
        let csid = i64::from_le_bytes(frame[16..24].try_into()?);
        assert_eq!(csid, 42);
        let payload = app_payload(frame).expect("payload");
        assert!(payload.len() > 8);
        assert_eq!(u16::from_le_bytes([payload[2], payload[3]]), 1);
        // Epoch and sequence travel in the payload, not only in the header.
        assert_eq!(decode_snapshot(payload)?, snapshot);
        Ok(())
    }
}
