#!/bin/sh
# Install, upgrade and remove the .deb on a throwaway machine such as a CI
# runner. It uses sudo and the login service of the current user.
#   scripts/test-deb.sh dist/copyferry_<version>_<arch>.deb
set -eu
[ "${CI:-}" = true ] || { echo "only for CI: this replaces the installed copyferry" >&2; exit 1; }
deb=$(realpath "$1")
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
unit=copyferry.service

fail() {
  echo "FAILED: $1" >&2
  systemctl --user status --no-pager "$unit" >&2 || true
  exit 1
}
get() { systemctl --user show -p "$1" --value "$unit"; }

# A runner has no login session, so ask for the user's service manager.
XDG_RUNTIME_DIR=/run/user/$(id -u)
DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
export XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS
sudo loginctl enable-linger "$(id -un)"
for _ in $(seq 50); do
  [ -S "$XDG_RUNTIME_DIR/bus" ] && [ -S "$XDG_RUNTIME_DIR/systemd/private" ] && break
  sleep 0.2
done

dpkg-deb --fsys-tarfile "$deb" | tar -xO ./usr/share/doc/copyferry/copyright >/tmp/copyright
for holder in GiggleWang iroh rusqlite gtk4; do
  grep -q "$holder" /tmp/copyright || fail "the license of $holder is missing"
done

sudo apt-get install -y "$deb"
[ "$(copyferry --version)" = "copyferry $version" ] || fail "the program is not version $version"
copyferry autostart on
before=$(get MainPID)

sudo dpkg -i "$deb"
after=$(get MainPID)
[ "$after" != 0 ] && [ "$after" != "$before" ] || fail "an upgrade keeps the old service running"
[ "$(readlink "/proc/$after/exe")" = /usr/bin/copyferry ] || fail "the service does not run the new program"

sudo apt-get remove -y copyferry
[ ! -e "/proc/$after" ] || fail "the service survives the removal"
! systemctl --user is-enabled --quiet "$unit" || fail "the service still starts at login"

# Whoever was logged out during the removal still has it enabled.
systemctl --user enable "$unit"
systemctl --user start "$unit"
[ "$(get ConditionResult)" = no ] && [ "$(get ActiveState)" = inactive ] ||
  fail "a removed program is started again and again"
echo "install, upgrade and removal work"
