#!/bin/sh
# Build copyferry and install or upgrade it for the current user on Linux.
# Needs no sudo. Run it again to upgrade: the history and settings stay.
#   scripts/install-linux.sh
set -eu
cd "$(dirname "$0")/.."
pkg_config=$(sh scripts/linux-gtk.sh)
[ -z "$pkg_config" ] || export PKG_CONFIG="$pkg_config"
cargo build --release --locked -p copyferry -p copyferry-ui
built=${CARGO_TARGET_DIR:-target}/release

id=io.github.gigglewang.copyferry
bin=$HOME/.local/bin
share=${XDG_DATA_HOME:-$HOME/.local/share}
mkdir -p "$bin" "$share/applications" "$share/icons/hicolor/scalable/apps"
# `mv` replaces a program that is running. Writing into it would fail.
for program in copyferry copyferry-ui; do
  install -m 755 "$built/$program" "$bin/.$program.new"
  mv -f "$bin/.$program.new" "$bin/$program"
done
install -m 644 "packaging/linux/$id.svg" "$share/icons/hicolor/scalable/apps/"
# The desktop may not search ~/.local/bin.
quoted=$(printf '%s' "$bin" | sed 's/[&|\\]/\\&/g')
sed "s|^Exec=|Exec=\"$quoted/|; /^Exec=/s|copyferry-ui |copyferry-ui\" |" \
  "packaging/linux/$id.desktop" >"$share/applications/$id.desktop"
if command -v update-desktop-database >/dev/null; then
  update-desktop-database -q "$share/applications" || true
fi

# Starts the service or replaces the running one. Whoever chose not to start
# it at login keeps that choice.
unit=$HOME/.config/systemd/user/copyferry.service
later=on
if [ -e "$unit" ] && ! "$bin/copyferry" autostart status | grep -q 已启用; then
  later=off
fi
"$bin/copyferry" autostart on
[ $later = on ] || "$bin/copyferry" autostart off --keep-running
echo "已安装。状态栏里有 copyferry 的图标，应用列表里也能找到它。"
