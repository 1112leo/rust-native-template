//! Offline product-layout transaction fixtures. Reuse the imported UpdateStore.
//! This module is test-only: no production filesystem replacement entrypoint.
use crate::{download::{stage, StagedUpdate}, product_layout::{inspect, Target},
    select, transaction::UpdateStore};
use ed25519_dalek::{Signer, SigningKey};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

const OLD: &[u8] = b"previous executable";
const NEW: &[u8] = b"candidate executable";

fn signed_fixture(target: Target) -> StagedUpdate {
    let version = Version::new(1,4,0);
    let k = SigningKey::from_bytes(&[7;32]); // synthetic test key, never production
    let hash = format!("{:x}", Sha256::digest(NEW));
    let raw = format!(r#"{{"schema":1,"version":"{version}","assets":[{{"target":"{}","filename":"{}","bytes":{},"sha256":"{hash}"}}]}}"#,
        target.manifest_target(), target.asset_filename(), NEW.len());
    let asset = select(raw.as_bytes(), &k.sign(raw.as_bytes()).to_bytes(),
        &k.verifying_key().to_bytes(), &Version::new(1,3,6), target.manifest_target()).unwrap().unwrap();
    target.validate_asset(&asset).unwrap();
    stage(asset, NEW).unwrap()
}

struct Fixture {
    root: tempfile::TempDir,
    installed: PathBuf,
    executable: PathBuf,
    candidate: PathBuf,
    candidate_exe: PathBuf,
    backup: PathBuf,
    store_path: PathBuf,
    target: Target,
}

impl Fixture {
    fn new(target: Target) -> Self {
        let root = tempfile::tempdir().unwrap();
        let p = root.path();
        let (installed, executable, candidate, candidate_exe) = match target {
            Target::WindowsX64 => {
                let exe = p.join("User Renamed Native.EXE");
                let candidate = p.join("candidate.exe");
                (exe.clone(), exe, candidate.clone(), candidate)
            }
            Target::MacArm64 => {
                let installed = p.join("User Renamed Native.app");
                let candidate = p.join("Candidate.app");
                for bundle in [&installed, &candidate] {
                    fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
                    fs::write(bundle.join("Contents/Info.plist"),b"synthetic plist").unwrap();
                }
                fs::write(installed.join("Contents/old-only"),b"old resource").unwrap();
                fs::write(candidate.join("Contents/new-only"),b"new resource").unwrap();
                let exe = installed.join("Contents/MacOS/native-app-desktop");
                let candidate_exe = candidate.join("Contents/MacOS/native-app-desktop");
                (installed, exe, candidate, candidate_exe)
            }
        };
        fs::write(&executable,OLD).unwrap();
        fs::write(&candidate_exe,NEW).unwrap();
        let backup = p.join("fixture-backup");
        let store_path = p.join("journal");
        fs::create_dir(&store_path).unwrap();
        Self { root, installed, executable, candidate, candidate_exe, backup, store_path, target }
    }

    fn store(&self) -> UpdateStore {
        UpdateStore::open_resident(&self.store_path, &Version::new(1,3,6)).unwrap()
    }

    fn prepare(&self, store: &UpdateStore) {
        assert_eq!(inspect(self.target, &self.executable).unwrap().installed,self.installed);
        assert_eq!(inspect(self.target, &self.candidate_exe).unwrap().installed,self.candidate);
        let mut staged = signed_fixture(self.target);
        // The macOS payload here represents synthetic bytes, not a ZIP parser test.
        assert_eq!(staged.copy_verified_to(Vec::new()).unwrap(), NEW.len() as u64);
        store.prepare(&mut staged).unwrap();
    }

    fn backup(&self) {
        assert!(!self.backup.exists());
        fs::rename(&self.installed,&self.backup).unwrap();
    }

    fn replace(&self) {
        assert!(!self.installed.exists());
        fs::rename(&self.candidate,&self.installed).unwrap();
    }

    fn assert_old(&self) {
        assert_eq!(fs::read(&self.executable).unwrap(),OLD);
        assert_eq!(inspect(self.target,&self.executable).unwrap().installed,self.installed);
        if self.target == Target::MacArm64 {
            assert!(self.installed.join("Contents/old-only").exists());
            assert!(!self.installed.join("Contents/new-only").exists());
        }
    }

    fn assert_new(&self) {
        assert_eq!(fs::read(&self.executable).unwrap(),NEW);
        if self.target == Target::MacArm64 {
            assert!(!self.installed.join("Contents/old-only").exists());
            assert!(self.installed.join("Contents/new-only").exists());
        }
    }

    // Simulate a stopped, private fixture recovery. This is deliberately not
    // exposed as a production installer: real ownership and signature policies,
    // archive extraction, restart readiness, and filesystem durability remain.
    fn recover_fixture(&self, store: &UpdateStore) {
        let state = store.status().unwrap();
        if state.pending.is_some() {
            if self.backup.exists() {
                if self.installed.exists() {
                    // Preserve the rejected fixture instead of recursive deletion.
                    fs::rename(&self.installed,self.root.path().join("rejected")).unwrap();
                }
                fs::rename(&self.backup,&self.installed).unwrap();
            }
            self.assert_old();
            store.recover().unwrap();
        }
    }
}

#[test]
fn interrupted_before_backup_after_backup_and_after_replace() {
    for target in [Target::WindowsX64,Target::MacArm64] {
        for stage in 0..3 {
            let f = Fixture::new(target);
            let store = f.store();
            f.prepare(&store);
            if stage >= 1 { f.backup(); }
            if stage >= 2 { f.replace(); f.assert_new(); }
            drop(store); // simulate restart of the transaction owner
            let store = f.store();
            f.recover_fixture(&store);
            f.assert_old();
            assert_eq!(store.status().unwrap().active,Version::new(1,3,6));
            assert_eq!(store.status().unwrap().pending,None);
            f.recover_fixture(&store);
        }
    }
}

#[test]
fn committed_candidate_survives_reopening_with_backup_present() {
    for target in [Target::WindowsX64,Target::MacArm64] {
        let f = Fixture::new(target);
        let store = f.store();
        f.prepare(&store);
        f.backup();
        f.replace();
        f.assert_new();
        store.confirm(&Version::new(1,4,0)).unwrap();
        drop(store);
        let store = f.store();
        f.recover_fixture(&store);
        f.assert_new();
        assert_eq!(store.status().unwrap().active,Version::new(1,4,0));
        assert_eq!(store.status().unwrap().pending,None);
        assert!(f.backup.exists()); // committed backup is cleanup, never rollback
    }
}
