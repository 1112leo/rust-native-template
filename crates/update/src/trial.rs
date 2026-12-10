//! Trial execution of a verified standalone binary, never an app bundle or installer.
//! The caller must provide a real platform code-signing policy before production use.
//! Only a trusted local user-private store is supported. No shell or elevation.
use crate::{download::{DownloadError, StagedUpdate}, transaction::{TransactionError, UpdateStore}, Error};
use semver::Version;
use std::{fs::{File, OpenOptions}, io, path::Path, process::{Child, Command, Stdio}, thread, time::{Duration, Instant}};

const LIMIT: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub enum TrialError {
    WrongTarget,
    Transaction(TransactionError),
    Download(DownloadError),
    Storage,
    Integrity(Error),
    PlatformRejected,
    Spawn,
    Failed,
    Timeout,
    Process,
    // State could not be cleared; caller must inspect the journal before retrying.
    Recovery(TransactionError),
}

pub fn host_target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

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

fn probe(
    store: &UpdateStore,
    staged: &mut StagedUpdate,
    verify_platform: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<(), TrialError> {
    let dir = tempfile::Builder::new().prefix("trial-").tempdir_in(store.root())
        .map_err(|_| TrialError::Storage)?;
    let executable = dir.path().join(if cfg!(windows) { "native-app-trial.exe" } else { "native-app-trial" });
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&executable).map_err(|_| TrialError::Storage)?;
    staged.copy_verified_to(&mut file).map_err(TrialError::Download)?;
    file.sync_all().map_err(|_| TrialError::Storage)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o700))
            .map_err(|_| TrialError::Storage)?;
    }
    drop(file);
    staged.asset().verify(File::open(&executable).map_err(|_| TrialError::Storage)?)
        .map_err(TrialError::Integrity)?;
    // Production policy must check actual OS signature and expected publisher.
    // Merely verifying a hash or accepting any signed publisher is insufficient.
    verify_platform(&executable).map_err(|_| TrialError::PlatformRejected)?;
    staged.asset().verify(File::open(&executable).map_err(|_| TrialError::Storage)?)
        .map_err(TrialError::Integrity)?;
    let mut child = Command::new(&executable)
        .arg("--update-self-test").arg(staged.asset().version().to_string())
        .current_dir(dir.path())
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map_err(|_| TrialError::Spawn)?;
    let result = wait(&mut child, LIMIT);
    if matches!(&result, Err(TrialError::Process)) {
        // The process may still be using these files. Leave the private trial
        // directory for stopped maintenance rather than deleting it on drop.
        let _ = dir.keep();
    }
    result
}

/// Prepare and probe a standalone candidate. A successful probe leaves the
/// update pending: ONLY the future real installer may confirm activation.
/// An unsuccessful probe clears pending and preserves the old active version.
/// The supplied platform policy is mandatory and must reject unknown publishers.
/// This is not a sandbox: a verified executable runs with current user rights.
pub fn prepare_and_probe(
    store: &UpdateStore,
    staged: &mut StagedUpdate,
    verify_platform: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<Version, TrialError> {
    if staged.asset().target() != host_target() {
        return Err(TrialError::WrongTarget);
    }
    let version = store.prepare(staged).map_err(TrialError::Transaction)?;
    match probe(store, staged, verify_platform) {
        Ok(()) => Ok(version),
        Err(TrialError::Process) => Err(TrialError::Process), // unknown process state: keep pending
        Err(error) => {
            store.recover().map_err(TrialError::Recovery)?;
            Err(error)
        }
    }
}
