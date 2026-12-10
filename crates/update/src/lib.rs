//! Fail-closed release verification and bounded staging. Trial execution is opt-in and requires a platform policy.
pub mod download;
pub mod publisher;
pub mod transaction;
pub mod trial;
pub mod product_layout;
#[cfg(test)]
mod product_layout_transaction_tests;
#[cfg(any(windows, target_os = "macos"))]
pub mod standalone_install;
#[cfg(any(windows, target_os = "macos"))]
pub mod resident_restart;
#[cfg(any(windows, target_os = "macos"))]
pub mod parent_ipc;
#[cfg(all(any(windows, target_os = "macos"), feature = "https"))]
pub mod product_install;
#[cfg(all(any(windows, target_os = "macos"), feature = "https"))]
mod install_integrity;
#[cfg(windows)]
pub use standalone_install as windows_install;
use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest,Sha256};
use std::io::Read;

pub const MAX_MANIFEST:usize=64*1024;
pub const MAX_ARTIFACT:u64=128*1024*1024;

#[derive(Debug,PartialEq,Eq)]
pub enum Error { Size, Signature, Manifest, Version, Target, Hash, Io }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest { schema:u32, version:String, assets:Vec<Asset> }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset { target:String, filename:String, bytes:u64, sha256:String }

/// Only a verified, newer artifact for the requested target can be selected.
pub struct VerifiedAsset { version:Version, target:String, filename:String, bytes:u64, digest:[u8;32] }
impl VerifiedAsset {
 pub fn version(&self)->&Version{&self.version}
 pub fn target(&self)->&str{&self.target}
 pub fn filename(&self)->&str{&self.filename}
 pub fn bytes(&self)->u64{self.bytes}
 /// Verify bytes as a stream with bounded memory; never installs or executes.
 pub fn verify(&self,mut reader:impl Read)->Result<(),Error>{
  let mut hash=Sha256::new();
  let mut buf=[0u8;8192];
  let mut total=0u64;
  loop{
   let n=reader.read(&mut buf).map_err(|_|Error::Io)?;
   if n==0{break;}
   total+=n as u64;if total>self.bytes{return Err(Error::Size);}
   hash.update(&buf[..n]);
  }
  if total!=self.bytes{return Err(Error::Size);}
  let actual:[u8;32]=hash.finalize().into();
  if actual!=self.digest{return Err(Error::Hash);}Ok(())
 }
}
fn hex_digest(s:&str)->Result<[u8;32],Error>{
 if s.len()!=64||!s.bytes().all(|b| b.is_ascii_hexdigit()){return Err(Error::Hash);}
 let mut result=[0u8;32];
 for (i,b) in result.iter_mut().enumerate(){*b=u8::from_str_radix(&s[i*2..i*2+2],16).map_err(|_|Error::Hash)?;}
 Ok(result)
}
/// Signature is over the exact raw JSON bytes. Production callers must supply
/// a trusted, built-in key, never a key provided by the remote release.
pub fn select(manifest:&[u8],signature:&[u8;64],trusted_key:&[u8;32],installed:&Version,target:&str)->Result<Option<VerifiedAsset>,Error>{
 if manifest.len()>MAX_MANIFEST{return Err(Error::Size);}
 let key=VerifyingKey::from_bytes(trusted_key).map_err(|_|Error::Signature)?;
 key.verify_strict(manifest,&Signature::from_bytes(signature)).map_err(|_|Error::Signature)?;
 let m:Manifest=serde_json::from_slice(manifest).map_err(|_|Error::Manifest)?;
 if m.schema!=1{return Err(Error::Manifest);}
 let version=Version::parse(&m.version).map_err(|_|Error::Version)?;
 if !version.pre.is_empty()||!version.build.is_empty(){return Err(Error::Version);}
 if version<=*installed{return Ok(None);}
 let mut matched=m.assets.into_iter().filter(|a|a.target==target);
 let asset=matched.next().ok_or(Error::Target)?;
 if matched.next().is_some(){return Err(Error::Target);}
 if asset.filename.is_empty()||asset.filename.starts_with('.')||!asset.filename.bytes().all(|c|c.is_ascii_alphanumeric()||matches!(c,b'.'|b'_'|b'-')){return Err(Error::Manifest);}
 if asset.bytes==0||asset.bytes>MAX_ARTIFACT{return Err(Error::Size);}
 let digest=hex_digest(&asset.sha256)?;
 Ok(Some(VerifiedAsset{version,target:asset.target,filename:asset.filename,bytes:asset.bytes,digest}))
}
#[cfg(test)]
mod tests{
 use super::*;
 use ed25519_dalek::{Signer,SigningKey};
 fn manifest(version:&str)->Vec<u8>{
  format!(r#"{{"schema":1,"version":"{}","assets":[{{"target":"windows-x86_64","filename":"native-app.exe","bytes":3,"sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}}]}}"#,version).into_bytes()
 }
 #[test]fn strict_digest(){assert!(hex_digest(&"+1".repeat(32)).is_err());assert_eq!(hex_digest(&"ab".repeat(32)).unwrap(),[0xab;32]);}
 #[test]fn checks(){
  let k=SigningKey::from_bytes(&[7;32]); // fixture only
  let raw=manifest("0.0.2");let sig=k.sign(&raw).to_bytes();let pk=k.verifying_key().to_bytes();
  let current=Version::parse("0.0.1").unwrap();
  let asset=select(&raw,&sig,&pk,&current,"windows-x86_64").unwrap().unwrap();
  assert_eq!(asset.verify(&b"abc"[..]),Ok(()));
  assert_eq!(asset.verify(&b"abd"[..]),Err(Error::Hash));
  assert_eq!(asset.verify(&b"abcd"[..]),Err(Error::Size));
  assert_eq!(asset.verify(&b"ab"[..]),Err(Error::Size));
  assert!(matches!(select(&raw,&sig,&pk,&current,"macos-aarch64"),Err(Error::Target)));
  assert!(select(&raw,&sig,&pk,&Version::parse("0.0.2").unwrap(),"windows-x86_64").unwrap().is_none());
  let altered=manifest("0.0.3");
  assert!(matches!(select(&altered,&sig,&pk,&current,"windows-x86_64"),Err(Error::Signature)));
  assert!(matches!(select(&raw,&sig,&[0;32],&current,"windows-x86_64"),Err(Error::Signature)));
 }
}
