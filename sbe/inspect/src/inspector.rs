//! The entry point: [`Inspector::inspect`].

use std::borrow::Cow;

use crate::catalogue::Catalogue;
use crate::detect::Detector;
use crate::framing::unexplained;
use crate::reading::{Framing, Limit, Limits, Reading, Unknown, Work};

/// Reads byte buffers against a [`Catalogue`], remembering the framing that
/// won on the previous buffer from the same source.
#[derive(Debug)]
pub struct Inspector<'c> {
    catalogue: &'c Catalogue,
    limits: Limits,
    fixed: Option<Framing>,
    learnt: Option<Framing>,
    stream: bool,
    work: Work,
}

impl<'c> Inspector<'c> {
    /// An inspector with default [`Limits`] that detects the framing.
    #[must_use]
    pub fn new(catalogue: &'c Catalogue) -> Self {
        Self {
            catalogue,
            limits: Limits::default(),
            fixed: None,
            learnt: None,
            stream: false,
            work: Work::default(),
        }
    }

    /// Read each buffer as the start of a stream that goes on: an incomplete
    /// last record ([`crate::Framed::pending`]) waits for more bytes and does
    /// not count against its framing, once the framing holds an `Exact`,
    /// complete message. Off by default, when pending bytes count as
    /// unexplained.
    #[must_use]
    pub const fn with_stream_prefix(mut self, stream: bool) -> Self {
        self.stream = stream;
        self
    }

    /// Replace the limits.
    #[must_use]
    pub const fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Fix the framing: skip detection and cut every buffer this way.
    #[must_use]
    pub fn with_framing(mut self, framing: Framing) -> Self {
        self.fixed = Some(framing);
        self
    }

    /// The framing that won on the last buffer, tried first on the next.
    #[must_use]
    pub const fn learnt_framing(&self) -> Option<&Framing> {
        self.learnt.as_ref()
    }

    /// What the last [`Inspector::inspect`] cost.
    #[must_use]
    pub const fn work(&self) -> &Work {
        &self.work
    }

    /// Read `bytes`. Never fails and never panics: bytes nothing explains are
    /// [`Reading::Unknown`].
    ///
    /// The framing that won last time is tried first and kept, with no other
    /// framing tried, when it explains every byte; otherwise every framing is
    /// tried again (spec 6.6). All work is counted in [`Inspector::work`].
    pub fn inspect<'a>(&mut self, bytes: &'a [u8]) -> Reading<'a> {
        let mut detector = Detector::new(self.catalogue, self.limits);
        detector.stream = self.stream;
        let reading = if bytes.len() > self.limits.max_input {
            detector.hit(Limit::InputSize);
            Reading::Unknown(Unknown {
                bytes: Cow::Borrowed(bytes),
                limit: Some(Limit::InputSize),
            })
        } else if let Some(fixed) = &self.fixed {
            detector
                .apply(fixed, bytes)
                .unwrap_or_else(|| detector.payload(bytes, 0))
        } else {
            let learnt = self
                .learnt
                .as_ref()
                .and_then(|f| detector.apply(f, bytes))
                .filter(|r| unexplained(r, bytes.len(), self.stream) == 0);
            if let Some(reading) = learnt {
                reading
            } else {
                let (reading, framing) = detector.detect(bytes);
                self.learnt = framing;
                reading
            }
        };
        self.work = Work {
            walks: detector.walks,
            limits_hit: detector.limits_hit,
        };
        reading
    }
}
