# Rust Native Template

Reusable Rust desktop infrastructure extracted from existing projects. Initial source extraction only; not a released or validated application.

The common lifecycle and updater code is adapted from the public ko-eng foundation. The foreground shell and general settings/state code are extracted separately. No project-specific engine, signing key, production endpoint or release automation.

Build and test with Rust 1.89 or newer. Production integration, dependency lock review, platform signing and package-specific installation remain separate.
