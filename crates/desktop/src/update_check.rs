//! Foreground-owned, mutually exclusive one-shot network jobs.
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResultCode {
    Current = 0,
    Available = 1,
    UpdateError = 2,
    Unconfigured = 4,
    UpdateTimeout = 5,
    Busy = 10,
    Handoff = 12,
    UpdateFailure = 15,
    UpdateNetworkError = 16,
    UpdateIntegrityError = 17,
    UpdateStorageError = 18,
    UpdateCandidateError = 19,
    UpdateRecoveryError = 20,
    UpdateCleanupWarning = 21,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    #[cfg(windows)]
    UpdatePreflight,
    UpdateInstall,
}

impl Kind {
    fn limit(self) -> Duration {
        Duration::from_secs(match self {
            #[cfg(windows)]
            Self::UpdatePreflight => 75,
            Self::UpdateInstall => 240,
        })
    }

    fn error(self) -> ResultCode {
        match self {
            #[cfg(windows)]
            Self::UpdatePreflight | Self::UpdateInstall => ResultCode::UpdateFailure,
            #[cfg(not(windows))]
            Self::UpdateInstall => ResultCode::UpdateFailure,
        }
    }

    fn timeout(self) -> ResultCode {
        match self {
            #[cfg(windows)]
            Self::UpdatePreflight | Self::UpdateInstall => ResultCode::UpdateTimeout,
            #[cfg(not(windows))]
            Self::UpdateInstall => ResultCode::UpdateTimeout,
        }
    }

    fn result(self, status: ExitStatus) -> ResultCode {
        match self {
            #[cfg(windows)]
            Self::UpdatePreflight => update_preflight_result(status.code()),
            Self::UpdateInstall => update_worker_result(status.code()),
        }
    }
}

#[cfg(windows)]
fn update_preflight_result(code: Option<i32>) -> ResultCode {
    match code {
        Some(0) => ResultCode::Current,
        Some(1) => ResultCode::Available,
        Some(4) => ResultCode::Unconfigured,
        Some(15) => ResultCode::UpdateFailure,
        Some(16) => ResultCode::UpdateNetworkError,
        Some(17) => ResultCode::UpdateIntegrityError,
        Some(18) => ResultCode::UpdateStorageError,
        Some(19) => ResultCode::UpdateCandidateError,
        Some(20) => ResultCode::UpdateRecoveryError,
        Some(21) => ResultCode::UpdateCleanupWarning,
        _ => ResultCode::UpdateError,
    }
}

fn update_worker_result(code: Option<i32>) -> ResultCode {
    match code {
                Some(0) => ResultCode::Current,
                Some(1) => ResultCode::Available,
                Some(4) => ResultCode::Unconfigured,
                Some(15) => ResultCode::UpdateFailure,
                Some(16) => ResultCode::UpdateNetworkError,
                Some(17) => ResultCode::UpdateIntegrityError,
                Some(18) => ResultCode::UpdateStorageError,
                Some(19) => ResultCode::UpdateCandidateError,
                Some(20) => ResultCode::UpdateRecoveryError,
                Some(21) => ResultCode::UpdateCleanupWarning,
                _ => ResultCode::UpdateError,
    }
}

struct ActiveJob {
    child: Child,
    started: Instant,
    kind: Kind,
    handoff: Option<Receiver<HandoffSignal>>,
    handoff_ack: Option<std::process::ChildStdin>,
    handoff_issued: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandoffSignal { Stop, Closed, Invalid }

fn read_handoff(output: impl io::Read + Send + 'static) -> io::Result<Receiver<HandoffSignal>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new().name("update-handoff".into()).spawn(move || {
        const STOP: &[u8] = b"NATIVE STOP 1\n";
        let mut output = output;
        let mut line = [0u8; STOP.len()];
        let signal = match output.read(&mut line[..1]) {
            Ok(0) => HandoffSignal::Closed,
            Ok(1) => {
                if output.read_exact(&mut line[1..]).is_ok() && line == STOP {
                    HandoffSignal::Stop
                } else {
                    HandoffSignal::Invalid
                }
            }
            _ => HandoffSignal::Invalid,
        };
        let _ = sender.send(signal);
    })?;
    Ok(receiver)
}

// Child::drop does not terminate or reap the process. Explicitly do both.
// If the OS refuses termination, keep the handle so a caller can retry.
fn stop(child: &mut Child) -> io::Result<()> {
    if matches!(child.try_wait(), Ok(Some(_))) { return Ok(()); }
    match child.kill() {
        Ok(()) => { child.wait()?; Ok(()) }
        Err(error) => match child.try_wait() {
            Ok(Some(_)) => Ok(()),
            _ => Err(error),
        },
    }
}

#[derive(Default)]
pub struct UpdateCheck {
    active: Option<ActiveJob>,
}

fn configured_key(raw: Option<&str>) -> bool {
    raw.is_some_and(|key| {
        key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
            && key.bytes().any(|b| b != b'0')
    })
}

fn configured_publisher() -> bool {
    #[cfg(windows)]
    {
        return option_env!("NATIVE_WINDOWS_SIGNER_THUMBPRINT").is_some_and(|value| {
            value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
                && value.bytes().any(|b| b != b'0')
        });
    }
    #[cfg(target_os = "macos")]
    {
        return option_env!("NATIVE_MACOS_TEAM_ID").is_some_and(|value| {
            value.len() == 10 && value.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        });
    }
    #[allow(unreachable_code)]
    false
}

fn configured_install_trust() -> bool {
    match option_env!("NATIVE_UPDATE_TRUST") {
        Some("manifest") => cfg!(any(windows, target_os = "macos")),
        None | Some("publisher") => configured_publisher(),
        _ => false,
    }
}

fn worker_path(exe: &Path) -> io::Result<PathBuf> {
    if !exe.is_absolute() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "absolute executable path required"));
    }
    #[cfg(windows)]
    { Ok(exe.to_path_buf()) }
    #[cfg(not(windows))]
    { Ok(exe.with_file_name("native-app-updater")) }
}

#[cfg(windows)]
fn update_copy_path() -> io::Result<PathBuf> {
    Ok(native_app_lifecycle::user_data_dir()?.join("portable-update-worker.exe"))
}

#[cfg(windows)]
pub fn cleanup_update_copy() {
    let _ = cleanup_update_files();
}

#[cfg(windows)]
fn cleanup_update_files() -> io::Result<()> {
    let fixed = update_copy_path()?;
    let directory = fixed.parent().ok_or_else(|| io::Error::other("missing worker directory"))?;
    let fixed_name = fixed.file_name().ok_or_else(|| io::Error::other("missing worker filename"))?;
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let is_stale_worker = name == fixed_name || name.to_str().is_some_and(|name| {
            name.starts_with("native-app-worker-") && name.ends_with(".exe")
        });
        if !is_stale_worker { continue; }
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)?;
        if !metadata.file_type().is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid update worker file"));
        }
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(windows)]
fn prepare_update_copy(exe: &Path) -> io::Result<PathBuf> {
    cleanup_update_files()?;
    let path = update_copy_path()?;
    if path == exe { return Err(io::Error::other("worker cannot replace itself")); }
    let dir = path.parent().ok_or_else(|| io::Error::other("missing worker directory"))?;
    let mut temp = tempfile::Builder::new().prefix("native-app-worker-").suffix(".exe").tempfile_in(dir)?;
    let mut source = std::fs::File::open(exe)?;
    io::copy(&mut source, temp.as_file_mut())?;
    temp.as_file_mut().sync_all()?;
    temp.persist(&path).map_err(|error| error.error)?;
    Ok(path)
}

/// Offline packaging probe: validate the worker mode and version.
/// Never launch GUI, read settings, contact network or install anything.
#[cfg(any(windows, target_os = "macos"))]
pub fn package_self_test() -> io::Result<()> {
    worker_self_test("--package-self-test", env!("CARGO_PKG_VERSION"))
}

#[cfg(any(windows, target_os = "macos"))]
pub fn update_key_self_test(expected: &str) -> io::Result<()> {
    let key = option_env!("NATIVE_UPDATE_PUBLIC_KEY");
    if !configured_key(key) || key != Some(expected) || !configured_install_trust() {
        return Err(io::Error::other("release update key or policy does not match"));
    }
    worker_self_test("--update-key-self-test", expected)
}

#[cfg(any(windows, target_os = "macos"))]
fn worker_self_test(probe: &str, expected: &str) -> io::Result<()> {
    let path = worker_path(&std::env::current_exe()?)?;
    if !std::fs::symlink_metadata(&path)?.file_type().is_file() {
        return Err(io::Error::other("worker must be a regular file"));
    }
    let mut command = Command::new(&path);
    #[cfg(windows)]
    command.arg("--worker");
    command.args([probe, expected])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(parent) = path.parent() { command.current_dir(parent); }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(io::Error::other("worker version or self-test failed")),
            Ok(None) if started.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                stop(&mut child)?;
                return Err(io::Error::new(io::ErrorKind::TimedOut, "worker probe timed out"));
            }
            Err(error) => { stop(&mut child)?; return Err(error); }
        }
    }
}

impl UpdateCheck {
    pub fn start(&mut self) -> i32 {
        if self.active.is_some() { return ResultCode::Busy as i32; }
        if !configured_key(option_env!("NATIVE_UPDATE_PUBLIC_KEY")) || !configured_install_trust() {
            return ResultCode::Unconfigured as i32;
        }
        #[cfg(windows)]
        let kind = Kind::UpdatePreflight;
        #[cfg(not(windows))]
        let kind = Kind::UpdateInstall;
        self.launch(kind) as i32
    }

    fn launch(&mut self, kind: Kind) -> ResultCode {
        let Ok(exe) = std::env::current_exe().and_then(|p| worker_path(&p)) else { return kind.error(); };
        if !std::fs::symlink_metadata(&exe).is_ok_and(|m| m.file_type().is_file()) { return kind.error(); }
        #[cfg(windows)]
        let exe = if matches!(kind, Kind::UpdateInstall) {
            match prepare_update_copy(&exe) {
                Ok(path) => path,
                Err(_) => return ResultCode::UpdateStorageError,
            }
        } else { exe };
        let mut command = Command::new(&exe);
        #[cfg(windows)]
        command.arg("--worker");
        match kind {
            #[cfg(windows)]
            Kind::UpdatePreflight => {
                let Ok(installed) = std::env::current_exe() else { return kind.error(); };
                command.args(["--check", env!("CARGO_PKG_VERSION")]).arg(installed)
                    .stdin(Stdio::null()).stdout(Stdio::null());
            }
            Kind::UpdateInstall => {
                let Ok(installed) = std::env::current_exe() else { return kind.error(); };
                let Ok(installed) = installed.into_os_string().into_string() else { return kind.error(); };
                command.args(["--install", env!("CARGO_PKG_VERSION")])
                    .arg(std::process::id().to_string()).arg(installed)
                    .stdin(Stdio::piped()).stdout(Stdio::piped());
            }
        }
        command.stderr(Stdio::null());
        if let Some(parent) = exe.parent() { command.current_dir(parent); }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let Ok(mut child) = command.spawn() else {
            #[cfg(windows)]
            if matches!(kind, Kind::UpdateInstall) { let _ = cleanup_update_copy(); }
            return kind.error();
        };
        let handoff_ack = if matches!(kind, Kind::UpdateInstall) {
            let Some(input) = child.stdin.take() else {
                let _ = stop(&mut child);
                #[cfg(windows)]
                let _ = cleanup_update_copy();
                return kind.error();
            };
            Some(input)
        } else {
            None
        };
        let handoff = if matches!(kind, Kind::UpdateInstall) {
            let Some(output) = child.stdout.take() else {
                let _ = stop(&mut child);
                #[cfg(windows)]
                let _ = cleanup_update_copy();
                return kind.error();
            };
            let receiver = match read_handoff(output) {
                Ok(receiver) => receiver,
                Err(_) => {
                let _ = stop(&mut child);
                return kind.error();
                }
            };
            Some(receiver)
        } else {
            None
        };
        self.active = Some(ActiveJob { child, started: Instant::now(), kind, handoff, handoff_ack, handoff_issued: false });
        ResultCode::Busy
    }

    pub fn poll(&mut self) -> i32 {
        let signal = self.active.as_ref().and_then(|job| job.handoff.as_ref().map(Receiver::try_recv));
        if let Some(signal) = signal {
            match signal {
                Ok(HandoffSignal::Stop) => {
                    let acknowledged = self.active.as_mut().is_some_and(|job| {
                        let Some(mut input) = job.handoff_ack.take() else { return false; };
                        input.write_all(b"NATIVE CONTINUE 1\n").and_then(|()| input.flush()).is_ok()
                    });
                    if !acknowledged {
                        let _ = self.cancel();
                        return ResultCode::UpdateError as i32;
                    }
                    if let Some(job) = self.active.as_mut() { job.handoff_issued = true; }
                    return ResultCode::Handoff as i32;
                }
                Ok(HandoffSignal::Closed) => {
                    if let Some(job) = self.active.as_mut() { job.handoff = None; }
                }
                Ok(HandoffSignal::Invalid) | Err(TryRecvError::Disconnected) => {
                    let _ = self.cancel();
                    return ResultCode::UpdateError as i32;
                }
                Err(TryRecvError::Empty) => (),
            }
        }
        let Some(job) = self.active.as_mut() else { return ResultCode::UpdateError as i32; };
        let kind = job.kind;
        let result = match job.child.try_wait() {
            Ok(Some(status)) => {
                #[cfg(windows)]
                if kind == Kind::UpdatePreflight && matches!(status.code(), Some(1 | 22)) {
                    self.active = None;
                    return self.launch(Kind::UpdateInstall) as i32;
                }
                #[cfg(windows)]
                let mut result = kind.result(status);
                #[cfg(not(windows))]
                let result = kind.result(status);
                self.active = None;
                #[cfg(windows)]
                if kind == Kind::UpdateInstall {
                    if cleanup_update_files().is_err() && status.success() {
                        result = ResultCode::UpdateCleanupWarning;
                    }
                }
                return result as i32;
            }
            Ok(None) if job.started.elapsed() < kind.limit() => return ResultCode::Busy as i32,
            Ok(None) => kind.timeout(),
            Err(_) => kind.error(),
        };
        // Do not report idle while a child might still be running.
        if self.cancel().is_ok() { result as i32 } else { ResultCode::Busy as i32 }
    }

    pub fn cancel(&mut self) -> io::Result<()> {
        if let Some(job) = self.active.as_mut() {
            if !job.handoff_issued {
                stop(&mut job.child)?;
                #[cfg(windows)]
                if matches!(job.kind, Kind::UpdateInstall) { let _ = cleanup_update_copy(); }
            }
            self.active = None;
        }
        Ok(())
    }
}

impl Drop for UpdateCheck {
    fn drop(&mut self) { let _ = self.cancel(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn key_format_and_path() {
        assert!(!configured_key(None));
        assert!(!configured_key(Some("bad")));
        assert!(configured_key(Some(&"ab".repeat(32))));
        assert!(!configured_key(Some(&"00".repeat(32))));
        assert!(!configured_key(Some(&"zz".repeat(32))));
        assert!(worker_path(Path::new("relative")).is_err());
        let exe = std::env::current_exe().unwrap();
        assert_eq!(worker_path(&exe).unwrap().parent(), exe.parent());
    }

    #[test]
    fn update_worker_exit_codes_are_stable_and_timeout_covers_download_budget() {
        assert_eq!(update_worker_result(Some(15)), ResultCode::UpdateFailure);
        assert_eq!(update_worker_result(Some(16)), ResultCode::UpdateNetworkError);
        assert_eq!(update_worker_result(Some(17)), ResultCode::UpdateIntegrityError);
        assert_eq!(update_worker_result(Some(18)), ResultCode::UpdateStorageError);
        assert_eq!(update_worker_result(Some(19)), ResultCode::UpdateCandidateError);
        assert_eq!(update_worker_result(Some(20)), ResultCode::UpdateRecoveryError);
        assert_eq!(update_worker_result(Some(21)), ResultCode::UpdateCleanupWarning);
        assert!(Kind::UpdateInstall.limit() > Duration::from_secs(180));
    }

    #[cfg(windows)]
    #[test]
    fn update_preflight_codes_keep_current_and_available_distinct() {
        assert_eq!(update_preflight_result(Some(0)), ResultCode::Current);
        assert_eq!(update_preflight_result(Some(1)), ResultCode::Available);
        // The worker's metadata requests can use 60 seconds in total.
        assert_eq!(Kind::UpdatePreflight.limit(), Duration::from_secs(75));
    }

    #[test]
    fn idle_and_invalid_input_do_not_spawn() {
        let mut c = UpdateCheck::default();
        assert!(c.active.is_none());
        c.cancel().unwrap();
        c.cancel().unwrap();
        assert_eq!(c.poll(), 2);
        assert!(c.active.is_none());
        if !configured_key(option_env!("NATIVE_UPDATE_PUBLIC_KEY")) {
            assert_eq!(c.start(), 4);
            assert!(c.active.is_none());
        }
    }

    #[test]
    fn subprocess_fixture() {
        if std::env::var_os("NATIVE_CI_CHILD_FIXTURE").is_some() {
            thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn handoff_process_fixture() {
        let Some(marker) = std::env::var_os("NATIVE_CI_HANDOFF_MARKER") else { return; };
        use std::io::Read;
        let mut acknowledgement = [0u8; b"NATIVE CONTINUE 1\n".len()];
        if std::io::stdin().lock().read_exact(&mut acknowledgement).is_err()
            || acknowledgement != *b"NATIVE CONTINUE 1\n"
        {
            return;
        }
        thread::sleep(Duration::from_millis(100));
        std::fs::write(marker, b"still running").unwrap();
        thread::sleep(Duration::from_millis(300));
    }

    fn fixture(kind: Kind) -> UpdateCheck {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "update_check::tests::subprocess_fixture"])
            .env("NATIVE_CI_CHILD_FIXTURE", "1")
            .stdin(if matches!(kind, Kind::UpdateInstall) { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().unwrap();
        let handoff_ack = if matches!(kind, Kind::UpdateInstall) { child.stdin.take() } else { None };
        UpdateCheck { active: Some(ActiveJob { child, kind, started: Instant::now(), handoff: None, handoff_ack, handoff_issued: false }) }
    }

    #[test]
    fn active_job_excludes_other_jobs_and_cancels() {
        let mut c = fixture(Kind::UpdateInstall);
        assert_eq!(c.poll(), 10);
        assert_eq!(c.start(), 10);
        c.cancel().unwrap();
        assert!(c.active.is_none());
        c.cancel().unwrap();
    }

    #[test]
    fn exact_handoff_detaches_worker_and_closed_pipe_allows_exit_status() {
        use std::io::Cursor;

        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("worker-still-running");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "update_check::tests::handoff_process_fixture"])
            .env("NATIVE_CI_HANDOFF_MARKER", &marker)
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().unwrap();
        let handoff_ack = child.stdin.take();
        let handoff = read_handoff(Cursor::new(b"NATIVE STOP 1\n".to_vec())).unwrap();
        let mut current = UpdateCheck { active: Some(ActiveJob {
            child, started: Instant::now(), kind: Kind::UpdateInstall,
            handoff: Some(handoff), handoff_ack, handoff_issued: false,
        }) };
        let started = Instant::now();
        let result = loop {
            let result = current.poll();
            if result != ResultCode::Busy as i32 { break result; }
            assert!(started.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(result, ResultCode::Handoff as i32);
        current.cancel().unwrap();
        let started = Instant::now();
        while !marker.exists() {
            assert!(started.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(5));
        }

        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "update_check::tests::subprocess_fixture"])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().unwrap();
        let handoff = read_handoff(Cursor::new(Vec::<u8>::new())).unwrap();
        let mut current = UpdateCheck { active: Some(ActiveJob {
            child, started: Instant::now(), kind: Kind::UpdateInstall,
            handoff: Some(handoff), handoff_ack: None, handoff_issued: false,
        }) };
        let started = Instant::now();
        loop {
            let result = current.poll();
            if result != ResultCode::Busy as i32 {
                assert_eq!(result, ResultCode::Current as i32);
                assert!(current.active.is_none());
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn cancellation_before_poll_never_acknowledges_worker_handoff() {
        use std::io::Cursor;

        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("worker-still-running");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "update_check::tests::handoff_process_fixture"])
            .env("NATIVE_CI_HANDOFF_MARKER", &marker)
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().unwrap();
        let handoff_ack = child.stdin.take();
        let handoff = read_handoff(Cursor::new(b"NATIVE STOP 1\n".to_vec())).unwrap();
        let mut current = UpdateCheck { active: Some(ActiveJob {
            child, started: Instant::now(), kind: Kind::UpdateInstall,
            handoff: Some(handoff), handoff_ack, handoff_issued: false,
        }) };

        current.cancel().unwrap();
        thread::sleep(Duration::from_millis(200));

        assert!(!marker.exists());
        assert!(current.active.is_none());
    }

    #[test]
    fn stop_reaps_local_child_and_is_idempotent() {
        let mut c = fixture(Kind::UpdateInstall);
        let mut job = c.active.take().unwrap();
        stop(&mut job.child).unwrap();
        assert!(job.child.try_wait().unwrap().is_some());
        stop(&mut job.child).unwrap();
        assert!(job.child.try_wait().unwrap().is_some());
    }

    #[test]
    fn expired_child_is_terminated_before_slot_is_released() {
        let mut c = fixture(Kind::UpdateInstall);
        c.active.as_mut().unwrap().started = Instant::now() - Duration::from_secs(241);
        assert_eq!(c.poll(), 5);
        assert!(c.active.is_none());
    }
}
