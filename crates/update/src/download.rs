//! Explicit, one-shot download; nothing runs in the background automatically.
use crate::{select, Error, VerifiedAsset, MAX_MANIFEST};
use semver::Version;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

const ROOT: &str = match option_env!("NATIVE_RELEASE_ROOT") {
    Some(value) => value,
    None => "https://example.invalid/releases",
};

#[derive(Debug, PartialEq, Eq)]
pub enum DownloadError {
    Network,
    Invalid(Error),
    Storage,
}

impl From<Error> for DownloadError {
    fn from(value: Error) -> Self { Self::Invalid(value) }
}

/// A verified, private, temporary file. Closing/dropping it removes the staging
/// file; it is never made executable or exposed by pathname.
pub struct StagedUpdate {
    asset: VerifiedAsset,
    file: File,
}

impl StagedUpdate {
    pub fn asset(&self) -> &VerifiedAsset { &self.asset }

    /// Recheck the staged bytes immediately before a future installation step.
    pub fn verify_again(&mut self) -> Result<(), DownloadError> {
        self.file.seek(SeekFrom::Start(0)).map_err(|_| DownloadError::Storage)?;
        self.asset.verify(&mut self.file)?;
        self.file.seek(SeekFrom::Start(0)).map_err(|_| DownloadError::Storage)?;
        Ok(())
    }

    /// Copies into a caller-provided destination. This does NOT install anything.
    /// Future installer must create a private destination and handle failure/cleanup.
    pub fn copy_verified_to(&mut self, mut destination: impl Write) -> Result<u64, DownloadError> {
        self.verify_again()?;
        io::copy(&mut self.file, &mut destination).map_err(|_| DownloadError::Storage)
    }
}

fn bounded(mut reader: impl Read, max: usize) -> Result<Vec<u8>, DownloadError> {
    let mut data = Vec::new();
    reader.by_ref().take(max as u64 + 1).read_to_end(&mut data)
        .map_err(|_| DownloadError::Network)?;
    if data.len() > max { return Err(Error::Size.into()); }
    Ok(data)
}

/// Stage an already signature-verified asset from an offline or online reader.
pub fn stage(asset: VerifiedAsset, mut reader: impl Read) -> Result<StagedUpdate, DownloadError> {
    let mut file = tempfile::tempfile().map_err(|_| DownloadError::Storage)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 16 * 1024];
    let mut total = 0u64;
    loop {
        // Read at most the declared remaining length + one byte to detect overflow.
        let cap = (asset.bytes() - total + 1).min(buffer.len() as u64) as usize;
        let n = reader.read(&mut buffer[..cap]).map_err(|_| DownloadError::Network)?;
        if n == 0 { break; }
        total += n as u64;
        if total > asset.bytes() { return Err(Error::Size.into()); }
        file.write_all(&buffer[..n]).map_err(|_| DownloadError::Storage)?;
        hash.update(&buffer[..n]);
    }
    if total != asset.bytes() { return Err(Error::Size.into()); }
    let actual: [u8; 32] = hash.finalize().into();
    if actual != asset.digest { return Err(Error::Hash.into()); }
    file.flush().map_err(|_| DownloadError::Storage)?;
    file.seek(SeekFrom::Start(0)).map_err(|_| DownloadError::Storage)?;
    Ok(StagedUpdate { asset, file })
}

// Kept private: tests can inject a transport, production always uses fixed URLs.
#[cfg(test)]
fn fetch_with(
    get: impl FnMut(&str) -> Result<Box<dyn Read>, DownloadError>,
    trusted_key: &[u8; 32],
    installed: &Version,
    target: &str,
) -> Result<Option<StagedUpdate>, DownloadError> {
    fetch_with_exclusion(get, trusted_key, installed, target, None)
}

fn fetch_with_exclusion(
    mut get: impl FnMut(&str) -> Result<Box<dyn Read>, DownloadError>,
    trusted_key: &[u8; 32],
    installed: &Version,
    target: &str,
    excluded: Option<&Version>,
) -> Result<Option<StagedUpdate>, DownloadError> {
    let manifest = bounded(get(&format!("{ROOT}/latest/download/manifest.json"))?, MAX_MANIFEST)?;
    let signature = bounded(get(&format!("{ROOT}/latest/download/manifest.sig"))?, 64)?;
    let signature: [u8; 64] = signature.try_into().map_err(|_| Error::Signature)?;
    let Some(asset) = select(&manifest, &signature, trusted_key, installed, target)? else {
        return Ok(None);
    };
    if excluded.is_some_and(|version| version == asset.version()) {
        return Ok(None);
    }
    // Pin the artifact to the signed version instead of following "latest" again.
    // Filename and version have already been validated by select().
    let url = format!("{ROOT}/download/v{}/{}", asset.version(), asset.filename());
    let reader = get(&url)?;
    stage(asset, reader).map(Some)
}

/// Downloads once, only when called by a future update worker. No long-lived
/// network client or periodic timer. The key must come from a trusted local build.
#[cfg(feature = "https")]
pub fn download(
    trusted_key: &[u8; 32],
    installed: &Version,
    target: &str,
) -> Result<Option<StagedUpdate>, DownloadError> {
    download_excluding(trusted_key, installed, target, None)
}

/// Download the newest signed asset unless this exact version previously failed
/// its launch trial. A newer release remains eligible immediately.
#[cfg(feature = "https")]
pub fn download_excluding(
    trusted_key: &[u8; 32],
    installed: &Version,
    target: &str,
    excluded: Option<&Version>,
) -> Result<Option<StagedUpdate>, DownloadError> {
    use std::time::Duration;
    if option_env!("NATIVE_RELEASE_ROOT").is_none() { return Err(DownloadError::Network); }
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_call(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(180)))
        .build();
    let agent: ureq::Agent = config.into();
    fetch_with_exclusion(|url| {
        let response = agent.get(url).header("User-Agent", "native-app-updater")
            .header("Accept-Encoding", "identity")
            .call().map_err(|_| DownloadError::Network)?;
        if response.status().as_u16() != 200 {
            return Err(DownloadError::Network);
        }
        Ok(Box::new(response.into_body().into_reader()) as Box<dyn Read>)
    }, trusted_key, installed, target, excluded)
}

/// Check only signed metadata; do not download or execute an artifact.
#[cfg(feature = "https")]
pub fn check(trusted_key: &[u8; 32], installed: &Version, target: &str) -> Result<Option<Version>, DownloadError> {
    Ok(check_asset(trusted_key, installed, target)?.map(|a| a.version().clone()))
}

/// Production-facing metadata policy: only the exact Native release format.
#[cfg(feature = "https")]
pub fn check_product(trusted_key: &[u8; 32], installed: &Version, target: crate::product_layout::Target) -> Result<Option<Version>, DownloadError> {
    let Some(asset) = check_asset(trusted_key, installed, target.manifest_target())? else { return Ok(None); };
    target.validate_asset(&asset)?;
    Ok(Some(asset.version().clone()))
}

#[cfg(feature = "https")]
fn check_asset(trusted_key: &[u8; 32], installed: &Version, target: &str) -> Result<Option<VerifiedAsset>, DownloadError> {
    use std::time::Duration;
    if option_env!("NATIVE_RELEASE_ROOT").is_none() { return Err(DownloadError::Network); }
    let config = ureq::Agent::config_builder()
        .https_only(true).max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_call(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(60))).build();
    let agent: ureq::Agent = config.into();
    let get = |name: &str, limit| -> Result<Vec<u8>, DownloadError> {
        let response = agent.get(&format!("{ROOT}/latest/download/{name}"))
            .header("User-Agent", "native-app-updater").header("Accept-Encoding", "identity")
            .call().map_err(|_| DownloadError::Network)?;
        if response.status().as_u16() != 200 { return Err(DownloadError::Network); }
        bounded(response.into_body().into_reader(), limit)
    };
    let manifest = get("manifest.json", MAX_MANIFEST)?;
    let signature: [u8; 64] = get("manifest.sig", 64)?.try_into().map_err(|_| Error::Signature)?;
    Ok(select(&manifest, &signature, trusted_key, installed, target)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use std::io::Cursor;

    const TARGET: &str = "windows-x86_64";
    fn fixture(version: &str) -> (Vec<u8>, Vec<u8>, [u8; 32]) {
        let key = SigningKey::from_bytes(&[7;32]); // test only
        let raw = format!(r#"{{"schema":1,"version":"{version}","assets":[{{"target":"windows-x86_64","filename":"native-app.exe","bytes":3,"sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}}]}}"#).into_bytes();
        let sig = key.sign(&raw).to_bytes().to_vec();
        (raw, sig, key.verifying_key().to_bytes())
    }

    fn run(version: &str, body: &[u8], tamper: bool) -> (Result<Option<StagedUpdate>, DownloadError>, Vec<String>) {
        let (manifest, mut sig, key) = fixture(version);
        if tamper { sig[0] ^= 1; }
        let mut requests = Vec::new();
        let result = fetch_with(|url| {
            requests.push(url.to_string());
            let bytes = match requests.len() {
                1 => manifest.clone(), 2 => sig.clone(), 3 => body.to_vec(),
                _ => panic!("unexpected request"),
            };
            Ok(Box::new(Cursor::new(bytes)) as Box<dyn Read>)
        }, &key, &Version::parse("0.0.1").unwrap(), TARGET);
        (result, requests)
    }

    #[test]
    fn valid_download_is_version_pinned_and_recheckable() {
        let (result, urls) = run("0.0.2", b"abc", false);
        let mut staged = result.unwrap().unwrap();
        assert_eq!(urls, vec![
            format!("{ROOT}/latest/download/manifest.json"),
            format!("{ROOT}/latest/download/manifest.sig"),
            format!("{ROOT}/download/v0.0.2/native-app.exe"),
        ]);
        let mut out = Vec::new();
        assert_eq!(staged.copy_verified_to(&mut out).unwrap(), 3);
        assert_eq!(&out, b"abc");
        staged.verify_again().unwrap();
    }

    #[test]
    fn invalid_signature_and_stale_release_never_fetch_artifact() {
        let (result, urls) = run("0.0.2", b"abc", true);
        assert!(matches!(result, Err(DownloadError::Invalid(Error::Signature))));
        assert_eq!(urls.len(), 2);
        let (result, urls) = run("0.0.1", b"abc", false);
        assert!(result.unwrap().is_none());
        assert_eq!(urls.len(), 2);
    }

    #[test]
    fn previously_failed_release_is_skipped_before_artifact_download() {
        let (manifest, signature, key) = fixture("0.0.2");
        let mut requests = 0;
        let result = fetch_with_exclusion(|_| {
            requests += 1;
            let bytes = if requests == 1 { manifest.clone() } else { signature.clone() };
            Ok(Box::new(Cursor::new(bytes)) as Box<dyn Read>)
        }, &key, &Version::parse("0.0.1").unwrap(), TARGET,
            Some(&Version::parse("0.0.2").unwrap()));
        assert!(result.unwrap().is_none());
        assert_eq!(requests, 2);
    }

    #[test]
    fn rejects_truncated_overlong_and_corrupt_downloads() {
        for (body, expected) in [(b"ab".as_slice(), Error::Size), (b"abcd".as_slice(), Error::Size), (b"abd".as_slice(), Error::Hash)] {
            let (result, _) = run("0.0.2", body, false);
            assert!(matches!(result, Err(DownloadError::Invalid(e)) if e == expected));
        }
    }

    #[test]
    fn oversized_manifest_and_signature_rejected() {
        assert!(matches!(bounded(Cursor::new(vec![0; MAX_MANIFEST + 1]), MAX_MANIFEST), Err(DownloadError::Invalid(Error::Size))));
        assert!(matches!(bounded(Cursor::new(vec![0; 65]), 64), Err(DownloadError::Invalid(Error::Size))));
    }

    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::ConnectionReset, "test"))
        }
    }

    #[test]
    fn interrupted_download_never_produces_staged_update() {
        let (manifest, signature, key) = fixture("0.0.2");
        let mut count = 0;
        let result = fetch_with(|_| {
            count += 1;
            match count {
                1 => Ok(Box::new(Cursor::new(manifest.clone())) as Box<dyn Read>),
                2 => Ok(Box::new(Cursor::new(signature.clone())) as Box<dyn Read>),
                _ => Ok(Box::new(Broken) as Box<dyn Read>),
            }
        }, &key, &Version::parse("0.0.1").unwrap(), TARGET);
        assert!(matches!(result, Err(DownloadError::Network)));
    }
}
