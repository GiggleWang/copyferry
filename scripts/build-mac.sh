#!/bin/sh
# Build dist/copyferry.app for this Mac.
set -eu
cd "$(dirname "$0")/.."
app=dist/copyferry.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }

bin=$(scripts/mac.sh release | tail -1)
MACOSX_DEPLOYMENT_TARGET=14.0 cargo build -q --release -p copyferry --target-dir target/mac

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Helpers" "$app/Contents/Resources"
cp "$bin/Copyferry" "$app/Contents/MacOS/"
# In a directory of its own: file names here ignore case.
cp target/mac/release/copyferry "$app/Contents/Helpers/"
cp mac/Resources/AppIcon.icns "$app/Contents/Resources/"
cp mac/Resources/Info.plist "$app/Contents/"
cp LICENSE "$app/Contents/Resources/LICENSE.txt"
scripts/third-party.py "$(rustc -vV | sed -n 's/^host: //p')" copyferry copyferry-ffi \
  >"$app/Contents/Resources/THIRD-PARTY-LICENSES.txt"
strip -x "$app/Contents/MacOS/Copyferry" "$app/Contents/Helpers/copyferry"

plist=$app/Contents/Info.plist
/usr/libexec/PlistBuddy -c "Set CFBundleShortVersionString $version" \
  -c "Set CFBundleVersion $version" "$plist"
case $(rustc --print sysroot) in
*/.rustup/*) ;;
# Homebrew builds Rust's standard library for the installed macOS only.
*) /usr/libexec/PlistBuddy -c "Set LSMinimumSystemVersion $(sw_vers -productVersion | cut -d. -f1).0" "$plist" ;;
esac

codesign -f -s - "$app/Contents/Helpers/copyferry"
codesign -f -s - "$app"
codesign --verify --strict --deep "$app"
echo "$app"
