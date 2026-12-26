//! The tutorial's client loop.

// ANCHOR: loop
use ergo_aeron::IdleStrategy;
use ergo_aeron_cluster::{AeronCluster, ClusterError, EgressListener, SessionState, default_idle};
use std::time::{Duration, Instant};

/// Time for a cluster on Aeron's default timeouts to lose its leader, elect
/// another and answer: the election starts after 10 s without a heartbeat.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// Egress fragments read in one turn, so a burst cannot hold up the rest of it.
const FRAGMENT_LIMIT: usize = 10;

/// What to do with a message whose leader is gone and whose answer never came.
/// The old leader may have processed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unanswered {
    /// Send it to the new leader. Only for a message that may be processed
    /// twice: one that sets a value, or one with an id the service checks.
    SendAgain,
    /// Stop with an error, because the outcome is unknown. For a message that
    /// does something new each time, such as creating an order.
    Fail,
}

/// Sends `messages` in order, polls until each has its answer and returns the
/// answers. `answer(n, payload)` decodes `payload` if it answers `messages[n]`.
///
/// No turn of the loop waits: a refused message is offered again next turn, so
/// an application polls its other sources here too.
///
/// An accepted offer is not an answer. A leader that dies may take a message
/// with it, or process it and never answer. `unanswered` says what to do then.
///
/// # Errors
///
/// [`ClusterError::Timeout`] when an answer is missing after `timeout`,
/// [`ClusterError::SessionClosed`] when the cluster closes the session,
/// [`ClusterError::Disconnected`] for [`Unanswered::Fail`], and any client
/// error that trying again cannot clear. After each of them, a message without
/// an answer may or may not have been processed.
pub fn exchange<T>(
    client: &mut AeronCluster,
    messages: &[&[u8]],
    timeout: Duration,
    unanswered: Unanswered,
    answer: impl FnMut(usize, &[u8]) -> Option<T>,
) -> Result<Vec<T>, ClusterError> {
    let started = Instant::now();
    let mut idle = default_idle();
    let mut egress = Egress {
        answer,
        answers: Vec::with_capacity(messages.len()),
        expected: messages.len(),
        new_leader: false,
    };
    let mut sent = 0;
    loop {
        let mut work = client.poll(&mut egress, FRAGMENT_LIMIT)?;
        let answered = egress.answers.len();
        if answered == messages.len() {
            return Ok(egress.answers);
        }
        if client.state() == SessionState::Closed {
            return Err(ClusterError::SessionClosed);
        }
        if started.elapsed() >= timeout {
            return Err(ClusterError::Timeout {
                phase: "exchange",
                after_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                skipped_members: Box::default(),
            });
        }
        // `poll` never sends one, and the cluster closes a silent session.
        accepted(client.keep_alive_if_due())?;
        if std::mem::take(&mut egress.new_leader) && sent > answered {
            match unanswered {
                Unanswered::SendAgain => sent = answered,
                Unanswered::Fail => {
                    return Err(ClusterError::Disconnected {
                        reason: format!("new leader before the answer to message {answered}"),
                    });
                }
            }
        }
        if let Some(message) = messages.get(sent)
            && accepted(client.offer(message))?
        {
            sent += 1;
            work += 1;
        }
        // For a thread that shares its CPU: it backs off to sleeps of up to
        // 1 ms. A pinned thread leaves this out or uses `BusySpinIdleStrategy`.
        idle.idle(work);
    }
}

/// `false` for a refusal to try again next turn: back pressure or a lost leader.
fn accepted<T>(sent: Result<T, ClusterError>) -> Result<bool, ClusterError> {
    match sent {
        Ok(_) => Ok(true),
        Err(error) if error.is_retryable() => Ok(false),
        Err(error) => Err(error),
    }
}

struct Egress<F, T> {
    answer: F,
    answers: Vec<T>,
    expected: usize,
    new_leader: bool,
}

impl<T, F: FnMut(usize, &[u8]) -> Option<T>> EgressListener for Egress<F, T> {
    fn on_message(&mut self, _session: i64, _timestamp: i64, payload: &[u8]) {
        let next = self.answers.len();
        // A message sent twice can be answered twice, after the last answer too.
        if next < self.expected {
            self.answers.extend((self.answer)(next, payload));
        }
    }

    fn on_new_leader(&mut self, _session: i64, _term: i64, _member: i32, _endpoints: &str) {
        self.new_leader = true;
    }
}
// ANCHOR_END: loop

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duplicate_of_the_last_answer_is_ignored() {
        let messages: [&[u8]; 2] = [b"first", b"second"];
        let mut egress = Egress {
            answer: |n: usize, payload: &[u8]| (payload == messages[n]).then_some(n),
            answers: Vec::new(),
            expected: messages.len(),
            new_leader: false,
        };

        for payload in [messages[0], messages[1], messages[1]] {
            egress.on_message(1, 0, payload);
        }

        assert_eq!(egress.answers, [0, 1]);
    }
}
