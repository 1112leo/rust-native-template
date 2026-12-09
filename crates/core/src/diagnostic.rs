//! State of a single user-requested local diagnostic. No OS resources or pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State { Idle, Pending(u64), Expired(u64), Closed }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum Status { Ignored = 0, Pending = 1, Expired = 2 }

#[derive(Debug)]
pub struct Diagnostic { state: State, sequence: u64 }

impl Default for Diagnostic {
    fn default() -> Self { Self { state: State::Idle, sequence: 0 } }
}

impl Diagnostic {
    pub fn begin(&mut self) -> Option<u64> {
        if self.state != State::Idle { return None; }
        self.sequence = self.sequence.checked_add(1)?;
        self.state = State::Pending(self.sequence);
        Some(self.sequence)
    }
    pub fn status(&self, token: u64) -> Status {
        match self.state {
            State::Pending(id) if id == token => Status::Pending,
            State::Expired(id) if id == token => Status::Expired,
            _ => Status::Ignored,
        }
    }
    // Expiration retains the slot until the outstanding OS request completes.
    pub fn expire(&mut self, token: u64) -> bool {
        if self.status(token) != Status::Pending { return false; }
        self.state = State::Expired(token);
        true
    }
    pub fn finish(&mut self, token: u64) -> Status {
        let status = self.status(token);
        if status != Status::Ignored { self.state = State::Idle; }
        status
    }
    // Invalidates callbacks; does not cancel an OS request.
    pub fn close(&mut self) { self.state = State::Closed; }
}

/// Offline smoke check shared by CLI and desktop. No settings, screen or network.
pub fn offline_self_test() -> bool {
    let mut d = Diagnostic::default();
    let Some(a) = d.begin() else { return false; };
    if d.begin().is_some() || !d.expire(a) || d.begin().is_some()
        || d.finish(a) != Status::Expired { return false; }
    let Some(b) = d.begin() else { return false; };
    if d.finish(a) != Status::Ignored || d.status(b) != Status::Pending {
        return false;
    }
    d.close();
    d.finish(b) == Status::Ignored && d.begin().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_smoke() { assert!(offline_self_test()); }

    #[test]
    fn duplicate_and_stale_completion() {
        let mut d = Diagnostic::default();
        assert_eq!(d.status(0), Status::Ignored);
        let a = d.begin().unwrap();
        assert!(d.begin().is_none());
        assert_eq!(d.finish(a), Status::Pending);
        let b = d.begin().unwrap();
        assert_ne!(a,b);
        assert_eq!(d.finish(a), Status::Ignored);
        assert!(!d.expire(a));
        assert_eq!(d.finish(b), Status::Pending);
        assert_eq!(d.finish(b), Status::Ignored);
    }
    #[test]
    fn timeout_retains_slot() {
        let mut d = Diagnostic::default();
        let a = d.begin().unwrap();
        assert!(d.expire(a));
        assert!(!d.expire(a));
        assert_eq!(d.status(a), Status::Expired);
        assert!(d.begin().is_none());
        assert_eq!(d.finish(a+1), Status::Ignored);
        assert_eq!(d.finish(a), Status::Expired);
        assert!(d.begin().is_some());
    }
    #[test]
    fn close_invalidates_all_states() {
        for initial in 0..3 {
            let mut d = Diagnostic::default();
            let a = if initial == 0 { 0 } else { d.begin().unwrap() };
            if initial == 2 { assert!(d.expire(a)); }
            d.close();
            d.close();
            assert_eq!(d.status(a), Status::Ignored);
            assert_eq!(d.finish(a), Status::Ignored);
            assert!(!d.expire(a));
            assert!(d.begin().is_none());
        }
    }
    #[test]
    fn sequence_never_wraps() {
        let mut d = Diagnostic { state: State::Idle, sequence: u64::MAX };
        assert!(d.begin().is_none());
        assert_eq!(d.status(0), Status::Ignored);
    }
}
