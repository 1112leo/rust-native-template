#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
test "$(uname -s)" = Darwin && test "$(uname -m)" = arm64 || { echo "Apple Silicon macOS required" >&2; exit 2; }
version="$(awk '/^\[workspace.package\]/{s=1;next} /^\[/{s=0} s && /^version = /{gsub(/"/,"",$3); print $3;exit}' Cargo.toml)"
test -n "$version"
cargo build --locked --release --target aarch64-apple-darwin -p native-app-desktop -p native-app-updater
build="${CARGO_TARGET_DIR:-$root/target}/aarch64-apple-darwin/release"
desktop="$build/native-app-desktop"
worker="$build/native-app-updater"
"$desktop" --update-self-test "$version"
"$worker" --package-self-test "$version"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
app="$work/Native Template.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$root/dist"
cp "$root/packaging/macos/Info.plist" "$app/Contents/Info.plist"
cp "$desktop" "$worker" "$app/Contents/MacOS/"
if [ -n "${NATIVE_MACOS_ICON:-}" ]; then
    cp "$NATIVE_MACOS_ICON" "$app/Contents/Resources/App.icns"
    plutil -insert CFBundleIconFile -string App.icns "$app/Contents/Info.plist"
fi
plutil -insert CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
plutil -insert CFBundleVersion -string "$version" "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
test "$(lipo -archs "$desktop")" = arm64
test "$(lipo -archs "$worker")" = arm64
identity="${NATIVE_MACOS_SIGN_IDENTITY:--}"
flags=()
if [ "$identity" != - ]; then flags=(--options runtime --timestamp); fi
codesign --force "${flags[@]}" --sign "$identity" "$app/Contents/MacOS/native-app-updater"
codesign --force "${flags[@]}" --sign "$identity" "$app"
codesign --verify --deep --strict "$app"
"$app/Contents/MacOS/native-app-desktop" --package-self-test
output="$root/dist/Native-macos-arm64.zip"
test ! -e "$output" || { echo "Remove existing package before rebuilding" >&2; exit 2; }
ditto -c -k --keepParent "$app" "$output"
echo "Created $output"
