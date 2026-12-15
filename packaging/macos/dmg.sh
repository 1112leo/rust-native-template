#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
    echo "Usage: $0 APP.zip OUTPUT.dmg" >&2
    exit 2
fi

root="$(cd "$(dirname "$0")/../.." && pwd)"
test "$(uname -s)" = Darwin && test "$(uname -m)" = arm64 || { echo "Apple Silicon macOS required" >&2; exit 2; }
test -f "$1" || { echo "Input ZIP is missing" >&2; exit 2; }
case "$2" in *.dmg) ;; *) echo "Output must be a .dmg" >&2; exit 2;; esac
test ! -e "$2" && test ! -L "$2" || { echo "Remove existing DMG before rebuilding" >&2; exit 2; }
version="$(awk '/^\[workspace.package\]/{s=1;next} /^\[/{s=0} s && /^version = /{gsub(/"/,"",$3); print $3;exit}' "$root/Cargo.toml")"
test -n "$version"
work="$(mktemp -d)"
mount="$work/mounted"
mounted=0
cleanup() {
    if [ "$mounted" -eq 1 ]; then
        if ! hdiutil detach "$mount" -quiet; then
            echo "Could not detach $mount; temporary files retained at $work" >&2
            return
        fi
    fi
    rm -rf "$work"
}
trap cleanup EXIT

ditto -x -k "$1" "$work/extracted"
app="$work/extracted/Native Template.app"
plist="$app/Contents/Info.plist"
test "$(plutil -extract CFBundleShortVersionString raw "$plist")" = "$version"
test "$(plutil -extract CFBundleVersion raw "$plist")" = "$version"
test "$(lipo -archs "$app/Contents/MacOS/native-app-desktop")" = arm64
test "$(lipo -archs "$app/Contents/MacOS/native-app-updater")" = arm64
codesign --verify --deep --strict "$app"

"${PYTHON:-python3}" -m venv "$work/venv"
"$work/venv/bin/pip" install --disable-pip-version-check 'dmgbuild==1.6.7'
cp "$root/packaging/macos/dmg-settings.conf" "$work/settings.py"
swift "$root/packaging/macos/dmg-background.swift" "$work/background.png"
image="$work/Native-macos-arm64.dmg"
"$work/venv/bin/dmgbuild" -s "$work/settings.py" -D "app=$app" \
    -D "background=$work/background.png" 'Native Template' "$image"

hdiutil verify "$image"
mkdir "$mount"
hdiutil attach -readonly -nobrowse -mountpoint "$mount" "$image" -quiet
mounted=1
test "$(readlink "$mount/Applications")" = /Applications
test -s "$mount/.DS_Store"
cmp "$work/background.png" "$mount/.background.png"
codesign --verify --deep --strict "$mount/Native Template.app"
diff -qr "$app" "$mount/Native Template.app"
hdiutil detach "$mount" -quiet
mounted=0

mkdir -p "$(dirname "$2")"
test ! -e "$2" && test ! -L "$2" || { echo "Output already exists" >&2; exit 2; }
mv "$image" "$2"
echo "Created $2"
