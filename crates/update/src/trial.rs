//! Bounded health-check process wait; only active during an explicit update.
use std::{process::Child, thread, time::{Duration, Instant}};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TrialError { Failed, Timeout, Process }

fn terminate(child: &mut Child) -> Result<(), TrialError> {
    // Do not claim a timeout/recoverable failure until the child is reaped.
    if matches!(child.try_wait(), Ok(Some(_))) { return Ok(()); }
    match child.kill() {
        Ok(()) => child.wait().map(|_| ()).map_err(|_| TrialError::Process),
        Err(_) if matches!(child.try_wait(), Ok(Some(_))) => Ok(()),
        Err(_) => Err(TrialError::Process),
    }
}

pub(crate) fn wait(child: &mut Child, limit: Duration) -> Result<(), TrialError> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(TrialError::Failed),
            Err(_) => { terminate(child)?; return Err(TrialError::Process); }
            Ok(None) => (),
        }
        if start.elapsed() >= limit {
            terminate(child)?;
            return Err(TrialError::Timeout);
        }
        // Only while an explicit trial is running; no idle background polling.
        thread::sleep(Duration::from_millis(20));
    }
}
