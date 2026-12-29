#!/bin/sh
# Build the Rust core for the Mac app, then run SwiftPM.
#   scripts/mac.sh test [args]    tests, with a fake clipboard
#   scripts/mac.sh fake [args]    debug build with a fake clipboard, prints its path
#   scripts/mac.sh release        release build, prints its path
set -eu
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=14.0
action=$1
shift
case $action in
test | fake)
  lib=target/fake/debug
  cargo build -q -p copyferry-ffi --features test-util --target-dir target/fake
  set -- --scratch-path mac/.build-fake -Xswiftc -DFAKE "$@"
  ;;
release)
  lib=target/mac/release
  cargo build -q --release -p copyferry-ffi --target-dir target/mac
  set -- --scratch-path mac/.build -c release "$@"
  ;;
*)
  sed -n '2,5p' "$0" >&2
  exit 2
  ;;
esac
# SwiftPM does not notice a changed library, but it does notice this file.
[ "$lib/libcopyferry_ffi.a" -ot mac/Sources/CCopyferry/shim.c ] || touch mac/Sources/CCopyferry/shim.c
# -w: Homebrew's Rust library is built for the current macOS, which would give
# one warning per object file.
set -- --package-path mac -Xlinker "-L$PWD/$lib" -Xlinker -w "$@"
if [ "$action" = test ]; then
  exec swift test "$@"
fi
swift build "$@" >&2
swift build "$@" --show-bin-path
