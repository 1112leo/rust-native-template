//! Offline publisher tooling. No network, no installation, no key generation.
//! The signing key is supplied by the maintainer, never embedded in a build.
use crate::{product_layout::Target, select, Error, MAX_ARTIFACT, MAX_MANIFEST};
use ed25519_dalek::{Signer, SigningKey};
use semver::Version;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

fn asset(target: Target, path: &Path) -> Result<serde_json::Value, Error> {
    if path.file_name().and_then(|n| n.to_str()) != Some(target.asset_filename()) {
        return Err(Error::Manifest);
    }
    if !std::fs::symlink_metadata(path).map_err(|_| Error::Io)?.file_type().is_file() {
        return Err(Error::Io);
    }
    let mut file=std::fs::File::open(path).map_err(|_| Error::Io)?;
    let mut hash=Sha256::new();
    let mut buffer=[0u8;16384];
    let mut total=0u64;
    loop {
        let n=file.read(&mut buffer).map_err(|_| Error::Io)?;
        if n==0 {break;}
        total+=n as u64;
        if total>MAX_ARTIFACT {return Err(Error::Size);}
        hash.update(&buffer[..n]);
    }
    if total==0 {return Err(Error::Size);}
    Ok(json!({"target":target.manifest_target(),"filename":target.asset_filename(),"bytes":total,"sha256":format!("{:x}",hash.finalize())}))
}
pub fn sign_release(version: &Version, windows: &Path, macos: &Path, key: &SigningKey) -> Result<(Vec<u8>,[u8;64]),Error> {
    if !version.pre.is_empty() || !version.build.is_empty() || *version<=Version::new(0,0,0) {return Err(Error::Version);}
    let raw=serde_json::to_vec(&json!({"schema":1,"version":version.to_string(),"assets":[asset(Target::WindowsX64,windows)?,asset(Target::MacArm64,macos)?]})).map_err(|_|Error::Manifest)?;
    if raw.len()>MAX_MANIFEST {return Err(Error::Size);}
    let sig=key.sign(&raw).to_bytes();
    for (target,path) in [(Target::WindowsX64,windows),(Target::MacArm64,macos)] {
        let selected=select(&raw,&sig,&key.verifying_key().to_bytes(),&Version::new(0,0,0),target.manifest_target())?.ok_or(Error::Version)?;
        target.validate_asset(&selected)?;
        selected.verify(std::fs::File::open(path).map_err(|_|Error::Io)?)?;
    }
    Ok((raw,sig))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_manifest_round_trip_and_tamper() {
        let dir=tempfile::tempdir().unwrap();
        let win=dir.path().join(Target::WindowsX64.asset_filename());
        let mac=dir.path().join(Target::MacArm64.asset_filename());
        std::fs::write(&win,b"fixture windows").unwrap();
        std::fs::write(&mac,b"fixture mac").unwrap();
        let key=SigningKey::from_bytes(&[19;32]); // test only
        let version=Version::new(1,4,0);
        let (raw,sig)=sign_release(&version,&win,&mac,&key).unwrap();
        let pk=key.verifying_key().to_bytes();
        let item=select(&raw,&sig,&pk,&Version::new(1,3,6),Target::WindowsX64.manifest_target()).unwrap().unwrap();
        assert_eq!(item.verify(&b"fixture windows"[..]),Ok(()));
        assert!(item.verify(&b"tampered"[..]).is_err());
        let mut invalid=sig;invalid[0]^=1;
        assert!(matches!(select(&raw,&invalid,&pk,&Version::new(1,3,6),Target::WindowsX64.manifest_target()),Err(Error::Signature)));
        assert!(sign_release(&Version::parse("1.4.0-preview.1").unwrap(),&win,&mac,&key).is_err());
        assert!(sign_release(&version,&mac,&win,&key).is_err());
    }
}
