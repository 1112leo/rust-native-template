//! Native-specific release and installation layout policy. Read-only:
//! never replace, launch, extract, or delete an installation.
use crate::{Error, VerifiedAsset};
use std::{fs, path::{Path, PathBuf}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target { WindowsX64, MacArm64 }

impl Target {
    pub fn from_host(os: &str, arch: &str) -> Option<Self> {
        match (os, arch) {
            ("windows", "x86_64") => Some(Self::WindowsX64),
            ("macos", "aarch64") => Some(Self::MacArm64),
            _ => None,
        }
    }

    pub fn host() -> Option<Self> {
        Self::from_host(std::env::consts::OS, std::env::consts::ARCH)
    }

    pub const fn manifest_target(self) -> &'static str {
        match self {
            Self::WindowsX64 => "windows-x86_64",
            Self::MacArm64 => "macos-aarch64",
        }
    }

    // Preserve the existing public binary filenames. No Intel macOS target.
    pub const fn asset_filename(self) -> &'static str {
        match self {
            Self::WindowsX64 => "Native-windows-x64.exe",
            Self::MacArm64 => "Native-macos-arm64.zip",
        }
    }

    pub fn validate_asset(self, asset: &VerifiedAsset) -> Result<(), Error> {
        if asset.target() != self.manifest_target() { return Err(Error::Target); }
        if asset.filename() != self.asset_filename() { return Err(Error::Manifest); }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LayoutError { InvalidPath, Missing, NotRegular, WrongBundle, Storage }

#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    pub target: Target,
    /// The portable executable or whole .app bundle, not its inner executable.
    pub installed: PathBuf,
    pub executable: PathBuf,
}

fn regular(path: &Path, directory: bool) -> Result<(), LayoutError> {
    let m = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { LayoutError::Missing }
        else { LayoutError::Storage }
    })?;
    // Do not traverse a symlink at any of the explicitly checked components.
    if m.file_type().is_symlink() { return Err(LayoutError::NotRegular); }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 { return Err(LayoutError::NotRegular); }
    }
    if (directory && m.is_dir()) || (!directory && m.is_file()) { Ok(()) }
    else { Err(LayoutError::NotRegular) }
}

/// Discover the on-disk layout from the running executable. This is not an
/// authorization decision: a real installer must revalidate identity, ownership,
/// platform signature and filesystem state under the exclusive update gate.
pub fn inspect(target: Target, executable: &Path) -> Result<Layout, LayoutError> {
    if !executable.is_absolute() || executable.components().any(|c|
        matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir)) {
        return Err(LayoutError::InvalidPath);
    }
    regular(executable, false)?;
    let installed = match target {
        Target::WindowsX64 => {
            if !executable.extension().and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("exe")) {
                return Err(LayoutError::InvalidPath);
            }
            executable.to_path_buf()
        }
        Target::MacArm64 => {
            // The native development/production executable name is fixed.
            // Renaming the surrounding bundle does not change this name.
            if executable.file_name().and_then(|s| s.to_str()) != Some("native-app-desktop") {
                return Err(LayoutError::WrongBundle);
            }
            let macos = executable.parent().ok_or(LayoutError::WrongBundle)?;
            let contents = macos.parent().ok_or(LayoutError::WrongBundle)?;
            let bundle = contents.parent().ok_or(LayoutError::WrongBundle)?;
            if macos.file_name().and_then(|s| s.to_str()) != Some("MacOS")
                || contents.file_name().and_then(|s| s.to_str()) != Some("Contents")
                || bundle.extension().and_then(|s| s.to_str()) != Some("app") {
                return Err(LayoutError::WrongBundle);
            }
            for dir in [macos, contents, bundle] { regular(dir, true)?; }
            regular(&contents.join("Info.plist"), false)?;
            bundle.to_path_buf()
        }
    };
    Ok(Layout { target, installed, executable: executable.to_path_buf() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use semver::Version;

    #[test]
    fn supported_release_targets_only() {
        assert_eq!(Target::from_host("windows","x86_64"),Some(Target::WindowsX64));
        assert_eq!(Target::from_host("macos","aarch64"),Some(Target::MacArm64));
        assert_eq!(Target::from_host("macos","x86_64"),None);
        assert_eq!(Target::from_host("windows","aarch64"),None);
        assert_eq!(Target::from_host("linux","x86_64"),None);
    }

    fn signed_asset(target: Target, name: &str) -> VerifiedAsset {
        let k = SigningKey::from_bytes(&[7;32]); // fixture only
        let raw = format!(r#"{{"schema":1,"version":"1.4.0","assets":[{{"target":"{}","filename":"{name}","bytes":3,"sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}}]}}"#, target.manifest_target());
        crate::select(raw.as_bytes(), &k.sign(raw.as_bytes()).to_bytes(),
            &k.verifying_key().to_bytes(), &Version::new(1,3,6), target.manifest_target()).unwrap().unwrap()
    }

    #[test]
    fn only_exact_product_assets_accepted_even_with_valid_signature() {
        for target in [Target::WindowsX64,Target::MacArm64] {
            assert_eq!(target.validate_asset(&signed_asset(target,target.asset_filename())),Ok(()));
            assert_eq!(target.validate_asset(&signed_asset(target,"other.exe")),Err(Error::Manifest));
        }
        let win = signed_asset(Target::WindowsX64,Target::WindowsX64.asset_filename());
        assert_eq!(Target::MacArm64.validate_asset(&win),Err(Error::Target));
    }

    #[test]
    fn arbitrary_portable_filename_is_preserved() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("Native Template (renamed).EXE");
        fs::write(&exe,b"fixture").unwrap();
        let layout = inspect(Target::WindowsX64,&exe).unwrap();
        assert_eq!(layout.installed,exe);
        assert_eq!(layout.executable,exe);
        assert_eq!(inspect(Target::WindowsX64,Path::new("relative.exe")),Err(LayoutError::InvalidPath));
        assert_eq!(inspect(Target::WindowsX64,&d.path().join("missing.exe")),Err(LayoutError::Missing));
        assert_eq!(fs::read(&exe).unwrap(),b"fixture");
    }

    #[test]
    fn mac_bundle_replacement_unit_is_not_inner_binary() {
        let d = tempfile::tempdir().unwrap();
        let bundle = d.path().join("Renamed Native.app");
        let contents = bundle.join("Contents");
        let macos = contents.join("MacOS");
        fs::create_dir_all(&macos).unwrap();
        let exe = macos.join("native-app-desktop");
        fs::write(&exe,b"fixture").unwrap();
        assert_eq!(inspect(Target::MacArm64,&exe),Err(LayoutError::Missing));
        fs::write(contents.join("Info.plist"),b"fixture only").unwrap();
        let layout = inspect(Target::MacArm64,&exe).unwrap();
        assert_eq!(layout.installed,bundle);
        assert_eq!(layout.executable,exe);
        let bare = d.path().join("native-app-desktop");
        fs::write(&bare,b"fixture").unwrap();
        assert_eq!(inspect(Target::MacArm64,&bare),Err(LayoutError::WrongBundle));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_bundle_contents() {
        let d = tempfile::tempdir().unwrap();
        let other = d.path().join("real");
        fs::create_dir_all(other.join("MacOS")).unwrap();
        fs::write(other.join("MacOS/native-app-desktop"),b"fixture").unwrap();
        fs::write(other.join("Info.plist"),b"fixture").unwrap();
        let bundle = d.path().join("Native.app");
        fs::create_dir(&bundle).unwrap();
        std::os::unix::fs::symlink(&other,bundle.join("Contents")).unwrap();
        assert_eq!(inspect(Target::MacArm64,&bundle.join("Contents/MacOS/native-app-desktop")),Err(LayoutError::NotRegular));
    }
}
