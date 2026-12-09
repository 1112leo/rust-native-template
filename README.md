# Rust Native Template

Initial extraction of reusable desktop infrastructure, not a completed application or a published release.

- core: pure job lifecycle, diagnostic state, bounded JSON settings with atomic file replacement.
- lifecycle: cooperative single-instance and update handoff locks.
- desktop: native Win32 and AppKit foreground window, no background service or tray.
- update: signed manifest verification, bounded staging, transaction journal, rollback, standalone process probes and handoff.
- updater: explicit one-shot metadata checker.

No project-specific engine, production release endpoint, credentials, signing key, update installation automation, or release workflow is included.

Build with Rust 1.89 or newer. Run `cargo test --workspace --all-features` and `cargo build --workspace --all-features --release`. The desktop window is for Windows and macOS; Linux is a core-test host.

Set unique `NATIVE_APP_DATA_NAME`, `NATIVE_RELEASE_ROOT` (HTTPS release root) and `NATIVE_UPDATE_PUBLIC_KEY` (64 hexadecimal characters, public verification key only) at build time before integrating the updater. Without configuration, remote checks fail closed. The standalone installation library is not a macOS bundle installer; real production code-signing policy and product-specific packaging must be supplied by the integrator. The GUI does not automatically run the updater.

This is the first extracted snapshot. CI and a committed dependency lock are required before reuse as a verified production foundation.
