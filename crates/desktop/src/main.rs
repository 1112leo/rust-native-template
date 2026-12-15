#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use std::process::ExitCode;

#[cfg(any(windows, target_os = "macos", test))]
mod update_check;

fn offline_self_test() -> bool {
    use native_app_core::settings::Settings;
    Settings::from_bytes(br#"{"enabled":true}"#)
        .is_ok_and(|settings| settings.get("enabled").and_then(|v| v.as_bool()) == Some(true))
        && Settings::from_bytes(b"invalid").is_err()
        && Settings::from_bytes(b"[]").is_err()
}

fn update_self_test(version: &str) -> bool {
    version == env!("CARGO_PKG_VERSION") && offline_self_test()
}

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use super::update_check::UpdateCheck;
    #[cfg(all(debug_assertions, feature = "ui-preview"))]
    use std::process::ExitCode;
    use std::{cell::{Cell, RefCell}, io::{self, Write}};
    thread_local! {
        static UPDATE: RefCell<UpdateCheck> = RefCell::new(UpdateCheck::default());
        static HANDOFF: Cell<bool> = const { Cell::new(false) };
        static STARTUP_UPDATE: Cell<bool> = const { Cell::new(false) };
    }

    unsafe extern "C" {
        fn native_app_native_run() -> i32;
        #[cfg(all(debug_assertions, feature = "ui-preview"))]
        fn native_app_native_preview(theme: i32) -> i32;
    }

    // Bypass all runtime state, locks, settings and update initialization.
    #[cfg(all(debug_assertions, feature = "ui-preview"))]
    pub fn preview(theme: &str) -> ExitCode {
        let theme = match theme {
            "system" => -1, "light" => 0, "dark" => 1,
            _ => return ExitCode::from(2),
        };
        ExitCode::from(u8::try_from(unsafe { native_app_native_preview(theme) }).unwrap_or(2))
    }

    #[no_mangle]
    extern "C" fn native_update_start() -> i32 {
        UPDATE.with(|u| u.borrow_mut().start())
    }

    // The one startup check is opt-in, and a replacement never checks again.
    #[no_mangle]
    extern "C" fn native_startup_update() -> i32 {
        if STARTUP_UPDATE.with(|flag| flag.replace(false)) { native_update_start() } else { -1 }
    }

    #[no_mangle]
    extern "C" fn native_update_poll() -> i32 {
        UPDATE.with(|u| u.borrow_mut().poll())
    }

    #[no_mangle]
    extern "C" fn native_update_cancel() -> i32 {
        UPDATE.with(|u| i32::from(u.borrow_mut().cancel().is_err()))
    }

    #[no_mangle]
    extern "C" fn native_window_ready() -> i32 {
        if HANDOFF.with(|flag| flag.replace(false)) {
            let mut out = io::stdout().lock();
            if out.write_all(concat!("NATIVE READY ", env!("CARGO_PKG_VERSION"), "\n").as_bytes())
                .and_then(|_| out.flush()).is_err() { return 1; }
        }
        0
    }

    pub fn run(handoff: bool) -> io::Result<i32> {
        let dir = native_app_lifecycle::user_data_dir()?;
        let instance = if handoff {
            native_app_lifecycle::start_handoff_candidate(&dir)?
        } else {
            native_app_lifecycle::start_normal(&dir)?
        };
        let Some(_instance) = instance else { return Ok(3); };
        #[cfg(windows)]
        if !handoff { super::update_check::cleanup_update_copy(); }
        HANDOFF.with(|flag| flag.set(handoff));
        STARTUP_UPDATE.with(|flag| flag.set(!handoff && option_env!("NATIVE_UPDATE_ON_LAUNCH") == Some("1")));
        let result = unsafe { native_app_native_run() };
        if native_update_cancel() != 0 { return Err(io::Error::other("worker termination failed")); }
        Ok(result)
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn native_exit(handoff: bool) -> ExitCode {
    match native::run(handoff) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(2)),
        Err(error) => { eprintln!("Native launch failed: {error}"); ExitCode::from(2) }
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if args.first().is_some_and(|a| a == "--worker") {
        return native_app_updater::run(&args[1..]);
    }
    match args.as_slice() {
        #[cfg(all(debug_assertions, feature = "ui-preview", any(windows, target_os = "macos")))]
        [arg, theme] if arg == "--ui-preview" => native::preview(theme),
        [arg] if arg == "--version" => {
            println!("Native Template {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [arg] if arg == "--self-test" => if offline_self_test() { ExitCode::SUCCESS } else { ExitCode::FAILURE },
        [arg, version] if arg == "--update-self-test" => if update_self_test(version) { ExitCode::SUCCESS } else { ExitCode::FAILURE },
        #[cfg(any(windows, target_os = "macos"))]
        [arg] if arg == "--package-self-test" => match update_check::package_self_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("Package probe failed: {e}"); ExitCode::from(2) }
        },
        #[cfg(any(windows, target_os = "macos"))]
        [arg, key] if arg == "--update-key-self-test" => if update_check::update_key_self_test(key).is_ok() {
            ExitCode::SUCCESS
        } else { ExitCode::from(2) },
        #[cfg(any(windows, target_os = "macos"))]
        [arg, version] if arg == "--resident-ready" && update_self_test(version) => native_exit(true),
        #[cfg(any(windows, target_os = "macos"))]
        [] => native_exit(false),
        _ => ExitCode::from(2),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn offline_probe_checks_real_settings_parser() {
        assert!(super::offline_self_test());
    }

    #[test]
    fn probe_requires_exact_compiled_version() {
        assert!(super::update_self_test(env!("CARGO_PKG_VERSION")));
        assert!(!super::update_self_test("0.0.0"));
        assert!(!super::update_self_test(""));
    }
}
