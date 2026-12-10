//! Maintainer-only executable; never included in application packages.
use ed25519_dalek::SigningKey;
use semver::Version;
use std::{io::{self,Read},path::Path,process::ExitCode,fs};
fn run() -> Result<(),String> {
    let args:Vec<_>=std::env::args().skip(1).collect();
    let [v,win,mac,out]=args.as_slice() else {return Err("usage: native-app-sign-release VERSION WINDOWS_EXE MAC_ZIP NEW_OUTPUT_DIRECTORY (32-byte raw private seed on stdin)".into());};
    let version=Version::parse(v).map_err(|_|"invalid version")?;
    let mut bytes=Vec::new();
    io::stdin().lock().take(33).read_to_end(&mut bytes).map_err(|_|"key read failed")?;
    let seed:[u8;32]=match bytes.as_slice().try_into(){Ok(s)=>s,Err(_)=>{bytes.fill(0);return Err("expected exactly 32 raw seed bytes".into());}};
    bytes.fill(0);
    let key=SigningKey::from_bytes(&seed);
    let (raw,sig)=native_app_update::publisher::sign_release(&version,Path::new(win),Path::new(mac),&key).map_err(|e|format!("manifest rejected: {e:?}"))?;
    let dir=Path::new(out);
    fs::create_dir(dir).map_err(|_|"output directory must not already exist")?;
    let result=(||->io::Result<()>{
        fs::write(dir.join("manifest.json"),raw)?;
        fs::write(dir.join("manifest.sig"),sig)?;
        Ok(())
    })();
    if let Err(e)=result {let _=fs::remove_file(dir.join("manifest.json"));let _=fs::remove_file(dir.join("manifest.sig"));let _=fs::remove_dir(dir);return Err(format!("output failed: {e}"));}
    println!("Public key: {}",key.verifying_key().to_bytes().iter().map(|b|format!("{b:02x}")).collect::<String>());
    Ok(())
}
fn main()->ExitCode{match run(){Ok(())=>ExitCode::SUCCESS,Err(e)=>{eprintln!("{e}");ExitCode::from(2)}}}
