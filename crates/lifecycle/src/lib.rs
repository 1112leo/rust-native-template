//! Local cooperative lifecycle locks. No background thread, timer, or external dependency.
//! Trust boundary: the current user's private data directory and cooperating binaries.
//! This is not a sandbox or authentication against another process of the same user.
pub mod stop_ipc;

use std::{fs::{self, File, OpenOptions, TryLockError}, io, path::{Path, PathBuf}};

// A build-time name must be a single portable directory component.
fn valid_data_name(name: &str) -> bool {
    if name.is_empty() || name.trim() != name || name.ends_with('.') ||
        name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if stem.is_empty() || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return false;
    }
    if let Some(suffix) = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")) {
        if matches!(suffix, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³") {
            return false;
        }
    }
    true
}

pub fn user_data_dir() -> io::Result<PathBuf> {
    #[cfg(windows)]
    let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let root = std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Application Support"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let root: Option<PathBuf> = None;
    let root = root.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "user data directory"))?;
    if !root.is_absolute() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "absolute data directory required")); }
    let name = option_env!("NATIVE_APP_DATA_NAME").unwrap_or("Native Template");
    if !valid_data_name(name) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid application data directory name"));
    }
    let dir = root.join(name);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let m = fs::symlink_metadata(&dir)?;
        if !m.file_type().is_dir() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe data directory")); }
        if m.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(not(unix))]
    fs::create_dir_all(&dir)?;
    if !fs::symlink_metadata(&dir)?.file_type().is_dir() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe data directory"));
    }
    Ok(dir)
}

fn lock(dir: &Path, name: &str) -> io::Result<Option<File>> {
    if !fs::symlink_metadata(dir)?.file_type().is_dir() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe lifecycle directory"));
    }
    let path = dir.join(name);
    match fs::symlink_metadata(&path) {
        Ok(m) if !m.file_type().is_file() => return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe lock")),
        Ok(_) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(e) => Err(io::Error::other(e)),
    }
}

const GATE: &str = "startup.lock";
const RESIDENT: &str = "resident.lock";

/// Normal launch: briefly hold the startup gate while acquiring the resident lock.
/// Only the resident file handle survives during normal idle operation.
pub fn start_normal(dir: &Path) -> io::Result<Option<File>> {
    let Some(_gate) = lock(dir, GATE)? else { return Ok(None); };
    lock(dir, RESIDENT)
}

/// Internal restart mode only; never use for normal launches.
/// Caller must be the authenticated updater's direct child by contract.
/// The gate must already be held and the old resident must have released its lock.
/// A hostile same-user process is outside this cooperative locking model.
pub fn start_handoff_candidate(dir: &Path) -> io::Result<Option<File>> {
    if lock(dir, GATE)?.is_some() { return Ok(None); }
    lock(dir, RESIDENT)
}

pub struct Handoff {
    dir: PathBuf,
    _gate: File,
}

impl Handoff {
    /// Hold until the replacement/rollback has finished and its resident is ready.
    /// Do not remove lock files. OS releases locks when handles/processes close.
    pub fn begin(dir: &Path) -> io::Result<Option<Self>> {
        Ok(lock(dir, GATE)?.map(|gate| Self { dir: dir.to_path_buf(), _gate: gate }))
    }

    /// Caller must separately obtain confirmation that the original process has
    /// exited, not merely that it released the lock (Windows image locking).
    /// This nonblocking check is a second independent prerequisite for replacement.
    pub fn stopped(&self) -> io::Result<bool> {
        Ok(lock(&self.dir, RESIDENT)?.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn data_name_is_a_safe_portable_component() {
        for name in ["Native Template", "My-App", "앱 이름", "app.v2"] {
            assert!(valid_data_name(name), "{name}");
        }
        for name in ["", ".", "..", "../other", "/tmp", "C:\\Windows", "a/b", "a\\b",
                     "CON", "nul.txt", "COM1", "LPT².txt", " name", "name.", "name\n"] {
            assert!(!valid_data_name(name), "{name:?}");
        }
    }
    #[test]
    fn gate_blocks_new_launches_until_handoff_finishes() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let old = start_normal(dir).unwrap().unwrap();
        assert!(start_normal(dir).unwrap().is_none());
        assert!(start_handoff_candidate(dir).unwrap().is_none());
        let handoff = Handoff::begin(dir).unwrap().unwrap();
        assert!(Handoff::begin(dir).unwrap().is_none());
        assert!(!handoff.stopped().unwrap());
        assert!(start_normal(dir).unwrap().is_none());
        assert!(start_handoff_candidate(dir).unwrap().is_none());
        drop(old);
        assert!(handoff.stopped().unwrap());
        assert!(start_normal(dir).unwrap().is_none());
        let next = start_handoff_candidate(dir).unwrap().unwrap();
        drop(handoff);
        assert!(start_normal(dir).unwrap().is_none());
        drop(next);
        assert!(start_handoff_candidate(dir).unwrap().is_none());
        assert!(start_normal(dir).unwrap().is_some());
    }
    #[test]
    fn dropped_handoff_unblocks_startup() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let guard = Handoff::begin(dir).unwrap().unwrap();
        assert!(start_normal(dir).unwrap().is_none());
        drop(guard);
        assert!(start_normal(dir).unwrap().is_some());
    }
}
