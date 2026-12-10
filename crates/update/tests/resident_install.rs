#![cfg(any(windows, target_os = "macos"))]
use ed25519_dalek::{Signer, SigningKey};
use native_app_update::{
    download::{stage, StagedUpdate}, select, trial::host_target, transaction::UpdateStore,
    standalone_install::{install_stopped_resident, recover_stopped_resident, InstallError, RESIDENT_APP, RESIDENT_BACKUP},
};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path, process::Command};

fn fixture(dir: &Path) -> Vec<u8> {
    let exe = dir.join(if cfg!(windows) { "fixture.exe" } else { "fixture" });
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/resident.rs");
    assert!(Command::new(rustc).arg(source).arg("-o").arg(&exe).status().unwrap().success());
    fs::read(exe).unwrap()
}

fn candidate(bytes: &[u8], version: &Version) -> StagedUpdate {
    let key = SigningKey::from_bytes(&[7;32]); // test only
    let target = host_target();
    let hash = format!("{:x}", Sha256::digest(bytes));
    let manifest = format!(r#"{{"schema":1,"version":"{version}","assets":[{{"target":"{target}","filename":"{RESIDENT_APP}","bytes":{},"sha256":"{hash}"}}]}}"#, bytes.len());
    let sig = key.sign(manifest.as_bytes()).to_bytes();
    let asset = select(manifest.as_bytes(), &sig, &key.verifying_key().to_bytes(), &Version::new(0,0,1), &target).unwrap().unwrap();
    stage(asset, bytes).unwrap()
}

fn test_policy(_: &Path) -> io::Result<()> { Ok(()) } // fixture only

#[test]
fn publisher_rejection_never_replaces_installed_file() {
    let root = tempfile::tempdir().unwrap();
    let bytes = fixture(root.path());
    let baseline = Version::new(0,0,1);
    let app = root.path().join(RESIDENT_APP);
    fs::write(&app,b"old").unwrap();
    let store = UpdateStore::open_resident(root.path(),&baseline).unwrap();
    let result = install_stopped_resident(&store,&mut candidate(&bytes,&Version::new(0,0,2)),
        |_| Err(io::Error::other("rejected fixture publisher")));
    assert!(matches!(result,Err(InstallError::PlatformRejected)));
    assert_eq!(fs::read(app).unwrap(),b"old");
    assert_eq!(store.status().unwrap().active,baseline);
    assert!(store.status().unwrap().pending.is_none());
    assert!(!root.path().join(RESIDENT_BACKUP).exists());
}

#[test]
fn successful_restart_commits_and_failed_restart_restores() {
    let root = tempfile::tempdir().unwrap();
    let bytes = fixture(root.path());
    let baseline = Version::new(0,0,1);
    let app = root.path().join(RESIDENT_APP);
    let original = b"previous installation fixture";
    fs::write(&app, original).unwrap();
    let store = UpdateStore::open_resident(root.path(), &baseline).unwrap();

    let mut bad = candidate(&bytes, &Version::new(0,0,3));
    assert!(matches!(install_stopped_resident(&store, &mut bad, test_policy), Err(InstallError::Restart(_))));
    assert_eq!(fs::read(&app).unwrap().as_slice(), original);
    assert_eq!(store.status().unwrap().active, baseline);
    assert_eq!(store.status().unwrap().pending, None);
    assert!(!root.path().join(RESIDENT_BACKUP).exists());

    let good = Version::new(0,0,2);
    let (version, mut child) = install_stopped_resident(&store, &mut candidate(&bytes, &good), test_policy).unwrap();
    let running = child.try_wait().unwrap().is_none();
    let _ = child.kill();
    child.wait().unwrap();
    assert!(running);
    assert_eq!(version, good);
    assert_eq!(store.status().unwrap().active, good);
    assert_eq!(store.status().unwrap().pending, None);
    assert_eq!(fs::read(&app).unwrap(), bytes);
    assert!(!root.path().join(RESIDENT_BACKUP).exists());
}

#[test]
fn cli_journal_is_rejected_before_resident_recovery() {
    let root = tempfile::tempdir().unwrap();
    let store = UpdateStore::open(root.path(), &Version::new(0,0,1)).unwrap();
    assert_eq!(recover_stopped_resident(&store), Err(InstallError::WrongJournal));
}
