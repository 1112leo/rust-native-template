//! Versioned update preparation and recovery journal, not an OS installer.
//! Only use a trusted, user-private local directory. No payload is executed.
//! The installer authenticates the signed manifest and applies the build's trust policy.
use crate::{download::{DownloadError, StagedUpdate}, Error, VerifiedAsset, MAX_ARTIFACT};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{fs::{self, File, OpenOptions, TryLockError}, io::{Read, Write}, path::{Path, PathBuf}};

const STATE: &str = "state.json";
const RESIDENT_STATE: &str = "resident-state.json";
const MAX_STATE: u64 = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum TransactionError {
    Busy, Storage, InvalidState, AlreadyPending, NoPending, WrongVersion,
    Integrity(Error), Download(DownloadError),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Slot {
    version: String,
    bytes: u64,
    digest: [u8; 32],
}

impl Slot {
    fn from_asset(asset: &VerifiedAsset) -> Self {
        Self { version: asset.version().to_string(), bytes: asset.bytes(), digest: asset.digest }
    }
    fn version(&self) -> Result<Version, TransactionError> {
        stable_version(&self.version)
    }
    fn filename(&self) -> String {
        let hash: String = self.digest.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().concat();
        format!("payload-v{}-{hash}.bin", self.version)
    }
    fn validate(&self) -> Result<(), TransactionError> {
        self.version()?;
        if self.bytes == 0 || self.bytes > MAX_ARTIFACT {
            return Err(TransactionError::InvalidState);
        }
        Ok(())
    }
    fn verify(&self, reader: impl Read) -> Result<(), TransactionError> {
        let asset = VerifiedAsset {
            version: self.version()?, target: String::new(), filename: self.filename(),
            bytes: self.bytes, digest: self.digest,
        };
        asset.verify(reader).map_err(TransactionError::Integrity)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    schema: u32,
    active: String,
    active_slot: Option<Slot>,
    pending: Option<Slot>,
}

impl State {
    fn validate(&self) -> Result<(), TransactionError> {
        if self.schema != 1 { return Err(TransactionError::InvalidState); }
        let active = stable_version(&self.active)?;
        if let Some(slot) = &self.active_slot {
            slot.validate()?;
            if slot.version()? != active { return Err(TransactionError::InvalidState); }
        }
        if let Some(slot) = &self.pending {
            slot.validate()?;
            if slot.version()? <= active { return Err(TransactionError::InvalidState); }
        }
        Ok(())
    }
}

fn stable_version(s: &str) -> Result<Version, TransactionError> {
    // Bounds both journal size and generated local filename length.
    if s.len() > 64 { return Err(TransactionError::InvalidState); }
    let v = Version::parse(s).map_err(|_| TransactionError::InvalidState)?;
    if !v.pre.is_empty() || !v.build.is_empty() || v.to_string() != s {
        return Err(TransactionError::InvalidState);
    }
    Ok(v)
}

fn regular_file(path: &Path) -> Result<File, TransactionError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| TransactionError::Storage)?;
    if !metadata.file_type().is_file() { return Err(TransactionError::InvalidState); }
    File::open(path).map_err(|_| TransactionError::Storage)
}

/// Owns a process-scoped OS file lock. Do not remove the lock file: dropping
/// this handle releases the lock, including on normal process termination.
/// Caller must provide a private directory (ACL/mode and parent paths trusted).
pub struct UpdateStore {
    root: PathBuf,
    resident: bool,
    _lock: File,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Status {
    pub active: Version,
    pub pending: Option<Version>,
}

impl UpdateStore {
    /// Open an existing trusted local directory or initialize its journal.
    /// The baseline is the already-installed version, not a downloaded binary.
    pub fn open(root: &Path, baseline: &Version) -> Result<Self, TransactionError> {
        Self::open_kind(root, baseline, false)
    }

    /// A distinct journal for the desktop executable, with the same exclusive
    /// directory-wide transaction lock as the CLI installer.
    pub fn open_resident(root: &Path, baseline: &Version) -> Result<Self, TransactionError> {
        Self::open_kind(root, baseline, true)
    }

    fn open_kind(root: &Path, baseline: &Version, resident: bool) -> Result<Self, TransactionError> {
        stable_version(&baseline.to_string())?;
        let meta = fs::symlink_metadata(root).map_err(|_| TransactionError::Storage)?;
        if !meta.file_type().is_dir() { return Err(TransactionError::InvalidState); }
        let root = root.canonicalize().map_err(|_| TransactionError::Storage)?;
        let lock_path = root.join("transaction.lock");
        match fs::symlink_metadata(&lock_path) {
            Ok(m) if !m.file_type().is_file() => return Err(TransactionError::InvalidState),
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err(TransactionError::Storage),
        }
        let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .open(lock_path).map_err(|_| TransactionError::Storage)?;
        match lock.try_lock() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => return Err(TransactionError::Busy),
            Err(_) => return Err(TransactionError::Storage),
        }
        let store = Self { root, resident, _lock: lock };
        match fs::symlink_metadata(store.state_path()) {
            Ok(_) => { store.read_state()?; }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                store.write_state(&State { schema: 1, active: baseline.to_string(), active_slot: None, pending: None })?;
            }
            Err(_) => return Err(TransactionError::Storage),
        }
        Ok(store)
    }

    fn read_state(&self) -> Result<State, TransactionError> {
        let f = regular_file(&self.state_path())?;
        let mut raw = Vec::new();
        f.take(MAX_STATE + 1).read_to_end(&mut raw).map_err(|_| TransactionError::Storage)?;
        if raw.len() as u64 > MAX_STATE { return Err(TransactionError::InvalidState); }
        let state: State = serde_json::from_slice(&raw).map_err(|_| TransactionError::InvalidState)?;
        state.validate()?;
        Ok(state)
    }

    fn write_state(&self, state: &State) -> Result<(), TransactionError> {
        state.validate()?;
        let raw = serde_json::to_vec(state).map_err(|_| TransactionError::InvalidState)?;
        if raw.len() as u64 > MAX_STATE { return Err(TransactionError::InvalidState); }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.root).map_err(|_| TransactionError::Storage)?;
        tmp.write_all(&raw).map_err(|_| TransactionError::Storage)?;
        tmp.as_file().sync_all().map_err(|_| TransactionError::Storage)?;
        // Same-directory replacement; readers see the old or new complete journal.
        tmp.persist(self.state_path()).map_err(|_| TransactionError::Storage)?;
        // Windows directory durability needs OS-specific installer validation.
        #[cfg(unix)]
        File::open(&self.root).and_then(|f| f.sync_all()).map_err(|_| TransactionError::Storage)?;
        Ok(())
    }

    fn state_path(&self) -> PathBuf {
        self.root.join(if self.resident { RESIDENT_STATE } else { STATE })
    }

    pub(crate) fn is_resident(&self) -> bool { self.resident }
    pub(crate) fn root(&self) -> &Path { &self.root }

    pub fn status(&self) -> Result<Status, TransactionError> {
        let s = self.read_state()?;
        Ok(Status { active: stable_version(&s.active)?, pending: s.pending.as_ref().map(Slot::version).transpose()? })
    }

    /// A newer, locally installed resident may have replaced the recorded one.
    /// Never adopt a version while the transaction still needs recovery.
    #[cfg(all(any(windows, target_os = "macos"), feature = "https"))]
    pub(crate) fn adopt_running_version(&self, installed: &Version) -> Result<(), TransactionError> {
        let mut state = self.read_state()?;
        if !self.resident || state.pending.is_some() { return Err(TransactionError::InvalidState); }
        let active = stable_version(&state.active)?;
        if installed < &active { return Err(TransactionError::WrongVersion); }
        if installed > &active {
            state.active = installed.to_string();
            state.active_slot = None;
            self.write_state(&state)?;
        }
        Ok(())
    }

    /// Copy verified bytes to an immutable-by-policy version/hash slot, then
    /// record pending state. No change to active version and no execution.
    pub fn prepare(&self, staged: &mut StagedUpdate) -> Result<Version, TransactionError> {
        let mut s = self.read_state()?;
        if s.pending.is_some() { return Err(TransactionError::AlreadyPending); }
        let slot = Slot::from_asset(staged.asset());
        slot.validate()?;
        let version = slot.version()?;
        if version <= stable_version(&s.active)? { return Err(TransactionError::WrongVersion); }
        let path = self.root.join(slot.filename());
        // A previous crash may have left the slot without a journal entry.
        // Reuse only if its entire content matches the signed candidate.
        match fs::symlink_metadata(&path) {
            Ok(_) => slot.verify(regular_file(&path)?)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut tmp = tempfile::NamedTempFile::new_in(&self.root).map_err(|_| TransactionError::Storage)?;
                staged.copy_verified_to(tmp.as_file_mut()).map_err(TransactionError::Download)?;
                tmp.as_file().sync_all().map_err(|_| TransactionError::Storage)?;
                tmp.persist_noclobber(&path).map_err(|_| TransactionError::Storage)?;
                slot.verify(regular_file(&path)?)?;
                #[cfg(unix)]
                File::open(&self.root).and_then(|f| f.sync_all()).map_err(|_| TransactionError::Storage)?;
            }
            Err(_) => return Err(TransactionError::Storage),
        }
        s.pending = Some(slot);
        self.write_state(&s)?;
        Ok(version)
    }

    /// Verify the candidate again and commit the journal only after the future
    /// installer/launcher reports successful health checks. This function alone
    /// does not run those checks, switch binaries, or restart a process.
    pub fn confirm(&self, expected: &Version) -> Result<(), TransactionError> {
        let mut s = self.read_state()?;
        let slot = s.pending.take().ok_or(TransactionError::NoPending)?;
        if slot.version()? != *expected { return Err(TransactionError::WrongVersion); }
        slot.verify(regular_file(&self.root.join(slot.filename()))?)?;
        s.active = slot.version.clone();
        s.active_slot = Some(slot);
        self.write_state(&s)
    }

    /// On an abandoned trial, preserve active and discard the pending marker.
    /// Files are deliberately retained: later GC can remove orphan slots after
    /// verifying they are not used by any running version.
    pub fn recover(&self) -> Result<bool, TransactionError> {
        let mut s = self.read_state()?;
        if s.pending.take().is_none() { return Ok(false); }
        self.write_state(&s)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::stage;
    use sha2::{Digest, Sha256};
    use std::io::Cursor;

    fn version(n: u64) -> Version { Version::new(0, 0, n) }
    fn candidate(n: u64) -> StagedUpdate {
        let bytes = b"test payload";
        let asset = VerifiedAsset {
            version: version(n), target: crate::trial::host_target(), filename: "fixture.bin".into(),
            bytes: bytes.len() as u64, digest: Sha256::digest(bytes).into(),
        };
        stage(asset, Cursor::new(bytes)).unwrap()
    }
    #[test]
    fn prepare_and_confirm_are_separate() {
        let dir = tempfile::tempdir().unwrap();
        let store = UpdateStore::open(dir.path(), &version(1)).unwrap();
        assert_eq!(store.prepare(&mut candidate(2)).unwrap(), version(2));
        assert_eq!(store.status().unwrap(), Status { active: version(1), pending: Some(version(2)) });
        assert_eq!(store.prepare(&mut candidate(3)), Err(TransactionError::AlreadyPending));
        assert_eq!(store.confirm(&version(3)), Err(TransactionError::WrongVersion));
        store.confirm(&version(2)).unwrap();
        assert_eq!(store.status().unwrap(), Status { active: version(2), pending: None });
        assert_eq!(store.prepare(&mut candidate(1)), Err(TransactionError::WrongVersion));
        drop(store);
        assert_eq!(UpdateStore::open(dir.path(), &version(1)).unwrap().status().unwrap().active, version(2));
    }

    #[test]
    fn abandoned_trial_recovers_old_version_and_can_retry() {
        let dir = tempfile::tempdir().unwrap();
        let store = UpdateStore::open(dir.path(), &version(1)).unwrap();
        store.prepare(&mut candidate(2)).unwrap();
        drop(store);
        let store = UpdateStore::open(dir.path(), &version(1)).unwrap();
        assert!(store.recover().unwrap());
        assert!(!store.recover().unwrap());
        assert_eq!(store.status().unwrap().active, version(1));
        store.prepare(&mut candidate(2)).unwrap(); // existing slot reverified
        store.confirm(&version(2)).unwrap();
    }

    #[test]
    fn corrupt_candidate_does_not_commit() {
        let dir = tempfile::tempdir().unwrap();
        let store = UpdateStore::open(dir.path(), &version(1)).unwrap();
        store.prepare(&mut candidate(2)).unwrap();
        let slot = store.read_state().unwrap().pending.unwrap();
        fs::write(dir.path().join(slot.filename()), b"bad").unwrap();
        assert_eq!(store.confirm(&version(2)), Err(TransactionError::Integrity(Error::Size)));
        assert_eq!(store.status().unwrap().active, version(1));
        store.recover().unwrap();
        assert!(matches!(store.prepare(&mut candidate(2)), Err(TransactionError::Integrity(_))));
    }

    #[test]
    fn resident_and_cli_journals_are_separate_but_lock_is_shared() {
        let dir = tempfile::tempdir().unwrap();
        let cli = UpdateStore::open(dir.path(), &version(1)).unwrap();
        assert!(matches!(UpdateStore::open_resident(dir.path(), &version(2)), Err(TransactionError::Busy)));
        cli.prepare(&mut candidate(3)).unwrap();
        drop(cli);
        let resident = UpdateStore::open_resident(dir.path(), &version(2)).unwrap();
        assert_eq!(resident.status().unwrap(), Status { active: version(2), pending: None });
        drop(resident);
        let cli = UpdateStore::open(dir.path(), &version(1)).unwrap();
        assert_eq!(cli.status().unwrap(), Status { active: version(1), pending: Some(version(3)) });
    }

    #[test]
    fn corrupt_journal_is_not_silently_reset() {
        let dir = tempfile::tempdir().unwrap();
        drop(UpdateStore::open(dir.path(), &version(1)).unwrap());
        fs::write(dir.path().join(STATE), b"invalid").unwrap();
        assert!(matches!(UpdateStore::open(dir.path(), &version(1)), Err(TransactionError::InvalidState)));
    }
}
