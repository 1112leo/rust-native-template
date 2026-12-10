//! Windows/macOS standalone executable replacement, for a stopped application.
//! Development-only until a real publisher verifier and private install directory
//! provisioning are integrated. Never elevate, use a shell, or terminate the app.
//! Caller must exclusively coordinate the app lifecycle as well as hold UpdateStore.
use crate::{
    download::{DownloadError, StagedUpdate},
    transaction::{TransactionError, UpdateStore},
    trial::{prepare_and_probe, wait, TrialError},
    resident_restart::{self, RestartError},
    Error, MAX_ARTIFACT,
};
use semver::Version;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

pub const APP: &str = if cfg!(windows) { "native-app.exe" } else { "native-app" };
pub const BACKUP: &str = if cfg!(windows) { "native-app.previous.exe" } else { "native-app.previous" };
fn executable(file: &File) -> Result<(), InstallError> {
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o700)).map_err(|_| InstallError::Storage)?;
    }
    #[cfg(windows)] { let _ = file; }
    Ok(())
}
pub const RESIDENT_APP: &str = if cfg!(windows) { "native-app-desktop.exe" } else { "native-app-desktop" };
pub const RESIDENT_BACKUP: &str = if cfg!(windows) { "native-app-desktop.previous.exe" } else { "native-app-desktop.previous" };

#[derive(Clone, Copy)]
struct Layout<'a> { app: &'a str, backup: &'a str, resident: bool }
const CLI: Layout<'static> = Layout { app: APP, backup: BACKUP, resident: false };
const RESIDENT: Layout<'static> = Layout { app: RESIDENT_APP, backup: RESIDENT_BACKUP, resident: true };

const LIMIT: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub enum InstallError {
    Storage,
    InvalidPath,
    RecoveryRequired,
    WrongJournal,
    Transaction(TransactionError),
    Trial(TrialError),
    Download(DownloadError),
    Integrity(Error),
    PlatformRejected,
    Spawn,
    Restart(RestartError),
    // Inspect the journal and backup; the operation cannot claim success.
    RecoveryFailed,
}

fn regular(path: &Path) -> Result<File, InstallError> {
    let meta = fs::symlink_metadata(path).map_err(|_| InstallError::Storage)?;
    if !meta.file_type().is_file() {
        return Err(InstallError::InvalidPath);
    }
    File::open(path).map_err(|_| InstallError::Storage)
}

fn exists_regular(path: &Path) -> Result<bool, InstallError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => Ok(true),
        Ok(_) => Err(InstallError::InvalidPath),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(InstallError::Storage),
    }
}

fn copy_bounded(source: &Path, root: &Path) -> Result<tempfile::NamedTempFile, InstallError> {
    let source = regular(source)?;
    let mut tmp = tempfile::Builder::new().prefix("replace-").suffix(".exe")
        .tempfile_in(root).map_err(|_| InstallError::Storage)?;
    let n = io::copy(&mut source.take(MAX_ARTIFACT + 1), tmp.as_file_mut())
        .map_err(|_| InstallError::Storage)?;
    if n == 0 || n > MAX_ARTIFACT {
        return Err(InstallError::Integrity(Error::Size));
    }
    executable(tmp.as_file())?;
    tmp.as_file().sync_all().map_err(|_| InstallError::Storage)?;
    Ok(tmp)
}

/// Recover after interruption. Call only after all app processes have stopped.
/// The journal is the commit point: a pending version is not activated.
/// If backup restoration fails, retain pending and backup for another attempt.
/// A missing backup with pending implies interruption before replacement.
/// Power-loss durability and hostile local file modification are outside
/// this prototype's guarantees. The caller must provision a trusted directory.
pub fn recover_interrupted(store: &UpdateStore) -> Result<bool, InstallError> {
    recover_layout(store, CLI)
}

fn recover_layout(store: &UpdateStore, layout: Layout<'_>) -> Result<bool, InstallError> {
    if store.is_resident() != layout.resident { return Err(InstallError::WrongJournal); }
    let root = store.root();
    let app = root.join(layout.app);
    let backup = root.join(layout.backup);
    let status = store.status().map_err(InstallError::Transaction)?;
    let has_backup = exists_regular(&backup)?;
    if status.pending.is_some() {
        if has_backup {
            // Keep the backup until the journal has been cleared.
            exists_regular(&app)?;
            let restored = copy_bounded(&backup, root)?;
            drop(restored.persist(&app).map_err(|_| InstallError::Storage)?);
        } else {
            // No backup was committed, so replacement cannot have started
            // under the supported process-interruption model.
            regular(&app)?;
        }
        store.recover().map_err(InstallError::Transaction)?;
    }
    if has_backup {
        // After a committed journal, this is cleanup only. Never restore over
        // the committed version merely because a stale backup remains.
        regular(&app)?;
        fs::remove_file(&backup).map_err(|_| InstallError::Storage)?;
    }
    Ok(status.pending.is_some() || has_backup)
}

fn replace_and_probe(
    store: &UpdateStore,
    staged: &mut StagedUpdate,
    verify_platform: &impl Fn(&Path) -> io::Result<()>,
    layout: Layout<'_>,
) -> Result<(), InstallError> {
    let root = store.root();
    let app = root.join(layout.app);
    let backup = root.join(layout.backup);
    // Complete the backup before ever replacing the installed executable.
    let old = copy_bounded(&app, root)?;
    drop(old.persist_noclobber(&backup).map_err(|_| InstallError::Storage)?);

    let mut next = tempfile::Builder::new().prefix("replace-").suffix(".exe")
        .tempfile_in(root).map_err(|_| InstallError::Storage)?;
    staged.copy_verified_to(next.as_file_mut()).map_err(InstallError::Download)?;
    executable(next.as_file())?;
    next.as_file().sync_all().map_err(|_| InstallError::Storage)?;
    verify_platform(next.path()).map_err(|_| InstallError::PlatformRejected)?;
    staged.asset().verify(regular(next.path())?).map_err(InstallError::Integrity)?;
    // Same-volume replacement. A running Windows executable may prevent this.
    drop(next.persist(&app).map_err(|_| InstallError::Storage)?);

    verify_platform(&app).map_err(|_| InstallError::PlatformRejected)?;
    staged.asset().verify(regular(&app)?).map_err(InstallError::Integrity)?;
    let mut child = Command::new(&app)
        .arg("--update-self-test").arg(staged.asset().version().to_string())
        .current_dir(root)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map_err(|_| InstallError::Spawn)?;
    wait(&mut child, LIMIT).map_err(InstallError::Trial)?;
    Ok(())
}

fn replace_and_check(store: &UpdateStore, staged: &mut StagedUpdate, verify_platform: &impl Fn(&Path) -> io::Result<()>) -> Result<(), InstallError> {
    replace_and_probe(store, staged, verify_platform, CLI)?;
    let root = store.root();
    let app = root.join(APP);
    let mut child = Command::new(&app).arg("--version").current_dir(root)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map_err(|_| InstallError::Spawn)?;
    wait(&mut child, LIMIT).map_err(InstallError::Trial)?;
    store.confirm(staged.asset().version()).map_err(InstallError::Transaction)
}

/// Install an already signature-verified standalone candidate at the fixed
/// name native-app.exe in the trusted store. The old app MUST have exited.
/// verify_platform must check both OS signature validity and expected publisher;
/// test-only callbacks are not suitable for production. No app bundle support.
/// Successful return means the new version was committed and cleanup succeeded.
/// If an I/O error is reported at the commit boundary, inspect status before retry.
pub fn install_stopped_cli(
    store: &UpdateStore,
    staged: &mut StagedUpdate,
    verify_platform: impl Fn(&Path) -> io::Result<()>,
) -> Result<Version, InstallError> {
    if store.is_resident() { return Err(InstallError::WrongJournal); }
    let app = store.root().join(APP);
    if store.status().map_err(InstallError::Transaction)?.pending.is_some()
        || exists_regular(&store.root().join(BACKUP))? {
        return Err(InstallError::RecoveryRequired);
    }
    regular(&app)?;
    verify_platform(&app).map_err(|_| InstallError::PlatformRejected)?;
    let version = prepare_and_probe(store, staged, &verify_platform)
        .map_err(InstallError::Trial)?;
    if let Err(error) = replace_and_check(store, staged, &verify_platform) {
        if matches!(error, InstallError::Trial(TrialError::Process)) {
            return Err(InstallError::RecoveryFailed);
        }
        recover_interrupted(store).map_err(|_| InstallError::RecoveryFailed)?;
        return Err(error);
    }
    recover_interrupted(store).map_err(|_| InstallError::RecoveryFailed)?;
    Ok(version)
}

/// A separate journal/store must be reserved for the resident executable:
/// never use a CLI update journal for a desktop update.
pub fn recover_stopped_resident(store: &UpdateStore) -> Result<bool, InstallError> {
    recover_layout(store, RESIDENT)
}

/// Explicit development entrypoint. The caller must stop the old resident,
/// prevent unrelated launches during replacement, and verify the publisher.
/// Not wired to a scheduled update; no production verifier is available yet.
/// On success the running new process is returned (dropping Child does not kill it).
/// On failed startup the old executable is restored but not automatically launched.
/// A Process/RecoveryFailed error requires manual inspection before retry.
pub fn install_stopped_resident(
    store: &UpdateStore,
    staged: &mut StagedUpdate,
    verify_platform: impl Fn(&Path) -> io::Result<()>,
) -> Result<(Version, Child), InstallError> {
    install_stopped_desktop_layout(store, staged, &verify_platform, RESIDENT)
}

// Shared standalone transaction implementation. Product paths must be bound
// to a dedicated trusted journal by the future foreground installer.
fn install_stopped_desktop_layout(
    store: &UpdateStore,
    staged: &mut StagedUpdate,
    verify_platform: &impl Fn(&Path) -> io::Result<()>,
    layout: Layout<'_>,
) -> Result<(Version, Child), InstallError> {
    if !store.is_resident() || !layout.resident { return Err(InstallError::WrongJournal); }
    let app = store.root().join(layout.app);
    if store.status().map_err(InstallError::Transaction)?.pending.is_some()
        || exists_regular(&store.root().join(layout.backup))? {
        return Err(InstallError::RecoveryRequired);
    }
    regular(&app)?;
    verify_platform(&app).map_err(|_| InstallError::PlatformRejected)?;
    let version = prepare_and_probe(store, staged, verify_platform).map_err(InstallError::Trial)?;
    if let Err(error) = replace_and_probe(store, staged, verify_platform, layout) {
        if matches!(error, InstallError::Trial(TrialError::Process)) {
            return Err(InstallError::RecoveryFailed);
        }
        recover_layout(store, layout).map_err(|_| InstallError::RecoveryFailed)?;
        return Err(error);
    }
    let mut child = match resident_restart::launch(&app, &version) {
        Ok(child) => child,
        Err(RestartError::Process) => return Err(InstallError::RecoveryFailed),
        Err(error) => {
            recover_layout(store, layout).map_err(|_| InstallError::RecoveryFailed)?;
            return Err(InstallError::Restart(error));
        }
    };
    if store.confirm(&version).is_err() {
        // Commit may already be visible despite a subsequent sync error.
        match store.status() {
            Ok(status) if status.active == version && status.pending.is_none() => (),
            _ => {
                resident_restart::stop(&mut child).map_err(|_| InstallError::RecoveryFailed)?;
                recover_layout(store, layout).map_err(|_| InstallError::RecoveryFailed)?;
                return Err(InstallError::RecoveryFailed);
            }
        }
    }
    // The commit succeeded. If cleanup fails, retain backup for the next
    // stopped maintenance run; do not kill a successfully activated resident.
    let _ = fs::remove_file(store.root().join(layout.backup));
    Ok((version, child))
}

/// The updater holds the startup gate from before graceful shutdown until the
/// new resident or restored previous resident has signaled readiness.
/// The callback must stop the actual original process and wait for its exit;
/// it must not kill an arbitrary PID or return success based only on a lock.
/// This entrypoint is intentionally not called by the check-only release worker.
#[derive(Debug)]
pub enum HandoffError {
    Storage, Busy, StopFailed, Install(InstallError), RestoreFailed,
}

#[derive(Debug)]
pub enum HandoffOutcome {
    Updated(Version, Child),
    Restored { update_error: InstallError, child: Child },
}

pub fn install_exclusive_resident(
    store: &UpdateStore,
    staged: &mut StagedUpdate,
    stop_and_wait: impl FnOnce() -> io::Result<()>,
    verify_platform: impl Fn(&Path) -> io::Result<()>,
) -> Result<HandoffOutcome, HandoffError> {
    if !store.is_resident() { return Err(HandoffError::Install(InstallError::WrongJournal)); }
    let dir = native_app_lifecycle::user_data_dir().map_err(|_| HandoffError::Storage)?;
    let gate = native_app_lifecycle::Handoff::begin(&dir).map_err(|_| HandoffError::Storage)?
        .ok_or(HandoffError::Busy)?;
    let initial = store.status().map_err(|e| HandoffError::Install(InstallError::Transaction(e)))?;
    if initial.pending.is_some() || exists_regular(&store.root().join(RESIDENT.backup)).map_err(HandoffError::Install)? {
        return Err(HandoffError::Install(InstallError::RecoveryRequired));
    }
    // Reject obvious invalid candidates before stopping the existing process.
    if staged.asset().target() != crate::trial::host_target() || staged.asset().version() <= &initial.active {
        return Err(HandoffError::Install(InstallError::Trial(TrialError::WrongTarget)));
    }
    staged.verify_again().map_err(|e| HandoffError::Install(InstallError::Download(e)))?;
    let app = store.root().join(RESIDENT.app);
    verify_platform(&app).map_err(|_| HandoffError::Install(InstallError::PlatformRejected))?;
    stop_and_wait().map_err(|_| HandoffError::StopFailed)?;
    if !gate.stopped().map_err(|_| HandoffError::Storage)? {
        return Err(HandoffError::StopFailed);
    }
    match install_stopped_resident(store, staged, &verify_platform) {
        Ok((version, child)) => Ok(HandoffOutcome::Updated(version, child)),
        Err(error) => {
            // Never launch a binary when the transaction/child state is ambiguous.
            if matches!(&error, InstallError::RecoveryFailed | InstallError::RecoveryRequired | InstallError::Trial(TrialError::Process)) {
                return Err(HandoffError::Install(error));
            }
            let status = store.status().map_err(|_| HandoffError::RestoreFailed)?;
            if status.active != initial.active || status.pending.is_some()
                || exists_regular(&store.root().join(RESIDENT.backup)).map_err(|_| HandoffError::RestoreFailed)?
                || !gate.stopped().map_err(|_| HandoffError::RestoreFailed)? {
                return Err(HandoffError::Install(error));
            }
            verify_platform(&app).map_err(|_| HandoffError::RestoreFailed)?;
            let child = resident_restart::launch(&app, &initial.active).map_err(|_| HandoffError::RestoreFailed)?;
            Ok(HandoffOutcome::Restored { update_error: error, child })
        }
    }
}

/// Bind the exclusive install transaction to the original parent process's
/// private shutdown channel. Production callers must still supply a real
/// publisher verification policy; the check worker does not call this yet.
pub fn install_from_parent(
    store: &UpdateStore,
    staged: &mut StagedUpdate,
    parent: crate::parent_ipc::ParentExit,
    output: impl io::Write,
    acknowledgement: impl io::Read + Send + 'static,
    verify_platform: impl Fn(&Path) -> io::Result<()>,
) -> Result<HandoffOutcome, HandoffError> {
    install_exclusive_resident(store, staged, || parent.request(output, acknowledgement), verify_platform)
}

/// Explicit debug-only IPC smoke test; no download, replacement, or signing
/// bypass. Restart only the sibling developer binary of the same version.
#[cfg(debug_assertions)]
pub fn probe_parent_handoff(parent: crate::parent_ipc::ParentExit, version: &Version) -> io::Result<Child> {
    let dir = native_app_lifecycle::user_data_dir()?;
    let gate = native_app_lifecycle::Handoff::begin(&dir)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::WouldBlock, "handoff already active"))?;
    let app = std::env::current_exe()?.with_file_name(RESIDENT_APP);
    regular(&app).map_err(|_| io::Error::other("missing developer resident"))?;
    parent.request(io::stdout().lock(), io::stdin())?;
    if !gate.stopped()? { return Err(io::Error::other("resident still owns lock")); }
    resident_restart::launch(&app, version).map_err(|e| io::Error::other(format!("restart failed: {e:?}")))
}

#[cfg(test)]
mod renamed_install_tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};

    fn fixture(root: &Path) -> Vec<u8> {
        let exe = root.join(if cfg!(windows) { "fixture.exe" } else { "fixture" });
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/resident.rs");
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        assert!(Command::new(rustc).arg(source).arg("-o").arg(&exe).status().unwrap().success());
        fs::read(exe).unwrap()
    }

    fn candidate(bytes: &[u8], version: &Version) -> StagedUpdate {
        let key = SigningKey::from_bytes(&[7;32]); // local fixture only
        let target = crate::trial::host_target();
        let hash = format!("{:x}",Sha256::digest(bytes));
        let manifest = format!(r#"{{"schema":1,"version":"{version}","assets":[{{"target":"{target}","filename":"fixture.exe","bytes":{},"sha256":"{hash}"}}]}}"#,bytes.len());
        let sig = key.sign(manifest.as_bytes()).to_bytes();
        let asset = crate::select(manifest.as_bytes(),&sig,&key.verifying_key().to_bytes(),&Version::new(0,0,1),&target).unwrap().unwrap();
        crate::download::stage(asset,bytes).unwrap()
    }

    #[test]
    fn renamed_standalone_uses_real_replace_restart_and_rollback() {
        let root = tempfile::tempdir().unwrap();
        let bytes = fixture(root.path());
        let app_name = if cfg!(windows) { "User Renamed Native.EXE" } else { "User Renamed Native" };
        let layout = Layout { app: app_name, backup: "previous-fixture.exe", resident:true };
        let app = root.path().join(layout.app);
        let backup = root.path().join(layout.backup);
        let baseline = Version::new(0,0,1);
        let old = b"previous fixture";
        fs::write(&app,old).unwrap();
        let store = UpdateStore::open_resident(root.path(),&baseline).unwrap();
        let policy = |_: &Path| Ok(()); // local signed fixture, not a production publisher policy

        // Reject before trial, leave installed bytes and journal unchanged.
        let reject = |_: &Path| Err(io::Error::other("fixture publisher rejected"));
        assert!(matches!(install_stopped_desktop_layout(&store,&mut candidate(&bytes,&Version::new(0,0,2)),&reject,layout),Err(InstallError::PlatformRejected)));
        assert_eq!(fs::read(&app).unwrap(),old);
        assert!(store.status().unwrap().pending.is_none());

        // Real fixture process intentionally refuses the readiness handshake.
        assert!(matches!(install_stopped_desktop_layout(&store,&mut candidate(&bytes,&Version::new(0,0,3)),&policy,layout),Err(InstallError::Restart(_))));
        assert_eq!(fs::read(&app).unwrap(),old);
        assert_eq!(store.status().unwrap().active,baseline);
        assert!(!backup.exists());

        let next = Version::new(0,0,2);
        let (version,mut child) = install_stopped_desktop_layout(&store,&mut candidate(&bytes,&next),&policy,layout).unwrap();
        let running = child.try_wait().unwrap().is_none();
        resident_restart::stop(&mut child).unwrap();
        assert!(running);
        assert_eq!(version,next);
        assert_eq!(fs::read(&app).unwrap(),bytes);
        assert_eq!(store.status().unwrap().active,next);
        assert!(store.status().unwrap().pending.is_none());
        assert!(!backup.exists());
        assert!(!root.path().join(RESIDENT_APP).exists());
    }

    #[test]
    fn interrupted_backup_restores_named_fixture_before_clearing_journal() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout { app:"Renamed.exe",backup:"previous.exe",resident:true };
        let app = root.path().join(layout.app);
        let backup = root.path().join(layout.backup);
        let baseline = Version::new(0,0,1);
        fs::write(&app,b"old").unwrap();
        let store = UpdateStore::open_resident(root.path(),&baseline).unwrap();
        store.prepare(&mut candidate(b"new",&Version::new(0,0,2))).unwrap();
        fs::rename(&app,&backup).unwrap();
        fs::write(&app,b"new").unwrap();
        drop(store);
        let store = UpdateStore::open_resident(root.path(),&baseline).unwrap();
        assert!(recover_layout(&store,layout).unwrap());
        assert_eq!(fs::read(&app).unwrap(),b"old");
        assert_eq!(store.status().unwrap().active,baseline);
        assert!(store.status().unwrap().pending.is_none());
        assert!(!backup.exists());
        assert!(!recover_layout(&store,layout).unwrap());
    }
}
