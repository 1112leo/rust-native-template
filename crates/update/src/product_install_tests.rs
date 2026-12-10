//! Offline end-to-end fixtures for the production product-install transaction.
//! These call `install_product` directly with locally staged, test-key-signed
//! assets. No release key override, network access, or live endpoint is used.
use super::*;
use ed25519_dalek::{Signer, SigningKey};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};
#[cfg(target_os = "macos")]
use zip::{write::SimpleFileOptions, ZipWriter};

const BASELINE: &str = "1.3.6";
const GOOD: &str = "1.4.0";
const BAD: &str = "1.4.1";
const TEST_SEED: [u8; 32] = [7; 32];

fn rustc() -> std::ffi::OsString {
    std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into())
}

fn fixture_binary(directory: &Path, name: &str, reject_ready: bool) -> Vec<u8> {
    let source = directory.join(format!("{name}.rs"));
    let executable = directory.join(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    });
    let ready_line = if reject_ready {
        "println!(\"NATIVE NOT READY {}\\n\", version);"
    } else {
        "println!(\"NATIVE READY {}\\n\", version);"
    };
    let crate_name: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '_'
            }
        })
        .collect();
    let program = format!(
        r#"
use std::{{io::Write, process::ExitCode, thread, time::Duration}};
fn main() -> ExitCode {{
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {{
        [mode, _version] if mode == "--update-self-test" => ExitCode::SUCCESS,
        [mode, version] if mode == "--resident-ready" => {{
            {ready_line}
            let _ = std::io::stdout().flush();
            // Keep the child alive long enough for the updater's readiness check,
            // then exit so the regression never leaves a fixture resident running.
            thread::sleep(Duration::from_millis(300));
            ExitCode::SUCCESS
        }}
        _ => ExitCode::from(2),
    }}
}}
"#
    );
    fs::write(&source, program).unwrap();
    let status = Command::new(rustc())
        .arg("--crate-name")
        .arg(crate_name)
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .status()
        .expect("rustc must be available for the native product fixture");
    assert!(status.success(), "could not compile the product fixture");
    fs::read(executable).unwrap()
}

#[cfg(target_os = "macos")]
fn plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>native-app-desktop</string>
<key>CFBundleIdentifier</key><string>com.example.native-app-product-test</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>{version}</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
</dict></plist>
"#
    )
}

#[cfg(target_os = "macos")]
fn make_app(directory: &Path, name: &str, version: &str, executable: &[u8]) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let bundle = directory.join(format!("{name}.app"));
    let macos = bundle.join("Contents/MacOS");
    fs::create_dir_all(&macos).unwrap();
    fs::write(bundle.join("Contents/Info.plist"), plist(version)).unwrap();
    for binary in ["native-app-desktop", "native-app-updater"] {
        let path = macos.join(binary);
        fs::write(&path, executable).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let status = Command::new("/usr/bin/codesign")
        .args(["--force", "--deep", "--sign", "-", "--timestamp=none"])
        .arg(&bundle)
        .status()
        .expect("codesign must be available for the macOS product fixture");
    assert!(status.success(), "could not ad-hoc sign the macOS fixture");
    bundle
}

#[cfg(target_os = "macos")]
fn bundle_zip(bundle: &Path) -> Vec<u8> {
    fn add_files(root: &Path, path: &Path, writer: &mut ZipWriter<io::Cursor<Vec<u8>>>) {
        let mut entries: Vec<_> = fs::read_dir(path).unwrap().map(Result::unwrap).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let child = entry.path();
            if entry.file_type().unwrap().is_dir() {
                add_files(root, &child, writer);
                continue;
            }
            assert!(
                entry.file_type().unwrap().is_file(),
                "fixture bundle must not use symlinks"
            );
            let relative = child
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                entry.metadata().unwrap().permissions().mode()
            };
            writer
                .start_file(
                    format!(
                        "{}.app/{relative}",
                        root.file_stem().unwrap().to_str().unwrap()
                    ),
                    SimpleFileOptions::default().unix_permissions(mode),
                )
                .unwrap();
            writer.write_all(&fs::read(child).unwrap()).unwrap();
        }
    }

    let mut writer = ZipWriter::new(io::Cursor::new(Vec::new()));
    add_files(bundle, bundle, &mut writer);
    writer.finish().unwrap().into_inner()
}

struct ProductFixture {
    _root: tempfile::TempDir,
    user_data: PathBuf,
    layout: Layout,
    original: Fingerprint,
}

impl ProductFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let user_data = root.path().join("user-data");
        fs::create_dir(&user_data).unwrap();
        let old_binary = fixture_binary(root.path(), "old-native-app", false);
        #[cfg(windows)]
        let (installed, executable) = {
            let executable = root.path().join("Native.exe");
            fs::write(&executable, &old_binary).unwrap();
            (executable.clone(), executable)
        };
        #[cfg(target_os = "macos")]
        let (installed, executable) = {
            let bundle = make_app(root.path(), "Native", BASELINE, &old_binary);
            let executable = bundle.join("Contents/MacOS/native-app-desktop");
            (bundle, executable)
        };
        let layout = Layout {
            target: Target::host().expect("supported Windows x64 or macOS arm64 test host"),
            installed,
            executable,
        };
        let original = install_integrity::fingerprint(&layout.installed).unwrap();
        Self {
            _root: root,
            user_data,
            layout,
            original,
        }
    }

    fn stage_candidate(&self, version: &str, reject_ready: bool) -> StagedUpdate {
        let version = Version::parse(version).unwrap();
        let target = self.layout.target;
        #[cfg(windows)]
        let bytes = fixture_binary(
            self._root.path(),
            &format!("candidate-{version}"),
            reject_ready,
        );
        #[cfg(target_os = "macos")]
        let bytes = {
            let binary = fixture_binary(
                self._root.path(),
                &format!("candidate-{version}"),
                reject_ready,
            );
            let bundle = make_app(
                self._root.path(),
                "Candidate",
                &version.to_string(),
                &binary,
            );
            bundle_zip(&bundle)
        };

        let signing_key = SigningKey::from_bytes(&TEST_SEED);
        let hash = format!("{:x}", sha2::Sha256::digest(&bytes));
        let raw = format!(
            r#"{{"schema":1,"version":"{version}","assets":[{{"target":"{}","filename":"{}","bytes":{},"sha256":"{hash}"}}]}}"#,
            target.manifest_target(),
            target.asset_filename(),
            bytes.len(),
        );
        let asset = crate::select(
            raw.as_bytes(),
            &signing_key.sign(raw.as_bytes()).to_bytes(),
            &signing_key.verifying_key().to_bytes(),
            &Version::parse(BASELINE).unwrap(),
            target.manifest_target(),
        )
        .unwrap()
        .unwrap();
        target.validate_asset(&asset).unwrap();
        download::stage(asset, io::Cursor::new(bytes)).unwrap()
    }

    fn installed_digest(&self) -> Fingerprint {
        install_integrity::fingerprint(&self.layout.installed).unwrap()
    }

    #[cfg(windows)]
    fn assert_fixture_binary(&self, expected: &[u8]) {
        assert_eq!(fs::read(&self.layout.executable).unwrap(), expected);
    }

    #[cfg(target_os = "macos")]
    fn assert_fixture_binary(&self, expected: &[u8]) {
        assert_eq!(fs::read(&self.layout.executable).unwrap(), expected);
    }
}

fn run_product_update(
    fixture: &ProductFixture,
    version: &str,
    reject_ready: bool,
    expected_skip: Option<&str>,
) -> Result<InstallOutcome, InstallError> {
    let staged = fixture.stage_candidate(version, reject_ready);
    let mut staged = Some(staged);
    let mut observed_skip = None;
    let result = install_product(
        &fixture.layout,
        &Version::parse(if version == GOOD { BASELINE } else { GOOD }).unwrap(),
        &fixture.user_data,
        InstallTrust::Manifest,
        || Ok(()),
        |skip| {
            observed_skip = skip.cloned();
            Ok(staged.take())
        },
    );
    assert_eq!(
        observed_skip.as_ref().map(ToString::to_string).as_deref(),
        expected_skip
    );
    result
}

fn copy_install(source: &Path, destination: &Path, target: Target) {
    match target {
        Target::WindowsX64 => {
            fs::copy(source, destination).unwrap();
        }
        Target::MacArm64 => {
            remove_path(destination).unwrap();
            copy_bundle(source, destination).unwrap();
        }
    }
}

fn backup_verifier(expected: Fingerprint) -> impl Fn(&Path) -> io::Result<()> {
    move |path| {
        InstallTrust::Manifest.verify(path)?;
        install_integrity::verify(path, &expected)
    }
}

#[test]
fn production_product_path_replaces_then_rolls_back_failed_readiness_offline() {
    let Some(target) = Target::host() else {
        return;
    };
    if target != Target::WindowsX64 && target != Target::MacArm64 {
        return;
    }
    let fixture = ProductFixture::new();
    let baseline_fingerprint = fixture.original;

    assert_eq!(
        run_product_update(&fixture, GOOD, false, None).unwrap(),
        InstallOutcome::Installed(Version::parse(GOOD).unwrap()),
    );
    let store = trusted_update_store(
        &fixture.user_data,
        &fixture.layout.installed,
        &Version::parse(GOOD).unwrap(),
    )
    .unwrap();
    assert_eq!(
        store.status().unwrap().active,
        Version::parse(GOOD).unwrap()
    );
    assert_eq!(store.status().unwrap().pending, None);
    drop(store);
    let good_fingerprint = fixture.installed_digest();
    assert_ne!(good_fingerprint, baseline_fingerprint);
    let good_executable = fs::read(&fixture.layout.executable).unwrap();
    // The previous update's resident fixture exits on its own after 300 ms.
    // Wait for that image handle to close before exercising a second replace.
    thread::sleep(Duration::from_millis(350));

    assert_eq!(
        run_product_update(&fixture, BAD, true, None),
        Err(InstallError::Restart),
    );
    // The failed candidate must roll back byte-for-byte to the installation
    // that was active immediately before this second transaction.
    assert_eq!(fixture.installed_digest(), good_fingerprint);
    fixture.assert_fixture_binary(&good_executable);

    let store = trusted_update_store(
        &fixture.user_data,
        &fixture.layout.installed,
        &Version::parse(GOOD).unwrap(),
    )
    .unwrap();
    assert_eq!(
        store.status().unwrap().active,
        Version::parse(GOOD).unwrap()
    );
    assert_eq!(store.status().unwrap().pending, None);
    assert_eq!(failed_version(&store), Some(Version::parse(BAD).unwrap()));
    drop(store);
    assert!(!backup_path(&fixture.layout.installed, target)
        .unwrap()
        .exists());

    // Successful and rollback residents exit by themselves shortly after their
    // handshake. Let those children finish before the fixture directory drops.
    thread::sleep(Duration::from_millis(350));
}

#[test]
fn recovery_rejects_changed_backup_restores_checkpoint_and_keeps_committed_candidate() {
    let Some(target) = Target::host() else {
        return;
    };
    if target != Target::WindowsX64 && target != Target::MacArm64 {
        return;
    }
    let fixture = ProductFixture::new();
    let baseline = Version::parse(BASELINE).unwrap();
    let trial = Version::parse(GOOD).unwrap();
    let next_version = Version::new(1, 4, 2);
    let store =
        trusted_update_store(&fixture.user_data, &fixture.layout.installed, &baseline).unwrap();
    let backup = backup_path(&fixture.layout.installed, target).unwrap();

    // Preserve a byte-for-byte baseline snapshot and prepare a signed candidate
    // exactly as the production path does before any replacement begins.
    let baseline_copy = fixture._root.path().join(match target {
        Target::WindowsX64 => "baseline.exe",
        Target::MacArm64 => "baseline.app",
    });
    copy_install(&fixture.layout.installed, &baseline_copy, target);
    let mut staged = fixture.stage_candidate(GOOD, false);
    let (candidate_directory, candidate_installed, _candidate_executable, _) = make_candidate(
        &mut staged,
        target,
        fixture.layout.installed.parent().unwrap(),
    )
    .unwrap();
    let candidate_fingerprint = install_integrity::fingerprint(&candidate_installed).unwrap();
    Checkpoint {
        previous_version: baseline.clone(),
        previous: fixture.original,
        candidate_version: trial.clone(),
        candidate: candidate_fingerprint,
    }
    .write(&store)
    .unwrap();
    store.prepare(&mut staged).unwrap();

    // Simulate a crash after replacing the app, with a valid executable/bundle
    // in the install path and a different valid payload in the backup path.
    copy_install(&candidate_installed, &fixture.layout.installed, target);
    copy_install(&candidate_installed, &backup, target);
    InstallTrust::Manifest.verify(&backup).unwrap();
    assert_ne!(
        install_integrity::fingerprint(&backup).unwrap(),
        fixture.original
    );
    let candidate_before_recovery =
        install_integrity::fingerprint(&fixture.layout.installed).unwrap();

    assert_eq!(
        recover_install(&store, &fixture.layout, &backup, InstallTrust::Manifest),
        Err(InstallError::Recovery),
    );
    assert_eq!(
        install_integrity::fingerprint(&fixture.layout.installed).unwrap(),
        candidate_before_recovery
    );
    assert_eq!(store.status().unwrap().active, baseline);
    assert_eq!(store.status().unwrap().pending, Some(trial.clone()));
    assert!(backup.exists());

    // A verified signature alone does not prove the old installation. Recovery
    // proceeds only when the backup matches the checkpointed baseline tree.
    remove_path(&backup).unwrap();
    copy_install(&baseline_copy, &backup, target);
    recover_install(&store, &fixture.layout, &backup, InstallTrust::Manifest).unwrap();
    assert_eq!(fixture.installed_digest(), fixture.original);
    assert_eq!(store.status().unwrap().active, baseline);
    assert_eq!(store.status().unwrap().pending, None);
    // A recovered interrupted replacement has no known failure cause, so it
    // must remain eligible for a later update attempt.
    assert_eq!(failed_version(&store), None);
    assert!(!backup.exists());

    // A crash after journal commit leaves a stale old backup. Recovery must
    // validate and retain the committed candidate, then delete only the backup.
    let mut next_staged = fixture.stage_candidate(&next_version.to_string(), false);
    let (next_directory, next_installed, _next_executable, _) = make_candidate(
        &mut next_staged,
        target,
        fixture.layout.installed.parent().unwrap(),
    )
    .unwrap();
    let next_fingerprint = install_integrity::fingerprint(&next_installed).unwrap();
    Checkpoint {
        previous_version: baseline.clone(),
        previous: fixture.original,
        candidate_version: next_version.clone(),
        candidate: next_fingerprint,
    }
    .write(&store)
    .unwrap();
    store.prepare(&mut next_staged).unwrap();
    backup_and_replace(
        target,
        &fixture.layout.installed,
        &next_installed,
        &backup,
        &backup_verifier(fixture.original),
    )
    .unwrap();
    InstallTrust::Manifest
        .verify(&fixture.layout.installed)
        .unwrap();
    install_integrity::verify(&fixture.layout.installed, &next_fingerprint).unwrap();
    store.confirm(&next_version).unwrap();
    assert!(backup.exists());

    recover_install(&store, &fixture.layout, &backup, InstallTrust::Manifest).unwrap();
    assert_eq!(
        install_integrity::fingerprint(&fixture.layout.installed).unwrap(),
        next_fingerprint
    );
    assert_eq!(store.status().unwrap().active, next_version);
    assert_eq!(store.status().unwrap().pending, None);
    assert!(!backup.exists());

    drop(store);
    drop(next_directory);
    drop(candidate_directory);
}

#[test]
fn only_deterministic_candidate_failures_exclude_a_version() {
    assert!(should_exclude_failed_version(&InstallError::Archive));
    assert!(should_exclude_failed_version(&InstallError::Trial));
    assert!(should_exclude_failed_version(&InstallError::Restart));

    for error in [
        InstallError::Storage,
        InstallError::TrialTransient,
        InstallError::RestartTransient,
        InstallError::Parent,
        InstallError::Recovery,
    ] {
        assert!(!should_exclude_failed_version(&error));
    }
}
