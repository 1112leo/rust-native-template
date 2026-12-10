# Rust Native Template

Reusable foreground Rust desktop foundation extracted from the final v1.4.1 desktop implementation and the earlier common lifecycle engine.

## Modules
- core: bounded JSON settings, job lifecycle and diagnostic state.
- lifecycle: cooperative single-instance locking and exclusive update handoff.
- desktop: Win32/AppKit, native foreground window, manual update button and active-job-only polling.
- update: signed manifest, bounded download, portable EXE / macOS .app replacement, rollback, recovery, exact readiness and parent handshake; offline release signer.
- updater: one-shot update worker. Windows embeds it in the desktop EXE; macOS packages it beside the main binary.
- packaging: Windows portable EXE, macOS ARM64 ZIP and optional drag-to-Applications DMG generated from the same signed app. ZIP remains the signed updater asset.

No tray, autostart, background daemon, product-specific engine, public release destination, private signing material or automatic GitHub Actions workflow. Normal window close terminates the application and cancels uncommitted work. A verified update handoff is the only deliberate process continuation after close.

## Local validation (no hosted CI)
Rust 1.89 or newer. See docs/LOCAL-BUILD.md. The lock is derived from the source release's resolution, with workspace packages and dependencies adapted; it has not been checked by Cargo in this environment. Run local locked checks before distributing. Windows x64 and macOS ARM64 are release targets; Linux is a core-test host.

The desktop update button is wired to the extracted worker, but installation is disabled until the project owner supplies its own build-time configuration and trusted key. A startup check can be enabled at build time with NATIVE_UPDATE_ON_LAUNCH=1 (off by default; never repeated on a handoff restart). Use a distinct application data directory, bundle identifier, release endpoint and signing identity for every downstream application. Change display labels and product asset filenames consistently if rebranding.

This adaptation is source-complete for the selected common modules, not a tested release. No Actions run or package publication is requested or initiated.
