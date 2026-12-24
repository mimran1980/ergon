//! The client-side session state machine ([`SessionState`]).

/// Client-side session state. It follows the Java `AeronCluster` state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Ingress is connected to the leader and the session is active.
    Connected,
    /// Waiting for a `NewLeaderEvent` after leader loss, up to the new-leader
    /// timeout. Once a new leader is announced, a poll can adopt its connected
    /// ingress publication before the message timeout expires while its egress
    /// image is open.
    AwaitingNewLeader,
    /// The ingress publication reached its maximum position. Polling advances
    /// the session to `Closed`.
    PendingClose,
    /// Terminal state. An accepted `SessionEvent(CLOSED)` enters it directly.
    /// Egress polls return zero in this state.
    Closed,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn test_state_is_copy() {
        let s = SessionState::Connected;
        let s2 = s;
        assert_eq!(s, s2);
    }

    #[test]
    fn test_states_are_distinct() {
        assert_ne!(SessionState::Connected, SessionState::Closed);
        assert_ne!(SessionState::AwaitingNewLeader, SessionState::PendingClose);
    }
}
