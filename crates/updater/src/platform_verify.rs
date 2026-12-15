//! OS signature validation pinned to the publisher configured at build time.
use std::{io, path::Path, process::{Command, Stdio}};

#[cfg(windows)]
pub fn configured() -> bool {
    option_env!("NATIVE_WINDOWS_SIGNER_THUMBPRINT").is_some_and(|value| {
        value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            && value.bytes().any(|byte| byte != b'0')
    })
}

#[cfg(target_os = "macos")]
pub fn configured() -> bool {
    option_env!("NATIVE_MACOS_TEAM_ID").is_some_and(|value| {
        value.len() == 10 && value.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn configured() -> bool { false }

#[cfg(windows)]
pub fn verify(path: &Path) -> io::Result<()> {
    let expected = option_env!("NATIVE_WINDOWS_SIGNER_THUMBPRINT")
        .filter(|value| value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "publisher thumbprint not configured"))?;
    let root = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Windows system directory"))?;
    let powershell = root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
    const SCRIPT: &str = "$ErrorActionPreference='Stop';$s=Get-AuthenticodeSignature -LiteralPath $env:NATIVE_SIGNED_FILE;if($s.Status -ne 'Valid' -or $null -eq $s.SignerCertificate){exit 1};if(($s.SignerCertificate.Thumbprint -replace '\\s','').ToUpperInvariant() -ne $env:NATIVE_SIGNER_THUMBPRINT.ToUpperInvariant()){exit 1};exit 0";
    let status = Command::new(powershell)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("NATIVE_SIGNED_FILE", path)
        .env("NATIVE_SIGNER_THUMBPRINT", expected)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .status()?;
    if status.success() { Ok(()) }
    else { Err(io::Error::new(io::ErrorKind::PermissionDenied, "Windows signature or publisher rejected")) }
}

#[cfg(target_os = "macos")]
pub fn verify(path: &Path) -> io::Result<()> {
    let expected = option_env!("NATIVE_MACOS_TEAM_ID")
        .filter(|value| value.len() == 10 && value.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Apple team identifier not configured"))?;
    let verified = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "--verbose=2"])
        .arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if !verified.success() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Apple code signature rejected"));
    }
    let output = Command::new("/usr/bin/codesign")
        .args(["-dv", "--verbose=4", "--"])
        .arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).output()?;
    if !output.status.success() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Apple signer metadata unavailable"));
    }
    let metadata = String::from_utf8_lossy(&output.stderr);
    let team = metadata.lines().find_map(|line| line.strip_prefix("TeamIdentifier="));
    if team == Some(expected) { Ok(()) }
    else { Err(io::Error::new(io::ErrorKind::PermissionDenied, "Apple publisher rejected")) }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn verify(_: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported update platform"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn publisher_configuration_is_platform_specific_and_offline_by_default() {
        #[cfg(not(any(windows, target_os = "macos")))]
        assert!(!super::configured());
    }
}
