//! Maintainer-only executable; never included in application packages.
use ed25519_dalek::SigningKey;
use semver::Version;
use std::{
    fs,
    io::{self, Read},
    path::Path,
    process::ExitCode,
};
use zeroize::Zeroizing;

fn signing_key(mut input: impl Read) -> Result<SigningKey, &'static str> {
    let mut seed = Zeroizing::new([0u8; 33]);
    input.read_exact(&mut seed[..32]).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            "expected exactly 32 raw seed bytes"
        } else {
            "key read failed"
        }
    })?;
    if input.read(&mut seed[32..]).map_err(|_| "key read failed")? != 0 {
        return Err("expected exactly 32 raw seed bytes");
    }
    Ok(SigningKey::from_bytes(
        seed[..32].try_into().expect("fixed 32-byte seed"),
    ))
}

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [version, windows, macos, output] = args.as_slice() else {
        return Err("usage: native-app-sign-release VERSION WINDOWS_EXE MAC_ZIP NEW_OUTPUT_DIRECTORY (32-byte raw private seed on stdin)".into());
    };
    let version = Version::parse(version).map_err(|_| "invalid version")?;
    let key = signing_key(io::stdin().lock())?;
    let (raw, signature) =
        native_app_update::publisher::sign_release(&version, Path::new(windows), Path::new(macos), &key)
            .map_err(|error| format!("manifest rejected: {error:?}"))?;
    let directory = Path::new(output);
    fs::create_dir(directory).map_err(|_| "output directory must not already exist")?;
    let result = (|| -> io::Result<()> {
        fs::write(directory.join("manifest.json"), raw)?;
        fs::write(directory.join("manifest.sig"), signature)?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(directory.join("manifest.json"));
        let _ = fs::remove_file(directory.join("manifest.sig"));
        let _ = fs::remove_dir(directory);
        return Err(format!("output failed: {error}"));
    }
    let public_key: String = key.verifying_key().to_bytes().iter().map(|b| format!("{b:02x}")).collect();
    println!("Public key: {public_key}");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
