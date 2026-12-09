#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use std::process::ExitCode;

#[cfg(any(windows, target_os = "macos"))]
mod native {
    unsafe extern "C" {
        fn native_app_native_run() -> i32;
    }
    pub fn run() -> std::io::Result<i32> {
        let dir = native_app_lifecycle::user_data_dir()?;
        let Some(_instance) = native_app_lifecycle::start_normal(&dir)? else {
            return Ok(3);
        };
        // The lock lives only as long as the foreground process.
        Ok(unsafe { native_app_native_run() })
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [arg] if arg == "--version" => {
            println!("Native Template {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [arg] if arg == "--self-test" => {
            if native_app_core::lifecycle::Lifecycle::default().state()
                == native_app_core::lifecycle::State::Idle {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        [] => {
            #[cfg(any(windows, target_os = "macos"))]
            {
                match native::run() {
                    Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(2)),
                    Err(error) => {
                        eprintln!("Native launch failed: {error}");
                        ExitCode::from(2)
                    }
                }
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                eprintln!("Native UI is supported on Windows and macOS only.");
                ExitCode::from(2)
            }
        }
        _ => ExitCode::from(2),
    }
}
