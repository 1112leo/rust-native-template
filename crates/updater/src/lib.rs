use native_app_update::{download::{check_product, DownloadError}, product_layout::Target};
mod platform_verify;
use semver::Version;
use std::process::ExitCode;

const UPDATE_FAILURE: u8 = 15;
const UPDATE_NETWORK_ERROR: u8 = 16;
const UPDATE_INTEGRITY_ERROR: u8 = 17;
const UPDATE_STORAGE_ERROR: u8 = 18;
const UPDATE_CANDIDATE_ERROR: u8 = 19;
const UPDATE_RECOVERY_ERROR: u8 = 20;
const UPDATE_CLEANUP_WARNING: u8 = 21;
#[cfg(windows)]
const UPDATE_PREFLIGHT_RECOVERY_REQUIRED: u8 = 22;

#[cfg(any(windows, target_os = "macos"))]
fn save_install_result(code: u8) -> std::io::Result<()> {
    use std::io::Write as _;
    let directory = native_app_lifecycle::user_data_dir()?;
    let destination = directory.join("update-result.txt");
    let mut file = tempfile::Builder::new().prefix(".native-app-update-result-").tempfile_in(directory)?;
    writeln!(file, "{code}")?;
    file.as_file().sync_all()?;
    file.persist(destination).map_err(|error| error.error)?;
    Ok(())
}

fn download_failure_code(error: &DownloadError) -> u8 {
    match error {
        DownloadError::Network => UPDATE_NETWORK_ERROR,
        DownloadError::Storage => UPDATE_STORAGE_ERROR,
        DownloadError::Invalid(_) => UPDATE_INTEGRITY_ERROR,
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn install_failure_code(error: &native_app_update::product_install::InstallError) -> u8 {
    use native_app_update::{product_install::InstallError, transaction::TransactionError};
    match error {
        InstallError::Download(error) => download_failure_code(error),
        InstallError::Transaction(TransactionError::Cleanup) => UPDATE_CLEANUP_WARNING,
        InstallError::Transaction(TransactionError::Storage) | InstallError::Storage => UPDATE_STORAGE_ERROR,
        InstallError::Transaction(TransactionError::Integrity(_)) => UPDATE_INTEGRITY_ERROR,
        InstallError::Transaction(TransactionError::Download(error)) => download_failure_code(error),
        InstallError::Archive | InstallError::Trial | InstallError::TrialTransient => UPDATE_CANDIDATE_ERROR,
        InstallError::Publisher => UPDATE_INTEGRITY_ERROR,
        InstallError::Parent | InstallError::AmbiguousProcess | InstallError::Recovery
        | InstallError::Restart | InstallError::RestartTransient => UPDATE_RECOVERY_ERROR,
        InstallError::Unconfigured => 4,
        _ => UPDATE_FAILURE,
    }
}

fn decode_key(raw: &str) -> Option<[u8;32]> {
    if raw.len()!=64 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    let mut key=[0;32];
    for (i,b) in key.iter_mut().enumerate() { *b=u8::from_str_radix(&raw[i*2..i*2+2],16).ok()?; }
    (key != [0; 32]).then_some(key)
}

#[cfg(any(windows, target_os = "macos"))]
fn install_trust() -> Option<native_app_update::product_install::InstallTrust> {
    use native_app_update::product_install::InstallTrust;
    match option_env!("NATIVE_UPDATE_TRUST") {
        Some("manifest") => Some(InstallTrust::Manifest),
        None | Some("publisher") if platform_verify::configured() => Some(InstallTrust::Publisher(platform_verify::verify)),
        _ => None,
    }
}

pub fn run(args: &[String]) -> ExitCode {
    if let [command, version] = args {
        if command == "--package-self-test" {
            return if version == env!("CARGO_PKG_VERSION") {
                ExitCode::SUCCESS
            } else { ExitCode::from(2) };
        }
        #[cfg(any(windows, target_os = "macos"))]
        if command == "--update-key-self-test" {
            let key = option_env!("NATIVE_UPDATE_PUBLIC_KEY");
            return if key == Some(version.as_str()) && key.and_then(decode_key).is_some() && install_trust().is_some() {
                ExitCode::SUCCESS
            } else { ExitCode::from(2) };
        }
    }
    #[cfg(any(windows, target_os = "macos"))]
    if let [command, version, parent_pid, installed_path] = args {
        if command == "--install" {
            let Some(key) = option_env!("NATIVE_UPDATE_PUBLIC_KEY").and_then(decode_key) else {
                eprintln!("Release public key not configured.");
                return ExitCode::from(4);
            };
            let Some(trust) = install_trust() else {
                eprintln!("Release installation trust not configured.");
                return ExitCode::from(4);
            };
            let (Ok(installed), Ok(parent_pid)) = (Version::parse(version), parent_pid.parse::<u32>()) else {
                return ExitCode::from(2);
            };
            if version != env!("CARGO_PKG_VERSION") { return ExitCode::from(2); }
            let installed_path = std::path::Path::new(installed_path);
            if !installed_path.is_absolute() { return ExitCode::from(2); }
            let Some(target) = Target::host() else { return ExitCode::from(2); };
            let parent = match native_app_update::parent_ipc::ParentExit::open(parent_pid) {
                Ok(parent) => parent,
                Err(_) => {
                    eprintln!("NATIVE UPDATE ERROR {UPDATE_RECOVERY_ERROR}");
                    return ExitCode::from(UPDATE_RECOVERY_ERROR);
                }
            };
            let code = match native_app_update::product_install::install_latest(
                installed_path,
                &installed,
                parent,
                std::io::stdout().lock(),
                std::io::stdin(),
                &key,
                target,
                trust,
            ) {
                Ok(native_app_update::product_install::InstallOutcome::Current)
                | Ok(native_app_update::product_install::InstallOutcome::Installed(_)) => 0,
                Ok(native_app_update::product_install::InstallOutcome::CurrentWithCleanupWarning)
                | Ok(native_app_update::product_install::InstallOutcome::InstalledWithCleanupWarning(_)) => UPDATE_CLEANUP_WARNING,
                Err(error) => {
                    let code = install_failure_code(&error);
                    eprintln!("NATIVE UPDATE ERROR {code}");
                    code
                }
            };
            if save_install_result(code).is_err() {
                eprintln!("NATIVE UPDATE RESULT STORAGE ERROR");
                if code == 0 {
                    return ExitCode::from(UPDATE_CLEANUP_WARNING);
                }
            }
            return ExitCode::from(code);
        }
    }
    #[cfg(any(windows, target_os = "macos"))]
    if let [command, version, installed_path] = args {
        if command == "--repair" {
            let Some(trust) = install_trust().filter(|_| option_env!("NATIVE_UPDATE_PUBLIC_KEY").and_then(decode_key).is_some()) else {
                eprintln!("Release installation trust not configured.");
                return ExitCode::from(4);
            };
            let Ok(version) = Version::parse(version) else {
                return ExitCode::from(2);
            };
            let installed_path = std::path::Path::new(installed_path);
            if !installed_path.is_absolute() { return ExitCode::from(2); }
            return match native_app_update::product_install::repair_stopped_installation(
                installed_path, &version, trust) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => { eprintln!("Update repair failed: {error:?}"); ExitCode::from(2) }
            };
        }
    }
    #[cfg(windows)]
    if let [command, version, installed_path] = args {
        if command == "--check" {
            let Ok(installed) = Version::parse(version) else { return ExitCode::from(2); };
            if version != env!("CARGO_PKG_VERSION") { return ExitCode::from(2); }
            let installed_path = std::path::Path::new(installed_path);
            if !installed_path.is_absolute() { return ExitCode::from(2); }
            let Some(key) = option_env!("NATIVE_UPDATE_PUBLIC_KEY").and_then(decode_key) else {
                eprintln!("Release public key not configured.");
                return ExitCode::from(4);
            };
            let Some(target) = Target::host() else { return ExitCode::from(2); };
            let cleanup_warning = match native_app_update::product_install::preflight_state(
                installed_path, &installed, target,
            ) {
                Ok(native_app_update::product_install::PreflightState::Ready { cleanup_warning }) => cleanup_warning,
                Ok(native_app_update::product_install::PreflightState::RecoveryRequired) => {
                    return ExitCode::from(UPDATE_PREFLIGHT_RECOVERY_REQUIRED);
                }
                Err(error) => {
                    let code = install_failure_code(&error);
                    eprintln!("NATIVE UPDATE ERROR {code}");
                    return ExitCode::from(code);
                }
            };
            return match check_product(&key, &installed, target) {
                Ok(Some(version)) => { println!("Available: {version}"); ExitCode::from(1) }
                Ok(None) if cleanup_warning => ExitCode::from(UPDATE_CLEANUP_WARNING),
                Ok(None) => { println!("No newer signed release."); ExitCode::SUCCESS }
                Err(error) => {
                    let code = download_failure_code(&error);
                    eprintln!("NATIVE UPDATE ERROR {code}");
                    ExitCode::from(code)
                }
            };
        }
    }
    let [command, version] = args else { return ExitCode::from(2); };
    if command!="--check" { return ExitCode::from(2); }
    let Ok(installed)=Version::parse(version) else { return ExitCode::from(2); };
    // Build-time trusted key only. Never accept a key from arguments, files or network.
    let Some(key)=option_env!("NATIVE_UPDATE_PUBLIC_KEY").and_then(decode_key) else {
        eprintln!("Release public key not configured.");
        return ExitCode::from(4);
    };
    let Some(target) = Target::host() else { return ExitCode::from(2); };
    match check_product(&key,&installed,target) {
        Ok(Some(version)) => { println!("Available: {version}"); ExitCode::from(1) }
        Ok(None) => { println!("No newer signed release."); ExitCode::SUCCESS }
        Err(error) => {
            let code = download_failure_code(&error);
            eprintln!("NATIVE UPDATE ERROR {code}");
            ExitCode::from(code)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn strict_key_format() {
        assert_eq!(decode_key(&"ab".repeat(32)),Some([0xab;32]));
        assert_eq!(decode_key("invalid"),None);
        assert_eq!(decode_key(&"zz".repeat(32)),None);
        assert_eq!(decode_key(&"+1".repeat(32)),None);
    }
}
