# What is rare: no service, a broken systemd-run, and one very long line.
seed 0 line
touch "$COPYFERRY_DIR/welcomed"
start_shell
ui settings
shot trouble-settings
check "windows without a service" 1 "$(js 'return d.windows().length')"

# As under systemd, with a systemd-run that can't reach it.
mkdir -p "$HOME/bin"
printf '#!/bin/sh\necho "$@" >>"$HOME/runs"\nexit 1\n' >"$HOME/bin/systemd-run"
chmod +x "$HOME/bin/systemd-run"
PATH="$HOME/bin:$PATH" INVOCATION_ID=1 start_service
until_js 10 'd.icon()'
sleep 1
shot trouble-settings-back
at click 440 335
shot trouble-choices
# 1000 条
at click 458 508
sleep 0.3
check "settings work once the service is there" 1000 \
  "$(sed -n 's/^max_entries = //p' "$COPYFERRY_DIR/config.toml")"
js 'd.windows(); global.get_window_actors().forEach(a => a.meta_window.delete(global.get_current_time()));' >/dev/null
until_js 3 '!d.windows().length'

open_from_menu 打开剪贴板历史
until_js 5 'd.windows().some(w => w.focus && w.title === "剪贴板历史")' &&
  echo "ok: a window without systemd-run"
check "systemd-run was tried" 1 "$(wc -l <"$HOME/runs")"
sleep 1
shot trouble-line
start=$(date +%s%N)
type_text zz
press Escape
until_js 5 '!d.windows().length'
ms=$((($(date +%s%N) - start) / 1000000))
[ $ms -lt 2500 ] && echo "ok: a line of 1 MiB does not block" || echo "FAILED: blocked, $ms ms"

