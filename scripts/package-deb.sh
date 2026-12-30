#!/bin/sh
# Build dist/copyferry_<version>_<arch>.deb on Ubuntu or Debian.
set -eu
umask 022
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }
arch=$(dpkg --print-architecture)

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  pkg_config=$(sh scripts/linux-gtk.sh)
  [ -z "$pkg_config" ] || export PKG_CONFIG="$pkg_config"
  cargo build --release --locked -p copyferry -p copyferry-ui >&2
fi
built=${CARGO_TARGET_DIR:-target}/release

id=io.github.gigglewang.copyferry
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

pkg="$stage/pkg"
mkdir -p \
  "$pkg/DEBIAN" \
  "$pkg/usr/bin" \
  "$pkg/usr/share/doc/copyferry" \
  "$pkg/usr/share/applications" \
  "$pkg/usr/share/icons/hicolor/scalable/apps"

install -m 755 "$built/copyferry" "$pkg/usr/bin/copyferry"
install -m 755 "$built/copyferry-ui" "$pkg/usr/bin/copyferry-ui"
install -m 644 "packaging/linux/$id.desktop" "$pkg/usr/share/applications/$id.desktop"
install -m 644 "packaging/linux/$id.svg" "$pkg/usr/share/icons/hicolor/scalable/apps/$id.svg"

scripts/third-party.py "$(rustc -vV | sed -n 's/^host: //p')" copyferry copyferry-ui >"$stage/third-party"
{
  cat LICENSE
  echo
  cat "$stage/third-party"
} >"$pkg/usr/share/doc/copyferry/copyright"
chmod 644 "$pkg/usr/share/doc/copyferry/copyright"

depends="libgtk-4-1, libadwaita-1-0"
if command -v dpkg-shlibdeps >/dev/null 2>&1; then
  mkdir -p "$stage/debian"
  cat >"$stage/debian/control" <<'EOF'
Source: copyferry

Package: copyferry
Architecture: any
EOF
  shlibs=$(cd "$stage" && dpkg-shlibdeps -O "$pkg/usr/bin/copyferry" "$pkg/usr/bin/copyferry-ui" 2>/dev/null || true)
  shlibs=${shlibs#shlibs:Depends=}
  [ -z "$shlibs" ] || depends="$shlibs"
fi

size=$(du -sk "$pkg/usr" | awk '{print $1}')
cat >"$pkg/DEBIAN/control" <<EOF
Package: copyferry
Version: ${version}
Section: utils
Priority: optional
Architecture: ${arch}
Installed-Size: ${size}
Depends: ${depends}
Maintainer: GiggleWang <https://github.com/GiggleWang/copyferry>
Homepage: https://github.com/GiggleWang/copyferry
Description: Clipboard history, sync, file transfer and Moonlight streaming
 Local clipboard history with encrypted P2P sync, file transfer,
 and Moonlight/Sunshine streaming relay between Mac and Linux.
EOF

# The service belongs to each user, so the package has to reach into their
# sessions. A copyferry installed elsewhere is left alone.
for_each_service=$(cat <<'EOF'
for_each_service() {
  for session in /run/user/*; do
    [ -S "$session/systemd/private" ] || continue
    user="${session##*/}@"
    timeout 30 systemctl --user -M "$user" show -p ExecStart --value copyferry.service 2>/dev/null |
      grep -q 'path=/usr/bin/copyferry ' || continue
    timeout 30 systemctl --user -M "$user" "$@" copyferry.service || true
  done
}
EOF
)

{
  cat <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
  echo "$for_each_service"
  cat <<'EOF'
# An upgrade: replace the services that still run the old program.
if [ "$1" = configure ] && [ -n "${2:-}" ]; then
  for_each_service try-restart
fi
EOF
} >"$pkg/DEBIAN/postinst"

{
  printf '#!/bin/sh\nset -e\n'
  echo "$for_each_service"
  cat <<'EOF'
if [ "$1" = remove ]; then
  for_each_service disable --now
fi
EOF
} >"$pkg/DEBIAN/prerm"

cat >"$pkg/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
chmod 755 "$pkg/DEBIAN/postinst" "$pkg/DEBIAN/prerm" "$pkg/DEBIAN/postrm"

mkdir -p dist
deb="dist/copyferry_${version}_${arch}.deb"
rm -f "$deb"
dpkg-deb --root-owner-group --build "$pkg" "$deb" >&2

echo "$deb"
