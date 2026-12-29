#!/bin/sh
# Copy the sources to the Linux test machine and run cargo there.
# Usage: scripts/linux.sh test -p copyferry-core
set -eu
host=${COPYFERRY_LINUX_HOST:-yixiao-intel}
cd "$(dirname "$0")/.."
# The remote login shell may not be POSIX, so scripts go to sh on stdin.
ssh -o BatchMode=yes "$host" sh -s <<'EOF'
set -eu
mkdir -p ~/.cache/copyferry-build/src
[ -x ~/.cargo/bin/cargo ] || {
  installer=$(mktemp)
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs -o "$installer"
  sh "$installer" --profile minimal -c rustfmt -c clippy --no-modify-path -y </dev/null
  rm -f "$installer"
}
EOF
rsync -a --delete --exclude /target --exclude /dist --exclude '/mac/.build*' --exclude .git --exclude .superpowers ./ "$host:.cache/copyferry-build/src/"
quoted=
for arg in "$@"; do
  quoted="$quoted '$(printf %s "$arg" | sed "s/'/'\\\\''/g")'"
done
ssh -o BatchMode=yes "$host" sh -s <<EOF
set -eu
cd ~/.cache/copyferry-build/src
export PATH="\$HOME/.cargo/bin:\$PATH" CARGO_TARGET_DIR="\$HOME/.cache/copyferry-build/target"
for v in \$(systemctl --user show-environment | grep -E '^(DISPLAY|XAUTHORITY)='); do export "\$v"; done
PKG_CONFIG=\$(sh scripts/linux-gtk.sh)
[ -z "\$PKG_CONFIG" ] && unset PKG_CONFIG || export PKG_CONFIG
exec cargo $quoted </dev/null
EOF
