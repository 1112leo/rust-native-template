//! Signed Native app installation for the supported Windows and macOS layouts.
//! The updater is a sibling process and holds the lifecycle gate through the
//! replacement and readiness check. Every failed trial restores the old app.
use crate::{
    download::{self, DownloadError, StagedUpdate},
    product_layout::{self, Layout, Target},
    install_integrity::{self, Fingerprint},
    transaction::{TransactionError, UpdateStore},
};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
#[cfg(any(test, not(windows)))]
use std::io::Seek;

const SELF_TEST_LIMIT: Duration = Duration::from_secs(10);
#[cfg(any(test, not(windows)))]
const MAX_UNPACKED: u64 = 512 * 1024 * 1024;
#[cfg(any(test, not(windows)))]
const MAX_FILES: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub enum InstallError {
    Unsupported,
    InvalidLayout,
    Unconfigured,
    Download(DownloadError),
    Transaction(TransactionError),
    Storage,
    Archive,
    Publisher,
    Trial,
    TrialTransient,
    AmbiguousProcess,
    Parent,
    Recovery,
    Restart,
    RestartTransient,
}

#[derive(Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    Current,
    CurrentWithCleanupWarning,
    Installed(Version),
    InstalledWithCleanupWarning(Version),
}

#[derive(Debug, PartialEq, Eq)]
pub enum PreflightState {
    Ready { cleanup_warning: bool },
    RecoveryRequired,
}

impl From<DownloadError> for InstallError {
    fn from(value: DownloadError) -> Self { Self::Download(value) }
}

/// The release manifest is always authenticated. Some distributions also pin an OS publisher.
#[derive(Clone, Copy)]
pub enum InstallTrust {
    Manifest,
    Publisher(fn(&Path) -> io::Result<()>),
}

impl InstallTrust {
    fn verify(&self, path: &Path) -> io::Result<()> {
        match self {
            Self::Publisher(verify) => verify(path),
            Self::Manifest => {
                // On macOS, preserve the ad-hoc signature's bundle integrity check.
                // It authenticates no publisher; release authenticity comes from Ed25519.
                #[cfg(target_os = "macos")]
                if !Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict", "--"])
                    .arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                    .status()?.success() {
                    return Err(io::Error::other("invalid macOS application signature"));
                }
                #[cfg(not(target_os = "macos"))]
                let _ = path;
                Ok(())
            }
        }
    }
}

struct Checkpoint {
    previous_version: Version,
    previous: Fingerprint,
    candidate_version: Version,
    candidate: Fingerprint,
}

impl Checkpoint {
    fn path(store: &UpdateStore) -> PathBuf { store.root().join("install-fingerprints-v1") }

    fn write(&self, store: &UpdateStore) -> Result<(), InstallError> {
        let mut file = tempfile::Builder::new().prefix(".native-app-checkpoint-").suffix(".tmp")
            .tempfile_in(store.root()).map_err(|_| InstallError::Storage)?;
        fn write_entry(mut out: impl Write, version: &Version, digest: &Fingerprint) -> io::Result<()> {
            write!(out, "{version} ")?;
            for byte in digest { write!(out, "{byte:02x}")?; }
            writeln!(out)
        }
        write_entry(&mut file, &self.previous_version, &self.previous).map_err(|_| InstallError::Storage)?;
        write_entry(&mut file, &self.candidate_version, &self.candidate).map_err(|_| InstallError::Storage)?;
        file.as_file().sync_all().map_err(|_| InstallError::Storage)?;
        file.persist(Self::path(store)).map_err(|_| InstallError::Storage)?;
        #[cfg(unix)]
        File::open(store.root()).and_then(|dir| dir.sync_all()).map_err(|_| InstallError::Storage)?;
        Ok(())
    }

    fn read(store: &UpdateStore) -> Result<Self, InstallError> {
        let path = Self::path(store);
        regular(&path).map_err(|_| InstallError::Recovery)?;
        let mut raw = String::new();
        File::open(&path).and_then(|file| file.take(257).read_to_string(&mut raw))
            .map_err(|_| InstallError::Recovery)?;
        if raw.len() > 256 { return Err(InstallError::Recovery); }
        fn entry(line: Option<&str>) -> Result<(Version, Fingerprint), InstallError> {
            let (version, digest) = line.and_then(|line| line.split_once(' ')).ok_or(InstallError::Recovery)?;
            Ok((Version::parse(version).map_err(|_| InstallError::Recovery)?,
                crate::hex_digest(digest).map_err(|_| InstallError::Recovery)?))
        }
        let mut lines = raw.lines();
        let (previous_version, previous) = entry(lines.next())?;
        let (candidate_version, candidate) = entry(lines.next())?;
        if candidate_version <= previous_version || lines.next().is_some() { return Err(InstallError::Recovery); }
        Ok(Self { previous_version, previous, candidate_version, candidate })
    }

    fn active_fingerprint(&self, status: &crate::transaction::Status) -> Result<Fingerprint, InstallError> {
        if let Some(pending) = &status.pending {
            if pending != &self.candidate_version || status.active != self.previous_version {
                return Err(InstallError::Recovery);
            }
        }
        if status.active == self.previous_version { Ok(self.previous) }
        else if status.active == self.candidate_version { Ok(self.candidate) }
        else { Err(InstallError::Recovery) }
    }
}

fn regular(path: &Path) -> Result<(), InstallError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        _ => Err(InstallError::InvalidLayout),
    }
}

fn trusted_update_store(data: &Path, installed: &Path, baseline: &Version) -> Result<UpdateStore, InstallError> {
    let mut hash = Sha256::new();
    hash.update(installed.as_os_str().to_string_lossy().as_bytes());
    let name = format!("updates-{:x}", hash.finalize());
    let directory = data.join(name);
    match fs::symlink_metadata(&directory) {
        Ok(metadata) if metadata.file_type().is_dir() => (),
        Ok(_) => return Err(InstallError::Storage),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&directory).map_err(|_| InstallError::Storage)?;
        }
        Err(_) => return Err(InstallError::Storage),
    }
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
            .map_err(|_| InstallError::Storage)?;
    }
    UpdateStore::open_resident(&directory, baseline).map_err(InstallError::Transaction)
}

/// Inspect local recovery state before a metadata-only check. A pending
/// transaction or backup must run through the full installer recovery path.
pub fn preflight_state(
    installed_executable: &Path,
    installed: &Version,
    target: Target,
) -> Result<PreflightState, InstallError> {
    if Target::host() != Some(target) { return Err(InstallError::Unsupported); }
    let current = installed_layout(target, installed_executable)?;
    let user_data = native_app_lifecycle::user_data_dir().map_err(|_| InstallError::Storage)?;
    let store = trusted_update_store(&user_data, &current.installed, installed)?;
    let status = store.status().map_err(InstallError::Transaction)?;
    let backup = backup_path(&current.installed, target)?;
    let backup_exists = match fs::symlink_metadata(&backup) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(_) => return Err(InstallError::Storage),
    };
    if status.pending.is_some() || backup_exists {
        return Ok(PreflightState::RecoveryRequired);
    }
    let _ = store.cleanup_orphaned_payloads();
    Ok(PreflightState::Ready { cleanup_warning: store.cleanup_warning() })
}

fn staged_file(staged: &mut StagedUpdate, directory: &Path, name: &str) -> Result<PathBuf, InstallError> {
    let path = directory.join(name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)] {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path).map_err(|_| InstallError::Storage)?;
    staged.copy_verified_to(&mut file).map_err(InstallError::Download)?;
    file.sync_all().map_err(|_| InstallError::Storage)?;
    Ok(path)
}

#[cfg(any(test, not(windows)))]
fn safe_relative(path: &Path) -> bool {
    path.components().all(|component| matches!(component, Component::Normal(_)))
}

#[cfg(any(test, not(windows)))]
fn archive_error(error: zip::result::ZipError) -> InstallError {
    match error {
        zip::result::ZipError::Io(error)
            if !matches!(error.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof) =>
        {
            InstallError::Storage
        }
        _ => InstallError::Archive,
    }
}

#[cfg(any(test, not(windows)))]
fn extract_macos_bundle(staged: &mut StagedUpdate, directory: &Path) -> Result<PathBuf, InstallError> {
    let archive_path = staged_file(staged, directory, "candidate.zip")?;
    let mut archive_file = File::open(&archive_path).map_err(|_| InstallError::Storage)?;
    staged.asset().verify(&mut archive_file).map_err(DownloadError::Invalid)?;
    archive_file.rewind().map_err(|_| InstallError::Storage)?;
    let mut archive = zip::ZipArchive::new(archive_file).map_err(archive_error)?;
    if archive.is_empty() || archive.len() > MAX_FILES { return Err(InstallError::Archive); }

    let mut root_name: Option<String> = None;
    let mut seen = std::collections::HashSet::new();
    let mut total = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(archive_error)?;
        if entry.encrypted() { return Err(InstallError::Archive); }
        let relative = entry.enclosed_name().ok_or(InstallError::Archive)?.to_path_buf();
        if !safe_relative(&relative) { return Err(InstallError::Archive); }
        let mut components = relative.components();
        let Some(Component::Normal(top)) = components.next() else { return Err(InstallError::Archive); };
        let Some(top) = top.to_str() else { return Err(InstallError::Archive); };
        if !top.ends_with(".app") || top.len() < 5 { return Err(InstallError::Archive); }
        match &root_name {
            Some(expected) if expected != top => return Err(InstallError::Archive),
            None => root_name = Some(top.to_owned()),
            _ => (),
        }
        let collision_key = relative.to_string_lossy().to_lowercase();
        if !seen.insert(collision_key) { return Err(InstallError::Archive); }
        if let Some(mode) = entry.unix_mode() {
            let kind = mode & 0o170000;
            let expected_kind = if entry.is_dir() { 0o040000 } else { 0o100000 };
            if kind != 0 && kind != expected_kind { return Err(InstallError::Archive); }
        }
        if entry.size() > MAX_UNPACKED || total.saturating_add(entry.size()) > MAX_UNPACKED {
            return Err(InstallError::Archive);
        }
        total += entry.size();
        let output = directory.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(output).map_err(|_| InstallError::Storage)?;
        } else {
            let parent = output.parent().ok_or(InstallError::Archive)?;
            fs::create_dir_all(parent).map_err(|_| InstallError::Storage)?;
            let mut file_options = OpenOptions::new();
            file_options.write(true).create_new(true);
            #[cfg(unix)] {
                use std::os::unix::fs::OpenOptionsExt;
                file_options.mode(0o600);
            }
            let mut output_file = file_options.open(&output).map_err(|_| InstallError::Storage)?;
            io::copy(&mut entry, &mut output_file).map_err(|error| match error.kind() {
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => InstallError::Archive,
                _ => InstallError::Storage,
            })?;
            output_file.sync_all().map_err(|_| InstallError::Storage)?;
        }
    }
    let bundle = directory.join(root_name.ok_or(InstallError::Archive)?);
    let executable = bundle.join("Contents/MacOS/native-app-desktop");
    let helper = bundle.join("Contents/MacOS/native-app-updater");
    let plist = bundle.join("Contents/Info.plist");
    regular(&executable)?;
    regular(&helper)?;
    regular(&plist)?;
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        for binary in [&executable, &helper] {
            fs::set_permissions(binary, fs::Permissions::from_mode(0o755))
                .map_err(|_| InstallError::Storage)?;
        }
    }
    Ok(bundle)
}

fn installed_layout(target: Target, executable: &Path) -> Result<Layout, InstallError> {
    let executable = executable.canonicalize().map_err(|_| InstallError::InvalidLayout)?;
    product_layout::inspect(target, &executable).map_err(|_| InstallError::InvalidLayout)
}

fn expected_layout(target: Target, executable: &Path) -> Result<Layout, InstallError> {
    if !executable.is_absolute() || executable.components().any(|component|
        matches!(component, Component::ParentDir | Component::CurDir)) {
        return Err(InstallError::InvalidLayout);
    }
    match target {
        Target::WindowsX64 => {
            if !executable.extension().and_then(|value| value.to_str())
                .is_some_and(|value| value.eq_ignore_ascii_case("exe")) {
                return Err(InstallError::InvalidLayout);
            }
            let parent = executable.parent().ok_or(InstallError::InvalidLayout)?;
            if !fs::symlink_metadata(parent).is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink()) {
                return Err(InstallError::InvalidLayout);
            }
            let parent = parent.canonicalize().map_err(|_| InstallError::InvalidLayout)?;
            let executable = parent.join(executable.file_name().ok_or(InstallError::InvalidLayout)?);
            Ok(Layout { target, installed: executable.clone(), executable })
        }
        Target::MacArm64 => {
            if executable.file_name().and_then(|value| value.to_str()) != Some("native-app-desktop") {
                return Err(InstallError::InvalidLayout);
            }
            let macos = executable.parent().ok_or(InstallError::InvalidLayout)?;
            let contents = macos.parent().ok_or(InstallError::InvalidLayout)?;
            let bundle = contents.parent().ok_or(InstallError::InvalidLayout)?;
            let parent = bundle.parent().ok_or(InstallError::InvalidLayout)?;
            if macos.file_name().and_then(|value| value.to_str()) != Some("MacOS")
                || contents.file_name().and_then(|value| value.to_str()) != Some("Contents")
                || bundle.extension().and_then(|value| value.to_str()) != Some("app")
                || !fs::symlink_metadata(parent).is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink()) {
                return Err(InstallError::InvalidLayout);
            }
            let parent = parent.canonicalize().map_err(|_| InstallError::InvalidLayout)?;
            let installed = parent.join(bundle.file_name().ok_or(InstallError::InvalidLayout)?);
            let executable = installed.join("Contents/MacOS/native-app-desktop");
            Ok(Layout { target, installed, executable })
        }
    }
}

fn backup_path(path: &Path, target: Target) -> Result<PathBuf, InstallError> {
    let name = path.file_name().and_then(|value| value.to_str()).ok_or(InstallError::InvalidLayout)?;
    let name = match target {
        Target::WindowsX64 => format!(".native-app-backup-{name}"),
        Target::MacArm64 => format!(".native-app-backup-{name}"),
    };
    Ok(path.with_file_name(name))
}

fn remove_path(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_symlink() || metadata.is_file() {
        fs::remove_file(path)
    } else if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "unsupported installation object"))
    }
}

fn stage_file_backup(source: &Path, backup: &Path,
    verify_platform: &impl Fn(&Path) -> io::Result<()>) -> Result<(), InstallError> {
    regular(source)?;
    if fs::symlink_metadata(backup).is_ok() { return Err(InstallError::Recovery); }
    let parent = backup.parent().ok_or(InstallError::InvalidLayout)?;
    let mut temporary = tempfile::Builder::new().prefix(".native-app-backup-")
        .suffix(".exe").tempfile_in(parent).map_err(|_| InstallError::Storage)?;
    let mut input = File::open(source).map_err(|_| InstallError::Storage)?;
    io::copy(&mut input, temporary.as_file_mut()).map_err(|_| InstallError::Storage)?;
    temporary.as_file().sync_all().map_err(|_| InstallError::Storage)?;
    verify_platform(temporary.path()).map_err(|_| InstallError::Publisher)?;
    temporary.persist_noclobber(backup).map_err(|_| InstallError::Storage)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn copy_bundle(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let metadata = fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        symlink(fs::read_link(source)?, destination)
    } else if metadata.is_dir() {
        fs::create_dir(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_bundle(&entry.path(), &destination.join(entry.file_name()))?;
        }
        fs::set_permissions(destination, fs::Permissions::from_mode(metadata.permissions().mode()))?;
        Ok(())
    } else if metadata.is_file() {
        let mut input = File::open(source)?;
        let mut output = OpenOptions::new().write(true).create_new(true).open(destination)?;
        io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        fs::set_permissions(destination, fs::Permissions::from_mode(metadata.permissions().mode()))
    } else {
        Err(io::Error::other("unsupported bundle object"))
    }
}

#[cfg(not(target_os = "macos"))]
fn copy_bundle(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "bundle backup requires macOS"))
}

#[cfg(target_os = "macos")]
fn atomic_swap_bundle(candidate: &Path, installed: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn renameatx_np(from_dir: i32, from: *const i8, to_dir: i32, to: *const i8, flags: u32) -> i32;
    }
    const AT_FDCWD: i32 = -2;
    const RENAME_SWAP: u32 = 0x0000_0002;
    let candidate = CString::new(candidate.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid candidate path"))?;
    let installed = CString::new(installed.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid installed path"))?;
    if unsafe { renameatx_np(AT_FDCWD, candidate.as_ptr(), AT_FDCWD, installed.as_ptr(), RENAME_SWAP) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "macos"))]
fn atomic_swap_bundle(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "atomic bundle swap requires macOS"))
}

fn stage_bundle_backup(source: &Path, backup: &Path,
    verify_platform: &impl Fn(&Path) -> io::Result<()>) -> Result<(), InstallError> {
    let metadata = fs::symlink_metadata(source).map_err(|_| InstallError::Storage)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() { return Err(InstallError::InvalidLayout); }
    if fs::symlink_metadata(backup).is_ok() { return Err(InstallError::Recovery); }
    let parent = backup.parent().ok_or(InstallError::InvalidLayout)?;
    let staging = tempfile::Builder::new().prefix(".native-app-backup-stage-").tempdir_in(parent)
        .map_err(|_| InstallError::Storage)?;
    let staged_backup = staging.path().join(backup.file_name().ok_or(InstallError::InvalidLayout)?);
    copy_bundle(source, &staged_backup).map_err(|_| InstallError::Storage)?;
    verify_platform(&staged_backup).map_err(|_| InstallError::Publisher)?;
    fs::rename(&staged_backup, backup).map_err(|_| InstallError::Storage)?;
    Ok(())
}

fn backup_and_replace(target: Target, installed: &Path, candidate: &Path, backup: &Path,
    verify_platform: &impl Fn(&Path) -> io::Result<()>) -> Result<(), InstallError> {
    match target {
        Target::WindowsX64 => stage_file_backup(installed, backup, verify_platform)?,
        Target::MacArm64 => stage_bundle_backup(installed, backup, verify_platform)?,
    }
    match target {
        Target::WindowsX64 => atomic_replace(candidate, installed).map_err(|_| InstallError::Storage),
        Target::MacArm64 => atomic_swap_bundle(candidate, installed).map_err(|_| InstallError::Storage),
    }
}

#[cfg(windows)]
fn atomic_replace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" { fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32; }
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    let from: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = destination.as_os_str().encode_wide().chain(Some(0)).collect();
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
fn atomic_replace(source: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(source, destination)
}

fn wait_for_success(child: &mut Child) -> Result<(), InstallError> {
    crate::trial::wait(child, SELF_TEST_LIMIT).map_err(|error| match error {
        crate::trial::TrialError::Process => InstallError::AmbiguousProcess,
        crate::trial::TrialError::Timeout => InstallError::TrialTransient,
        crate::trial::TrialError::Failed => InstallError::Trial,
        _ => InstallError::TrialTransient,
    })
}

fn probe(executable: &Path, version: &Version) -> Result<(), InstallError> {
    let mut command = Command::new(executable);
    command.arg("--update-self-test").arg(version.to_string())
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(parent) = executable.parent() { command.current_dir(parent); }
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().map_err(|_| InstallError::TrialTransient)?;
    wait_for_success(&mut child)
}

fn launch_resident(executable: &Path, version: &Version) -> Result<Child, InstallError> {
    crate::resident_restart::launch(executable, version).map_err(|error| match error {
        crate::resident_restart::RestartError::Process => InstallError::AmbiguousProcess,
        crate::resident_restart::RestartError::Spawn | crate::resident_restart::RestartError::Timeout => InstallError::RestartTransient,
        crate::resident_restart::RestartError::Protocol | crate::resident_restart::RestartError::Exited => InstallError::Restart,
    })
}

fn should_exclude_failed_version(error: &InstallError) -> bool {
    matches!(error, InstallError::Archive | InstallError::Trial | InstallError::Restart)
}

fn restore_backup(installed: &Path, backup: &Path, target: Target,
    verify_platform: &impl Fn(&Path) -> io::Result<()>) -> Result<(), InstallError> {
    let backup_meta = fs::symlink_metadata(backup).map_err(|_| InstallError::Recovery)?;
    if (target == Target::WindowsX64 && !backup_meta.is_file())
        || (target == Target::MacArm64 && !backup_meta.is_dir()) {
        return Err(InstallError::Recovery);
    }
    verify_platform(backup).map_err(|_| InstallError::Recovery)?;
    match target {
        Target::WindowsX64 => {
            let parent = installed.parent().ok_or(InstallError::InvalidLayout)?;
            let mut temporary = tempfile::Builder::new().prefix(".native-app-restore-")
                .suffix(".exe").tempfile_in(parent).map_err(|_| InstallError::Storage)?;
            let mut input = File::open(backup).map_err(|_| InstallError::Storage)?;
            io::copy(&mut input, temporary.as_file_mut()).map_err(|_| InstallError::Storage)?;
            temporary.as_file().sync_all().map_err(|_| InstallError::Storage)?;
            verify_platform(temporary.path()).map_err(|_| InstallError::Recovery)?;
            let candidate = temporary.into_temp_path();
            atomic_replace(&candidate, installed).map_err(|_| InstallError::Recovery)?;
        }
        Target::MacArm64 => {
            let parent = installed.parent().ok_or(InstallError::InvalidLayout)?;
            let staging = tempfile::Builder::new().prefix(".native-app-restore-").tempdir_in(parent)
                .map_err(|_| InstallError::Storage)?;
            let candidate = staging.path().join(installed.file_name().ok_or(InstallError::InvalidLayout)?);
            copy_bundle(backup, &candidate).map_err(|_| InstallError::Storage)?;
            verify_platform(&candidate).map_err(|_| InstallError::Recovery)?;
            match fs::symlink_metadata(installed) {
                Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                    atomic_swap_bundle(&candidate, installed).map_err(|_| InstallError::Recovery)?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    fs::rename(&candidate, installed).map_err(|_| InstallError::Recovery)?;
                }
                _ => return Err(InstallError::Recovery),
            }
        }
    }
    Ok(())
}

fn recover(store: &UpdateStore, layout: &Layout, target: Target, backup: &Path,
    verify_platform: &impl Fn(&Path) -> io::Result<()>) -> Result<(), InstallError> {
    let state = store.status().map_err(InstallError::Transaction)?;
    let backup_exists = fs::symlink_metadata(backup).is_ok();
    if state.pending.is_some() {
        if backup_exists {
            restore_backup(&layout.installed, backup, target, verify_platform)?;
        }
        verify_platform(&layout.installed).map_err(|_| InstallError::Publisher)?;
        store.recover().map_err(InstallError::Transaction)?;
        if backup_exists && remove_path(backup).is_err() { store.record_cleanup_warning(); }
    } else if backup_exists {
        verify_platform(&layout.installed).map_err(|_| InstallError::Publisher)?;
        if remove_path(backup).is_err() { store.record_cleanup_warning(); }
    }
    Ok(())
}

fn recover_install(store: &UpdateStore, layout: &Layout, backup: &Path, trust: InstallTrust)
    -> Result<(), InstallError> {
    let status = store.status().map_err(InstallError::Transaction)?;
    let expected = match trust {
        InstallTrust::Manifest => Some(Checkpoint::read(store)?.active_fingerprint(&status)?),
        InstallTrust::Publisher(_) => None,
    };
    recover(store, layout, layout.target, backup, &|path| {
        trust.verify(path)?;
        if let Some(expected) = &expected { install_integrity::verify(path, expected)?; }
        Ok(())
    })
}

/// Stopped maintenance recovery for an interrupted replacement whose app path
/// no longer contains a launchable executable. The lifecycle locks must be free.
pub fn repair_stopped_installation(
    expected_executable: &Path,
    baseline: &Version,
    trust: InstallTrust,
) -> Result<(), InstallError> {
    let target = Target::host().ok_or(InstallError::Unsupported)?;
    let expected = expected_layout(target, expected_executable)?;
    let user_data = native_app_lifecycle::user_data_dir().map_err(|_| InstallError::Storage)?;
    let store = trusted_update_store(&user_data, &expected.installed, baseline)?;
    let backup = backup_path(&expected.installed, target)?;
    let gate = native_app_lifecycle::Handoff::begin(&user_data).map_err(|_| InstallError::Storage)?
        .ok_or(InstallError::Parent)?;
    if !gate.stopped().map_err(|_| InstallError::Storage)? { return Err(InstallError::Parent); }
    let state = store.status().map_err(InstallError::Transaction)?;
    if state.pending.is_none() && fs::symlink_metadata(&backup).is_err() {
        return Err(InstallError::Recovery);
    }
    recover_install(&store, &expected, &backup, trust)?;
    let restored = installed_layout(target, expected_executable)?;
    drop(launch_resident(&restored.executable, &state.active)?);
    Ok(())
}

fn make_candidate(staged: &mut StagedUpdate, target: Target, install_parent: &Path)
    -> Result<(tempfile::TempDir, PathBuf, PathBuf, Layout), InstallError> {
    let directory = tempfile::Builder::new().prefix(".native-app-update-").tempdir_in(install_parent)
        .map_err(|_| InstallError::Storage)?;
    match target {
        Target::WindowsX64 => {
            let executable = staged_file(staged, directory.path(), "candidate.exe")?;
            let layout = installed_layout(Target::WindowsX64, &executable)?;
            Ok((directory, executable.clone(), executable, layout))
        }
        Target::MacArm64 => {
            #[cfg(any(test, not(windows)))]
            {
            let bundle = extract_macos_bundle(staged, directory.path())?;
            let executable = bundle.join("Contents/MacOS/native-app-desktop");
            let layout = installed_layout(Target::MacArm64, &executable)?;
            Ok((directory, bundle, executable, layout))
            }
            #[cfg(all(windows, not(test)))]
            {
                let _ = (staged, directory);
                Err(InstallError::InvalidLayout)
            }
        }
    }
}

fn failed_version(store: &UpdateStore) -> Option<Version> {
    let path = store.root().join("failed-version");
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.file_type().is_file() || metadata.len() > 64 { return None; }
    let raw = fs::read_to_string(path).ok()?;
    let version = Version::parse(raw.trim()).ok()?;
    if !version.pre.is_empty() || !version.build.is_empty() || version.to_string() != raw.trim() {
        return None;
    }
    Some(version)
}

fn record_failed_version(store: &UpdateStore, version: &Version) -> Result<(), InstallError> {
    let path = store.root().join("failed-version");
    if let Ok(metadata) = fs::symlink_metadata(&path) {
        if !metadata.file_type().is_file() { return Err(InstallError::Storage); }
    }
    let mut file = tempfile::Builder::new().prefix(".native-app-failed-").suffix(".tmp")
        .tempfile_in(store.root()).map_err(|_| InstallError::Storage)?;
    writeln!(file, "{version}").map_err(|_| InstallError::Storage)?;
    file.as_file().sync_all().map_err(|_| InstallError::Storage)?;
    file.persist(path).map_err(|_| InstallError::Storage)?;
    Ok(())
}

fn finish_recovery(
    store: &UpdateStore,
    current: &Layout,
    backup: &Path,
    user_data: &Path,
    request_parent: impl FnOnce() -> io::Result<()>,
    trust: InstallTrust,
) -> Result<(), InstallError> {
    let gate = native_app_lifecycle::Handoff::begin(user_data).map_err(|_| InstallError::Storage)?
        .ok_or(InstallError::Parent)?;
    request_parent().map_err(|_| InstallError::Parent)?;
    if !gate.stopped().map_err(|_| InstallError::Storage)? { return Err(InstallError::Parent); }
    recover_install(store, current, backup, trust)?;
    let state = store.status().map_err(InstallError::Transaction)?;
    drop(launch_resident(&current.executable, &state.active)?);
    Ok(())
}

/// Install the newest signed Native asset and relaunch the application after a
/// bounded readiness check. No update is performed when no newer version exists.
/// The caller selects the build's policy. The download always requires a signed manifest.
pub fn install_latest(
    installed_executable: &Path,
    installed: &Version,
    parent: crate::parent_ipc::ParentExit,
    output: impl io::Write,
    acknowledgement: impl io::Read + Send + 'static,
    trusted_key: &[u8; 32],
    target: Target,
    trust: InstallTrust,
) -> Result<InstallOutcome, InstallError> {
    if Target::host() != Some(target) { return Err(InstallError::Unsupported); }
    let current = installed_layout(target, installed_executable)?;
    let user_data = native_app_lifecycle::user_data_dir().map_err(|_| InstallError::Storage)?;
    let helper = std::env::current_exe().map_err(|_| InstallError::InvalidLayout)?
        .canonicalize().map_err(|_| InstallError::InvalidLayout)?;
    match target {
        Target::WindowsX64 => {
            #[cfg(windows)]
            parent.verify_executable(&current.executable).map_err(|_| InstallError::Parent)?;
            let worker_path = user_data.join("portable-update-worker.exe");
            regular(&worker_path)?;
            let expected = worker_path.canonicalize().map_err(|_| InstallError::InvalidLayout)?;
            if helper != expected || helper == current.executable {
                return Err(InstallError::InvalidLayout);
            }
            trust.verify(&helper).map_err(|_| InstallError::Publisher)?;
            let original = install_integrity::fingerprint(&current.executable).map_err(|_| InstallError::Storage)?;
            install_integrity::verify(&helper, &original).map_err(|_| InstallError::InvalidLayout)?;
        }
        Target::MacArm64 => {
            if helper.parent() != current.executable.parent() || !helper.ends_with("native-app-updater") {
                return Err(InstallError::InvalidLayout);
            }
        }
    }
    install_product(&current, installed, &user_data, trust, || parent.request(output, acknowledgement), |failed| {
        download::download_excluding(trusted_key, installed, target.manifest_target(), failed)
    })
}

fn install_product(
    current: &Layout,
    installed: &Version,
    user_data: &Path,
    trust: InstallTrust,
    request_parent: impl FnOnce() -> io::Result<()>,
    fetch: impl FnOnce(Option<&Version>) -> Result<Option<StagedUpdate>, DownloadError>,
) -> Result<InstallOutcome, InstallError> {
    let target = current.target;
    let install_parent = current.installed.parent().ok_or(InstallError::InvalidLayout)?;
    let backup = backup_path(&current.installed, target)?;
    let store = trusted_update_store(user_data, &current.installed, installed)?;
    let state = store.status().map_err(InstallError::Transaction)?;
    if state.pending.is_some() || fs::symlink_metadata(&backup).is_ok() {
        finish_recovery(&store, current, &backup, user_data, request_parent, trust)?;
        return Ok(if store.cleanup_warning() {
            InstallOutcome::CurrentWithCleanupWarning
        } else {
            InstallOutcome::Current
        });
    }
    trust.verify(&current.installed).map_err(|_| InstallError::Publisher)?;
    store.adopt_running_version(installed).map_err(InstallError::Transaction)?;
    let previous_hash = match trust {
        InstallTrust::Manifest => Some(install_integrity::fingerprint(&current.installed).map_err(|_| InstallError::Storage)?),
        InstallTrust::Publisher(_) => None,
    };
    let verify_previous = |path: &Path| {
        trust.verify(path)?;
        if let Some(expected) = &previous_hash { install_integrity::verify(path, expected)?; }
        Ok(())
    };

    let failed = failed_version(&store);
    let Some(mut staged) = fetch(failed.as_ref())? else {
        return Ok(InstallOutcome::Current);
    };
    target.validate_asset(staged.asset()).map_err(|_| InstallError::InvalidLayout)?;
    let version = staged.asset().version().clone();
    let (candidate_directory, candidate_installed, candidate_executable, candidate_layout) =
        match make_candidate(&mut staged, target, install_parent) {
            Ok(candidate) => candidate,
            Err(error) => {
                if should_exclude_failed_version(&error) {
                    record_failed_version(&store, &version)?;
                }
                return Err(error);
            }
        };
    let candidate_hash = match trust {
        InstallTrust::Manifest => Some(install_integrity::fingerprint(&candidate_installed).map_err(|_| InstallError::Storage)?),
        InstallTrust::Publisher(_) => None,
    };
    let verify_candidate = |path: &Path, asset: &crate::VerifiedAsset| -> Result<(), InstallError> {
        trust.verify(path).map_err(|_| InstallError::Publisher)?;
        if target == Target::WindowsX64 {
            regular(path)?;
            asset.verify(File::open(path).map_err(|_| InstallError::Storage)?)
                .map_err(DownloadError::Invalid)?;
        }
        if let Some(expected) = &candidate_hash {
            install_integrity::verify(path, expected).map_err(|_| InstallError::Publisher)?;
        }
        Ok(())
    };
    // A probe runs code. Revalidate the actual candidate before that first execution.
    verify_candidate(&candidate_layout.installed, staged.asset())?;
    if let (Some(previous), Some(candidate)) = (previous_hash, candidate_hash) {
        Checkpoint { previous_version: installed.clone(), previous, candidate_version: version.clone(), candidate }
            .write(&store)?;
    }
    store.prepare(&mut staged).map_err(InstallError::Transaction)?;
    let candidate_result = probe(&candidate_executable, &version);
    if let Err(error) = candidate_result {
        if error == InstallError::AmbiguousProcess {
            let _ = candidate_directory.keep();
            return Err(error);
        }
        store.recover().map_err(InstallError::Transaction)?;
        if should_exclude_failed_version(&error) {
            record_failed_version(&store, &version)?;
        }
        return Err(error);
    }

    // All candidate work succeeded before stopping the app. The watcher was
    // opened by the updater while its original parent was still alive.
    let gate = native_app_lifecycle::Handoff::begin(user_data).map_err(|_| InstallError::Storage)?
        .ok_or(InstallError::Parent)?;
    request_parent().map_err(|_| InstallError::Parent)?;
    if !gate.stopped().map_err(|_| InstallError::Storage)? { return Err(InstallError::Parent); }

    let old_version = store.status().map_err(InstallError::Transaction)?.active;
    let install_result = (|| {
        verify_previous(&current.installed).map_err(|_| InstallError::Recovery)?;
        verify_candidate(&candidate_installed, staged.asset())?;
        backup_and_replace(target, &current.installed, &candidate_installed, &backup, &verify_previous)?;
        verify_candidate(&current.installed, staged.asset())?;
        let new_executable = match target {
            Target::WindowsX64 => current.executable.clone(),
            Target::MacArm64 => current.installed.join("Contents/MacOS/native-app-desktop"),
        };
        probe(&new_executable, &version)?;
        verify_candidate(&current.installed, staged.asset())?;
        let child = launch_resident(&new_executable, &version)?;
        let mut cleanup_warning = false;
        if store.confirm(&version).is_err() {
            let status = store.status().map_err(InstallError::Transaction)?;
            if status.active != version || status.pending.is_some() {
                let mut child = child;
                crate::resident_restart::stop(&mut child).map_err(|_| InstallError::AmbiguousProcess)?;
                return Err(InstallError::Recovery);
            }
            cleanup_warning = store.cleanup_orphaned_payloads().is_err();
        }
        cleanup_warning |= remove_path(&backup).is_err();
        Ok((child, cleanup_warning))
    })();

    match install_result {
        Ok((child, cleanup_warning)) => {
            drop(child); // the restarted app remains the resident
            if cleanup_warning {
                Ok(InstallOutcome::InstalledWithCleanupWarning(version))
            } else {
                Ok(InstallOutcome::Installed(version))
            }
        }
        Err(error) => {
            if error == InstallError::AmbiguousProcess { return Err(error); }
            let state = store.status().map_err(|_| InstallError::Recovery)?;
            if state.pending.is_some() && fs::symlink_metadata(&backup).is_ok() {
                restore_backup(&current.installed, &backup, target, &verify_previous)?;
                store.recover().map_err(InstallError::Transaction)?;
                if remove_path(&backup).is_err() { store.record_cleanup_warning(); }
            } else if state.pending.is_some() {
                store.recover().map_err(InstallError::Transaction)?;
            }
            let previous = match target {
                Target::WindowsX64 => current.executable.clone(),
                Target::MacArm64 => current.installed.join("Contents/MacOS/native-app-desktop"),
            };
            verify_previous(&current.installed).map_err(|_| InstallError::Recovery)?;
            drop(launch_resident(&previous, &old_version)?);
            if should_exclude_failed_version(&error) {
                record_failed_version(&store, &version)?;
            }
            Err(error)
        }
    }
}

#[cfg(test)]
#[path = "product_install_tests.rs"]
mod product_install_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::{write::SimpleFileOptions, ZipWriter};

    fn zip_bundle(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            writer.start_file(*name, SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn staged_zip(bytes: &[u8]) -> StagedUpdate {
        let digest = Sha256::digest(bytes).into();
        let asset = crate::VerifiedAsset {
            version: Version::new(1, 4, 0),
            target: Target::MacArm64.manifest_target().into(),
            filename: Target::MacArm64.asset_filename().into(),
            bytes: bytes.len() as u64,
            digest,
        };
        download::stage(asset, Cursor::new(bytes)).unwrap()
    }

    #[test]
    fn extracts_one_complete_bundle_and_rejects_path_traversal() {
        let good = zip_bundle(&[
            ("Native.app/Contents/Info.plist", b"plist"),
            ("Native.app/Contents/MacOS/native-app-desktop", b"app"),
            ("Native.app/Contents/MacOS/native-app-updater", b"helper"),
        ]);
        let directory = tempfile::tempdir().unwrap();
        let bundle = extract_macos_bundle(&mut staged_zip(&good), directory.path()).unwrap();
        assert_eq!(bundle.file_name().unwrap(), "Native.app");
        assert_eq!(fs::read(bundle.join("Contents/MacOS/native-app-desktop")).unwrap(), b"app");

        let traversal = zip_bundle(&[("../escape", b"bad")]);
        let traversal_directory = tempfile::tempdir().unwrap();
        let escape = traversal_directory.path().parent().unwrap().join("escape");
        assert!(matches!(extract_macos_bundle(&mut staged_zip(&traversal), traversal_directory.path()), Err(InstallError::Archive)));
        assert!(!escape.exists());
    }

    #[test]
    fn rejects_multiple_apps_and_non_app_payloads() {
        let multiple = zip_bundle(&[
            ("A.app/Contents/Info.plist", b"plist"),
            ("B.app/Contents/Info.plist", b"plist"),
        ]);
        let multiple_directory = tempfile::tempdir().unwrap();
        assert!(matches!(extract_macos_bundle(&mut staged_zip(&multiple), multiple_directory.path()), Err(InstallError::Archive)));
        let loose = zip_bundle(&[("readme.txt", b"not an app")]);
        let loose_directory = tempfile::tempdir().unwrap();
        assert!(matches!(extract_macos_bundle(&mut staged_zip(&loose), loose_directory.path()), Err(InstallError::Archive)));
    }

    #[cfg(windows)]
    #[test]
    fn windows_portable_replacement_and_rollback_restore_original_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let installed = directory.path().join("Native.exe");
        let candidate = directory.path().join("candidate.exe");
        let backup = directory.path().join(".native-app-backup-Native.exe");
        fs::write(&installed, b"old signed fixture").unwrap();
        fs::write(&candidate, b"new signed fixture").unwrap();
        let trusted_fixture = |_: &Path| Ok(());
        backup_and_replace(Target::WindowsX64, &installed, &candidate, &backup, &trusted_fixture).unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"new signed fixture");
        assert_eq!(fs::read(&backup).unwrap(), b"old signed fixture");
        let pending = Version::new(1, 4, 0);
        let bytes = b"new signed fixture";
        let asset = crate::VerifiedAsset {
            version: pending.clone(),
            target: Target::WindowsX64.manifest_target().into(),
            filename: Target::WindowsX64.asset_filename().into(),
            bytes: bytes.len() as u64,
            digest: Sha256::digest(bytes).into(),
        };
        let mut staged = download::stage(asset, Cursor::new(bytes)).unwrap();
        let journal = tempfile::tempdir().unwrap();
        let store = UpdateStore::open_resident(journal.path(), &Version::new(1, 3, 6)).unwrap();
        store.prepare(&mut staged).unwrap();
        let layout = Layout {
            target: Target::WindowsX64,
            installed: installed.clone(),
            executable: installed.clone(),
        };
        recover(&store, &layout, Target::WindowsX64, &backup, &trusted_fixture).unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"old signed fixture");
        // Recovery alone does not prove the candidate was defective.
        assert_eq!(failed_version(&store), None);
        assert!(store.status().unwrap().pending.is_none());
        assert!(!backup.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bundle_swap_and_rollback_restore_the_complete_old_bundle() {
        let directory = tempfile::tempdir().unwrap();
        let installed = directory.path().join("Native.app");
        let candidate = directory.path().join("candidate.app");
        let backup = directory.path().join(".native-app-backup-Native.app");
        for bundle in [&installed, &candidate] {
            fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
            fs::write(bundle.join("Contents/Info.plist"), b"plist").unwrap();
        }
        fs::write(installed.join("Contents/MacOS/native-app-desktop"), b"old executable").unwrap();
        fs::write(installed.join("Contents/old-resource"), b"old resource").unwrap();
        fs::write(candidate.join("Contents/MacOS/native-app-desktop"), b"new executable").unwrap();
        fs::write(candidate.join("Contents/new-resource"), b"new resource").unwrap();
        let trusted_fixture = |_: &Path| Ok(());
        backup_and_replace(Target::MacArm64, &installed, &candidate, &backup, &trusted_fixture).unwrap();
        assert_eq!(fs::read(installed.join("Contents/MacOS/native-app-desktop")).unwrap(), b"new executable");
        assert_eq!(fs::read(backup.join("Contents/old-resource")).unwrap(), b"old resource");
        restore_backup(&installed, &backup, Target::MacArm64, &trusted_fixture).unwrap();
        assert_eq!(fs::read(installed.join("Contents/MacOS/native-app-desktop")).unwrap(), b"old executable");
        assert!(installed.join("Contents/old-resource").exists());
        assert!(!installed.join("Contents/new-resource").exists());
    }
}
