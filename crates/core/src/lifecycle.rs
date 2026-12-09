//! Pure state transitions; the native host executes effects and posts completion events.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobId(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Running(JobId),
    Stopping(JobId),
    Closing(JobId),
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Start,
    Stop,
    Completed(JobId),
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    Start(JobId),
    Cancel(JobId),
    Quit,
}

#[derive(Debug)]
pub struct Lifecycle {
    state: State,
    sequence: u64,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self { state: State::Idle, sequence: 0 }
    }
}

impl Lifecycle {
    pub const fn state(&self) -> State {
        self.state
    }

    pub fn dispatch(&mut self, event: Event) -> Effect {
        use Event as E;
        use State as S;
        match (self.state, event) {
            (S::Idle, E::Start) => {
                let Some(next) = self.sequence.checked_add(1) else {
                    return Effect::None;
                };
                self.sequence = next;
                let job = JobId(next);
                self.state = S::Running(job);
                Effect::Start(job)
            }
            (S::Running(job), E::Stop) => {
                self.state = S::Stopping(job);
                Effect::Cancel(job)
            }
            (S::Running(job) | S::Stopping(job), E::Completed(done)) if job == done => {
                self.state = S::Idle;
                Effect::None
            }
            (S::Idle, E::Close) => {
                self.state = S::Closed;
                Effect::Quit
            }
            (S::Running(job), E::Close) => {
                self.state = S::Closing(job);
                Effect::Cancel(job)
            }
            (S::Stopping(job), E::Close) => {
                self.state = S::Closing(job);
                Effect::None
            }
            (S::Closing(job), E::Completed(done)) if job == done => {
                self.state = S::Closed;
                Effect::Quit
            }
            _ => Effect::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(lifecycle: &mut Lifecycle) -> JobId {
        match lifecycle.dispatch(Event::Start) {
            Effect::Start(job) => job,
            other => panic!("unexpected effect: {other:?}"),
        }
    }

    #[test]
    fn rejects_duplicate_start_and_stale_completion() {
        let mut l = Lifecycle::default();
        let first = start(&mut l);
        assert_eq!(l.dispatch(Event::Start), Effect::None);
        assert_eq!(l.dispatch(Event::Completed(first)), Effect::None);
        let second = start(&mut l);
        assert_ne!(first, second);
        l.dispatch(Event::Completed(first));
        assert_eq!(l.state(), State::Running(second));
    }

    #[test]
    fn stop_waits_for_completion() {
        let mut l = Lifecycle::default();
        let job = start(&mut l);
        assert_eq!(l.dispatch(Event::Stop), Effect::Cancel(job));
        assert_eq!(l.dispatch(Event::Start), Effect::None);
        assert_eq!(l.dispatch(Event::Stop), Effect::None);
        l.dispatch(Event::Completed(job));
        assert_eq!(l.state(), State::Idle);
    }

    #[test]
    fn close_waits_for_worker_and_quits_once() {
        let mut l = Lifecycle::default();
        let job = start(&mut l);
        assert_eq!(l.dispatch(Event::Close), Effect::Cancel(job));
        assert_eq!(l.dispatch(Event::Close), Effect::None);
        assert_eq!(l.dispatch(Event::Start), Effect::None);
        assert_eq!(l.dispatch(Event::Completed(job)), Effect::Quit);
        assert_eq!(l.state(), State::Closed);
        assert_eq!(l.dispatch(Event::Close), Effect::None);
    }

    #[test]
    fn close_while_stopping_does_not_cancel_twice() {
        let mut l = Lifecycle::default();
        let job = start(&mut l);
        l.dispatch(Event::Stop);
        assert_eq!(l.dispatch(Event::Close), Effect::None);
        assert_eq!(l.state(), State::Closing(job));
        assert_eq!(l.dispatch(Event::Completed(job)), Effect::Quit);
    }

    #[test]
    fn idle_close_is_immediate() {
        let mut l = Lifecycle::default();
        assert_eq!(l.dispatch(Event::Close), Effect::Quit);
        assert_eq!(l.state(), State::Closed);
    }
}
