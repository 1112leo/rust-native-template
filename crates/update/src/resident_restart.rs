//! One-shot readiness handshake over a child-owned stdout pipe.
//! No polling thread or additional process is retained during normal operation.
use semver::Version;
use std::{io::{self, Read}, path::Path, process::{Child, Command, Stdio}, sync::mpsc, thread, time::Duration};

#[derive(Debug, PartialEq, Eq)]
pub enum RestartError { Spawn, Protocol, Timeout, Exited, Process }

const LIMIT: Duration = Duration::from_secs(15);
const MAX_LINE: usize = 128;

fn read_ready(mut stream: impl Read, expected: &str) -> bool {
    // Exact single line; reject arbitrary output and bound memory.
    let mut line = [0u8; MAX_LINE];
    for i in 0..MAX_LINE {
        if stream.read_exact(&mut line[i..i+1]).is_err() { return false; }
        if line[i] == b'\n' { return &line[..=i] == expected.as_bytes(); }
    }
    false
}

pub(crate) fn stop(child: &mut Child) -> io::Result<()> {
    match child.try_wait()? {
        Some(_) => Ok(()),
        None => {
            child.kill()?;
            child.wait()?;
            Ok(())
        }
    }
}

fn await_ready(mut child: Child, version: &Version, limit: Duration) -> Result<Child, RestartError> {
    let Some(stdout) = child.stdout.take() else {
        stop(&mut child).map_err(|_| RestartError::Process)?;
        return Err(RestartError::Protocol);
    };
    let expected = format!("NATIVE READY {version}\n");
    let (tx, rx) = mpsc::sync_channel(1);
    // This short-lived reader is necessary because std's anonymous pipes are
    // blocking. The trusted resident does not spawn descendants before ready.
    let reader = match thread::Builder::new().name("resident-ready".into()).spawn(move || {
        let _ = tx.send(read_ready(stdout, &expected));
    }) {
        Ok(reader) => reader,
        Err(_) => { stop(&mut child).map_err(|_| RestartError::Process)?; return Err(RestartError::Process); }
    };
    let error = match rx.recv_timeout(limit) {
        Ok(true) => match child.try_wait() {
            Ok(None) => { let _ = reader.join(); return Ok(child); }
            Ok(Some(_)) => RestartError::Exited,
            Err(_) => RestartError::Process,
        },
        Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => RestartError::Protocol,
        Err(mpsc::RecvTimeoutError::Timeout) => RestartError::Timeout,
    };
    // Do not attempt file rollback while the candidate is still running.
    stop(&mut child).map_err(|_| RestartError::Process)?;
    let _ = reader.join();
    Err(error)
}

/// Caller must already verify the installed binary and own exclusive lifecycle
/// coordination. This is not a sandbox and must not launch untrusted files.
pub(crate) fn launch(exe: &Path, version: &Version) -> Result<Child, RestartError> {
    let mut command = Command::new(exe);
    command.arg("--resident-ready").arg(version.to_string())
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(parent) = exe.parent() { command.current_dir(parent); }
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    await_ready(command.spawn().map_err(|_| RestartError::Spawn)?, version, LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protocol_rejects_wrong_version_and_truncation() {
        let expected = "NATIVE READY 0.0.2\n";
        assert!(read_ready(expected.as_bytes(), expected));
        assert!(!read_ready(b"NATIVE READY 0.0.1\n".as_slice(), expected));
        assert!(!read_ready(b"NATIVE READY 0.0.2".as_slice(), expected));
        assert!(!read_ready([b'x'; MAX_LINE].as_slice(), expected));
        assert!(!read_ready(b"prefix\nNATIVE READY 0.0.2\n".as_slice(), expected));
    }
    #[test]
    fn exited_child_is_not_ready() {
        let child = Command::new(std::env::current_exe().unwrap()).arg("--list")
            .stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        assert!(matches!(await_ready(child, &Version::new(0,0,2), Duration::from_secs(5)), Err(RestartError::Protocol | RestartError::Exited)));
    }
}
