#!/bin/sh
# Unpack the development files of GTK 4 and libadwaita into the cache, for
# building the windows without sudo. Run on Ubuntu or Debian. Prints the
# pkg-config to use. With libgtk-4-dev and libadwaita-1-dev installed, this
# does nothing and prints nothing.
set -eu
if pkg-config --exists gtk4 libadwaita-1 2>/dev/null; then
  exit 0
fi
root=${XDG_CACHE_HOME:-$HOME/.cache}/copyferry-build/sysroot
arch=$(dpkg-architecture -qDEB_HOST_MULTIARCH 2>/dev/null || echo "$(uname -m)-linux-gnu")
lib=$root/usr/lib/$arch
if [ ! -x "$root/pkg-config" ]; then
  rm -rf "$root"
  mkdir -p "$root/debs"
  packages=$(LC_ALL=C apt-get install -s --no-install-recommends libgtk-4-dev libadwaita-1-dev)
  packages=$(echo "$packages" | awk '/^Inst/ { print $2 }')
  (
    cd "$root/debs"
    # shellcheck disable=SC2086
    apt-get download $packages >&2
    for deb in *.deb; do dpkg -x "$deb" ..; done
  )
  rm -rf "$root/debs"
  # The libraries themselves are installed. Only their short names are new.
  find "$lib" -maxdepth 1 -name '*.so' -type l | while read -r link; do
    [ -e "$link" ] || ln -sfn "/usr/lib/$arch/$(basename "$(readlink "$link")")" "$link"
  done
  cat >"$root/pkg-config" <<EOF
#!/bin/sh
export PKG_CONFIG_LIBDIR="$lib/pkgconfig:$root/usr/share/pkgconfig:/usr/lib/$arch/pkgconfig:/usr/share/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$root" LD_LIBRARY_PATH="$lib"
exec "$root/usr/bin/pkgconf" "\$@"
EOF
  chmod +x "$root/pkg-config"
  "$root/pkg-config" --exists --print-errors gtk4 libadwaita-1
fi
echo "$root/pkg-config"
