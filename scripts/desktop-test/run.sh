#!/bin/bash
# Usage: run.sh BIN OUT SCENARIO...   Runs scenarios at the same time, each on
# its own private desktop. Fails if a check does.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
BIN=$1 OUT=$2
shift 2
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
rm -f "$OUT"/*.log "$OUT"/*.png
all=$(mktemp -d)
trap 'rm -rf "$all"' EXIT

run() {
  private=$all/$1
  extensions=$private/home/.local/share/gnome-shell/extensions
  mkdir -p "$extensions" "$private/home/.config/glib-2.0/settings"
  mkdir -m 700 "$private/run" "$private/data"
  cp -r "$here/extension" "$extensions/copyferry-test@localhost"
  cat >"$private/home/.config/glib-2.0/settings/keyfile" <<EOF
[org/gnome/shell]
enabled-extensions=['copyferry-test@localhost', 'ubuntu-appindicators@ubuntu.com']
disable-user-extensions=false
welcome-dialog-last-shown-version='999'
[org/gnome/desktop/interface]
enable-animations=false
EOF
  env -i PATH="$PATH" LANG=zh_CN.UTF-8 USER="$USER" BIN="$BIN" OUT="$OUT" \
    SCENARIO="$1" HOME="$private/home" XDG_RUNTIME_DIR="$private/run" \
    XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=ubuntu:GNOME \
    GSETTINGS_BACKEND=keyfile GIO_USE_VFS=local COPYFERRY_DIR="$private/data" \
    timeout 120 dbus-run-session -- bash -c '
      . "$0/lib.sh"
      trap "kill \$(jobs -p) 2>/dev/null; wait" EXIT
      . "$0/$SCENARIO.sh"
      echo "end of $SCENARIO"' "$here" >"$OUT/$1.log" 2>"$OUT/$1-errors.log" || true
  # A scenario that broke off has not passed.
  grep -q "^end of $1" "$OUT/$1.log" || echo "FAILED: $1 did not finish" >>"$OUT/$1.log"
}

for scenario in "$@"; do run "$scenario" & done
wait
status=0
for scenario in "$@"; do
  echo "== $scenario"
  cat "$OUT/$scenario.log"
  if grep -q FAILED "$OUT/$scenario.log"; then status=1; fi
done
exit $status
