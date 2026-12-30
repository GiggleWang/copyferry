#!/bin/sh
# Build dist/copyferry-<version>-macos-<arch>.dmg for this Mac.
set -eu
cd "$(dirname "$0")/.."

version=${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
[ -n "$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }
arch=$(uname -m)

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  sh scripts/build-mac.sh >&2
fi
[ -d dist/copyferry.app ] || { echo "dist/copyferry.app not found" >&2; exit 1; }

dmg="dist/copyferry-${version}-macos-${arch}.dmg"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

cp -R dist/copyferry.app "$stage/"
ln -s /Applications "$stage/Applications"

rm -f "$dmg"
hdiutil create \
  -volname "copyferry ${version}" \
  -srcfolder "$stage" \
  -ov \
  -format UDZO \
  "$dmg" >&2
hdiutil verify "$dmg" >&2

echo "$dmg"
